//! Google Gemini (Google OAuth + Code Assist, API-key fallback).

use std::sync::mpsc::Sender;

use serde::Deserialize;

use super::oauth::{self, Pkce};
use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

/// OAuth client used for Gemini login.
///
/// The values are not kept in the source. Release builds get them from the
/// `GEMINI_OAUTH_CLIENT_ID` / `GEMINI_OAUTH_CLIENT_SECRET` GitHub Actions
/// secrets at compile time. The same environment variables set at run time
/// override them, so you can also use your own Desktop app OAuth client.
/// Without them, Google login is unavailable and API-key login still works.
const BUILD_CLIENT_ID: Option<&str> = option_env!("GEMINI_OAUTH_CLIENT_ID");
const BUILD_CLIENT_SECRET: Option<&str> = option_env!("GEMINI_OAUTH_CLIENT_SECRET");

const NO_OAUTH_CLIENT: &str =
    "이 빌드에는 Google 로그인 정보가 없어요. API 키로 로그인해 주세요.";

fn pick(runtime: Option<String>, build: Option<&str>) -> Option<String> {
    runtime
        .filter(|v| !v.trim().is_empty())
        .or_else(|| build.map(str::to_string))
        .filter(|v| !v.trim().is_empty())
}

fn client_id() -> Result<String, String> {
    pick(std::env::var("GEMINI_OAUTH_CLIENT_ID").ok(), BUILD_CLIENT_ID)
        .ok_or_else(|| NO_OAUTH_CLIENT.to_string())
}

fn client_secret() -> Result<String, String> {
    pick(std::env::var("GEMINI_OAUTH_CLIENT_SECRET").ok(), BUILD_CLIENT_SECRET)
        .ok_or_else(|| NO_OAUTH_CLIENT.to_string())
}

/// Scopes to request. The Antigravity client and a user-supplied Desktop
/// client both accept this set.
fn scopes() -> String {
    SCOPES.to_string()
}

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";
const API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
const API_BASE_V1: &str = "https://generativelanguage.googleapis.com/v1";

/// Code Assist endpoints — this is what the official Gemini CLI and
/// Antigravity talk to with the very same OAuth credentials.
const CODE_ASSIST_ENDPOINTS: [&str; 2] = [
    "https://daily-cloudcode-pa.googleapis.com/v1internal",
    "https://cloudcode-pa.googleapis.com/v1internal",
];

/// Shared Code Assist project used by the Gemini CLI free tier.
///
/// The Antigravity/Code Assist backend rejects requests without a project
/// (`SUBSCRIPTION_REQUIRED`, #3501). Supplying this project makes the same
/// OAuth token work without an API key or a Google Cloud project of your own.
const DEFAULT_PROJECT_ID: &str = "rising-fact-p41fc";

/// Scopes requested for Gemini access. These are the Antigravity scopes;
/// `cloud-platform` is required by the Code Assist backend and `aicode`
/// identifies the Antigravity client.
const SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
https://www.googleapis.com/auth/aicode \
https://www.googleapis.com/auth/cclog \
https://www.googleapis.com/auth/experimentsandconfigs \
https://www.googleapis.com/auth/userinfo.email \
https://www.googleapis.com/auth/userinfo.profile";

pub const DEFAULT_MODEL: &str = "gemini-3.1-flash-lite";

