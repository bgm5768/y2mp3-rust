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

/// What kind of media the assistant asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    /// A song (downloaded as MP3).
    Music,
    /// A video / MV / vlog (downloaded as mp4).
    Video,
}

/// One item the assistant wants us to fetch.
#[derive(Debug, Clone, Default)]
pub struct PlanItem {
    /// Search query for YouTube (optional, the app builds one when missing).
    pub query: String,
    pub title: String,
    pub artist: String,
    pub kind: PlanKind,
}

impl Default for PlanKind {
    fn default() -> Self {
        PlanKind::Music
    }
}

impl PlanItem {
    /// The query that is used to search YouTube.
    pub fn search_query(&self) -> String {
        let query = self.query.trim();
        if !query.is_empty() {
            return query.to_string();
        }
        let title = self.title.trim();
        let artist = self.artist.trim();
        if artist.is_empty() {
            title.to_string()
        } else if title.is_empty() {
            artist.to_string()
        } else {
            format!("{artist} {title}")
        }
    }

    /// Label shown in the chat.
    pub fn label(&self) -> String {
        let title = self.title.trim();
        let artist = self.artist.trim();
        if title.is_empty() {
            artist.to_string()
        } else if artist.is_empty() || title.contains(artist) {
            title.to_string()
        } else {
            format!("{artist} - {title}")
        }
    }
}

/// Ask the provider to turn a free-form request into a list of items.
///
/// The provider answers with JSON so the app can search YouTube for every
/// item on its own. The number of items is up to the provider: it follows
/// the request ("2곡 찾아줘" -> two songs).
pub fn plan_items(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
) -> Result<(Vec<PlanItem>, UsageInfo, String), String> {
    let request = request.trim();
    if request.is_empty() {
        return Err("요청 내용을 입력해주세요.".into());
    }

    let prompt = format!(
        "다음은 사용자의 요청입니다.\n\"{request}\"\n\n\
         이 요청을 YouTube에서 검색할 수 있는 목록으로 바꾸세요.\n\
         - 사용자가 개수를 명시했다면(예: \"2곡\", \"3개\", \"5곡만\") 정확히 그 개수만 고르세요. \
         명시하지 않았다면 3~10개를 고르세요.\n\
         - 노래/곡 요청이면 type을 \"music\", 영상(MV, 브이log, 동영상, 영상) 요청이면 \"video\"로 정하세요.\n\
         - 같은 곡이나 같은 영상을 두 번 넣지 마세요.\n\
         - 실제로 존재하는 제목과 가수(영상은 채널명)를 쓰세요.\n\
         - 검색에 쓸 검색어(query)를 함께 적어주세요.\n\
         - 반드시 소수점 없이 JSON만 출력하세요:\n\
         {{\"items\":[{{\"query\":\"검색어\",\"title\":\"제목\",\"artist\":\"가수 또는 채널\",\"type\":\"music\"}}]}}"
    );

    let response = chat(
        kind,
        account,
        ChatRequest {
            prompt,
            model: account.model.clone(),
        },
    )?;

    let mut items = parse_plan(&response.text);
    if items.is_empty() {
        return Err("AI가 곡 목록을 만들지 못했습니다. 요청을 좀 더 자세히 적어주세요.".into());
    }
    // When the provider did not say what kind of media it is, guess it from
    // the request itself.
    if !response.text.contains("\"type\"") {
        let wants_video = ["영상", "video", "mv", "브이로그", "브이log", "youtube shorts"]
            .iter()
            .any(|word| request.to_lowercase().contains(word));
        if wants_video {
            for item in items.iter_mut() {
                item.kind = PlanKind::Video;
            }
        }
    }
    Ok((items, response.usage, response.model))
}

