//! Anthropic Claude OAuth integration.

use std::sync::mpsc::Sender;

use serde::Deserialize;

use super::oauth::{self, Pkce};
use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const AUTH_URL: &str = "https://claude.ai/oauth/authorize";
const TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
const API_BASE: &str = "https://api.anthropic.com/v1";

pub const DEFAULT_MODEL: &str = "claude-sonnet-4-5";

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
}

#[derive(Deserialize)]
struct AccountResponse {
    #[serde(default)]
    email: String,
    #[serde(default)]
    organization: Option<Organization>,
}

#[derive(Deserialize)]
struct Organization {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct MessageResponse {
    #[serde(default)]
    content: Vec<ContentBlock>,
    #[serde(default)]
    usage: Option<ApiUsage>,
}

#[derive(Deserialize)]
struct ContentBlock {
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
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let query = oauth::build_query(&[
        ("code", "true"),
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("redirect_uri", &redirect_uri),
        ("scope", "org:create_api_key user:profile user:inference"),
        ("code_challenge", &pkce.challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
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
            ("state", &state),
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

    let mut account = String::new();
    if let Ok(info) = http
        .get(format!("{API_BASE}/oauth/profile"))
        .bearer_auth(&token.access_token)
        .send()
    {
        if info.status().is_success() {
            if let Ok(profile) = info.json::<AccountResponse>() {
                account = if profile.email.is_empty() {
                    profile.organization.map(|o| o.name).unwrap_or_default()
                } else {
                    profile.email
                };
            }
        }
    }

    Ok(ProviderAccount {
        id: format!("claude:{}", short_id(&account)),
        kind: "claude".into(),
        name: format!("Claude - {}", if account.is_empty() { "계정" } else { &account }),
        account,
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: super::gemini::now_secs() + token.expires_in.max(0) as u64,
        model: DEFAULT_MODEL.into(),
        api_key: String::new(),
        client: String::new(),
        notice: String::new(),
        notice_url: String::new(),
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

#[derive(Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    display_name: String,
}

/// Fetch the real model list from the Anthropic API.
pub fn list_models(account: &ProviderAccount) -> Vec<ModelInfo> {
    let Ok(http) = client() else {
        return Vec::new();
    };
    let Ok(response) = http
        .get(format!("{API_BASE}/models"))
        .bearer_auth(&account.access_token)
        .header("anthropic-version", "2023-06-01")
        .header("anthropic-beta", "oauth-2025-04-20")
        .send()
    else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(list) = response.json::<ModelsResponse>() else {
        return Vec::new();
    };

    list.data
        .into_iter()
        .filter(|m| !m.id.is_empty())
        .map(|m| {
            let label = if m.display_name.is_empty() {
                m.id.clone()
            } else {
                m.display_name.clone()
            };
            ModelInfo::new(m.id, label)
        })
        .collect()
}

pub fn fetch_usage(account: &ProviderAccount) -> Result<UsageInfo, String> {
    let http = client()?;
    let response = http
        .get(format!("{API_BASE}/oauth/profile"))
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

    let profile: AccountResponse = response.json().map_err(|e| e.to_string())?;
    let plan = profile
        .organization
        .map(|o| o.name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Claude Pro/Max".into());

    Ok(UsageInfo {
        plan: format!("{plan} 플랜"),
        used_percent: None,
        resets_at: None,
        detail: "구독 사용률은 요청 응답의 rate limit 헤더로 확인됩니다 (사용 후 표시됨)"
            .into(),
    })
}

/// Parse the Anthropic rate limit headers (per-minute TPM / RPM limits).
fn parse_rate_limit_headers(headers: &reqwest::header::HeaderMap) -> Option<UsageInfo> {
    let get = |name: &str| -> Option<f64> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok())
    };

    let tokens_limit = get("anthropic-ratelimit-tokens-limit");
    let tokens_remaining = get("anthropic-ratelimit-tokens-remaining");
    let requests_limit = get("anthropic-ratelimit-requests-limit");
    let requests_remaining = get("anthropic-ratelimit-requests-remaining");

    let token_percent = match (tokens_limit, tokens_remaining) {
        (Some(limit), Some(remaining)) if limit > 0.0 => Some((limit - remaining) / limit * 100.0),
        _ => None,
    };
    let request_percent = match (requests_limit, requests_remaining) {
        (Some(limit), Some(remaining)) if limit > 0.0 => Some((limit - remaining) / limit * 100.0),
        _ => None,
    };

    if token_percent.is_none() && request_percent.is_none() {
        return None;
    }

    let mut parts = Vec::new();
    if let Some(pct) = token_percent {
        parts.push(format!("분당 토큰 한도 사용률 {pct:.0}%"));
    }
    if let Some(pct) = request_percent {
        parts.push(format!("분당 요청 한도 사용률 {pct:.0}%"));
    }

    Some(UsageInfo {
        plan: "Claude".into(),
        used_percent: token_percent.or(request_percent),
        resets_at: Some("1분마다 초기화".into()),
        detail: parts.join(" · "),
    })
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let model = if request.model.is_empty() { DEFAULT_MODEL } else { &request.model };
    let http = client()?;
    let body = serde_json::json!({
        "model": model,
        "max_tokens": 2048,
        "messages": [{ "role": "user", "content": request.prompt }]
    });

    let response = http
        .post(format!("{API_BASE}/messages"))
        .bearer_auth(&account.access_token)
        .header("anthropic-version", "2023-06-01")
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("content-type", "application/json")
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

    let header_usage = parse_rate_limit_headers(response.headers());

    let parsed: MessageResponse = response.json().map_err(|e| e.to_string())?;
    let text = parsed
        .content
        .iter()
        .map(|block| block.text.clone())
        .collect::<String>();
    let usage = parsed.usage.unwrap_or(ApiUsage {
        input_tokens: 0,
        output_tokens: 0,
    });

    let mut usage_info = header_usage.unwrap_or(UsageInfo {
        plan: "Claude".into(),
        used_percent: None,
        resets_at: None,
        detail: String::new(),
    });
    let token_text = format!(
        "입력 {} 토큰 · 출력 {} 토큰",
        usage.input_tokens, usage.output_tokens
    );
    if usage_info.detail.is_empty() {
        usage_info.detail = token_text;
    } else {
        usage_info.detail = format!("{} · {}", usage_info.detail, token_text);
    }

    Ok(ChatResponse {
        text,
        usage: usage_info,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        model: model.to_string(),
    })
}
