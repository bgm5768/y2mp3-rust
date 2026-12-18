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

/// Model catalogue endpoint (different path from the Codex responses API).
const MODELS_URL: &str = "https://chatgpt.com/backend-api/models";

pub const DEFAULT_MODEL: &str = "";

/// The account's default model, or the first model the backend reports.
pub fn default_model(account: &ProviderAccount) -> String {
    if !account.model.is_empty() {
        return account.model.clone();
    }
    list_models(account)
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string())
}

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
        model: String::new(),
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

#[derive(Deserialize)]
struct ChatGPTModelsResponse {
    #[serde(default)]
    models: Vec<ChatGPTModel>,
}

#[derive(Deserialize)]
struct ChatGPTModel {
    #[serde(default)]
    slug: String,
    #[serde(default)]
    title: String,
}

/// Fetch the real model list from the ChatGPT backend.
pub fn list_models(account: &ProviderAccount) -> Vec<ModelInfo> {
    let Ok(http) = client() else {
        return Vec::new();
    };
    let Ok(response) = http
        .get(MODELS_URL)
        .bearer_auth(&account.access_token)
        .header("Accept", "application/json")
        .send()
    else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(list) = response.json::<ChatGPTModelsResponse>() else {
        return Vec::new();
    };

    list.models
        .into_iter()
        .filter(|m| !m.slug.is_empty())
        .filter(|m| !m.slug.contains("reserved_gate"))
        .map(|m| {
            let label = if m.title.is_empty() {
                m.slug.clone()
            } else {
                m.title.clone()
            };
            ModelInfo::new(m.slug, label)
        })
        .collect()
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
    Ok(parse_usage_json(&value))
}

