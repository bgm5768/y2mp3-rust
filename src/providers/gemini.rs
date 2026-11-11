//! Google Gemini (Google OAuth + Generative Language API).

use std::sync::mpsc::Sender;

use serde::Deserialize;

use super::oauth::{self, Pkce};
use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

/// OAuth client used for Gemini login.
///
/// This is the same public "installed application" client that the official
/// Gemini CLI ships with. Google treats it as a confidential client, so the
/// secret has to be sent during the token exchange.
///
/// Reference: https://github.com/google-gemini/gemini-cli
/// (packages/core/src/code_assist/oauth2.ts)
///
/// You can override them with the `GEMINI_OAUTH_CLIENT_ID` /
/// `GEMINI_OAUTH_CLIENT_SECRET` environment variables if you prefer to use
/// your own Desktop app OAuth client.
const DEFAULT_CLIENT_ID: &str = "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com";
const DEFAULT_CLIENT_SECRET: &str = "REMOVED_CLIENT_SECRET";

fn client_id() -> String {
    std::env::var("GEMINI_OAUTH_CLIENT_ID").unwrap_or_else(|_| DEFAULT_CLIENT_ID.to_string())
}

fn client_secret() -> String {
    std::env::var("GEMINI_OAUTH_CLIENT_SECRET")
        .unwrap_or_else(|_| DEFAULT_CLIENT_SECRET.to_string())
}

/// Scopes to request: the built-in client only allows the restricted set,
/// a user supplied client may allow the retriever scope as well.
fn scopes() -> String {
    if std::env::var("GEMINI_OAUTH_CLIENT_ID").is_ok() {
        RETRIEVER_SCOPES.to_string()
    } else {
        SCOPES.to_string()
    }
}

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";
const API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
const API_BASE_V1: &str = "https://generativelanguage.googleapis.com/v1";

/// Code Assist endpoint — this is what the official Gemini CLI talks to with
/// the very same OAuth credentials. Used as a fallback when the public
/// Generative Language API rejects the token.
const CODE_ASSIST_ENDPOINT: &str = "https://cloudcode-pa.googleapis.com/v1internal";

/// Scopes required for Gemini access.
///
/// The Gemini CLI OAuth client only allows these scopes. Asking for
/// `generative-language.retriever` fails with
/// `403 restricted_client - Unregistered scope(s)`.
const SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
https://www.googleapis.com/auth/userinfo.email \
https://www.googleapis.com/auth/userinfo.profile";

/// Fallback scopes that the "Google AI Studio" OAuth client allows.
/// They are only used when the user configures their own client id.
const RETRIEVER_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
https://www.googleapis.com/auth/generative-language.retriever \
https://www.googleapis.com/auth/userinfo.email \
https://www.googleapis.com/auth/userinfo.profile";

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
    #[serde(default)]
    supported_generation_methods: Vec<String>,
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
    // Use the exact same callback path as the official Gemini CLI so that the
    // loopback redirect is accepted by the OAuth client.
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth2callback");

    let query = oauth::build_query(&[
        ("client_id", &client_id()),
        ("redirect_uri", &redirect_uri),
        ("response_type", "code"),
        ("scope", &scopes()),
        ("code_challenge", &pkce.challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("include_granted_scopes", "true"),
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
            ("client_id", client_id().as_str()),
            ("client_secret", client_secret().as_str()),
            ("code", callback.code.as_str()),
            ("code_verifier", pkce.verifier.as_str()),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect_uri.as_str()),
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
            ("client_id", client_id().as_str()),
            ("client_secret", client_secret().as_str()),
            ("refresh_token", account.refresh_token.as_str()),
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
    let Ok(http) = client() else {
        return Vec::new();
    };

    // The Generative Language API exposes the catalogue under two versions.
    // Depending on the OAuth scopes the token carries, one of them answers and
    // the other one reports "insufficient authentication scopes".
    for base in [API_BASE, API_BASE_V1] {
        let Ok(response) = http
            .get(format!("{base}/models"))
            .bearer_auth(&account.access_token)
            .send()
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(list) = response.json::<ModelListResponse>() else {
            continue;
        };

        let mut models: Vec<ModelInfo> = list
            .models
            .iter()
            .filter(|m| {
                m.supported_generation_methods.is_empty()
                    || m.supported_generation_methods
                        .iter()
                        .any(|method| method == "generateContent")
            })
            .map(|m| {
                let id = m.name.trim_start_matches("models/").to_string();
                let label = if m.display_name.is_empty() {
                    id.clone()
                } else {
                    m.display_name.clone()
                };
                ModelInfo::new(id, label)
            })
            .collect();

        if !models.is_empty() {
            models.sort_by(|a, b| a.id.cmp(&b.id));
            return models;
        }
    }

    Vec::new()
}

/// Cached Code Assist project id (resolved once per session).
static PROJECT_CACHE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Ask Code Assist which project the signed-in user should use.
fn load_code_assist_project(
    http: &reqwest::blocking::Client,
    access_token: &str,
) -> Option<String> {
    if let Ok(cache) = PROJECT_CACHE.lock() {
        if let Some(project) = cache.as_ref() {
            return Some(project.clone());
        }
    }

    let body = serde_json::json!({
        "cloudaicompanionProject": serde_json::Value::Null,
        "metadata": {
            "ideType": "IDE_UNSPECIFIED",
            "platform": "PLATFORM_UNSPECIFIED",
            "pluginType": "GEMINI",
            "duetProject": serde_json::Value::Null
        },
        "mode": "HEALTH_CHECK"
    });

    let response = http
        .post(format!("{CODE_ASSIST_ENDPOINT}:loadCodeAssist"))
        .bearer_auth(access_token)
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .ok()?;

    if !response.status().is_success() {
        return None;
    }

    let value: serde_json::Value = response.json().ok()?;
    let project = value
        .get("currentProject")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())?;

    if let Ok(mut cache) = PROJECT_CACHE.lock() {
        *cache = Some(project.clone());
    }
    Some(project)
}

