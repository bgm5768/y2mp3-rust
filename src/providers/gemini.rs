//! Google Gemini (Google OAuth + Generative Language API).

use std::sync::mpsc::Sender;

use serde::Deserialize;

use super::oauth::{self, Pkce};
use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

/// Public "installed app" client id used by Google's own desktop tooling.
const CLIENT_ID: &str = "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v3/userinfo";
const API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";

pub const DEFAULT_MODEL: &str = "gemini-2.0-flash";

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
struct UserInfo {
    #[serde(default)]
    email: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct ModelListResponse {
    #[serde(default)]
    models: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    name: String,
    #[serde(default)]
    display_name: String,
}

#[derive(Deserialize)]
struct GenerateResponse {
    #[serde(default)]
    candidates: Vec<Candidate>,
    #[serde(default)]
    usage_metadata: Option<UsageMetadata>,
}

#[derive(Deserialize)]
struct Candidate {
    #[serde(default)]
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct UsageMetadata {
    #[serde(default)]
    prompt_token_count: u64,
    #[serde(default)]
    candidates_token_count: u64,
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

fn short_id(seed: &str) -> String {
    let encoded = oauth::base64_url_encode(seed.as_bytes());
    encoded.chars().take(8).collect()
}

pub fn login(events: &Sender<LoginEvent>) -> Result<ProviderAccount, String> {
    let pkce = Pkce::new();
    let state = oauth::base64_url_encode(&rand::random::<[u8; 16]>());
    let (port, rx) = oauth::start_loopback_server().map_err(|e| e.to_string())?;
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");

    let query = oauth::build_query(&[
        ("client_id", CLIENT_ID),
        ("redirect_uri", &redirect_uri),
        ("response_type", "code"),
        ("scope", "openid email profile https://www.googleapis.com/auth/cloud-platform"),
        ("code_challenge", &pkce.challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("access_type", "offline"),
        ("prompt", "consent"),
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
            ("client_id", CLIENT_ID),
            ("code", &callback.code),
            ("code_verifier", &pkce.verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect_uri),
        ])
        .send()
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        return Err(format!("토큰 교환 실패 ({}): {}", status, body));
    }

    let token: TokenResponse = response.json().map_err(|e| e.to_string())?;

    let mut account = String::new();
    if let Ok(info) = http.get(USERINFO_URL).bearer_auth(&token.access_token).send() {
        if info.status().is_success() {
            if let Ok(ui) = info.json::<UserInfo>() {
                account = if ui.email.is_empty() { ui.name } else { ui.email };
            }
        }
    }

    Ok(ProviderAccount {
        id: format!("gemini:{}", short_id(&account)),
        kind: "gemini".into(),
        name: format!("Gemini - {}", if account.is_empty() { "계정" } else { &account }),
        account,
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: now_secs() + token.expires_in.max(0) as u64,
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
            ("client_id", CLIENT_ID),
            ("refresh_token", &account.refresh_token),
            ("grant_type", "refresh_token"),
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
    account.expires_at = now_secs() + token.expires_in.max(0) as u64;
    if !token.refresh_token.is_empty() {
        account.refresh_token = token.refresh_token;
    }
    true
}

pub fn list_models(account: &ProviderAccount) -> Vec<ModelInfo> {
    let fallback = vec![
        ModelInfo { id: "gemini-2.0-flash".into(), label: "Gemini 2.0 Flash".into() },
        ModelInfo { id: "gemini-2.0-flash-lite".into(), label: "Gemini 2.0 Flash Lite".into() },
        ModelInfo { id: "gemini-2.5-pro".into(), label: "Gemini 2.5 Pro".into() },
        ModelInfo { id: "gemini-2.5-flash".into(), label: "Gemini 2.5 Flash".into() },
    ];
    let Ok(http) = client() else {
        return fallback;
    };
    let Ok(response) = http
        .get(format!("{API_BASE}/models"))
        .bearer_auth(&account.access_token)
        .send()
    else {
        return fallback;
    };
    if !response.status().is_success() {
        return fallback;
    }
    let Ok(list) = response.json::<ModelListResponse>() else {
        return fallback;
    };
    let mut models: Vec<ModelInfo> = list
        .models
        .iter()
        .filter(|m| m.name.contains("generateContent"))
        .map(|m| ModelInfo {
            id: m.name.trim_start_matches("models/").to_string(),
            label: if m.display_name.is_empty() {
                m.name.trim_start_matches("models/").to_string()
            } else {
                m.display_name.clone()
            },
        })
        .collect();
    if models.is_empty() {
        return fallback;
    }
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models
}

pub fn fetch_usage(account: &ProviderAccount) -> Result<UsageInfo, String> {
    let http = client()?;
    let response = http
        .get(format!("{API_BASE}/models"))
        .bearer_auth(&account.access_token)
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
    Ok(UsageInfo {
        plan: "Google AI Studio".into(),
        used_percent: None,
        resets_at: None,
        detail: format!(
            "사용 가능 모델 {} 개 · 요청별 토큰만 집계됩니다",
            list_models(account).len()
        ),
    })
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let model = if request.model.is_empty() { DEFAULT_MODEL } else { &request.model };
    let http = client()?;
    let body = serde_json::json!({
        "contents": [{
            "role": "user",
            "parts": [{ "text": request.prompt }]
        }],
        "generationConfig": { "temperature": 0.2 }
    });

    let response = http
        .post(format!("{API_BASE}/models/{model}:generateContent"))
        .bearer_auth(&account.access_token)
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

    let parsed: GenerateResponse = response.json().map_err(|e| e.to_string())?;
    let text = parsed
        .candidates
        .first()
        .and_then(|c| c.content.as_ref())
        .map(|content| content.parts.iter().map(|p| p.text.clone()).collect::<String>())
        .unwrap_or_default();

    let usage = parsed.usage_metadata.unwrap_or(UsageMetadata {
        prompt_token_count: 0,
        candidates_token_count: 0,
    });

    Ok(ChatResponse {
        text,
        usage: UsageInfo {
            plan: "Google AI Studio".into(),
            used_percent: None,
            resets_at: None,
            detail: format!(
                "입력 {} 토큰 · 출력 {} 토큰",
                usage.prompt_token_count, usage.candidates_token_count
            ),
        },
        input_tokens: usage.prompt_token_count,
        output_tokens: usage.candidates_token_count,
        model: model.to_string(),
    })
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
