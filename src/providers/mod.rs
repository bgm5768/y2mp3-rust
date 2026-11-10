//! Provider abstraction: Gemini / Codex / Claude sign-in, models and usage.

pub mod claude;
pub mod codex;
pub mod gemini;
pub mod oauth;

use std::sync::mpsc::Receiver;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    Gemini,
    Codex,
    Claude,
}

impl ProviderKind {
    pub fn label(&self) -> &'static str {
        match self {
            ProviderKind::Gemini => "Gemini",
            ProviderKind::Codex => "Codex",
            ProviderKind::Claude => "Claude",
        }
    }

    pub fn slug(&self) -> &'static str {
        match self {
            ProviderKind::Gemini => "gemini",
            ProviderKind::Codex => "codex",
            ProviderKind::Claude => "claude",
        }
    }

    pub fn all() -> [ProviderKind; 3] {
        [ProviderKind::Gemini, ProviderKind::Codex, ProviderKind::Claude]
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "gemini" => Some(ProviderKind::Gemini),
            "codex" => Some(ProviderKind::Codex),
            "claude" => Some(ProviderKind::Claude),
            _ => None,
        }
    }
}

/// Availability of a model for the signed-in account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ModelStatus {
    /// Not checked yet.
    #[default]
    Unknown,
    /// The provider confirmed the model can be used.
    Works,
    /// The provider rejected the model for this account/plan.
    Unsupported,
}

impl ModelStatus {
    pub fn label(&self) -> &'static str {
        match self {
            ModelStatus::Unknown => "",
            ModelStatus::Works => " 사용 가능",
            ModelStatus::Unsupported => " 사용 불가",
        }
    }
}

/// A model exposed by a provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub status: ModelStatus,
}

impl ModelInfo {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            status: ModelStatus::Unknown,
        }
    }
}

/// Quota / usage snapshot for a provider account.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageInfo {
    pub plan: String,
    pub used_percent: Option<f64>,
    pub resets_at: Option<String>,
    pub detail: String,
}

/// Unified chat request used by the AI downloader.
#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub prompt: String,
    pub model: String,
}

/// Unified chat response.
#[derive(Debug, Clone, Default)]
pub struct ChatResponse {
    pub text: String,
    pub usage: UsageInfo,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The model that actually served the request (may differ from the
    /// requested one when the provider rejected it and we fell back).
    pub model: String,
}

/// Events emitted while a login is in progress.
#[derive(Debug, Clone)]
pub enum LoginEvent {
    Started { kind: ProviderKind },
    OpenedBrowser { url: String },
    Waiting,
    Done {
        kind: ProviderKind,
        ok: bool,
        message: String,
        account: Option<crate::settings::ProviderAccount>,
    },
}

/// Shared handle used by the UI to drive background work.
pub struct LoginHandle {
    pub events: Receiver<LoginEvent>,
}

/// Kick off a browser login for the given provider in a background thread.
pub fn start_login(kind: ProviderKind) -> LoginHandle {
    let (tx, rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let _ = tx.send(LoginEvent::Started { kind });
        let result = match kind {
            ProviderKind::Gemini => gemini::login(&tx),
            ProviderKind::Codex => codex::login(&tx),
            ProviderKind::Claude => claude::login(&tx),
        };
        match result {
            Ok(account) => {
                let _ = tx.send(LoginEvent::Done {
                    kind,
                    ok: true,
                    message: format!("{} 로그인 완료", kind.label()),
                    account: Some(account),
                });
            }
            Err(e) => {
                let _ = tx.send(LoginEvent::Done {
                    kind,
                    ok: false,
                    message: e,
                    account: None,
                });
            }
        }
    });

    LoginHandle { events: rx }
}

/// Refresh an expired access token (if the provider supports it).
pub fn refresh_token(kind: ProviderKind, account: &mut crate::settings::ProviderAccount) -> bool {
    match kind {
        ProviderKind::Gemini => gemini::refresh(account),
        ProviderKind::Codex => codex::refresh(account),
        ProviderKind::Claude => claude::refresh(account),
    }
}