/// Parse the ChatGPT `/usage` payload into a readable summary.
///
/// The payload looks like:
/// ```json
/// { "plan_type": "free",
///   "rate_limit": { "allowed": true, "limit_reached": false,
///     "primary_window": { "used_percent": 99,
///                        "limit_window_seconds": 2592000,
///                        "reset_after_seconds": 1536318 },
///     "secondary_window": null } }
/// ```
pub fn parse_usage_json(value: &serde_json::Value) -> UsageInfo {
    let plan = value
        .get("plan_type")
        .and_then(|v| v.as_str())
        .unwrap_or("ChatGPT")
        .to_string();

    let rate_limit = value.get("rate_limit");
    let primary = rate_limit.and_then(|v| v.get("primary_window"));
    let secondary = rate_limit.and_then(|v| v.get("secondary_window"));

    let primary_percent = primary
        .and_then(|v| v.get("used_percent"))
        .and_then(|v| v.as_f64());
    let primary_window_secs = primary
        .and_then(|v| v.get("limit_window_seconds"))
        .and_then(|v| v.as_i64());
    let primary_reset = primary
        .and_then(|v| v.get("reset_after_seconds"))
        .and_then(|v| v.as_i64());

    let secondary_percent = secondary
        .and_then(|v| v.get("used_percent"))
        .and_then(|v| v.as_f64());

    let credits = value.get("credits").and_then(|v| v.get("balance")).and_then(|v| v.as_f64());
    let limit_reached = rate_limit
        .and_then(|v| v.get("limit_reached"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut detail_parts: Vec<String> = Vec::new();

    if let Some(pct) = primary_percent {
        let window = primary_window_secs
            .map(|s| format_window(s))
            .unwrap_or_else(|| "기본 창".to_string());
        detail_parts.push(format!("{window} 사용률 {pct:.0}%"));
        if let Some(reset) = primary_reset {
            detail_parts.push(format_duration(reset));
        }
    }

    if let Some(pct) = secondary_percent {
        detail_parts.push(format!("장기 창 사용률 {pct:.0}%"));
    }

    if let Some(balance) = credits {
        detail_parts.push(format!("크레딧 잔액 {balance:.1}"));
    }

    if limit_reached {
        detail_parts.push("한도 도달".to_string());
    }

    if detail_parts.is_empty() {
        detail_parts.push("구독 사용량 정보 없음 (요청별 토큰만 집계됩니다)".to_string());
    }

    UsageInfo {
        plan: format!("{plan} 플랜"),
        used_percent: primary_percent,
        resets_at: primary_reset.map(format_duration),
        detail: detail_parts.join(" · "),
    }
}

/// Describe a quota window length in seconds.
fn format_window(seconds: i64) -> String {
    if seconds % (60 * 60 * 24) == 0 {
        format!("{}일 창", seconds / (60 * 60 * 24))
    } else if seconds % (60 * 60) == 0 {
        format!("{}시간 창", seconds / (60 * 60))
    } else {
        format!("{}분 창", seconds / 60)
    }
}

/// Format seconds as a human readable duration.
fn format_duration(seconds: i64) -> String {
    let minutes = seconds / 60;
    let hours = minutes / 60;
    if hours > 0 {
        format!("{hours}시간 {}분 후 초기화", minutes % 60)
    } else {
        format!("{minutes}분 후 초기화")
    }
}

/// Read the Codex rate limit headers that the API returns with every request.
fn parse_rate_limit_headers(headers: &reqwest::header::HeaderMap) -> Option<UsageInfo> {
    let get = |name: &str| -> Option<f64> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok())
    };

    let primary_percent = get("x-codex-primary-used-percent");
    let primary_window = get("x-codex-primary-window-minutes");
    let primary_reset = get("x-codex-primary-reset-after-seconds");
    let secondary_percent = get("x-codex-secondary-used-percent");

    if primary_percent.is_none() && secondary_percent.is_none() {
        return None;
    }

    let mut parts = Vec::new();
    if let Some(pct) = primary_percent {
        let window = primary_window
            .map(|m| format!("{m:.0}분 창"))
            .unwrap_or_else(|| "기본 창".to_string());
        parts.push(format!("{window} 사용률 {pct:.0}%"));
        if let Some(reset) = primary_reset {
            parts.push(format_duration(reset as i64));
        }
    }
    if let Some(pct) = secondary_percent {
        parts.push(format!("장기 창 사용률 {pct:.0}%"));
    }

    Some(UsageInfo {
        plan: "ChatGPT".into(),
        used_percent: primary_percent,
        resets_at: primary_reset.map(|s| format_duration(s as i64)),
        detail: parts.join(" · "),
    })
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let http = client()?;

    // Candidate models: the user's choice first, then every model the account
    // is actually allowed to use (fetched from the ChatGPT backend).
    let mut candidates: Vec<String> = Vec::new();
    if !request.model.is_empty() {
        candidates.push(request.model.clone());
    }
    for model in list_models(account) {
        if !candidates.iter().any(|m| *m == model.id) {
            candidates.push(model.id);
        }
    }
    if candidates.is_empty() {
        candidates.push("gpt-5-codex".to_string());
    }

    let mut last_error = String::new();

    for model in candidates {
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
            let body_text = response.text().unwrap_or_default();
            last_error = format!("요청 실패 ({}): {}", status, body_text);
            // Unsupported model on this plan -> try the next one.
            if body_text.contains("model_not_found")
                || body_text.contains("is not supported")
                || body_text.contains("model_not_supported")
            {
                continue;
            }
            return Err(last_error);
        }

        // Rate limit headers tell us the real quota usage.
        let header_usage = parse_rate_limit_headers(response.headers());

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

        let mut usage_info = header_usage.unwrap_or(UsageInfo {
            plan: "ChatGPT".into(),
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
        if !usage_info.plan.contains("플랜") {
            usage_info.plan = format!("{} 플랜", usage_info.plan);
        }

        return Ok(ChatResponse {
            text,
            usage: usage_info,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            model: model.clone(),
        });
    }

    Err(if last_error.is_empty() {
        "Codex 요청에 실패했습니다.".to_string()
    } else {
        last_error
    })
}
