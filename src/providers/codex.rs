//! OpenAI Codex / ChatGPT OAuth integration.

use std::sync::mpsc::Sender;

use serde::Deserialize;

use super::oauth::{self, Pkce};
use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const AUTH_URL: &str = "https://auth.openai.com/oauth/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const API_BASE: &str = "https://chatgpt.com/backend-api/codex";

pub const DEFAULT_MODEL: &str = "gpt-5-codex";

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    id_token: String,
}

#[derive(Deserialize)]
struct JwtClaims {
    #[serde(default)]
    email: String,
}

#[derive(Deserialize)]
struct ResponsesResponse {
    #[serde(default)]
    output: Vec<OutputItem>,
    #[serde(default)]
    usage: Option<ApiUsage>,
}

#[derive(Deserialize)]
struct OutputItem {
    #[serde(default)]
    content: Vec<ContentPart>,
}

#[derive(Deserialize)]
struct ContentPart {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct ApiUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())
}

fn decode_jwt_claims(token: &str) -> JwtClaims {
    let Some(payload) = token.split('.').nth(1) else {
        return JwtClaims { email: String::new() };
    };
    let decoded = oauth::base64_url_decode(payload);
    serde_json::from_str(&decoded).unwrap_or(JwtClaims {
        email: String::new(),
    })
}

fn short_id(seed: &str) -> String {
    oauth::base64_url_encode(seed.as_bytes())
        .chars()
        .take(8)
        .collect()
}

pub fn login(events: &Sender<LoginEvent>) -> Result<ProviderAccount, String> {
    let pkce = Pkce::new();
    let state = oauth::base64_url_encode(&rand::random::<[u8; 16]>());
    let (port, rx) = oauth::start_loopback_server().map_err(|e| e.to_string())?;
    let redirect_uri = format!("http://127.0.0.1:{port}/auth/callback");

    let query = oauth::build_query(&[
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", &redirect_uri),
        ("scope", "openid profile email offline_access"),
        ("code_challenge", &pkce.challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
    ]);

    let url = format!("{AUTH_URL}?{query}");
    let _ = events.send(LoginEvent::OpenedBrowser { url: url.clone() });
    oauth::open_browser(&url);
    let _ = events.send(LoginEvent::Waiting);

    let callback = rx
        .recv_timeout(std::time::Duration::from_secs(300))
        .map_err(|_| "로그인 대기 시간이 초과되었습니다.".to_string())?;

    if !callback.error.is_empty() {
        return Err(format!("로그인 실패: {}", callback.error));
    }
    if !state.is_empty() && callback.state != state {
        return Err("상태 값이 일치하지 않아 로그인을 중단했습니다.".into());
    }

    let http = client()?;
    let response = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", &callback.code),
            ("redirect_uri", &redirect_uri),
            ("code_verifier", &pkce.verifier),
        ])
        .send()
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "토큰 교환 실패 ({}): {}",
            status,
            response.text().unwrap_or_default()
        ));
    }

    let token: TokenResponse = response.json().map_err(|e| e.to_string())?;
    let claims = decode_jwt_claims(&token.id_token);
    let account = claims.email.clone();

    Ok(ProviderAccount {
        id: format!("codex:{}", short_id(&account)),
        kind: "codex".into(),
        name: format!("Codex - {}", if account.is_empty() { "계정" } else { &account }),
        account,
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: super::gemini::now_secs() + token.expires_in.max(0) as u64,
        model: DEFAULT_MODEL.into(),
        usage: Default::default(),
    })
}

pub fn refresh(account: &mut ProviderAccount) -> bool {
    if account.refresh_token.is_empty() {
        return false;
    }
    let Ok(http) = client() else {
        return false;
    };
    let Ok(response) = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", &account.refresh_token),
            ("scope", "openid profile email offline_access"),
        ])
        .send()
    else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    let Ok(token) = response.json::<TokenResponse>() else {
        return false;
    };
    account.access_token = token.access_token;
    account.expires_at = super::gemini::now_secs() + token.expires_in.max(0) as u64;
    if !token.refresh_token.is_empty() {
        account.refresh_token = token.refresh_token;
    }
    true
}

pub fn list_models(_account: &ProviderAccount) -> Vec<ModelInfo> {
    vec![
        ModelInfo { id: "gpt-5-codex".into(), label: "GPT-5 Codex".into() },
        ModelInfo { id: "gpt-5".into(), label: "GPT-5".into() },
        ModelInfo { id: "gpt-5-mini".into(), label: "GPT-5 mini".into() },
        ModelInfo { id: "codex-mini-latest".into(), label: "Codex mini".into() },
    ]
}

pub fn fetch_usage(account: &ProviderAccount) -> Result<UsageInfo, String> {
    let http = client()?;
    let response = http
        .get(format!("{API_BASE}/usage"))
        .bearer_auth(&account.access_token)
        .header("Accept", "application/json")
        .send()
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "사용량 조회 실패 ({}): {}",
            status,
            response.text().unwrap_or_default()
        ));
    }

    let value: serde_json::Value = response.json().map_err(|e| e.to_string())?;
    let plan = value
        .get("plan_type")
        .and_then(|v| v.as_str())
        .unwrap_or("ChatGPT")
        .to_string();
    let used = value
        .get("rate_limits")
        .and_then(|v| v.get("primary"))
        .and_then(|v| v.get("used_percent"))
        .and_then(|v| v.as_f64());
    let resets = value
        .get("rate_limits")
        .and_then(|v| v.get("primary"))
        .and_then(|v| v.get("resets_in_seconds"))
        .and_then(|v| v.as_i64())
        .map(|s| format!("{s}초 후 초기화"));

    Ok(UsageInfo {
        plan,
        used_percent: used,
        resets_at: resets,
        detail: "ChatGPT 구독 사용량 기준".into(),
    })
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let model = if request.model.is_empty() { DEFAULT_MODEL } else { &request.model };
    let http = client()?;
    let body = serde_json::json!({
        "model": model,
        "instructions": "Respond with the requested format only.",
        "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": request.prompt }] }],
        "store": false,
        "stream": false
    });

    let response = http
        .post(format!("{API_BASE}/responses"))
        .bearer_auth(&account.access_token)
        .header("Accept", "application/json")
        .header("OpenAI-Beta", "responses=experimental")
        .header("session_id", oauth::base64_url_encode(&rand::random::<[u8; 16]>()))
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "요청 실패 ({}): {}",
            status,
            response.text().unwrap_or_default()
        ));
    }

    let parsed: ResponsesResponse = response.json().map_err(|e| e.to_string())?;
    let text = parsed
        .output
        .iter()
        .flat_map(|item| item.content.iter())
        .map(|part| part.text.clone())
        .collect::<String>();

    let usage = parsed.usage.unwrap_or(ApiUsage {
        input_tokens: 0,
        output_tokens: 0,
    });

    Ok(ChatResponse {
        text,
        usage: UsageInfo {
            plan: "ChatGPT".into(),
            used_percent: None,
            resets_at: None,
            detail: format!("입력 {} 토큰 · 출력 {} 토큰", usage.input_tokens, usage.output_tokens),
        },
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
    })
}
