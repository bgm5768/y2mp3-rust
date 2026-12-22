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

/// Whether this build can offer Google login at all.
pub fn has_login_client() -> bool {
    client_id().is_ok() && client_secret().is_ok()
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

/// Code Assist endpoint used by the Antigravity hub. Consumer Antigravity
/// requests stay on this host; the production host serves the older Gemini
/// CLI quota and can answer with a different entitlement.
const CODE_ASSIST_ENDPOINT: &str = "https://daily-cloudcode-pa.googleapis.com/v1internal";

/// User-Agent the Antigravity hub sends. The backend checks it as part of the
/// client identity, so a generic CLI agent gets the wrong tier response.
const HUB_USER_AGENT: &str =
    "antigravity/hub/2.24.0 (aidev_client; os_type=darwin; arch=arm64; cl=1000335682)";
const HUB_ONBOARD_USER_AGENT: &str = "antigravity/hub/2.24.0 (aidev_client; os_type=darwin; arch=arm64; cl=1000335682) google-api-nodejs-client/10.3.0";
const HUB_API_CLIENT: &str = "gl-node/22.21.1";
const HUB_VERSION: &str = "2.24.0";

/// Shared Code Assist project used by the Gemini CLI free tier.
///
/// Used only when `loadCodeAssist` does not return a project. The Antigravity
/// backend rejects requests without a project (`SUBSCRIPTION_REQUIRED`, #3501).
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

/// Model the Antigravity hub serves when a public free-tier id is refused.
const OAUTH_FALLBACK_MODEL: &str = "gemini-4-hydrogen-medium";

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
    let code_assist = load_code_assist_info(&http, &token.access_token);
    let (notice, notice_url) = code_assist
        .as_ref()
        .map(|info| (info.notice.clone(), info.notice_url.clone()))
        .unwrap_or_default();
    // When Google asks this account to verify itself, open the verification
    // page right away so the user can finish the OAuth sign-in in one go.
    if !notice_url.is_empty() {
        oauth::open_browser(&notice_url);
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
        api_key: String::new(),
        client: "antigravity".into(),
        notice,
        notice_url,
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
        notice: String::new(),
        notice_url: String::new(),
        usage: Default::default(),
    })
}

/// Cached Code Assist project/tier info. The cache is keyed by a short
/// fingerprint of the access token so switching accounts never reuses the
/// previous account's project.
#[derive(Debug, Clone, Default)]
struct CodeAssistInfo {
    project: String,
    tier: String,
    /// Google-side problem with this account (verification needed, free tier
    /// ended, ...). Empty when the account can call Gemini.
    notice: String,
    /// Link Google provides to clear `notice`, when there is one.
    notice_url: String,
}

static PROJECT_CACHE: std::sync::Mutex<Option<(String, CodeAssistInfo)>> =
    std::sync::Mutex::new(None);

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