/// Send the request through the Code Assist API (Gemini CLI compatible).
fn chat_via_code_assist(
    http: &reqwest::blocking::Client,
    account: &ProviderAccount,
    model: &str,
    prompt: &str,
) -> Result<ChatResponse, String> {
    let project = load_code_assist_project(http, &account.access_token)
        .ok_or_else(|| "Code Assist 프로젝트 조회에 실패했습니다.".to_string())?;

    let body = serde_json::json!({
        "model": model,
        "project": project,
        "request": {
            "contents": [{
                "role": "user",
                "parts": [{ "text": prompt }]
            }],
            "generationConfig": { "temperature": 0.2 }
        }
    });

    let response = http
        .post(format!("{CODE_ASSIST_ENDPOINT}:generateContent"))
        .bearer_auth(&account.access_token)
        .header("Content-Type", "application/json")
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

    let value: serde_json::Value = response.json().map_err(|e| e.to_string())?;
    let text = value
        .get("response")
        .and_then(|r| r.get("candidates"))
        .and_then(|c| c.as_array())
        .map(|candidates| {
            candidates
                .iter()
                .filter_map(|c| c.get("content"))
                .filter_map(|c| c.get("parts"))
                .filter_map(|p| p.as_array())
                .flatten()
                .filter_map(|p| p.get("text"))
                .filter_map(|t| t.as_str())
                .collect::<String>()
        })
        .unwrap_or_default();

    let usage = value
        .get("response")
        .and_then(|r| r.get("usageMetadata"));
    let input_tokens = usage
        .and_then(|u| u.get("promptTokenCount"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = usage
        .and_then(|u| u.get("candidatesTokenCount"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    Ok(ChatResponse {
        text,
        usage: UsageInfo {
            plan: "Google AI Studio".into(),
            used_percent: None,
            resets_at: None,
            detail: format!(
                "입력 {} 토큰 · 출력 {} 토큰",
                input_tokens, output_tokens
            ),
        },
        input_tokens,
        output_tokens,
        model: model.to_string(),
    })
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

    let mut last_error = String::new();

    for base in [API_BASE, API_BASE_V1] {
        let response = http
            .post(format!("{base}/models/{model}:generateContent"))
            .bearer_auth(&account.access_token)
            .json(&body)
            .send()
            .map_err(|e| e.to_string())?;

        let status = response.status();
        if !status.is_success() {
            let body_text = response.text().unwrap_or_default();
            last_error = format!("요청 실패 ({}): {}", status, body_text);
            continue;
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

        return Ok(ChatResponse {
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
        });
    }

    // The public API refused the token. Code Assist (what the Gemini CLI uses)
    // is the last resort.
    match chat_via_code_assist(&http, account, model, &request.prompt) {
        Ok(result) => Ok(result),
        Err(fallback_error) => Err(format!(
            "{}\n(Code Assist 폴백도 실패: {})",
            last_error, fallback_error
        )),
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