/// Fetch the list of available models for an account.
///
/// The list always comes from the provider API — never from a hardcoded table.
pub fn list_models(kind: ProviderKind, account: &crate::settings::ProviderAccount) -> Vec<ModelInfo> {
    match kind {
        ProviderKind::Gemini => gemini::list_models(account),
        ProviderKind::Codex => codex::list_models(account),
        ProviderKind::Claude => claude::list_models(account),
    }
}

/// Ask the provider which of the given models actually work for this account.
///
/// Sends a tiny request per model and marks the result.
pub fn probe_models(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    models: &[ModelInfo],
) -> Vec<ModelInfo> {
    let mut result = Vec::with_capacity(models.len());
    for model in models {
        let mut probe = account.clone();
        probe.model = model.id.clone();
        let ok = match chat(
            kind,
            &probe,
            ChatRequest {
                prompt: "ping".into(),
                model: model.id.clone(),
            },
        ) {
            Ok(_) => true,
            Err(_) => false,
        };
        result.push(ModelInfo {
            id: model.id.clone(),
            label: model.label.clone(),
            status: if ok {
                ModelStatus::Works
            } else {
                ModelStatus::Unsupported
            },
        });
    }
    result
}

/// Fetch usage / quota information for an account.
pub fn fetch_usage(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
) -> Result<UsageInfo, String> {
    match kind {
        ProviderKind::Gemini => gemini::fetch_usage(account),
        ProviderKind::Codex => codex::fetch_usage(account),
        ProviderKind::Claude => claude::fetch_usage(account),
    }
}

/// Send a chat completion request.
pub fn chat(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: ChatRequest,
) -> Result<ChatResponse, String> {
    match kind {
        ProviderKind::Gemini => gemini::chat(account, request),
        ProviderKind::Codex => codex::chat(account, request),
        ProviderKind::Claude => claude::chat(account, request),
    }
}

/// Ask the provider to pick one song out of a candidate list and return its URL.
pub fn pick_song(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    keyword: &str,
    candidates: &[(String, String)],
) -> Result<(String, UsageInfo, String), String> {
    if candidates.is_empty() {
        return Err("검색 결과가 없습니다.".into());
    }

    let listing = candidates
        .iter()
        .enumerate()
        .map(|(i, (title, url))| format!("{}. {} | {}", i + 1, title, url))
        .collect::<Vec<_>>()
        .join("\n");

    let prompt = format!(
        "다음은 YouTube 검색 결과 목록입니다.\n{listing}\n\n\
         키워드: \"{keyword}\"\n\n\
         이 중 노래 한 곡(플레이리스트/모음집 제외)을 고르고, \
         반드시 소수점 없이 JSON만 출력하세요: {{\"index\": 숫자}}"
    );

    let response = chat(
        kind,
        account,
        ChatRequest {
            prompt,
            model: account.model.clone(),
        },
    )?;

    let text = response.text.trim();
    let json = oauth::url_decode(text);
    if let Some(index) = extract_index(&json) {
        if index >= 1 && index <= candidates.len() {
            return Ok((candidates[index - 1].1.clone(), response.usage, response.model));
        }
    }

    // Fallback: ask the model for the raw URL.
    if let Some(url) = extract_url(&json) {
        if candidates.iter().any(|(_, u)| u == &url) {
            return Ok((url, response.usage, response.model));
        }
    }

    Err("모델이 곡을 선택하지 못했습니다.".into())
}

fn extract_index(text: &str) -> Option<usize> {
    let cleaned = text.replace('{', " {").replace('}', " } ");
    for token in cleaned.split_whitespace() {
        let token = token.trim_matches(|c: char| !c.is_ascii_digit());
        if token.is_empty() {
            continue;
        }
        if let Ok(v) = token.parse::<usize>() {
            if v > 0 && v < 1000 {
                return Some(v);
            }
        }
    }
    None
}

fn extract_url(text: &str) -> Option<String> {
    let cleaned = text.trim();
    let start = cleaned.find("http")?;
    let rest = &cleaned[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',')
        .unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}