/// Read the `ErrorInfo` from a Google API error body.
///
/// Returns `(reason, validation_url, message)`. These responses are what
/// Google uses to say "verify this account", "this client is retired" or
/// "this account has no licence", so the caller can show the user what to do
/// instead of a wall of JSON.
fn google_error_info(body: &str) -> (String, String, String) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return (String::new(), String::new(), String::new());
    };
    let message = value
        .pointer("/error/message")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut reason = String::new();
    let mut url = String::new();
    let mut detail_message = String::new();

    if let Some(details) = value.pointer("/error/details").and_then(|v| v.as_array()) {
        for detail in details {
            let is_error_info = detail
                .get("@type")
                .and_then(|v| v.as_str())
                .map(|kind| kind.ends_with("ErrorInfo"))
                .unwrap_or(false);
            if !is_error_info {
                continue;
            }
            if reason.is_empty() {
                reason = detail
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
            }
            let metadata = detail.get("metadata");
            if url.is_empty() {
                for key in ["validation_url", "validationUrl"] {
                    if let Some(found) = metadata
                        .and_then(|m| m.get(key))
                        .and_then(|v| v.as_str())
                        .filter(|v| !v.is_empty())
                    {
                        url = found.to_string();
                        break;
                    }
                }
            }
            if detail_message.is_empty() {
                detail_message = metadata
                    .and_then(|m| m.get("validation_error_message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
            }
        }
    }

    let message = if detail_message.is_empty() {
        message
    } else {
        detail_message
    };
    (reason, url, message)
}

/// Turn a Code Assist error into the next step the user should take.
fn code_assist_error_text(status: u16, body: &str) -> String {
    let (reason, url, message) = google_error_info(body);
    let summary = match reason.as_str() {
        "VALIDATION_REQUIRED" => {
            "Google 계정 확인이 필요합니다. Google이 이 계정에서 자동화된 사용을 감지해 \
             브라우저 확인을 요구하고 있어요. 아래 링크에서 확인을 마친 뒤 다시 로그인해 주세요."
        }
        "UNSUPPORTED_CLIENT" => {
            "Google이 이 앱의 무료 Gemini Google 로그인을 더 이상 허용하지 않습니다. \
             무료 AI Studio API 키로 연결하면 계속 사용할 수 있어요."
        }
        "SUBSCRIPTION_REQUIRED" => {
            "이 Google 계정에는 Gemini 무료 사용 권한이 없습니다. \
             무료 AI Studio API 키로 연결하거나 Google Cloud 프로젝트가 연결된 계정으로 \
             다시 로그인해 주세요."
        }
        _ => "Gemini 요청이 Google에서 거부되었습니다.",
    };

    let mut text = format!("{summary}\n(HTTP {status})");
    if !message.is_empty() {
        text.push_str(&format!(" {message}"));
    }
    if !url.is_empty() {
        text.push_str(&format!("\n계정 확인 링크: {url}"));
    }
    text.push_str("\n설정 → AI 계정 → Gemini API 키로 연결(무료)에서 키를 붙여넣어도 됩니다.");
    text
}

/// Tier to use when provisioning a Code Assist project.
fn default_tier_id(value: &serde_json::Value) -> String {
    if let Some(tiers) = value.get("allowedTiers").and_then(|v| v.as_array()) {
        for tier in tiers {
            if tier
                .get("isDefault")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                if let Some(id) = tier.get("id").and_then(|v| v.as_str()) {
                    return id.to_string();
                }
            }
        }
        if let Some(id) = tiers
            .first()
            .and_then(|tier| tier.get("id"))
            .and_then(|v| v.as_str())
        {
            return id.to_string();
        }
    }
    value
        .get("currentTier")
        .and_then(|tier| tier.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("free-tier")
        .to_string()
}

/// Provision the managed project for an eligible account. This is the same
/// `onboardUser` call the Antigravity hub makes on first sign-in.
fn onboard_project(
    http: &reqwest::blocking::Client,
    access_token: &str,
    tier_id: &str,
) -> Option<String> {
    let body = serde_json::json!({
        "tier_id": tier_id,
        "metadata": {
            "ide_type": "ANTIGRAVITY",
            "ide_version": HUB_VERSION,
            "ide_name": "antigravity"
        }
    });
    let response = http
        .post(format!("{CODE_ASSIST_ENDPOINT}:onboardUser"))
        .bearer_auth(access_token)
        .header("Accept", "*/*")
        .header("Content-Type", "application/json")
        .header("User-Agent", HUB_ONBOARD_USER_AGENT)
        .header("X-Goog-Api-Client", HUB_API_CLIENT)
        .json(&body)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let value: serde_json::Value = response.json().ok()?;
    value
        .get("response")
        .and_then(project_from_value)
        .or_else(|| project_from_value(&value))
}

/// Ask Code Assist which project the signed-in user should use, and whether
/// Google currently allows this account to use Gemini.
///
/// A missing project makes `generateContent` answer `SUBSCRIPTION_REQUIRED`
/// (#3501). When the account does not expose a project we fall back to the
/// shared project, but only after the eligibility check.
fn load_code_assist_info(
    http: &reqwest::blocking::Client,
    access_token: &str,
) -> Option<CodeAssistInfo> {
    let cache_key = short_id(access_token);
    if let Ok(cache) = PROJECT_CACHE.lock() {
        if let Some((key, info)) = cache.as_ref() {
            if key == &cache_key {
                return Some(info.clone());
            }
        }
    }

    // The Antigravity hub sends only its client identity here; platform and
    // plugin type are not valid Cloud Code metadata values.
    let body = serde_json::json!({ "metadata": { "ideType": "ANTIGRAVITY" } });
    let response = http
        .post(format!("{CODE_ASSIST_ENDPOINT}:loadCodeAssist"))
        .bearer_auth(access_token)
        .header("Content-Type", "application/json")
        .header("User-Agent", HUB_USER_AGENT)
        .json(&body)
        .send();
    let Ok(response) = response else {
        return None;
    };
    if !response.status().is_success() {
        return None;
    }
    let Ok(value) = response.json::<serde_json::Value>() else {
        return None;
    };

    let raw_tier = value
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
        });
    // Google's entitlement response calls the free consumer tier
    // "Antigravity". Show the product the user actually signed in for.
    let tier = match raw_tier {
        Some(name) if !name.to_ascii_lowercase().contains("antigravity") => name.to_string(),
        _ => "Gemini (Google 로그인)".to_string(),
    };
    let mut info = CodeAssistInfo {
        project: project_from_value(&value).unwrap_or_default(),
        tier,
        notice: String::new(),
        notice_url: String::new(),
    };

    // `ineligibleTiers` is how Google says the account cannot use a tier.
    // The free tier is the one that matters here; other entries may only mean
    // a paid tier needs billing.
    if let Some(tiers) = value.get("ineligibleTiers").and_then(|v| v.as_array()) {
        let free_tier = tiers.iter().find(|tier| {
            tier.get("tierId").and_then(|v| v.as_str()) == Some("free-tier")
        });
        if let Some(tier) = free_tier.or_else(|| tiers.first()) {
            info.notice = tier
                .get("validationErrorMessage")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .or_else(|| tier.get("reasonMessage").and_then(|v| v.as_str()))
                .unwrap_or("Google이 이 계정의 Gemini 사용을 허용하지 않습니다.")
                .trim()
                .to_string();
            info.notice_url = tier
                .get("validationUrl")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .unwrap_or_default()
                .to_string();
        }
    }

    // Only eligible accounts have a project to provision. Doing this for an
    // ineligible account just returns the same 403.
    if info.project.is_empty() && info.notice.is_empty() {
        let tier_id = default_tier_id(&value);
        if let Some(project) = onboard_project(http, access_token, &tier_id) {
            info.project = project;
        }
    }
    if info.project.is_empty() {
        info.project = DEFAULT_PROJECT_ID.to_string();
    }

    // Do not cache a blocked account: after the user verifies it in the
    // browser the next check must see the new state.
    if info.notice.is_empty() {
        if let Ok(mut cache) = PROJECT_CACHE.lock() {
            *cache = Some((cache_key, info.clone()));
        }
    }
    Some(info)
}