/// Parse the JSON answer of the provider into a list of items.
pub fn parse_plan(text: &str) -> Vec<PlanItem> {
    let cleaned = strip_code_fence(text);

    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&cleaned) {
        for key in ["items", "songs", "videos", "results"] {
            let Some(entries) = value.get(key).and_then(|v| v.as_array()) else {
                continue;
            };
            let items: Vec<PlanItem> = entries
                .iter()
                .filter_map(|entry| parse_plan_entry(entry))
                .collect();
            if !items.is_empty() {
                return items;
            }
        }
        // A single item is accepted as well.
        if let Some(item) = parse_plan_entry(&value) {
            return vec![item];
        }
    }

    // Fallback: pull the fields out of the raw text.
    parse_plan_pairs(&cleaned)
}

/// Read one item out of a JSON object.
fn parse_plan_entry(value: &serde_json::Value) -> Option<PlanItem> {
    let text_of = |key: &str| -> String {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string()
    };

    let query = text_of("query");
    let title = text_of("title");
    let artist = text_of("artist");
    if query.is_empty() && title.is_empty() && artist.is_empty() {
        return None;
    }

    let kind = match value
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_lowercase()
        .as_str()
    {
        "video" | "mv" | "vlog" | "영상" => PlanKind::Video,
        _ => PlanKind::Music,
    };

    Some(PlanItem {
        query,
        title,
        artist,
        kind,
    })
}

/// Remove a markdown code fence around the answer.
fn strip_code_fence(text: &str) -> String {
    let trimmed = text.trim();
    if !trimmed.starts_with("```") {
        return trimmed.to_string();
    }
    let without_open = trimmed.trim_start_matches("```");
    let without_lang = without_open
        .split_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or(without_open);
    without_lang
        .trim()
        .trim_end_matches("```")
        .trim()
        .to_string()
}

/// Very small scanner for `"title": "...", "artist": "..."` pairs.
fn parse_plan_pairs(text: &str) -> Vec<PlanItem> {
    fn value_after(text: &str, key: &str) -> Option<String> {
        let needle = format!("\"{key}\"");
        let start = text.find(&needle)? + needle.len();
        let rest = &text[start..];
        let colon = rest.find(':')? + 1;
        let rest = &rest[colon..];
        let quote = rest.find('"')? + 1;
        let rest = &rest[quote..];
        let end = rest.find('"')?;
        Some(rest[..end].trim().to_string())
    }

    let mut items = Vec::new();
    let mut rest = text;
    while let Some(title) = value_after(rest, "title") {
        let artist = value_after(rest, "artist").unwrap_or_default();
        let query = value_after(rest, "query").unwrap_or_default();
        let consumed = rest.find("\"title\"").map(|i| i + 6).unwrap_or(rest.len());
        rest = &rest[consumed.min(rest.len())..];
        if title.is_empty() && artist.is_empty() {
            continue;
        }
        items.push(PlanItem {
            query,
            title,
            artist,
            kind: PlanKind::Music,
        });
    }
    items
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_song_plan() {
        let answer = r#"{"songs":[{"title":"밤편지","artist":"아이유"},{"title":"Love wins all","artist":"아이유"}]}"#;
        let items = parse_plan(answer);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "밤편지");
        assert_eq!(items[0].artist, "아이유");
        assert_eq!(items[0].search_query(), "아이유 밤편지");
        assert_eq!(items[0].kind, PlanKind::Music);
    }

    #[test]
    fn parses_a_video_plan() {
        let answer = r#"{"items":[{"query":"korea trending video","title":"인기 영상","artist":"채널","type":"video"}]}"#;
        let items = parse_plan(answer);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, PlanKind::Video);
        assert_eq!(items[0].search_query(), "korea trending video");
    }

    #[test]
    fn parses_a_plan_in_a_code_fence() {
        let answer = "```json\n{\"songs\":[{\"title\":\"밤편지\",\"artist\":\"아이유\"}]}\n```";
        let items = parse_plan(answer);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "밤편지");
    }

    #[test]
    fn parses_a_plan_without_valid_json() {
        let answer = "songs: {\"title\": \"밤편지\", \"artist\": \"아이유\"}";
        let items = parse_plan(answer);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "밤편지");
        assert_eq!(items[0].artist, "아이유");
    }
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