/// Text models the Gemini API free tier can use, best first.
///
/// From Google's pricing page (models whose Free Tier reads "Free of
/// charge"), checked 2026-12-13. Paid-only models such as Gemini 3.1 Pro or
/// Gemini 4 Carbon/Neon are left out on purpose.
pub const FREE_TIER_MODELS: &[(&str, &str)] = &[
    ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
    ("gemini-3.8-flash", "Gemini 3.8 Flash"),
    ("gemini-3.6-flash", "Gemini 3.6 Flash"),
    ("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
    ("gemini-3.1-flash-lite", "Gemini 3.1 Flash-Lite"),
    ("gemini-3-flash-preview", "Gemini 3 Flash (미리보기)"),
    ("gemini-2.5-flash-lite", "Gemini 2.5 Flash-Lite"),
];

/// True when `model` is one of the free-tier text models.
pub fn is_free_tier_model(model: &str) -> bool {
    FREE_TIER_MODELS.iter().any(|(id, _)| *id == model)
}

/// The free-tier list as model choices.
fn free_tier_choices() -> Vec<ModelInfo> {
    FREE_TIER_MODELS
        .iter()
        .map(|(id, label)| {
            let label = if *id == DEFAULT_MODEL {
                format!("{label} (기본)")
            } else {
                label.to_string()
            };
            ModelInfo::new(*id, label)
        })
        .collect()
}

/// Attach credentials to a request: API key when the account uses one,
/// OAuth bearer token otherwise.
fn apply_auth(
    request: reqwest::blocking::RequestBuilder,
    account: &ProviderAccount,
) -> reqwest::blocking::RequestBuilder {
    if account.api_key.is_empty() {
        request.bearer_auth(&account.access_token)
    } else {
        request.header("x-goog-api-key", &account.api_key)
    }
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
    /// Gemini 3 models may emit internal reasoning as separate parts. Those
    /// must never be shown to the user or fed back into JSON parsing.
    #[serde(default)]
    thought: bool,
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
    let client_id = client_id()?;
    let client_secret = client_secret()?;
    let pkce = Pkce::new();
    let state = oauth::base64_url_encode(&rand::random::<[u8; 16]>());
    let (port, rx) = oauth::start_loopback_server().map_err(|e| e.to_string())?;
    // Use the loopback path accepted by the Antigravity desktop client.
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth2callback");

    let query = oauth::build_query(&[
        ("client_id", &client_id),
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
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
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

    reset_cache();
    Ok(ProviderAccount {
        id: format!("gemini:{}", short_id(&account)),
        kind: "gemini".into(),
        name: format!("Gemini - {}", if account.is_empty() { "계정" } else { &account }),
        account,
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: now_secs() + token.expires_in.max(0) as u64,
        model: DEFAULT_MODEL.into(),
        api_key: String::new(),
        client: "antigravity".into(),
        usage: Default::default(),
    })
}

pub fn refresh(account: &mut ProviderAccount) -> bool {
    // API keys do not expire.
    if !account.api_key.is_empty() {
        return false;
    }
    if account.refresh_token.is_empty() {
        return false;
    }
    let (Ok(client_id), Ok(client_secret)) = (client_id(), client_secret()) else {
        return false;
    };
    let Ok(http) = client() else {
        return false;
    };
    let Ok(response) = http
        .post(TOKEN_URL)
        .form(&[
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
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
    // OAuth tokens issued to the Antigravity client cannot enumerate the
    // Generative Language catalogue, so offer the free-tier list as is.
    // A model the backend refuses falls back to the default in `chat`.
    if account.api_key.is_empty() {
        return free_tier_choices();
    }

    let Ok(http) = client() else {
        return fallback_models();
    };

    // The Generative Language API exposes the catalogue under two versions.
    // Depending on the OAuth scopes the token carries, one of them answers and
    // the other one reports "insufficient authentication scopes".
    for base in [API_BASE, API_BASE_V1] {
        let Ok(response) = apply_auth(http.get(format!("{base}/models")), account)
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

        // Keep only free-tier text models this key can actually call, in
        // the free-tier order (best first).
        let available: Vec<String> = list
            .models
            .iter()
            .filter(|m| {
                m.supported_generation_methods.is_empty()
                    || m.supported_generation_methods
                        .iter()
                        .any(|method| method == "generateContent")
            })
            .map(|m| m.name.trim_start_matches("models/").to_string())
            .collect();
        let models: Vec<ModelInfo> = free_tier_choices()
            .into_iter()
            .filter(|m| available.iter().any(|id| *id == m.id))
            .collect();

        if !models.is_empty() {
            return models;
        }
    }

    // The key could not list the catalogue. Keep the pinned model selectable
    // so the AI downloader still has a target.
    fallback_models()
}

/// Used when the provider refuses to enumerate models.
fn fallback_models() -> Vec<ModelInfo> {
    free_tier_choices()
}

/// Connect with an AI Studio API key instead of OAuth.
///
/// This is an optional fallback. The primary Gemini path is the browser
/// OAuth login above, which uses the Code Assist project and needs no key.
pub fn login_with_key(key: &str) -> Result<ProviderAccount, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("API 키를 입력해주세요.".into());
    }

    let http = client()?;
    let response = http
        .get(format!("{API_BASE}/models"))
        .header("x-goog-api-key", key)
        .send()
        .map_err(|e| format!("API 키 확인 실패: {e}"))?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        let hint = match status.as_u16() {
            400 | 401 | 403 => "API 키가 올바르지 않거나 사용할 수 없습니다. AI Studio에서 새 키를 발급해주세요.",
            _ => "API 키 확인에 실패했습니다.",
        };
        return Err(format!("{hint} ({status}: {body})"));
    }

    reset_cache();
    Ok(ProviderAccount {
        id: "gemini:api-key".into(),
        kind: "gemini".into(),
        name: "Gemini (API 키)".into(),
        account: "api-key".into(),
        access_token: String::new(),
        refresh_token: String::new(),
        expires_at: 0,
        model: DEFAULT_MODEL.into(),
        api_key: key.to_string(),
        client: String::new(),
        usage: Default::default(),
    })
}

/// Cached Code Assist project/tier info (resolved once per session).
#[derive(Debug, Clone)]
struct CodeAssistInfo {
    project: String,
    tier: String,
}

static PROJECT_CACHE: std::sync::Mutex<Option<CodeAssistInfo>> = std::sync::Mutex::new(None);

/// Forget the cached project/tier, e.g. after switching accounts.
pub fn reset_cache() {
    if let Ok(mut cache) = PROJECT_CACHE.lock() {
        *cache = None;
    }
}

/// Pull the project id out of a `loadCodeAssist` response. The API returns
/// either a plain string or `{ "id": "..." }` depending on the account.
fn project_from_value(value: &serde_json::Value) -> Option<String> {
    for key in ["cloudaicompanionProject", "currentProject"] {
        let Some(field) = value.get(key) else {
            continue;
        };
        if let Some(project) = field.as_str() {
            if !project.is_empty() {
                return Some(project.to_string());
            }
        }
        if let Some(project) = field.get("id").and_then(|v| v.as_str()) {
            if !project.is_empty() {
                return Some(project.to_string());
            }
        }
    }
    None
}

/// Ask Code Assist which project the signed-in user should use.
///
/// A missing project makes `generateContent` answer `SUBSCRIPTION_REQUIRED`
/// (#3501). When the account does not expose a project we fall back to the
/// shared Gemini CLI project, which is what makes no-API-key Gemini work.
fn load_code_assist_info(
    http: &reqwest::blocking::Client,
    access_token: &str,
) -> Option<CodeAssistInfo> {
    if let Ok(cache) = PROJECT_CACHE.lock() {
        if let Some(info) = cache.as_ref() {
            return Some(info.clone());
        }
    }

    let metadata = serde_json::json!({
        "ideType": "IDE_UNSPECIFIED",
        "platform": "PLATFORM_UNSPECIFIED",
        "pluginType": "GEMINI",
        "duetProject": serde_json::Value::Null
    });
    let body = serde_json::json!({
        "cloudaicompanionProject": serde_json::Value::Null,
        "metadata": metadata
    });
    let metadata_header = metadata.to_string();

    let mut resolved: Option<CodeAssistInfo> = None;
    for base in CODE_ASSIST_ENDPOINTS {
        let response = http
            .post(format!("{base}:loadCodeAssist"))
            .bearer_auth(access_token)
            .header("Content-Type", "application/json")
            .header("User-Agent", "google-cloud-sdk vscode_cloudshelleditor/0.1")
            .header("X-Goog-Api-Client", "gl-node/22.17.0")
            .header("Client-Metadata", &metadata_header)
            .json(&body)
            .send();
        let Ok(response) = response else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(value) = response.json::<serde_json::Value>() else {
            continue;
        };

        let project = project_from_value(&value).unwrap_or_else(|| DEFAULT_PROJECT_ID.to_string());
        let tier = value
            .get("currentTier")
            .and_then(|tier| tier.get("name"))
            .and_then(|name| name.as_str())
            .or_else(|| {
                value
                    .get("allowedTiers")
                    .and_then(|tiers| tiers.as_array())
                    .and_then(|tiers| tiers.first())
                    .and_then(|tier| tier.get("name"))
                    .and_then(|name| name.as_str())
            })
            .unwrap_or("Gemini Code Assist")
            .to_string();

        resolved = Some(CodeAssistInfo { project, tier });
        break;
    }

    // The shared project still works when the metadata probe is unavailable.
    let info = resolved.unwrap_or_else(|| CodeAssistInfo {
        project: DEFAULT_PROJECT_ID.to_string(),
        tier: "Gemini Code Assist".to_string(),
    });

    if let Ok(mut cache) = PROJECT_CACHE.lock() {
        *cache = Some(info.clone());
    }
    Some(info)
}

/// Send the request through the Code Assist API (Gemini CLI / Antigravity
/// compatible). This is the no-API-key path.
fn chat_via_code_assist(
    http: &reqwest::blocking::Client,
    account: &ProviderAccount,
    model: &str,
    prompt: &str,
) -> Result<ChatResponse, String> {
    let info = load_code_assist_info(http, &account.access_token)
        .ok_or_else(|| "Code Assist 프로젝트 조회에 실패했습니다.".to_string())?;

    let body = serde_json::json!({
        "model": model,
        "project": info.project,
        "request": {
            "contents": [{
                "role": "user",
                "parts": [{ "text": prompt }]
            }],
            "generationConfig": { "temperature": 0.2 }
        }
    });

    let mut last_error = String::new();
    for base in CODE_ASSIST_ENDPOINTS {
        let response = http
            .post(format!("{base}:generateContent"))
            .bearer_auth(&account.access_token)
            .header("Content-Type", "application/json")
            .header("User-Agent", "antigravity/1.104.0 darwin/arm64")
            .json(&body)
            .send()
            .map_err(|e| e.to_string())?;

        let status = response.status();
        if !status.is_success() {
            let body_text = response.text().unwrap_or_default();
            let hint = if status.as_u16() == 403
                && (body_text.contains("SUBSCRIPTION_REQUIRED")
                    || body_text.contains("PERMISSION_DENIED")
                    || body_text.contains("caller does not have permission"))
            {
                "\nGemini Code Assist 권한이 없는 계정입니다. Antigravity에 로그인된 Google 계정으로 다시 시도하거나, 고급 설정에서 API 키로 연결해주세요."
            } else {
                ""
            };
            last_error = format!("요청 실패 ({}): {}{}", status, body_text, hint);
            // 403/404/5xx can mean this Code Assist tier is unavailable for
            // the account; try the next endpoint before giving up.
            if status.as_u16() == 403 || status.as_u16() == 404 || status.as_u16() >= 500 {
                continue;
            }
            break;
        }

        let value: serde_json::Value = response.json().map_err(|e| e.to_string())?;
        let payload = value.get("response").unwrap_or(&value);
        let text = payload
            .get("candidates")
            .and_then(|c| c.as_array())
            .map(|candidates| {
                candidates
                    .iter()
                    .filter_map(|c| c.get("content"))
                    .filter_map(|c| c.get("parts"))
                    .filter_map(|p| p.as_array())
                    .flatten()
                    .filter(|p| {
                        !p.get("thought")
                            .and_then(|t| t.as_bool())
                            .unwrap_or(false)
                    })
                    .filter_map(|p| p.get("text"))
                    .filter_map(|t| t.as_str())
                    .collect::<String>()
            })
            .unwrap_or_default();

        let usage = payload.get("usageMetadata");
        let input_tokens = usage
            .and_then(|u| u.get("promptTokenCount"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let output_tokens = usage
            .and_then(|u| u.get("candidatesTokenCount"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        return Ok(ChatResponse {
            text,
            usage: UsageInfo {
                plan: info.tier.clone(),
                used_percent: None,
                resets_at: None,
                detail: format!(
                    "입력 {} 토큰 · 출력 {} 토큰 · 프로젝트 {}",
                    input_tokens, output_tokens, info.project
                ),
            },
            input_tokens,
            output_tokens,
            model: model.to_string(),
        });
    }

    Err(last_error)
}

pub fn fetch_usage(account: &ProviderAccount) -> Result<UsageInfo, String> {
    // API keys have no quota endpoint — token counts are recorded per request
    // by the AI downloader, so there is nothing to fetch here.
    if !account.api_key.is_empty() {
        return Ok(UsageInfo {
            plan: "Gemini API 키".into(),
            used_percent: None,
            resets_at: None,
            detail: "API 키 모드 · 요청별 토큰만 집계됩니다".into(),
        });
    }

    let http = client()?;
    let info = load_code_assist_info(&http, &account.access_token)
        .ok_or_else(|| "Code Assist 사용량을 조회하지 못했습니다.".to_string())?;
    Ok(UsageInfo {
        plan: info.tier,
        used_percent: None,
        resets_at: None,
        detail: format!("프로젝트 {} · 요청별 토큰만 집계됩니다", info.project),
    })
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let model = if request.model.is_empty() {
        DEFAULT_MODEL.to_string()
    } else {
        request.model.clone()
    };
    match chat_with_model(account, &request, &model) {
        Ok(response) => Ok(response),
        // A model can be refused (not offered on this sign-in) or out of its
        // own free quota. Try the default model once before giving up.
        Err(first) if model != DEFAULT_MODEL && !is_auth_error(&first) => {
            chat_with_model(account, &request, DEFAULT_MODEL)
                .map_err(|_| first)
        }
        Err(e) => Err(e),
    }
}

/// Sign-in problems: switching models would not help.
fn is_auth_error(message: &str) -> bool {
    message.contains("(401") || message.contains("UNAUTHENTICATED")
}

fn chat_with_model(
    account: &ProviderAccount,
    request: &ChatRequest,
    model: &str,
) -> Result<ChatResponse, String> {
    let http = client()?;

    // OAuth accounts go straight to Code Assist. The public Generative
    // Language API rejects these tokens with ACCESS_TOKEN_SCOPE_INSUFFICIENT.
    if account.api_key.is_empty() {
        return chat_via_code_assist(&http, account, model, &request.prompt);
    }

    let body = serde_json::json!({
        "contents": [{
            "role": "user",
            "parts": [{ "text": request.prompt }]
        }],
        "generationConfig": { "temperature": 0.2 }
    });

    let mut last_error = String::new();

    for base in [API_BASE, API_BASE_V1] {
        let response = apply_auth(
            http.post(format!("{base}/models/{model}:generateContent")),
            account,
        )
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
            .map(|content| {
                content
                    .parts
                    .iter()
                    .filter(|p| !p.thought)
                    .map(|p| p.text.clone())
                    .collect::<String>()
            })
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

    // Only API keys reach this point.
    Err(last_error)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod oauth_client_tests {
    use super::pick;

    #[test]
    fn runtime_value_wins_and_blank_counts_as_missing() {
        assert_eq!(pick(Some("run".into()), Some("build")), Some("run".into()));
        assert_eq!(pick(Some("  ".into()), Some("build")), Some("build".into()));
        assert_eq!(pick(None, None), None);
        assert_eq!(pick(None, Some("")), None);
    }
}

#[cfg(test)]
mod free_tier_tests {
    use super::*;

    #[test]
    fn default_model_is_free_and_paid_models_are_not() {
        assert!(is_free_tier_model(DEFAULT_MODEL));
        assert!(is_free_tier_model("gemini-3.8-flash"));
        assert!(!is_free_tier_model("gemini-3.1-pro-preview"));
        assert!(!is_free_tier_model("gemini-4-carbon"));
        assert_eq!(free_tier_choices().len(), FREE_TIER_MODELS.len());
    }
}