/// The models to try on Code Assist, best first.
///
/// The free-tier list uses public Generative Language ids. The Antigravity
/// backend serves slightly different ids, so a refused model falls over to
/// the id the hub advertises instead of failing the whole request.
fn code_assist_models(model: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if !id.is_empty() && !models.iter().any(|known| known == id) {
            models.push(id.to_string());
        }
    };
    push(model);
    push(match model {
        "gemini-4-hydrogen" => "gemini-4-hydrogen-medium",
        "gemini-3.8-flash" => "gemini-3.8-flash-tiered",
        "gemini-3.6-flash" => "gemini-3.8-flash-tiered",
        "gemini-3.1-flash-lite" => "gemini-3.5-flash-lite",
        "gemini-3-flash-preview" => "gemini-3-flash",
        _ => "",
    });
    push(OAUTH_FALLBACK_MODEL);
    push("gemini-3-flash");
    push("gemini-2.5-flash");
    models
}

/// Send the request through the Code Assist API (Antigravity compatible).
/// This is the no-API-key path.
fn chat_via_code_assist(
    http: &reqwest::blocking::Client,
    account: &ProviderAccount,
    model: &str,
    prompt: &str,
) -> Result<ChatResponse, String> {
    let info = load_code_assist_info(http, &account.access_token)
        .ok_or_else(|| "Gemini 로그인 정보를 확인하지 못했습니다.".to_string())?;

    if !info.notice.is_empty() {
        let mut text = format!("Gemini를 사용할 수 없어요. {}", info.notice);
        if !info.notice_url.is_empty() {
            text.push_str(&format!("\n계정 확인 링크: {}", info.notice_url));
        }
        text.push_str(
            "\n설정 → AI 계정 → Gemini API 키로 연결(무료)에서 무료 키를 붙여넣어도 됩니다.",
        );
        return Err(text);
    }

    let mut last_error = String::new();
    for candidate in code_assist_models(model) {
        let body = serde_json::json!({
            "model": candidate,
            "project": info.project,
            "request": {
                "contents": [{
                    "role": "user",
                    "parts": [{ "text": prompt }]
                }],
                "generationConfig": { "temperature": 0.2 }
            },
            "userAgent": "antigravity",
            "requestType": "agent",
            "requestId": format!("agent-{}-{}", now_secs(), rand::random::<u32>()),
        });

        let response = http
            .post(format!("{CODE_ASSIST_ENDPOINT}:generateContent"))
            .bearer_auth(&account.access_token)
            .header("Content-Type", "application/json")
            .header("User-Agent", HUB_USER_AGENT)
            .json(&body)
            .send()
            .map_err(|e| e.to_string())?;

        let status = response.status();
        if !status.is_success() {
            let body_text = response.text().unwrap_or_default();
            let (reason, _, _) = google_error_info(&body_text);
            let retry_another_model = status.as_u16() == 400 || status.as_u16() == 404;
            if status.as_u16() == 403 {
                // Verification and licence errors affect every model.
                reset_cache();
            }
            last_error = code_assist_error_text(status.as_u16(), &body_text);
            if retry_another_model && reason.is_empty() {
                continue;
            }
            return Err(last_error);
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
            model: candidate,
        });
    }

    Err(last_error)
}

/// Re-check Google's eligibility for an OAuth account.
///
/// Returns `(notice, notice_url)`. An empty `notice` means the account can
/// use Gemini now, for example after the user finished Google's verification.
pub fn check_notice(account: &mut ProviderAccount) -> (String, String) {
    if !account.api_key.is_empty() {
        return (String::new(), String::new());
    }
    if now_secs() + 60 >= account.expires_at {
        refresh(account);
    }
    reset_cache();
    let Ok(http) = client() else {
        return (account.notice.clone(), account.notice_url.clone());
    };
    match load_code_assist_info(&http, &account.access_token) {
        Some(info) => (info.notice, info.notice_url),
        None => (account.notice.clone(), account.notice_url.clone()),
    }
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
        .ok_or_else(|| "Gemini 사용량을 조회하지 못했습니다.".to_string())?;
    if !info.notice.is_empty() {
        let plan = if info.notice_url.is_empty() {
            "Gemini 사용 불가"
        } else {
            "Google 계정 확인 필요"
        };
        let detail = if info.notice_url.is_empty() {
            info.notice
        } else {
            format!("{} · {}", info.notice, info.notice_url)
        };
        return Ok(UsageInfo {
            plan: plan.into(),
            used_percent: None,
            resets_at: None,
            detail,
        });
    }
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
    message.contains("(401")
        || message.contains("UNAUTHENTICATED")
        || message.contains("계정 확인")
        || message.contains("사용할 수 없어요")
        || message.contains("라이선스")
        || message.contains("무료 로그인")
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
