//! Provider abstraction: Gemini / Codex / Claude sign-in, models and usage.

pub mod claude;
pub mod claude_code;
pub mod codex;
pub mod gemini;
pub mod oauth;
pub mod precision;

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
            ProviderKind::Codex => "ChatGPT",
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

    /// Providers with a sign-in button. API keys have their own form.
    pub fn login_choices() -> Vec<ProviderKind> {
        let mut choices = vec![ProviderKind::Codex, ProviderKind::Claude];
        if gemini::has_login_client() {
            choices.insert(0, ProviderKind::Gemini);
        }
        choices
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
/// `previous` is the signed-out account to sign in to again, if any.
pub fn start_login(
    kind: ProviderKind,
    previous: Option<crate::settings::ProviderAccount>,
) -> LoginHandle {
    let (tx, rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let _ = tx.send(LoginEvent::Started { kind });
        let result = match kind {
            ProviderKind::Gemini => gemini::login(&tx),
            ProviderKind::Codex => codex::login(&tx, previous.as_ref()),
            ProviderKind::Claude => claude_code::login(&tx),
        };
        match result {
            Ok(account) => {
                let message = if kind == ProviderKind::Codex {
                    "ChatGPT 플랜을 사용해요. 이 앱의 AI 사용량은 내 ChatGPT 플랜에서 나가고, ChatGPT 설정에서 관리할 수 있어요.".into()
                } else if account.notice.is_empty() {
                    format!("{} 로그인 완료", kind.label())
                } else {
                    format!("{} 로그인됨 · Google 계정 확인이 필요해요", kind.label())
                };
                let _ = tx.send(LoginEvent::Done {
                    kind,
                    ok: true,
                    message,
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
        ProviderKind::Claude => false, // nothing here expires
    }
}

/// Fetch the list of available models for an account.
///
/// The list always comes from the provider API — never from a hardcoded table.
pub fn list_models(kind: ProviderKind, account: &crate::settings::ProviderAccount) -> Vec<ModelInfo> {
    match kind {
        ProviderKind::Gemini => gemini::list_models(account),
        ProviderKind::Codex => codex::list_models(account),
        ProviderKind::Claude if claude_code::is_claude_code(account) => claude_code::list_models(),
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
        ProviderKind::Claude if claude_code::is_claude_code(account) => Ok(claude_code::fetch_usage()),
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
        ProviderKind::Claude if claude_code::is_claude_code(account) => claude_code::chat(account, request),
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
         이 중 키워드와 제목이 가장 정확히 일치하는 노래 한 곡(플레이리스트/모음집/다른 곡 제외)을 고르고, \
          제목이 키워드와 다른 곡(예: '심장이 아파' 요청에 '심장이 없어')은 절대 고르지 마세요. \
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

/// What the assistant decided to do with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// Find and download new songs / videos.
    Download,
    /// Clean up the library (names, tags, folders, duplicates).
    Tidy,
    /// Build a play queue out of the library.
    Queue,
}

impl ActionKind {
    pub fn label(&self) -> &'static str {
        match self {
            ActionKind::Download => "곡/영상 찾아서 받기",
            ActionKind::Tidy => "파일 정리 · 태그",
            ActionKind::Queue => "재생 큐 만들기",
        }
    }

    pub fn from_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "download" | "downloads" | "find" | "search" | "받기" | "다운로드" => {
                Some(ActionKind::Download)
            }
            "tidy" | "organize" | "organise" | "cleanup" | "clean" | "tag" | "tags" | "정리"
            | "태그" => Some(ActionKind::Tidy),
            "queue" | "playlist" | "큐" | "재생목록" | "대기열" => Some(ActionKind::Queue),
            _ => None,
        }
    }
}

/// Ask the assistant which actions a request needs.
///
/// The user does not have to pick a mode: the assistant reads the request and
/// decides (downloading, tidying the library, building a queue - or a mix).
pub fn plan_actions(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
) -> Result<(Vec<ActionKind>, String, UsageInfo, String), String> {
    let request = request.trim();
    if request.is_empty() {
        return Err("요청 내용을 입력해주세요.".into());
    }

    let prompt = format!(
        "사용자 요청: \"{request}\"\n\n\
         이 요청을 처리하려면 어떤 작업이 필요한지 골라주세요.\n\
         - download: YouTube에서 새 곡/영상을 찾아서 다운로드\n\
         - tidy: 파일 정리 (이름을 '가수 - 제목' 으로 바꾸기, 태그 채우기, \
         장르/가수 폴더로 분류, 중복 파일 정리)\n\
         - queue: 지금 가지고 있는 곡들로 재생 큐 만들기\n\
         - 여러 작업이 필요하면 여러 개를 고르세요.\n\
         - reason: 왜 그렇게 판단했는지 한 문장\n\
         - 반드시 소수점 없이 JSON만 출력하세요:\n\
         {{\"actions\":[\"download\"],\"reason\":\"...\"}}"
    );

    let response = chat(
        kind,
        account,
        ChatRequest {
            prompt,
            model: account.model.clone(),
        },
    )?;

    let (actions, reason) = parse_actions(&response.text);
    if actions.is_empty() {
        return Err("요청을 어떤 작업으로 처리할지 판단하지 못했습니다.".into());
    }
    Ok((actions, reason, response.usage, response.model))
}

/// Parse the JSON answer of the provider into a list of actions.
pub fn parse_actions(text: &str) -> (Vec<ActionKind>, String) {
    let cleaned = strip_code_fence(text);

    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&cleaned) {
        let actions: Vec<ActionKind> = value
            .get("actions")
            .and_then(|v| v.as_array())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| {
                        let name = match entry {
                            serde_json::Value::String(text) => text.clone(),
                            other => other
                                .get("type")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        };
                        ActionKind::from_name(&name)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !actions.is_empty() {
            let reason = value
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            return (actions, reason);
        }
    }

    // Fallback: look for the keywords in the plain answer.
    let mut actions = Vec::new();
    let lower = cleaned.to_lowercase();
    for (needle, action) in [
        ("download", ActionKind::Download),
        ("tidy", ActionKind::Tidy),
        ("organize", ActionKind::Tidy),
        ("tag", ActionKind::Tidy),
        ("queue", ActionKind::Queue),
        ("playlist", ActionKind::Queue),
    ] {
        if lower.contains(needle) && !actions.contains(&action) {
            actions.push(action);
        }
    }
    if actions.is_empty() {
        actions.push(ActionKind::Download);
    }
    (actions, String::new())
}

/// One file the assistant wants to clean up.
#[derive(Debug, Clone, Default)]
pub struct FilePlan {
    /// Path of the file (as reported by the app).
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub mood: String,
    pub language: String,
    pub year: String,
    /// Target folder, e.g. `J-POP/SPYAIR`.
    pub folder: String,
    /// Path of the file this one duplicates (it is moved aside, not deleted).
    pub duplicate_of: String,
}

impl FilePlan {
    /// File name the file should get.
    pub fn file_name(&self) -> String {
        let title = self.title.trim();
        let artist = self.artist.trim();
        if artist.is_empty() || title.is_empty() {
            if title.is_empty() {
                artist.to_string()
            } else {
                title.to_string()
            }
        } else {
            format!("{artist} - {title}")
        }
    }

    /// Tags that are written into the file.
    pub fn tags(&self) -> Vec<(&'static str, String)> {
        let mut tags: Vec<(&'static str, String)> = Vec::new();
        let mut push = |key: &'static str, value: &str| {
            let value = value.trim();
            if !value.is_empty() {
                tags.push((key, value.to_string()));
            }
        };
        push("title", &self.title);
        push("artist", &self.artist);
        push("album", &self.album);
        push("genre", &self.genre);
        push("date", &self.year);
        let mut comment = Vec::new();
        if !self.mood.trim().is_empty() {
            comment.push(format!("무드: {}", self.mood.trim()));
        }
        if !self.language.trim().is_empty() {
            comment.push(format!("언어: {}", self.language.trim()));
        }
        if !comment.is_empty() {
            tags.push(("comment", comment.join(" · ")));
        }
        tags
    }
}

/// Ask the assistant to clean up the music library.
///
/// `files` holds `(path, file name)` of every audio file.
pub fn plan_library(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
    files: &[(String, String)],
) -> Result<(Vec<FilePlan>, UsageInfo, String), String> {
    if files.is_empty() {
        return Err("음악 폴더에 정리할 파일이 없습니다.".into());
    }

    let listing = files
        .iter()
        .enumerate()
        .map(|(i, (path, name))| format!("{}. {name} | {path}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");

    let prompt = format!(
        "다음은 음악 폴더의 파일 목록입니다.\n{listing}\n\n\
         사용자 요청: \"{request}\"\n\n\
         각 파일을 정리해서 아래 정보를 채우세요.\n\
         - title: 곡 제목 (파일명에서 가수와 제목을 분리하세요)\n\
         - artist: 가수\n\
         - album: 앨범 (모르면 빈 문자열)\n\
         - genre: 장르\n\
         - mood: 무드/분위기 (한 단어)\n\
         - language: 노래 언어\n\
         - year: 발매 연도 (모르면 빈 문자열)\n\
         - folder: 분류 폴더. \"장르/가수\" 형식 (예: \"J-POP/SPYAIR\"). 없으면 빈 문자열\n\
         - duplicate_of: 같은 곡의 다른 파일이 있으면 그 파일의 path, 없으면 빈 문자열\n\
         - 반드시 소수점 없이 JSON만 출력하세요:\n\
         {{\"files\":[{{\"path\":\"...\",\"title\":\"...\",\"artist\":\"...\",\"album\":\"...\",\
         \"genre\":\"...\",\"mood\":\"...\",\"language\":\"...\",\"year\":\"...\",\"folder\":\"...\",\
         \"duplicate_of\":\"\"}}]}}",
    );

    let response = chat(
        kind,
        account,
        ChatRequest {
            prompt,
            model: account.model.clone(),
        },
    )?;

    let plans = parse_file_plan(&response.text);
    if plans.is_empty() {
        return Err("AI가 정리 계획을 만들지 못했습니다.".into());
    }
    Ok((plans, response.usage, response.model))
}

/// Parse the JSON answer of the provider into file plans.
pub fn parse_file_plan(text: &str) -> Vec<FilePlan> {
    let cleaned = strip_code_fence(text);

    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&cleaned) {
        if let Some(entries) = value.get("files").and_then(|v| v.as_array()) {
            let plans: Vec<FilePlan> = entries
                .iter()
                .filter_map(|entry| {
                    let text_of = |key: &str| -> String {
                        entry
                            .get(key)
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .trim()
                            .to_string()
                    };
                    let path = text_of("path");
                    if path.is_empty() {
                        return None;
                    }
                    Some(FilePlan {
                        path,
                        title: text_of("title"),
                        artist: text_of("artist"),
                        album: text_of("album"),
                        genre: text_of("genre"),
                        mood: text_of("mood"),
                        language: text_of("language"),
                        year: text_of("year"),
                        folder: text_of("folder"),
                        duplicate_of: text_of("duplicate_of"),
                    })
                })
                .collect();
            if !plans.is_empty() {
                return plans;
            }
        }
    }

    // Fallback: read the plain text pairs.
    let mut plans = Vec::new();
    for (path, name) in plain_pairs(&cleaned, "path", "title") {
        plans.push(FilePlan {
            path,
            title: name,
            ..Default::default()
        });
    }
    plans
}

/// Ask the assistant to build a play queue out of the library.
///
/// `candidates` holds `(path, display name)` of every track.
pub fn plan_queue(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
    candidates: &[(String, String)],
) -> Result<(Vec<(String, String)>, UsageInfo, String), String> {
    if candidates.is_empty() {
        return Err("음악 폴더에 곡이 없습니다.".into());
    }

    let listing = candidates
        .iter()
        .enumerate()
        .map(|(i, (path, name))| format!("{}. {name} | {path}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");

    let prompt = format!(
        "다음은 음악 폴더의 곡 목록입니다.\n{listing}\n\n\
         사용자 요청: \"{request}\"\n\n\
         요청에 맞는 곡을 골라 재생 순서대로 나열하세요.\n\
         - 이미 있는 곡만 고르세요.\n\
         - 같은 곡을 두 번 고르지 마세요.\n\
         - reason: 그 곡을 고른 이유 (한 문장)\n\
         - 반드시 소수점 없이 JSON만 출력하세요:\n\
         {{\"tracks\":[{{\"path\":\"...\",\"reason\":\"...\"}}]}}",
    );

    let response = chat(
        kind,
        account,
        ChatRequest {
            prompt,
            model: account.model.clone(),
        },
    )?;

    let tracks = parse_queue_plan(&response.text);
    if tracks.is_empty() {
        return Err("AI가 큐를 만들지 못했습니다.".into());
    }
    Ok((tracks, response.usage, response.model))
}

/// Parse the JSON answer of the provider into a queue.
pub fn parse_queue_plan(text: &str) -> Vec<(String, String)> {
    let cleaned = strip_code_fence(text);

    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&cleaned) {
        if let Some(entries) = value.get("tracks").and_then(|v| v.as_array()) {
            let tracks: Vec<(String, String)> = entries
                .iter()
                .filter_map(|entry| {
                    let path = entry
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    if path.is_empty() {
                        return None;
                    }
                    let reason = entry
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    Some((path, reason))
                })
                .collect();
            if !tracks.is_empty() {
                return tracks;
            }
        }
    }

    // Fallback: plain "path" list.
    let mut tracks = Vec::new();
    let mut rest = cleaned.as_str();
    while let Some(start) = rest.find("\"path\"") {
        let tail = &rest[start + 6..];
        let Some(quote) = tail.find('"') else { break };
        let tail = &tail[quote + 1..];
        let Some(end) = tail.find('"') else { break };
        tracks.push((tail[..end].to_string(), String::new()));
        rest = &tail[end + 1..];
    }
    tracks
}

/// Find `"key": "value"` pairs in a plain text answer.
fn plain_pairs(text: &str, key: &str, value_key: &str) -> Vec<(String, String)> {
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

    let mut pairs = Vec::new();
    let mut rest = text;
    while let Some(first) = value_after(rest, key) {
        let second = value_after(rest, value_key).unwrap_or_default();
        let consumed = rest.find(&format!("\"{key}\"")).map(|i| i + key.len() + 2).unwrap_or(rest.len());
        rest = &rest[consumed.min(rest.len())..];
        if first.is_empty() {
            continue;
        }
        pairs.push((first, second));
    }
    pairs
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
         - 요청이 특정 곡이 아니라 분위기/상황/비슷한 곡 추천이면(예: \"일할 때 듣기 좋은 노래\", \"'멜라'와 비슷한 느낌\"), 그 분위기에 실제로 어울리는 개별 곡을 제목·가수와 함께 고르세요. 요청 문장 전체를 검색어로 쓰지 마세요.\n\
         - 추천 요청에서는 \"노래 모음\", \"플레이리스트\", \"BGM\", \"2시간\" 같은 포괄적 영상이 아니라 실제 개별 곡의 정확한 제목과 가수를 쓰고, query는 \"가수 제목\"으로 만드세요.\n\
         - 특정 곡 이름이나 가수를 말했다면 검색어(query)에 그 표기를 그대로 사용하세요. '레이나'를 '박정현'으로 바꾸는 등 임의로 해석/번역하지 마세요.\n\
         - 외국 곡은 한국어로 번역하지 말고 원어(현지어) 제목과 가수를 쓰세요. 예: hide의 일본곡은 '핑크 스파이더'가 아니라 'Pink Spider'로 적으세요.\n\
         - 라이브러리에 없는 곡은 YouTube에서 검색하세요. 리액션/반응/뉴스 영상은 제외하세요.\n\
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


/// One step the assistant wants the app to perform.
#[derive(Debug, Clone, Default)]
pub struct AgentStep {
    pub kind: AgentStepKind,
    /// Free-form search query (used by search/download).
    pub query: String,
    /// Lyrics for AI music generation (empty = instrumental).
    pub lyrics: String,
    /// Title for an AI generated song.
    pub title: String,
    /// "music" or "video" for downloads.
    pub kind_hint: PlanKind,
    /// How many results to fetch.
    pub limit: usize,
    /// Id of this step's result (e.g. "r1").
    pub id: String,
    /// Reference to a previous step's result (e.g. "r1").
    pub from: String,
    /// Play the downloaded file as soon as it is ready.
    pub autoplay: bool,
    /// Queue as the next track without interrupting what is currently playing.
    pub queue_next: bool,
    /// Keep generating and queuing new songs with the same style automatically.
    pub continuous: bool,
    /// Index inside the referenced result.
    pub index: usize,
    /// Seconds (seek) or a volume (0..1).
    pub value: f32,
    /// Seconds (seek).
    pub seconds: f32,
    /// Boolean flag (auto DJ on/off).
    pub enabled: bool,
    /// Mode string (repeat mode).
    pub mode: String,
    /// Indices inside the referenced result.
    pub indices: Vec<usize>,
    /// Direct path to a file (used by play/queue).
    pub path: String,
    /// Auto DJ / radio: genre to stay in ("J-POP").
    pub genre: String,
    /// Auto DJ / radio: mood ("잔잔한", "신나는").
    pub mood: String,
    /// Auto DJ / radio: artists to lean on.
    pub artists: String,
    /// Auto DJ / radio: find songs the user has not heard yet.
    pub prefer_new: bool,
    /// Auto DJ / radio: "library", "youtube" or "mixed".
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentStepKind {
    #[default]
    None,
    Download,
    Tidy,
    Queue,
    Play,
    Pause,
    Resume,
    Stop,
    Next,
    Previous,
    Seek,
    Volume,
    QueueAdd,
    QueueClear,
    AutoDj,
    SearchLibrary,
    SearchYoutube,
    NowPlaying,
    LibrarySummary,
    GenerateMusic,
}

impl AgentStepKind {
    pub fn from_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "download" | "download_song" | "download_music" => Some(AgentStepKind::Download),
            "download_and_play" | "download_play" | "get_and_play" => {
                Some(AgentStepKind::Download)
            }
            "tidy" | "organize" | "organise" | "cleanup" | "clean" | "tag" => {
                Some(AgentStepKind::Tidy)
            }
            "queue" | "queue_build" | "build_queue" | "playlist" => Some(AgentStepKind::Queue),
            "play" | "play_song" | "play_music" | "start" => Some(AgentStepKind::Play),
            "pause" => Some(AgentStepKind::Pause),
            "resume" | "unpause" => Some(AgentStepKind::Resume),
            "stop" | "stop_music" => Some(AgentStepKind::Stop),
            "next" | "next_song" | "skip" => Some(AgentStepKind::Next),
            "previous" | "prev" | "previous_song" | "prev_song" => Some(AgentStepKind::Previous),
            "seek" | "jump" => Some(AgentStepKind::Seek),
            "volume" | "set_volume" => Some(AgentStepKind::Volume),
            "queue_add" | "add_to_queue" | "enqueue" | "add_queue" => {
                Some(AgentStepKind::QueueAdd)
            }
            "queue_clear" | "clear_queue" => Some(AgentStepKind::QueueClear),
            "auto_dj" | "autodj" | "auto" | "start_radio" | "radio" | "stop_radio" => {
                Some(AgentStepKind::AutoDj)
            }
            "search_library" | "library_search" | "search" | "find" => {
                Some(AgentStepKind::SearchLibrary)
            }
            "search_youtube" | "youtube_search" | "youtube" => Some(AgentStepKind::SearchYoutube),
            "now_playing" | "current" | "current_song" => Some(AgentStepKind::NowPlaying),
            "library_summary" | "library" => Some(AgentStepKind::LibrarySummary),
            "generate_music" | "make_music" | "create_music" | "compose" | "compose_music"
            | "generate_song" | "make_song" | "create_song" | "write_song" | "music_generate"
            | "song_generate" | "generate" => Some(AgentStepKind::GenerateMusic),
            _ => None,
        }
    }
}

/// Ask the assistant to plan the whole interaction.
pub fn plan_agent(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
    library_summary: &str,
    now_playing: &str,
    history: &str,
) -> Result<(Vec<AgentStep>, String, UsageInfo, String), String> {
    let (steps, reply, _thinking, usage, model) =
        plan_agent_with_thinking(kind, account, request, library_summary, now_playing, history)?;
    Ok((steps, reply, usage, model))
}

/// Ask the assistant to plan the whole interaction and also return its reasoning
/// (`thinking`) plus notes about any automatic corrections applied afterwards.
pub fn plan_agent_with_thinking(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
    library_summary: &str,
    now_playing: &str,
    history: &str,
) -> Result<(Vec<AgentStep>, String, String, UsageInfo, String), String> {
    let request = request.trim();
    if request.is_empty() {
        return Err("요청 내용을 입력해주세요.".into());
    }

    let prompt = format!(
        r#"당신은 이 음악 플레이어의 살아있는 DJ입니다. 사용자의 말을 이해하고 아래 도구를 자유롭게 조합해 실행한 뒤 JSON으로만 답하세요.

사용자 요청: "{request}"
라이브러리: {library_summary}
(위에 "요청에 나온 라이브러리 곡"이 있으면, 사용자가 그 곡 이름을 말한 것입니다.
 분위기·장르로 해석하지 말고 play의 query에 그 곡 제목을 그대로 넣으세요.)
지금 재생 중: {now_playing}
최근 대화:
{history}

도구:
- search_youtube: {{"type":"search_youtube","query":"곡 제목이나 검색어","limit":3,"id":"r1"}}
- search_library: {{"type":"search_library","query":"검색어","id":"r1"}}
- download:       {{"type":"download","from":"r1","index":0,"kind":"music","autoplay":false}}  (autoplay:true only for "받고 틀어줘")
- play:           {{"type":"play","from":"r1","index":0}} 또는 {{"type":"play","query":"곡 제목"}}
- pause / resume / stop / next / previous
- seek:           {{"type":"seek","seconds":30}}
- volume:         {{"type":"volume","value":0.8}}
- queue_add:      {{"type":"queue_add","from":"r1","index":0}}
- queue_clear
- auto_dj:        {{"type":"auto_dj","enabled":true,"genre":"J-POP","mood":"","artists":"","prefer_new":true,"source":"youtube"}}
                  (자동 DJ/라디오. genre·mood·artists는 사용자가 말한 조건, prefer_new는 "새로운 곡/안 들어본 곡",
                   source는 "library"(내 음악만) / "youtube"(새 곡 찾기) / "mixed". 끄기는 {{"type":"auto_dj","enabled":false}})
- tidy:           {{"type":"tidy"}}
- queue_build:    {{"type":"queue_build"}}
- generate_music: {{"type":"generate_music","query":"스타일·악기·분위기 설명","lyrics":"","title":"","seconds":120,"autoplay":false,"queue_next":false}}
                  ("노래 만들어줘/작곡해줘"처럼 새로운 곡의 창작 요청에만 사용. 검색·다운로드·재생이 아님.
                   "○○ 같은 / ○○ 스타일 / ○○가 부른 듯한"은 기존 곡을 찾는 게 아니라 query에 그 분위기를 적으세요.
                   "가사도 알아서 써서 넣어줘/가사 포함"이면 lyrics에 새 원곡 가사를 직접 작성하고, "가사 없이/연주곡"이면 비워두세요.
                   query에는 곡 제목이 아니라 스타일 설명을 넣고, 제목이 있으면 title, 길이는 seconds(초).
                   지금 바로 바꿔 틀어달라면 autoplay:true, queue_next:false.
                   "다음 노래는 ~/이거 끝나면 틀어줘/지금 노래 안 끄고 만들어 둬/대기열에 넣어줘"처럼 현재 곡을 끊지 말고 다음 곡으로 예약하라는 뜻이면 autoplay:false, queue_next:true)
- now_playing / library_summary

중요 규칙:
1. "받아줘 / 다운받아 / 저장해" 는 반드시 search_youtube 다음에 download까지 하세요. 검색만 하고 끝내면 안 됩니다.
2. "받고 틀어줘" 는 search_youtube -> download 에 "autoplay": true 를 넣으세요. 다운로드가 끝나면 앱이 자동 재생합니다.
3. "틀어줘 / 재생해" 는 play 입니다. 라이브러리에 없으면 play의 query만 넣으세요. 앱이 검색->다운로드->재생을 처리합니다.
   특정 곡 제목은 사용자가 쓴 표기 그대로(한국어/외국어/음차 포함) play의 query에 넣으세요. 예) "멜라 틀어줘" -> {{"type":"play","query":"멜라"}}
4. "라이브러리 / 내 음악 / 가지고 있는 곡" 이면 search_library -> play (from 사용).
5. 기분·분위기·상황·추천 요청(예: "일할 때 듣기 좋은 노래", "잔잔한 노래 추천")은 auto_dj만 켜세요.
   auto_dj의 mood에 요청 내용을 적고 source는 "mixed"로 하세요 (사용자가 "내 음악/라이브러리"라고 했을 때만 "library").
   문장 전체를 search_youtube/search_library/play/download의 query로 넣지 마세요. 실제 곡은 앱이 AI 추천으로 고릅니다.
   예) "일할 때 듣기 좋은 노래" -> [{{"type":"auto_dj","enabled":true,"mood":"일할 때 듣기 좋은 노래","source":"mixed"}}]
   "유사한 노래 / 비슷한 노래 틀어줘"처럼 지금 곡이나 지명한 곡과 비슷한 곡을 원하면 auto_dj만 켜세요.
   지명한 곡이 있으면 mood에 "'그 곡'와 비슷한 느낌의 노래"처럼 적고, 없으면 mood를 비워두세요 (앱이 현재 곡/최근 주제로 채웁니다). source는 "mixed"입니다.
   예) "유사한 노래 틀어줘" -> [{{"type":"auto_dj","enabled":true,"mood":"","source":"mixed"}}]
6. "계속 / 자동 재생 / 자동 추천 / 알아서" 는 auto_dj on. 장르·분위기·가수 조건은 auto_dj의 genre/mood/artists에 넣으세요.
   이때 문장 전체를 검색어로 쓰는 search/play/download 단계는 만들지 마세요. 첫 곡은 앱이 직접 고릅니다.
   예) "JPOP 위주로 계속 새로운 노래 찾아서 틀어줘" -> [{{"type":"auto_dj","enabled":true,"genre":"J-POP","prefer_new":true,"source":"youtube"}}]
   예) "자동 재생 켜고 이 노래 다음에 와다치 틀어줘" -> [auto_dj on, {{"type":"queue_add","query":"와다치"}}]
   "다음에 / 이 노래 끝나면" 은 play가 아니라 queue_add 입니다.
7. 검색 결과를 이어 쓸 때는 search 단계의 "id"와 같은 값을 download/play의 "from"에 넣으세요.
8. 인사나 질문("뭐 들어?", "지금 뭐야?")이면 actions는 빈 배열, 질문이면 now_playing만.
9. "2곡 / 5개"처럼 여러 곡을 받을 때는 download 단계를 여러 개 만들고 "index"를 0,1,2...로 다르게 하세요.
10. "큐에 넣어줘 / 재생목록 / 플레이리스트"는 queue_add 또는 queue_build 입니다. play가 아닙니다.
11. "지금 곡 / 이 곡 / 현재 곡"은 play에 query를 넣지 말고 그대로 play 하세요.
12. "정리하지 마 / 받지 마 / 틀지 마" 같은 부정문이면 그 작업은 하지 마세요.
13. "노래 만들어줘 / 음악 만들어줘 / 작곡해줘 / 새 노래 생성해줘 / make a song / compose music" 처럼 새로운 곡의 창작을 요청하면 generate_music 도구만 쓰세요.
    search_youtube·search_library·download·play·auto_dj로 바꾸지 마세요.
    - 오타·띄어쓰기·가수/곡 이름이 섞여도 "새 노래를 만들어 달라"는 뜻이면 generate_music을 쓰세요.
      "○○ 같은 / ○○ 스타일 / ○○가 부른 듯한"은 기존 곡을 검색·재생하는 게 아니라 query에 그 분위기를 설명으로 넣습니다.
      예) "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런 노래 120초짜리 만들어줘 가사도 너가 알아서 만들어서 넣어줘"
          -> [{{"type":"generate_music","query":"체유리의 '숲' 같은 잔잔한 어쿠스틱 분위기","lyrics":"새로 쓴 가사","title":"...","seconds":120,"autoplay":false}}]
    - "가사도 알아서 / 가사 써서 넣어줘 / 가사 포함"이면 사용자가 가사를 따로 주지 않아도 lyrics에 요청 주제·분위기에 맞는
      새로운 가사를 직접 써서 넣으세요. 기존 곡 가사를 그대로 옮기지 말고, "가사 없이 / 연주곡"이면 lyrics는 비웁니다.
    - 스타일·분위기·악기 설명은 query, 가사는 lyrics, 제목은 title, 길이는 seconds(초: "120초짜리" -> 120).
      바로 틀어달라면 autoplay:true, 현재 곡을 끊지 말고 다음 곡으로 예약하라면("다음 노래는 ~", "끝나면 틀어줘", "안 끄고 만들어 둬") autoplay:false, queue_next:true로 넣으세요.
    예) "잔잔한 피아노 발라드 30초 만들어서 들려줘" -> [{{"type":"generate_music","query":"잔잔한 피아노 발라드","lyrics":"","seconds":30,"autoplay":true,"queue_next":false}}]
    예) "다음 노래는 120초로 만들어서 틀어줘" -> [{{"type":"generate_music","query":"...","lyrics":"","seconds":120,"autoplay":false,"queue_next":true}}]
    예) "신나는 K-pop 노래 만들어줘" -> [{{"type":"generate_music","query":"신나는 K-pop","lyrics":"","seconds":120,"autoplay":false,"queue_next":false}}]
    - 컨텍스트에 "최근 생성한 곡" 정보가 있을 때 사용자가 "아까 만든 거 2분짜리로", "조금 더 신나게 바꿔서 예약해", "가사만 바꿔서 다시 만들어"처럼 말하면 그 곡의 스타일·가사·길이를 바탕으로 수정해서 generate_music을 호출하세요.
    - "계속 만들어서 틀어줘 / 계속 새 노래 생성해줘 / 끊기지 않게 만들어줘"처럼 연속 생성을 요청하면 continuous:true로 넣으세요.
      곡 길이(seconds)는 사용자가 직접 지정하면 그 값을 쓰고, 지정하지 않았으면 고정된 30초 대신 요청의 성격에 맞게 AI가 자연스럽게 정하세요
      (예: 짧은 배경음·루프·테스트는 30~45초, 가사 포함 곡·발라드·자장가·완전한 노래는 90~150초 등 1~2분 이상의 노래다운 길이).
      예) "잘때 듣기좋은 잔잔한 노래 가사포함해서 만들어서 틀어주고 계속 만들어서 틀어줘" -> [{{"type":"generate_music","query":"잘 때 듣기 좋은 잔잔한 자장가","lyrics":"새로 쓴 가사","title":"편안한 밤","seconds":120,"autoplay":true,"queue_next":false,"continuous":true}}]
14. thinking에는 아래 내용을 2~5줄 한국어로 간결하게 적으세요:
    - 요청 의도 해석
    - 선택한 도구와 이유
    - 검색어/분위기/가사/길이 설정 근거
    - 부정문·개수 조건을 반영한 내용
    reply에는 사용자에게 할 짧은 말. 반드시 JSON만:
{{"thinking":"...","actions":[...],"reply":"..."}}

정확성 규칙 (위 규칙보다 우선):
A. 사용자가 시킨 일만 하세요. 요청에 없는 다운로드·정리·정지·큐 비우기·볼륨 변경·이동은 넣지 마세요.
B. 곡 제목과 가수 이름은 사용자가 쓴 글자 그대로 query에 넣으세요. 번역, 맞춤법 고치기, 비슷한 다른 곡으로 바꾸기는 하지 마세요.
   따옴표('...', "...") 안의 말은 정확한 곡 제목입니다.
C. 숫자를 지키세요. "3곡"이면 download를 정확히 3개(index 0,1,2) 만들고 search_youtube의 limit은 5로 하세요.
D. volume의 value는 0~1입니다 (30% -> 0.3, 절반 -> 0.5). 상대 조절은 mode:"up"/"down"과 value(조금 0.05, 기본 0.1, 많이 0.2)를 쓰세요.
   seek의 seconds는 초이며, 절대 위치는 mode:"", 앞으로/뒤로 이동은 mode:"forward"/"back"을 쓰세요 (1분 30초 -> seconds:90).
E. "영상 / 뮤비 / 동영상"이라고 했을 때만 download의 kind를 "video"로, 나머지는 "music"으로 하세요.
F. 복합 요청("볼륨 50으로 줄이고 다음 곡 틀어줘", "이 곡 받고 큐에 넣어줘")은 요청한 순서대로 모든 도구를 actions에 넣으세요.
G. 부정문("~하지 마", "~말고")으로 막은 작업은 절대 actions에 넣지 마세요.
H. 최근 대화에 "최근 검색 결과" 목록이 있을 때 "1번 / 두 번째 거 / 그거 / 방금 그거"처럼 가리키면 새로 검색하지 말고 {{"type":"play"|"download"|"queue_add","from":"last","index":번호-1}}을 쓰세요.
I. reply에는 actions에 실제로 넣은 일만 말하세요. 넣지 않은 일을 하겠다고 말하지 마세요.
J. 무엇을 원하는지 정말 알 수 없을 때만 actions를 비우고 reply로 짧게 되물으세요."#
    );

    let response = chat(
        kind,
        account,
        ChatRequest {
            prompt: prompt.clone(),
            model: account.model.clone(),
        },
    )?;

    // An answer that is not JSON gets one more try with a firm reminder,
    // instead of the app guessing from loose text.
    let mut usage = response.usage;
    let mut model = response.model;
    let (mut steps, reply, model_thinking) = match parse_agent_checked_with_thinking(&response.text) {
        Some(plan) => plan,
        None => {
            let retry_prompt = format!(
                "{prompt}\n\n주의: 방금 답은 JSON이 아니었습니다. 설명 없이 {{\"thinking\":\"...\",\"actions\":[...],\"reply\":\"...\"}} JSON 한 개만 출력하세요."
            );
            match chat(
                kind,
                account,
                ChatRequest {
                    prompt: retry_prompt,
                    model: account.model.clone(),
                },
            ) {
                Ok(second) => {
                    usage = second.usage;
                    model = second.model;
                    parse_agent_with_thinking(&second.text)
                }
                Err(_) => parse_agent_with_thinking(&response.text),
            }
        }
    };
    let mut thinking_notes: Vec<String> = Vec::new();
    if !model_thinking.trim().is_empty() {
        thinking_notes.push(model_thinking.trim().to_string());
    }
    let generation_requested = is_music_generation_request(request);
    let model_chose_generation = steps
        .iter()
        .any(|step| step.kind == AgentStepKind::GenerateMusic);
    let before_fallback = format!("{steps:?}");
    apply_intent_fallback(request, &mut steps);
    let after_fallback = format!("{steps:?}");
    if after_fallback != before_fallback {
        let kinds = steps
            .iter()
            .map(|s| format!("{:?}", s.kind))
            .collect::<Vec<_>>()
            .join(", ");
        thinking_notes.push(format!("[자동 보정] 요청 의도에 맞게 실행 단계를 조정했습니다: [{kinds}]"));
    }
    let before_precision = after_fallback;
    precision::enforce(request, &mut steps);
    if format!("{steps:?}") != before_precision {
        let kinds = steps
            .iter()
            .map(|s| format!("{:?}", s.kind))
            .collect::<Vec<_>>()
            .join(", ");
        thinking_notes.push(format!("[정밀도 보정] 부정문·개수·검색어 조건을 반영해 조정했습니다: [{kinds}]"));
    }

    let mut reply = reply;
    if generation_requested {
        if let Some(step) = steps
            .iter_mut()
            .find(|step| step.kind == AgentStepKind::GenerateMusic)
        {
            step.lyrics = clean_generated_lyrics(&step.lyrics);
            if step.lyrics.is_empty() && wants_generated_lyrics(request) {
                if let Ok(lyric_response) =
                    write_lyrics(kind, account, request, &step.query, step.seconds)
                {
                    usage = lyric_response.usage;
                    model = lyric_response.model;
                    step.lyrics = clean_generated_lyrics(&lyric_response.text);
                    if !step.lyrics.is_empty() {
                        thinking_notes.push("[가사 생성] 요청 분위기에 맞는 새 가사를 AI로 작성해 넣었습니다.".into());
                    }
                }
            }
            if step.lyrics.is_empty() && wants_generated_lyrics(request) {
                if fill_local_lyrics(step, request) {
                    thinking_notes.push("[가사 보완] 기본 원곡 가사 템플릿을 채워 넣었습니다.".into());
                }
            }
            if !model_chose_generation || reply.trim().is_empty() {
                reply = generation_reply(step);
            }
        }
    }
    let thinking = thinking_notes.join("\n");
    Ok((steps, reply, thinking, usage, model))
}

fn compact_text(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// A query that only repeats the mood / recommendation request ("일할 때
/// 듣기 좋은 노래") instead of naming a concrete song.
fn looks_like_theme_query(
    query: &str,
    request: &str,
    title: &str,
    similar: bool,
    seed: Option<&str>,
) -> bool {
    let q = compact_text(query);
    if q.is_empty() {
        return false;
    }
    let r = compact_text(request);
    let t = compact_text(title);
    if similar {
        if let Some(seed) = seed {
            if compact_text(seed) == q {
                return true;
            }
        }
        if precision::is_similar_request(query) {
            return true;
        }
    }
    let generic = [
        "듣기", "듣고", "추천", "분위기", "기분", "노래", "음악", "곡", "플레이리스트",
        "playlist", "music", "song", "bgm", "어울리는", "잘어울", "때",
    ];
    let has_generic = generic.iter().any(|word| q.contains(word));
    if q == r || (!t.is_empty() && q == t) {
        return has_generic || similar;
    }
    if precision::is_theme_request(query)
        && (r.contains(&q) || q.contains(&r))
        && (has_generic || q.chars().count() <= 6)
    {
        return true;
    }
    has_generic && q.chars().count() >= 4 && r.contains(&q)
}

fn ensure_auto_dj(steps: &mut Vec<AgentStep>) {
    if let Some(step) = steps
        .iter_mut()
        .find(|step| step.kind == AgentStepKind::AutoDj)
    {
        step.enabled = true;
        return;
    }
    steps.push(AgentStep {
        kind: AgentStepKind::AutoDj,
        enabled: true,
        ..Default::default()
    });
}

pub(crate) fn has_ascii_word(text: &str, words: &[&str]) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .any(|token| words.iter().any(|word| token == *word))
}

/// True when the user wants the requested/generated song queued after the
/// currently playing track instead of cutting it off right away.
pub fn wants_queue_next(request: &str) -> bool {
    let lower = request.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    has(&[
        // Not a bare "다음": "다음 가사로 만들어서 틀어줘" plays right away.
        "다음 노래",
        "다음노래",
        "다음 곡",
        "다음곡",
        "다음 트랙",
        "다음으로",
        "다음에",
        "이거 끝나면",
        "이 곡 끝나면",
        "이 노래 끝나면",
        "지금 곡 끝나면",
        "지금 노래 끝나면",
        "끝나면",
        "끝나고",
        "안 끄고",
        "안끄고",
        "끄지 말고",
        "끄지말고",
        "끊지 말고",
        "끊지말고",
        "유지하고",
        "유지하면서",
        "예약",
        "대기열",
        "큐에",
        "뒤에 틀어",
        "뒤에 이어",
        "next song",
        "next track",
        "after this",
        "without stopping",
        "don't stop",
        "dont stop",
        "keep playing",
        "queue it",
        "play next",
    ])
}

/// True when the user asks the AI DJ to keep generating and queuing new songs
/// continuously regardless of word order (e.g. "만들어서 계속 틀어줘", "계속 생성해줘").
pub fn wants_continuous_music(request: &str) -> bool {
    let lower = request.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let wants_continuous = has(&[
        "계속",
        "연속",
        "무한",
        "끊기지",
        "안 끊기",
        "안끊기",
        "keep",
        "non-stop",
        "endless",
    ]);
    let wants_create = has(&[
        "만들", "생성", "작곡", "make", "making", "generat", "compos",
    ]);
    wants_continuous && wants_create
}

/// True when the user asks the app to create a brand-new song with AI.
pub fn is_music_generation_request(request: &str) -> bool {
    let lower = request.to_lowercase();

    const NEGATIONS: &[&str] = &[
        "만들지 마", "만들지 말", "만들지마", "만들기 싫", "생성하지 마", "생성하지 말",
        "생성하지마", "작곡하지 마", "작곡하지 말", "작곡하지마", "창작하지 마", "창작하지 말",
        "don't make", "do not make", "don't create", "do not create", "don't generate",
        "do not generate", "don't compose", "do not compose", "don't write", "do not write",
    ];
    if NEGATIONS.iter().any(|word| lower.contains(word)) {
        return false;
    }

    const KOREAN_EXCLUSIONS: &[&str] = &[
        "플레이리스트", "재생목록", "큐에", "큐를", "큐 비", "폴더", "목록", "리스트",
        "다운로드", "다운받", "내려받", "저장", "검색", "찾아", "찾는", "추천", "정리",
        "태그", "분류", "작곡가", "작곡된", "작곡한", "가사만", "방법", "어떻게",
        "만들어둔", "만들어 놓", "만들어놓", "만들어진", "생성된", "생성한", "생성해둔",
        "생성해 놓", "생성해놓",
    ];
    if KOREAN_EXCLUSIONS.iter().any(|word| lower.contains(word)) {
        return false;
    }

    const ENGLISH_EXCLUSIONS: &[&str] = &[
        "playlist", "queue", "folder", "list", "download", "search", "recommend",
        "recommends", "recommended", "recommendation", "recommendations", "find", "sort",
        "organize", "tidy", "tag", "save", "add",
    ];
    if has_ascii_word(&lower, ENGLISH_EXCLUSIONS) {
        return false;
    }
    const ENGLISH_PHRASES: &[&str] = &[
        "how to", "how do i", "how can i", "how would i", "how do you", "how does",
        "lyrics only", "write lyrics", "write the lyrics", "just lyrics", "only lyrics",
        "tutorial", "already made", "made song",
    ];
    if ENGLISH_PHRASES.iter().any(|phrase| lower.contains(phrase)) {
        return false;
    }

    // Standalone "작곡" / "compose" (with no music noun) still asks for a new song.
    if lower.contains("작곡") || has_ascii_word(&lower, &["compose", "composing"]) {
        return true;
    }

    const KOREAN_NOUNS: &[&str] = &[
        "노래", "음악", "곡", "멜로디", "사운드", "트랙", "배경음악", "발라드", "재즈",
        "힙합", "클래식", "피아노", "어쿠스틱", "일렉트로닉", "신스", "드럼", "로파이",
        "시티팝", "제이팝", "케이팝", "ost", "찬송가", "자장가", "왈츠", "행진곡", "동요",
    ];
    const KOREAN_VERBS: &[&str] = &["만들", "생성", "창작", "지어", "짜줘", "짜 줘"];
    let korean_noun = KOREAN_NOUNS.iter().any(|word| lower.contains(word)) || lower.contains("bgm");
    let korean_verb = KOREAN_VERBS.iter().any(|word| lower.contains(word));

    const ENGLISH_NOUNS: &[&str] = &[
        "song", "songs", "music", "track", "tracks", "tune", "tunes", "melody", "melodies",
        "bgm", "soundtrack", "instrumental", "instrumentals", "beat", "beats", "piece",
        "pieces", "ballad", "ballads", "jingle", "jingles", "jazz", "piano", "lofi",
        "edm", "kpop", "synth", "guitar", "drums", "classical",
    ];
    const ENGLISH_VERBS: &[&str] = &[
        "make", "makes", "making", "create", "creates", "creating", "generate", "generates",
        "generating", "composing", "write", "writes", "writing", "produce", "produces",
        "producing", "synthesize", "synthesizing",
    ];
    let english_noun = has_ascii_word(&lower, ENGLISH_NOUNS);
    let english_verb = has_ascii_word(&lower, ENGLISH_VERBS);
    (korean_noun && korean_verb) || (english_noun && english_verb)
}

/// True when the user wants the AI to write original lyrics for a new song.
pub fn wants_generated_lyrics(request: &str) -> bool {
    let lower = request.to_lowercase();

    const NO_LYRICS: &[&str] = &[
        "가사 없이", "가사 없", "가사없이", "가사없", "가사 빼", "가사빼", "가사 제외",
        "가사제외", "가사가 없", "가사가없", "연주곡", "instrumental", "no lyrics",
        "without lyrics", "no vocals", "no vocal", "lyrics 없이",
    ];
    if NO_LYRICS.iter().any(|word| lower.contains(word)) {
        return false;
    }
    // "가사만 써줘" asks for text only, not a sung song.
    if lower.contains("가사만") {
        return false;
    }
    const ENGLISH_TEXT_ONLY: &[&str] = &["lyrics only", "only lyrics", "just lyrics"];
    if ENGLISH_TEXT_ONLY.iter().any(|phrase| lower.contains(phrase)) {
        return false;
    }
    if lower.contains("가사") || lower.contains("노랫말") {
        return true;
    }
    if !has_ascii_word(&lower, &["lyric", "lyrics"]) {
        return false;
    }
    const ENGLISH_ASK: &[&str] = &[
        "with lyrics", "with lyric", "include lyrics", "includes lyrics", "original lyrics",
        "write lyrics", "write the lyrics", "wrote lyrics", "add lyrics", "generate lyrics",
        "make lyrics", "has lyrics", "having lyrics", "sung lyrics", "auto lyrics",
        "lyrics included", "lyrics by you", "your own lyrics",
    ];
    ENGLISH_ASK.iter().any(|phrase| lower.contains(phrase))
}

/// A number with a time unit ("30초", "30초짜리", "45s", "1min").
fn is_duration_token(token: &str) -> bool {
    let lower = token.to_lowercase();
    let digits_end = lower
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map(|(i, _)| i)
        .unwrap_or(lower.len());
    if digits_end == 0 {
        return false;
    }
    let rest = lower[digits_end..].trim_start_matches(['-', '_']);
    if rest.is_empty() {
        return true;
    }
    const SUFFIXES: &[&str] = &[
        "초", "초짜리", "초정도", "초간", "초로", "초의", "초분량", "초길이",
        "분", "분짜리", "분정도", "분간", "분로", "분의", "분분량", "분길이",
        "시간", "시간짜리", "시간정도", "시간분량",
        "s", "sec", "secs", "second", "seconds", "min", "mins", "minute", "minutes",
        "h", "hr", "hrs", "hour", "hours", "쯤", "정도", "짜리", "분량", "길이",
    ];
    SUFFIXES.contains(&rest)
}

/// Clean up a generation request into a caption for the music model.
pub fn fallback_music_caption(request: &str) -> String {
    const DEFAULT_CAPTION: &str = "A pleasant original song with a catchy melody";
    let mut text = request.to_string();
    const PHRASES: &[&str] = &[
        // Lyric-writing commands first, so longer phrases are removed intact.
        "가사도 너가 알아서 만들어서 넣어줘",
        "가사도 너가 알아서 만들어서 넣어 줘",
        "가사도 너가 알아서 만들어 줘",
        "가사도 너가 알아서 만들어줘",
        "가사도 너가 써서 넣어줘",
        "가사도 너가 써서 넣어 줘",
        "가사도 알아서 만들어서 넣어줘",
        "가사도 알아서 만들어줘",
        "가사도 알아서 써서 넣어줘",
        "가사도 알아서 써줘",
        "가사도 써서 넣어줘",
        "가사도 만들어서 넣어줘",
        "가사도 추가해서 넣어줘",
        "가사도 넣어줘",
        "가사를 넣어줘",
        "가사 넣어줘",
        "가사를 추가해줘",
        "가사도 추가해줘",
        "가사 추가해줘",
        "가사를 써줘",
        "가사도 써줘",
        "가사 써줘",
        "가사를 만들어줘",
        "가사도 만들어줘",
        "가사 만들어줘",
        "가사를 지어줘",
        "가사도 지어줘",
        "가사 지어줘",
        "가사를 작성해줘",
        "가사 작성해줘",
        "가사가 없는",
        "가사 없는",
        "가사가 없이",
        "가사 없이",
        "가사포함해서",
        "가사 포함해서",
        "가사포함",
        "가사 포함",
        "계속 만들어서 틀어줘",
        "계속 만들어 틀어줘",
        "계속 만들어줘",
        "계속 생성해줘",
        "만들어서 계속 틀어줘",
        "만들어서 계속 틀어주고",
        "만들어서 틀어주고",
        "틀어주고 계속",
        "나 잘거니까",
        "나 잘 거니까",
        "잘거니까",
        "잘 거니까",
        "자러 갈 거니까",
        "자러갈거니까",
        "끊기지 않게",
        "안 끊기게",
        "안끊기게",
        "이거 끝나면",
        "이 곡 끝나면",
        "이 노래 끝나면",
        "지금 곡 끝나면",
        "지금 노래 끝나면",
        "다음 노래는",
        "다음 곡은",
        "다음 노래",
        "다음 곡",
        "연속으로",
        "무한으로",
        "계속해서",
        "하나씩 계속",
        "노래 만들어서 들려줘", "노래 만들어서 틀어줘", "노래 만들어서 재생해줘",
        "노래 만들어줘", "노래 만들어 줘", "노래 좀 만들어줘", "노래 만들어",
        "음악 만들어줘", "음악 만들어 줘", "음악 만들어",
        "곡 만들어줘", "곡 만들어 줘", "곡 만들어",
        "노래 생성해줘", "노래 생성해 줘", "노래 생성",
        "음악 생성해줘", "음악 생성해 줘", "음악 생성",
        "곡 생성해줘", "곡 생성해 줘", "곡 생성",
        "노래 작곡해줘", "노래 작곡해 줘", "노래 작곡",
        "작곡해줘", "작곡해 줘", "작곡해", "작곡",
        "만들어서 들려줘", "만들어서 틀어줘", "만들어줘", "만들어 줘", "만들어서", "만들어",
        "생성해줘", "생성해 줘", "생성해서", "생성해", "생성",
        "창작해줘", "창작해 줘", "창작해", "창작",
        "지어줘", "지어 줘", "지어서", "지어", "짜줘", "짜 줘",
        "넣어줘", "넣어 줘", "넣어서", "넣어",
        "추가해줘", "추가해 줘", "추가해서", "추가해",
        "작성해줘", "작성해 줘", "작성해서", "작성해",
        "써줘", "써 줘", "써서",
        "알아서", "알아맞춰", "알아 맞춰",
        "들려줘", "들려 줘", "틀어주고", "틀어줘", "틀어 줘", "재생해줘", "재생해 줘", "플레이해줘", "플레이해 줘",
        "틀어", "재생", "플레이", "들려",
        "make a song", "make me a song", "make music", "make a track", "create a song",
        "create music", "create a track", "generate a song", "generate music", "compose a song",
        "compose music", "write a song", "write me a song", "write music", "produce a song",
        "keep generating", "keep making", "keep playing", "without stopping", "non-stop", "endless",
        "can you", "could you", "please", "for me", "with lyrics", "without lyrics", "no lyrics",
        "연주곡으로",
    ];
    for phrase in PHRASES {
        text = replace_ignore_case(&text, phrase, " ");
    }
    const STOPWORDS: &[&str] = &[
        "a", "an", "the", "song", "songs", "music", "track", "tune", "melody", "piece",
        "make", "makes", "create", "creates", "generate", "generates", "compose", "composing",
        "write", "writes", "written", "produce", "me", "my", "your", "yourself", "own", "auto",
        "automatically", "lyrics", "lyric", "for", "to", "with", "of", "about", "and", "in", "on",
        "at", "as", "that", "this", "one", "some", "please", "can", "you", "could", "i", "want",
        "would", "like", "listen", "play", "it", "new", "original", "ai",
        "keep", "non-stop", "endless", "next",
        "나", "난", "나는", "내가", "그냥", "좀", "제발", "계속", "연속", "연속으로", "무한",
        "무한으로", "끝나면", "끝나고", "다음", "이거", "지금", "바로", "쭉", "하나씩",
        "잘거니까", "잘때", "자려고",
        "노래", "음악", "곡", "하나", "한곡", "한", "새", "새로운", "새로",
        "부탁해", "부탁", "주세요", "줘", "해줘", "해", "만들어", "만들", "생성", "작곡",
        "창작", "지어", "짜", "인공지능", "인공지능으로", "인공지능이", "가사", "가사도",
        "가사를", "가사는", "가사가", "노랫말", "노랫말도", "노랫말을", "너", "너가", "네가",
        "니가", "당신", "알아서", "알아맞춰", "알아맞춰서", "적당히", "적절히", "넣어",
        "넣어줘", "넣어서", "써", "써줘", "써서", "작성", "작성해", "작성해서", "추가",
        "추가해", "추가해서", "지어줘", "지어서", "만들어서", "들려줘", "틀어주고", "틀어줘", "재생해줘",
        "들려", "틀어", "재생", "플레이",
    ];
    let kept: Vec<String> = text
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|c: char| {
                    c.is_ascii_punctuation() || matches!(c, '…' | '~' | '“' | '”' | '‘' | '’')
                })
                .to_string()
        })
        .filter(|token| !token.is_empty())
        .filter(|token| !is_duration_token(token))
        .filter(|token| {
            let lower = token.to_lowercase();
            if STOPWORDS.contains(&lower.as_str()) {
                return false;
            }
            let stem = trim_particle(&lower);
            !STOPWORDS.contains(&stem)
        })
        .map(|token| {
            // Separate glued nouns like "몽환적인노래" -> "몽환적인 노래".
            if let Some(stem) = token.strip_suffix("노래") {
                if !stem.is_empty() {
                    return format!("{stem} 노래");
                }
            }
            token
        })
        .collect();
    let caption = kept.join(" ");
    let caption = caption.trim();
    if caption.is_empty() {
        DEFAULT_CAPTION.to_string()
    } else {
        caption.to_string()
    }
}

/// True when the text contains at least one Hangul syllable or jamo.
fn contains_hangul(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF)
    })
}

/// Collapse spaces inside each line while keeping line breaks and at most one
/// blank line between sections.
fn clean_lyrics_text(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            if lines.last().map(|l| !l.is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
        } else {
            lines.push(line);
        }
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n")
}

fn truncate_lyrics(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    if let Some(pos) = cut.rfind('\n') {
        if cut[..pos].chars().count() > max_chars / 2 {
            cut.truncate(pos);
        }
    }
    cut.trim_end().to_string()
}

fn is_section_tag(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 3
}

/// Strip a leading "가사:" / "Lyrics:" label and return the rest of the line.
fn strip_lyrics_label(line: &str) -> Option<String> {
    let trimmed = line.trim().trim_start_matches(['*', '#', ' ']);
    let (head, tail) = trimmed.split_once(':')?;
    let head = head.trim().trim_matches('*').trim().to_lowercase();
    const LABELS: &[&str] = &["가사", "노랫말", "lyrics", "lyric", "song lyrics"];
    if LABELS.contains(&head.as_str()) {
        Some(tail.trim().trim_matches('*').trim().to_string())
    } else {
        None
    }
}

/// Clean the lyrics text the model produced (JSON, code fences, labels...).
pub fn clean_generated_lyrics(text: &str) -> String {
    let mut body = strip_code_fence(text);
    let trimmed = body.trim();

    // Some models still wrap the lyrics in a JSON object.
    if trimmed.starts_with('{') {
        match serde_json::from_str::<serde_json::Value>(trimmed) {
            Ok(value) => {
                let found = ["lyrics", "text", "content"]
                    .iter()
                    .find_map(|key| value.get(*key).and_then(|v| v.as_str()))
                    .unwrap_or("");
                if found.trim().is_empty() {
                    return String::new();
                }
                body = strip_code_fence(found);
            }
            Err(_) => return String::new(),
        }
    }

    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    let body = body
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’'));

    let mut lines: Vec<String> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim().to_string();
        if line.is_empty() {
            if lines.last().map(|l| !l.is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
            continue;
        }
        if let Some(rest) = strip_lyrics_label(&line) {
            if rest.is_empty() {
                continue;
            }
            lines.push(rest);
            continue;
        }
        lines.push(line);
    }

    // Drop a short intro line before the first section tag ("다음은 새 가사입니다:").
    if let Some(tag_index) = lines.iter().position(|line| is_section_tag(line)) {
        if tag_index > 0 {
            let preamble = &lines[..tag_index];
            let all_preamble = preamble.iter().all(|line| {
                let t = line.trim();
                let lower = t.to_lowercase();
                t.is_empty()
                    || t.ends_with(':')
                    || lower.contains("가사")
                    || lower.contains("lyrics")
                    || lower.starts_with("here")
                    || t.starts_with("다음")
                    || t.starts_with("아래")
                    || t.starts_with("요청")
            }) && preamble.iter().all(|line| line.chars().count() <= 80);
            if all_preamble {
                lines.drain(..tag_index);
            }
        }
    }

    let cleaned = lines.join("\n");
    let cleaned = cleaned
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’'))
        .trim()
        .to_string();
    truncate_lyrics(&clean_lyrics_text(&cleaned), 1800)
}

/// Original, generic lyrics used when no AI is available to write them.
fn local_fallback_lyrics(request: &str, seconds: f32) -> String {
    let short = seconds > 0.0 && seconds <= 45.0;
    if contains_hangul(request) {
        if short {
            "[Verse]\n바람이 불어오는 날\n작은 꿈을 그려봐\n\n[Chorus]\n다시 걸어가 우리\n이 노래와 함께"
                .to_string()
        } else {
            "[Verse]\n창밖에는 바람이 불어와\n조용히 내 마음을 두드려\n지나간 계절을 떠올리며\n오늘도 작은 꿈을 그려봐\n\n[Chorus]\n다시 불어오는 이 바람에\n가벼운 발걸음으로 걸어가\n멀리 있어도 괜찮아\n우리의 노래는 계속될 거야\n\n[Outro]\n라라라 조용히 불러보는\n오늘의 이 노래"
                .to_string()
        }
    } else if short {
        "[Verse]\nSoft light on the morning road\nA quiet tune begins to flow\n\n[Chorus]\nSing it out into the sky\nThis little song will carry us high"
            .to_string()
    } else {
        "[Verse]\nMorning light is falling soft and slow\nEvery little worry starts to go\nI can hear a melody begin\nCalling out the hope I keep within\n\n[Chorus]\nSing it out into the open sky\nLet the rhythm lift us up so high\nEvery road will lead us where we belong\nCarried by the feeling of this song\n\n[Outro]\nLa la la, we keep on singing\nLa la la, this song is ours"
            .to_string()
    }
}

/// Fill generic original lyrics on a generation step when the user asked for
/// them and the plan has none yet. Returns true when lyrics were added.
pub fn fill_local_lyrics(step: &mut AgentStep, request: &str) -> bool {
    if step.kind != AgentStepKind::GenerateMusic {
        return false;
    }
    if !step.lyrics.trim().is_empty() || !wants_generated_lyrics(request) {
        return false;
    }
    let seconds = if step.seconds > 0.0 { step.seconds } else { 30.0 };
    step.lyrics = local_fallback_lyrics(request, seconds);
    true
}

/// Ask the provider to write original lyrics for a generated song.
fn write_lyrics(
    kind: ProviderKind,
    account: &crate::settings::ProviderAccount,
    request: &str,
    caption: &str,
    seconds: f32,
) -> Result<ChatResponse, String> {
    let seconds = if seconds > 0.0 { seconds } else { 30.0 };
    let length_hint = if seconds <= 45.0 {
        "[Verse] 2~4줄과 [Chorus] 2~4줄 정도의 짧은 가사"
    } else {
        "[Verse], [Chorus]를 포함해 약 8~16줄"
    };
    let language_hint = if contains_hangul(request) {
        "한국어"
    } else {
        "요청에 사용된 언어 (영어 요청이면 영어)"
    };
    let prompt = format!(
        r#"당신은 노래 작사가입니다. 아래 사용자 요청에 어울리는 새 노래의 원곡 가사만 써주세요.

사용자 요청: "{request}"
곡 스타일/분위기: {caption}
곡 길이: 약 {seconds:.0}초

규칙:
- 기존 곡의 가사나 유명한 가사를 인용·표절하지 말고 완전히 새로운 가사를 쓰세요.
- 언어: {language_hint}
- 길이: {length_hint}
- [Verse], [Chorus], [Outro] 같은 섹션 태그를 줄 앞에 붙이세요.
- 가사 외의 설명, 인사, 제목, 따옴표, 코드블록은 절대 쓰지 마세요.
- 자연스럽고 노래하기 좋은 짧은 문장으로 쓰세요."#
    );
    chat(
        kind,
        account,
        ChatRequest {
            prompt,
            model: account.model.clone(),
        },
    )
}

/// Short chat reply for a song that is about to be generated.
pub fn generation_reply(step: &AgentStep) -> String {
    let title = step.title.trim();
    let with_title = if title.is_empty() {
        String::new()
    } else {
        format!(" '{title}'")
    };
    let ending = if step.autoplay {
        "완성되면 바로 들려드릴게요."
    } else {
        "완성하면 다운로드 폴더에 저장됩니다."
    };
    if step.lyrics.trim().is_empty() {
        format!("요청하신 분위기로 새 노래{with_title}를 만들게요. {ending}")
    } else {
        format!("요청하신 분위기로 가사도 새로 써서 새 노래{with_title}를 만들게요. {ending}")
    }
}

/// Safety net: make sure a request always turns into a real action.
///
/// Models sometimes answer "I'll look for it" and only emit a search step.
/// The player would then do nothing. These rules turn such plans into the
/// action the user actually asked for.
pub fn apply_intent_fallback(request: &str, steps: &mut Vec<AgentStep>) {
    let lower = request.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));

    // Creating a brand-new song with AI: the model sometimes answers with a
    // search/download/play or auto_dj plan. Keep only the generation step
    // (plus unrelated explicit controls such as volume), never radio.
    if is_music_generation_request(request) {
        steps.retain(|step| {
            !matches!(
                step.kind,
                AgentStepKind::SearchYoutube
                    | AgentStepKind::SearchLibrary
                    | AgentStepKind::Download
                    | AgentStepKind::Play
                    | AgentStepKind::QueueAdd
                    | AgentStepKind::Queue
                    | AgentStepKind::AutoDj
                    | AgentStepKind::Tidy
            )
        });
        let mut kept_generate = false;
        steps.retain(|step| {
            if step.kind == AgentStepKind::GenerateMusic {
                if kept_generate {
                    return false;
                }
                kept_generate = true;
            }
            true
        });
        let caption = fallback_music_caption(request);
        let request_duration = precision::duration_from_request(request);
        let default_duration = request_duration.unwrap_or_else(|| {
            if has(&["짧은", "짧게", "징글", "루프", "샘플", "테스트", "short", "loop", "jingle", "test"]) {
                crate::music::DEFAULT_DURATION
            } else if has(&["가사", "발라드", "자장가", "잘때", "잘 때", "수면", "계속", "완곡", "노래", "ballad", "lullaby", "sleep", "lyrics"]) {
                120.0
            } else {
                90.0
            }
        });
        // "들어줘" is inside "만들어줘", so only count it outside that word.
        let wants_playback = has(&[
            "틀어", "재생", "플레이", "들려", "play", "듣고 싶", "듣고싶", "play it",
        ]) || (lower.contains("들어줘") && !lower.contains("만들어줘"));
        let queue_next = wants_queue_next(request);
        let continuous = wants_continuous_music(request);
        if let Some(step) = steps
            .iter_mut()
            .find(|step| step.kind == AgentStepKind::GenerateMusic)
        {
            if step.query.trim().is_empty() {
                step.query = caption;
            }
            let explicitly_short = has(&["짧은", "짧게", "징글", "루프", "샘플", "테스트", "short", "loop", "jingle", "test"]);
            step.seconds = match request_duration {
                Some(seconds) => seconds,
                None if !explicitly_short && step.seconds <= 35.0 => default_duration,
                None if step.seconds > 0.0 => step.seconds,
                None => default_duration,
            };
            if continuous {
                step.continuous = true;
            }
            if queue_next {
                step.queue_next = true;
                step.autoplay = false;
            } else if (wants_playback || continuous) && !step.queue_next {
                step.autoplay = true;
            }
        } else {
            steps.push(AgentStep {
                kind: AgentStepKind::GenerateMusic,
                query: caption,
                seconds: default_duration,
                autoplay: (wants_playback || continuous) && !queue_next,
                queue_next,
                continuous,
                ..Default::default()
            });
        }
        return;
    }

    // Negations must win over the verb they negate.
    let download_negated = has(&[
        "받지 마",
        "받지 말",
        "다운받지 마",
        "다운받지 말",
        "다운로드하지 마",
        "다운로드하지 말",
        "저장하지 마",
        "저장하지 말",
        "내려받지 마",
        "내려받지 말",
    ]);
    let tidy_negated = has(&[
        "정리하지 마",
        "정리하지 말",
        "정리 말",
        "태그하지 마",
        "태그하지 말",
        "건드리지 마",
        "건드리지 말",
        "변경하지 마",
        "변경하지 말",
        "옮기지 마",
        "옮기지 말",
    ]);

    let wants_download = !download_negated
        && has(&[
            "받아", "받고", "받기", "받으", "다운", "저장", "내려받", "download", "mp3",
            "mp4",
        ]);
    let wants_play = has(&[
        "틀어", "재생", "플레이", "들려", "play", "노래", "음악", "music", "song", "듣기",
        "듣고", "추천",
    ]);
    // An explicit play command ("틀어줘") as opposed to just mentioning a song.
    let looks_like_question = has(&["?", "뭐", "누구", "어떻", "알려", "언제", "왜", "무슨"]);
    let wants_play_verb = has(&["틀어", "재생", "플레이", "들려", "play"])
        && !(looks_like_question && !lower.contains("줘") && !lower.contains("해줘"));
    let wants_tidy = !tidy_negated && has(&["정리", "태그", "중복", "rename", "tidy"]);
    let looks_like_greeting = has(&["안녕", "하이", "hello", "hi ", "고마워", "ㅋㅋ", "반가"]);
    let looks_like_control = has(&[
        "볼륨", "소리", "음량", "일시정지", "멈춰", "정지", "다음", "이전", "스킵",
        "반복", "셔플", "설정", "켜줘", "꺼줘", "종료",
    ]);
    let wants_auto = has(&[
        "자동 추천",
        "자동추천",
        "계속 틀어",
        "계속 재생",
        "계속 들려",
        "알아서",
        "auto dj",
        "autodj",
        "자동 dj",
        "자동디제이",
        "끊기지",
        "자동 재생",
        "자동재생",
        "라디오",
        "계속 새로",
        "새로운 노래",
        "새로운 곡",
    ]);
    let wants_library = has(&[
        "라이브러리",
        "내 음악",
        "내음악",
        "가지고 있는",
        "저장된",
        "보관",
    ]);
    let wants_queue = has(&["큐", "queue", "재생목록", "플레이리스트", "playlist"]);
    let similar = precision::is_similar_request(request);
    let mood = precision::is_mood_request(request);
    let theme = mood || similar;
    let seed = precision::similar_seed(request);

    let title = extract_title(request);

    // Simple control intents: when the user clearly asked for a player action,
    // make sure the plan contains it. This keeps the AI reliable even when the
    // model misses an obvious control.
    let asks_now_playing = looks_like_question
        && has(&[
            "지금", "뭐야", "뭐 재생", "뭐 틀", "뭐 듣", "무슨 노래", "무슨 곡", "어떤 노래",
            "어떤 곡", "재생 중", "재생중", "뭐나와", "뭐 나와", "what's playing",
            "what is playing", "now playing", "current song", "what song",
        ])
        && !wants_download
        && !wants_auto;
    let asks_library_summary = looks_like_question
        && has(&[
            "라이브러리", "내 음악", "내음악", "보관함", "몇 곡", "몇곡", "얼마나", "뭐 있어",
            "뭐있어", "목록", "library", "how many songs",
        ])
        && !wants_download
        && !wants_play_verb;
    let stop_negated = has(&[
        "끄지 마", "끄지 말", "끄지마", "멈추지 마", "멈추지 말", "멈추지마",
        "정지하지 마", "정지하지 말", "don't stop", "do not stop", "don't pause", "do not pause",
    ]);
    let next_negated = has(&[
        "넘기지 마", "넘기지 말", "스킵하지 마", "스킵하지 말", "don't skip", "do not skip",
    ]);
    let radio_only = has(&["자동 재생", "자동재생", "자동 dj", "자동dj", "라디오", "auto dj", "autodj", "radio"])
        && !has(&["정지", "그만", "멈", "stop", "노래 꺼", "음악 꺼"]);
    let asks_pause = !looks_like_question
        && !stop_negated
        && (has(&["일시정지", "일시 정지", "pause"]) || has(&["잠깐 멈", "잠시 멈"]))
        && !has(&["그만 틀", "꺼줘", "끄자"]);
    let asks_stop = !looks_like_question
        && !stop_negated
        && !radio_only
        && has(&["정지", "중지", "멈춰", "그만 틀", "그만해", "꺼줘", "끄자", "stop"])
        && !asks_pause;
    let asks_next = !looks_like_question
        && !next_negated
        && (has(&["넘겨", "스킵", "건너뛰", "skip", "next"])
            || (has(&["다음 곡", "다음곡", "다음 노래", "다음노래", "다음 트랙"])
                && has(&["틀어", "재생", "넘어", "가", "보여", "줘", "해", "으로"]))
            || (has(&["다음"]) && has(&["넘어", "넘겨", "스킵"])))
        && !has(&["다음에", "다음으로", "다음부터", "추천", "찾아", "받아", "다운"]);
    let asks_previous = !looks_like_question
        && has(&["이전 곡", "이전곡", "전 곡", "전곡", "이전 노래", "전 노래", "앞 곡", "앞곡", "이전 트랙", "previous", "prev", "되돌"])
        && !has(&["다음"]);
    let asks_volume = has(&["볼륨", "소리", "음량", "volume", "mute", "음소거", "무음", "louder", "quieter"]);
    let asks_seek = precision::seek_from_request(request).is_some()
        || (has(&["처음부터", "처음으로", "되감기", "되감"]) && !wants_download);

    if asks_now_playing && !steps.iter().any(|s| s.kind == AgentStepKind::NowPlaying) {
        steps.push(AgentStep {
            kind: AgentStepKind::NowPlaying,
            ..Default::default()
        });
    }
    if asks_library_summary && !steps.iter().any(|s| s.kind == AgentStepKind::LibrarySummary) {
        steps.push(AgentStep {
            kind: AgentStepKind::LibrarySummary,
            ..Default::default()
        });
    }
    if asks_pause && !steps.iter().any(|s| s.kind == AgentStepKind::Pause) && !asks_stop {
        steps.push(AgentStep {
            kind: AgentStepKind::Pause,
            ..Default::default()
        });
    }
    if asks_stop && !steps.iter().any(|s| s.kind == AgentStepKind::Stop) {
        steps.push(AgentStep {
            kind: AgentStepKind::Stop,
            ..Default::default()
        });
    }
    if asks_next && !steps.iter().any(|s| s.kind == AgentStepKind::Next) {
        steps.push(AgentStep {
            kind: AgentStepKind::Next,
            ..Default::default()
        });
    }
    if asks_previous && !steps.iter().any(|s| s.kind == AgentStepKind::Previous) {
        steps.push(AgentStep {
            kind: AgentStepKind::Previous,
            ..Default::default()
        });
    }
    if asks_volume && !steps.iter().any(|s| s.kind == AgentStepKind::Volume) {
        let mut step = AgentStep {
            kind: AgentStepKind::Volume,
            ..Default::default()
        };
        let mut known = true;
        if let Some(value) = precision::volume_from_request(request) {
            step.value = value;
        } else {
            let delta = precision::volume_delta(&lower);
            // "볼륨 올려/내려" without a number.
            if has(&["올려", "키워", "크게", "up", "louder", "높여"]) {
                step.mode = "up".into();
                step.value = delta;
            } else if has(&["내려", "줄여", "작게", "down", "quieter", "softer", "낮춰"]) {
                step.mode = "down".into();
                step.value = delta;
            } else if has(&["음소거", "무음", "mute"]) {
                // "음소거 해제": an exact mute was already read above.
                step.value = 0.5;
            } else {
                // "빗소리 나는 노래 틀어줘" says "소리" but not how loud.
                known = has(&["조용히", "꺼"]);
            }
        }
        if known {
            steps.push(step);
        }
    }
    if asks_seek && !steps.iter().any(|s| s.kind == AgentStepKind::Seek) {
        if let Some(seek) = precision::seek_from_request(request) {
            steps.push(precision::seek_step(seek));
        } else if has(&["처음부터", "처음으로"]) {
            steps.push(precision::seek_step(precision::SeekRequest::To(0.0)));
        }
    }

    // Auto DJ / radio picks its own songs. The whole sentence ("오늘은 JPOP
    // 위주로 ...") is a description of the radio, never a song title.
    let radio_on = !download_negated
        && (wants_auto
            || steps
                .iter()
                .any(|step| step.kind == AgentStepKind::AutoDj && step.enabled));

    // A mood / "similar songs" request describes a vibe, not a song title.
    // Drop steps that search for the sentence itself; a concrete named-song
    // play (and a model-provided library search) is kept.
    if theme && !wants_download {
        let request_owned = request.to_string();
        let title_owned = title.clone();
        let seed_owned = seed.clone();
        let mut dropped_ids: Vec<String> = Vec::new();
        steps.retain(|step| {
            let raw_theme = matches!(
                step.kind,
                AgentStepKind::SearchYoutube | AgentStepKind::Play | AgentStepKind::Download
            ) && {
                let query = step.query.trim();
                !query.is_empty()
                    && looks_like_theme_query(
                        query,
                        &request_owned,
                        &title_owned,
                        similar,
                        seed_owned.as_deref(),
                    )
            };
            if raw_theme {
                if !step.id.is_empty() {
                    dropped_ids.push(step.id.clone());
                }
                return false;
            }
            if !step.from.is_empty()
                && dropped_ids.contains(&step.from)
                && matches!(
                    step.kind,
                    AgentStepKind::Play | AgentStepKind::Download | AgentStepKind::QueueAdd
                )
            {
                let query = step.query.trim();
                if query.is_empty()
                    || looks_like_theme_query(
                        query,
                        &request_owned,
                        &title_owned,
                        similar,
                        seed_owned.as_deref(),
                    )
                {
                    return false;
                }
            }
            true
        });

        // Dropping a raw search can leave a Play/Download that only pointed at
        // it (no query, no path, no surviving search). Remove those too.
        if !dropped_ids.is_empty() {
            let search_ids: Vec<String> = steps
                .iter()
                .filter(|step| {
                    matches!(
                        step.kind,
                        AgentStepKind::SearchYoutube | AgentStepKind::SearchLibrary
                    )
                })
                .map(|step| step.id.clone())
                .collect();
            steps.retain(|step| {
                if !matches!(
                    step.kind,
                    AgentStepKind::Play | AgentStepKind::Download | AgentStepKind::QueueAdd
                ) {
                    return true;
                }
                let has_query = !step.query.trim().is_empty();
                let has_path = !step.path.trim().is_empty();
                let has_source = !step.from.is_empty() && search_ids.contains(&step.from);
                has_query || has_path || has_source
            });
        }
    }

    // A new song request must not stop at a library search.
    if wants_download && !wants_library {
        steps.retain(|step| step.kind != AgentStepKind::SearchLibrary);
    }

    // A specific song request (not "mood" or "library") should not reuse a
    // random library match.
    if wants_play
        && !wants_library
        && !theme
        && !title.is_empty()
    {
        // "last" is the list the user just saw: "두 번째 거 틀어줘".
        let mut sources: Vec<String> = steps
            .iter()
            .filter(|step| step.kind == AgentStepKind::SearchYoutube && !step.id.is_empty())
            .map(|step| step.id.clone())
            .collect();
        sources.push("last".into());
        steps.retain(|step| match step.kind {
            AgentStepKind::SearchLibrary => false,
            AgentStepKind::Play => {
                !step.query.trim().is_empty()
                    || !step.path.is_empty()
                    || sources.contains(&step.from)
            }
            _ => true,
        });
    }

    // A question must never turn into a download.
    if looks_like_question && !wants_download {
        steps.retain(|step| {
            !matches!(
                step.kind,
                AgentStepKind::Download | AgentStepKind::SearchYoutube
            )
        });
    }

    // "검색해줘" wants the list: no song from it is played or downloaded.
    let search_only = has(&["검색", "search"])
        && !wants_play_verb
        && !wants_download
        && steps.iter().any(|step| step.kind == AgentStepKind::SearchYoutube);

    if wants_download {
        let download_idx = steps.iter().position(|step| step.kind == AgentStepKind::Download);
        let play_idx = steps.iter().position(|step| step.kind == AgentStepKind::Play);

        match (download_idx, play_idx) {
            (Some(download_idx), Some(play_idx)) => {
                // "받고 틀어줘": download once, then autoplay when it is done.
                let play = steps.remove(play_idx);
                let download = &mut steps[download_idx - usize::from(play_idx < download_idx)];
                download.autoplay = wants_play_verb;
                if download.from.is_empty() && download.query.is_empty() {
                    download.from = play.from;
                    download.query = play.query;
                    download.index = play.index;
                }
                if download.query.is_empty() && download.from.is_empty() {
                    download.query = title.clone();
                }
            }
            (None, Some(play_idx)) => {
                // The model wanted to play a new song: turn it into a
                // download with autoplay so it is saved in the library.
                let play = steps.remove(play_idx);
                let mut download = AgentStep {
                    kind: AgentStepKind::Download,
                    from: play.from,
                    query: play.query,
                    index: play.index,
                    kind_hint: play.kind_hint,
                    autoplay: wants_play_verb,
                    ..Default::default()
                };
                if download.from.is_empty() && download.query.is_empty() {
                    download.query = title.clone();
                }
                steps.insert(play_idx, download);
            }
            (None, None) => {
                let existing_id = steps
                    .iter()
                    .find(|step| step.kind == AgentStepKind::SearchYoutube)
                    .map(|step| {
                        if step.id.is_empty() {
                            "r1".to_string()
                        } else {
                            step.id.clone()
                        }
                    });
                let id = match existing_id {
                    Some(id) => id,
                    None => ensure_search(steps, AgentStepKind::SearchYoutube, &title, "r1"),
                };
                if let Some(step) = steps
                    .iter_mut()
                    .find(|step| step.kind == AgentStepKind::SearchYoutube && step.id.is_empty())
                {
                    step.id = id.clone();
                }
                steps.push(AgentStep {
                    kind: AgentStepKind::Download,
                    from: id,
                    kind_hint: PlanKind::Music,
                    autoplay: wants_play_verb,
                    ..Default::default()
                });
            }
            (Some(download_idx), None) => {
                if wants_play_verb {
                    steps[download_idx].autoplay = true;
                }
            }
        }
    } else if wants_play
        // Radio picks its own songs; only a mood / library request still
        // starts from a library search when the model already planned one.
        && (!radio_on || theme || wants_library)
        && (wants_play_verb
            || (!looks_like_question && !looks_like_greeting && !looks_like_control))
        && !(wants_tidy && !wants_play_verb)
        && !(wants_queue && !wants_play_verb)
        && !search_only
        // "다음 곡 틀어줘", "1:30으로 가줘": the plan already answers this.
        && !steps.iter().any(|step| {
            matches!(
                step.kind,
                AgentStepKind::Play
                    | AgentStepKind::Next
                    | AgentStepKind::Previous
                    | AgentStepKind::Seek
                    | AgentStepKind::QueueAdd
            )
        })
    {
        let has_download = steps.iter().any(|step| step.kind == AgentStepKind::Download);
        if has_download {
            if let Some(download) = steps.iter_mut().find(|step| step.kind == AgentStepKind::Download) {
                download.autoplay = wants_play_verb;
            }
        } else if theme && !steps.iter().any(|step| step.kind == AgentStepKind::SearchLibrary) {
            // A mood / similar request is radio, not a literal search for
            // the sentence or a random library pick.
            ensure_auto_dj(steps);
        } else if theme || wants_library {
            // Reuse a search the model already planned instead of searching
            // the full sentence a second time.
            let next_id = format!("r{}", steps.len() + 1);
            let id = if let Some(step) = steps
                .iter_mut()
                .find(|step| step.kind == AgentStepKind::SearchLibrary)
            {
                if step.id.is_empty() {
                    step.id = next_id;
                }
                step.id.clone()
            } else {
                let query = if request.trim().is_empty() {
                    title.clone()
                } else {
                    request.trim().to_string()
                };
                ensure_search(steps, AgentStepKind::SearchLibrary, &query, "r1")
            };
            steps.push(AgentStep {
                kind: AgentStepKind::Play,
                from: id,
                ..Default::default()
            });
        } else {
            steps.push(AgentStep {
                kind: AgentStepKind::Play,
                query: if title.is_empty() {
                    request.trim().to_string()
                } else {
                    title.clone()
                },
                ..Default::default()
            });
        }
    }

    // "다른 노래 틀어" = play a different song than the current one.
    let wants_different = has(&["다른", "another", "else"]);
    if wants_different && wants_play {
        steps.retain(|step| {
            !matches!(
                step.kind,
                AgentStepKind::Download
                    | AgentStepKind::SearchYoutube
                    | AgentStepKind::SearchLibrary
                    | AgentStepKind::Play
            )
        });
        if !steps.iter().any(|s| s.kind == AgentStepKind::Next) {
            steps.push(AgentStep {
                kind: AgentStepKind::Next,
                ..Default::default()
            });
        }
    }

    // "큐에 넣어줘" means build a queue, not just play one song.
    if wants_queue && !wants_auto {
        steps.retain(|step| step.kind != AgentStepKind::AutoDj);
    }
    if wants_queue
        && !steps
            .iter()
            .any(|step| matches!(step.kind, AgentStepKind::Queue | AgentStepKind::QueueAdd))
    {
        steps.push(AgentStep {
            kind: AgentStepKind::Queue,
            ..Default::default()
        });
    }

    // Clean YouTube queries ("캐치캐치 받아줘" -> "캐치캐치").
    for step in steps.iter_mut() {
        if step.kind == AgentStepKind::SearchYoutube && !step.query.is_empty() {
            let cleaned = extract_title(&step.query);
            if !cleaned.is_empty() {
                step.query = cleaned;
            }
        }
    }

    // Give every search step an id so download/play can reference it.
    let mut counter = 0;
    for step in steps.iter_mut() {
        if matches!(
            step.kind,
            AgentStepKind::SearchYoutube | AgentStepKind::SearchLibrary
        ) {
            counter += 1;
            if step.id.is_empty() {
                step.id = format!("r{counter}");
            }
        }
    }

    // Multiple downloads/queue adds from the same search must use different
    // results (otherwise "2곡" downloads the same song twice).
    let mut used_indices: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for step in steps.iter_mut() {
        if matches!(step.kind, AgentStepKind::Download | AgentStepKind::QueueAdd)
            && !step.from.is_empty()
        {
            let next = used_indices.entry(step.from.clone()).or_insert(0);
            if step.index == 0 && *next > 0 {
                step.index = *next;
            }
            *next += 1;
        }
    }

    // Fill in missing references (the model sometimes omits "from").
    let search_ids: Vec<String> = steps
        .iter()
        .filter(|step| {
            matches!(
                step.kind,
                AgentStepKind::SearchYoutube | AgentStepKind::SearchLibrary
            )
        })
        .map(|step| step.id.clone())
        .collect();
    let last_search_id = search_ids.last().cloned();
    for step in steps.iter_mut() {
        if matches!(
            step.kind,
            AgentStepKind::Download | AgentStepKind::Play | AgentStepKind::QueueAdd
        ) {
            if step.from.is_empty() {
                if let Some(id) = &last_search_id {
                    step.from = id.clone();
                } else if step.query.is_empty() && !title.is_empty() {
                    step.query = title.clone();
                }
            } else if !search_ids.iter().any(|id| id == &step.from) {
                if let Some(id) = &last_search_id {
                    step.from = id.clone();
                }
            }
        }
    }

    if wants_tidy && !steps.iter().any(|step| step.kind == AgentStepKind::Tidy) {
        steps.push(AgentStep {
            kind: AgentStepKind::Tidy,
            ..Default::default()
        });
    }

    if wants_auto && !steps.iter().any(|step| step.kind == AgentStepKind::AutoDj) {
        steps.push(AgentStep {
            kind: AgentStepKind::AutoDj,
            enabled: true,
            ..Default::default()
        });
    }

    // A bare song title (no verb) should still do something: find it on
    // YouTube and download it. This is what users type most often.
    let has_action = steps.iter().any(|step| {
        matches!(
            step.kind,
            AgentStepKind::Download
                | AgentStepKind::Play
                | AgentStepKind::Pause
                | AgentStepKind::Resume
                | AgentStepKind::Stop
                | AgentStepKind::Next
                | AgentStepKind::Previous
                | AgentStepKind::Seek
                | AgentStepKind::Volume
                | AgentStepKind::QueueAdd
                | AgentStepKind::QueueClear
                | AgentStepKind::AutoDj
                | AgentStepKind::Tidy
                | AgentStepKind::Queue
                | AgentStepKind::GenerateMusic
        )
    });
    let final_radio = !download_negated
        && (wants_auto
            || steps
                .iter()
                .any(|step| step.kind == AgentStepKind::AutoDj && step.enabled));
    if final_radio {
        tune_radio(request, &title, wants_library, steps);
    }

    if !has_action
        && !search_only
        && !final_radio
        && !wants_download
        && !wants_play
        && !wants_auto
        && !wants_tidy
        && !download_negated
        && !tidy_negated
        && !looks_like_question
        && !looks_like_greeting
        && !looks_like_control
        && !mood
        && !title.is_empty()
    {
        let id = ensure_search(steps, AgentStepKind::SearchYoutube, &title, "r1");
        steps.push(AgentStep {
            kind: AgentStepKind::Download,
            from: id,
            kind_hint: PlanKind::Music,
            ..Default::default()
        });
    }
}

/// Radio requests: drop steps that search for the whole sentence and fill in
/// the genre / "new songs" settings the model left out.
fn tune_radio(request: &str, title: &str, keep_library: bool, steps: &mut Vec<AgentStep>) {
    let sentence = |query: &str| {
        let q: String = query.chars().filter(|c| c.is_alphanumeric()).collect();
        let t: String = title.chars().filter(|c| c.is_alphanumeric()).collect();
        let r: String = request.chars().filter(|c| c.is_alphanumeric()).collect();
        // The request itself, or words that describe a radio rather than
        // name a song ("JPOP 위주로 계속 새로운 노래").
        const DESCRIBES_RADIO: &[&str] = &[
            "위주", "계속", "새로운", "자동", "추천", "알아서", "듣고싶", "듣고 싶", "라디오",
            "아무거나", "장르", "듣기", "노래", "음악", "비슷", "유사", "분위기",
        ];
        !q.is_empty()
            && (q == t || q == r || DESCRIBES_RADIO.iter().any(|word| query.contains(word)))
    };
    let mut dropped: Vec<String> = Vec::new();
    steps.retain(|step| {
        let bogus = match step.kind {
            AgentStepKind::SearchLibrary => !keep_library && sentence(&step.query),
            AgentStepKind::SearchYoutube | AgentStepKind::Play | AgentStepKind::Download => {
                sentence(&step.query)
            }
            _ => false,
        };
        if bogus && !step.id.is_empty() {
            dropped.push(step.id.clone());
        }
        !bogus
    });
    steps.retain(|step| step.from.is_empty() || !dropped.contains(&step.from));

    let hints = radio_hints(request);
    let theme = precision::is_theme_request(request);
    let similar = precision::is_similar_request(request);
    let seed = precision::similar_seed(request);
    let theme_mood = if similar {
        match &seed {
            Some(seed) => format!("'{seed}'와 비슷한 느낌의 노래"),
            None => "듣고 있는 노래와 비슷한 느낌의 노래".to_string(),
        }
    } else if !title.trim().is_empty() {
        title.trim().to_string()
    } else {
        request.trim().to_string()
    };

    ensure_auto_dj(steps);
    for step in steps.iter_mut().filter(|step| step.kind == AgentStepKind::AutoDj && step.enabled) {
        if step.genre.is_empty() {
            step.genre = hints.genre.clone();
        }
        step.prefer_new |= hints.prefer_new;
        if theme {
            if step.mood.trim().is_empty() {
                step.mood = theme_mood.clone();
            }
            if similar || !keep_library {
                step.source = "mixed".to_string();
            } else {
                step.source = "library".to_string();
            }
        }
    }
}

/// Make sure a search step with this query exists and return its id.
fn ensure_search(
    steps: &mut Vec<AgentStep>,
    kind: AgentStepKind,
    query: &str,
    default_id: &str,
) -> String {
    if let Some(step) = steps
        .iter()
        .find(|step| step.kind == kind && step.query == query && !step.id.is_empty())
    {
        return step.id.clone();
    }
    let id = if steps.iter().any(|step| step.id == default_id) {
        format!("r{}", steps.len() + 1)
    } else {
        default_id.to_string()
    };
    steps.push(AgentStep {
        kind,
        query: query.to_string(),
        id: id.clone(),
        ..Default::default()
    });
    id
}

/// Pull the song title out of a command ("프리텐더 받고 틀어줘" -> "프리텐더").
pub fn extract_title(request: &str) -> String {
    const PHRASES: &[&str] = &[
        "받아서 틀어줘",
        "받고 틀어줘",
        "받아서 재생해줘",
        "받고 재생해줘",
        "다운로드하고 틀어줘",
        "다운받고 틀어줘",
        "다운로드해줘",
        "다운로드",
        "다운받아줘",
        "다운받아",
        "저장해줘",
        "저장해",
        "내려받아줘",
        "큐에 넣어줘",
        "큐에 넣어 줘",
        "큐에 추가해줘",
        "큐에 추가해 줘",
        "큐에 넣어",
        "큐에 추가",
        "재생목록에 넣어줘",
        "재생목록에 추가해줘",
        "받아줘",
        "받아 줘",
        "받아줄래",
        "받아봐",
        "받으라고",
        "받으래",
        "가져와줘",
        "가져와",
        "유튜브에서",
        "유튜브로",
        "youtube에서",
        "youtube로",
        "검색해서",
        "검색해줘",
        "검색해",
        "틀어줘",
        "틀어 줘",
        "틀어줄래",
        "틀어봐",
        "재생해줘",
        "재생해",
        "플레이해줘",
        "플레이",
        "들려줘",
        "들려",
        "듣고 싶어",
        "듣고싶어",
        "듣고 싶다",
        "듣고싶다",
        "찾아줘",
        "골라줘",
        "부탁해",
        "부탁",
        "해줘",
        "해 줘",
    ];

    let mut text = request.to_string();
    for phrase in PHRASES {
        text = replace_ignore_case(&text, phrase, " ");
    }

    let cleaned: Vec<String> = text
        .split_whitespace()
        .map(|token| {
            let token = token.trim_matches(|c: char| c.is_ascii_punctuation() || c == '…');
            trim_particle(token).to_string()
        })
        .filter(|token| !token.is_empty())
        .filter(|token| {
            !matches!(
                token.to_lowercase().as_str(),
                "좀" | "그리고" | "the" | "a" | "me" | "please" | "download" | "play"
            )
        })
        .collect();

    let title = cleaned.join(" ").trim().to_string();
    if title.is_empty() {
        request.trim().to_string()
    } else {
        title
    }
}

fn replace_ignore_case(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let lower_text = text.to_lowercase();
    let lower_needle = needle.to_lowercase();
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    while let Some(offset) = lower_text[start..].find(&lower_needle) {
        let found = start + offset;
        result.push_str(&text[start..found]);
        result.push_str(replacement);
        start = found + needle.len();
    }
    result.push_str(&text[start..]);
    result
}

pub fn trim_particle(token: &str) -> &str {
    const TWO_CHAR_SUFFIXES: &[&str] = &["으로", "에서", "부터", "까지"];
    const ONE_CHAR_SUFFIXES: &[&str] = &[
        "를", "을", "은", "는", "이", "가", "도", "만", "로", "에", "의",
    ];
    let char_count = token.chars().count();
    for suffix in TWO_CHAR_SUFFIXES {
        if char_count >= 3 && token.ends_with(suffix) {
            return &token[..token.len() - suffix.len()];
        }
    }
    // Leave 2-syllable words ("아이", "제로", "멜라") intact so real song titles are not mangled.
    if char_count >= 3 {
        for suffix in ONE_CHAR_SUFFIXES {
            if token.ends_with(suffix) {
                return &token[..token.len() - suffix.len()];
            }
        }
    }
    token
}

/// Parse the JSON answer of the assistant into a step list.
pub fn parse_agent(text: &str) -> (Vec<AgentStep>, String) {
    let (steps, reply, _thinking) = parse_agent_with_thinking(text);
    (steps, reply)
}

/// Parse the JSON answer of the assistant into `(steps, reply, thinking)`.
pub fn parse_agent_with_thinking(text: &str) -> (Vec<AgentStep>, String, String) {
    parse_agent_checked_with_thinking(text)
        .unwrap_or_else(|| (Vec::new(), strip_code_fence(text).trim().to_string(), String::new()))
}

/// Like [`parse_agent`], but `None` when the answer held no plan at all.
/// Finds the JSON even when the model wrapped it in other words.
pub fn parse_agent_checked(text: &str) -> Option<(Vec<AgentStep>, String)> {
    parse_agent_checked_with_thinking(text).map(|(steps, reply, _thinking)| (steps, reply))
}

/// Like [`parse_agent_with_thinking`], but `None` when the answer held no plan at all.
pub fn parse_agent_checked_with_thinking(text: &str) -> Option<(Vec<AgentStep>, String, String)> {
    let cleaned = strip_code_fence(text);
    let candidates = [Some(cleaned.as_str()), precision::extract_json_object(&cleaned)];
    for candidate in candidates.into_iter().flatten() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate) else {
            continue;
        };
        let steps: Vec<AgentStep> = value
            .get("actions")
            .and_then(|v| v.as_array())
            .map(|entries| entries.iter().filter_map(parse_agent_step).collect())
            .unwrap_or_default();
        if !steps.is_empty() || value.get("reply").is_some() {
            let reply = value
                .get("reply")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            let thinking = value
                .get("thinking")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
            return Some((steps, reply, thinking));
        }
    }
    None
}

fn parse_agent_step(value: &serde_json::Value) -> Option<AgentStep> {
    let kind = AgentStepKind::from_name(
        value
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or_default(),
    )?;
    let mut step = AgentStep {
        kind,
        query: value
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string(),
        lyrics: str_field(value, "lyrics"),
        title: str_field(value, "title"),
        kind_hint: match value.get("kind").and_then(|v| v.as_str()).unwrap_or("music") {
            "video" => PlanKind::Video,
            _ => PlanKind::Music,
        },
        limit: precision::num_field(value, "limit")
            .map(|n| n.round().clamp(1.0, 20.0) as usize)
            .unwrap_or(3),
        id: value
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string(),
        from: value
            .get("from")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string(),
        autoplay: value
            .get("autoplay")
            .and_then(|v| v.as_bool())
            .or_else(|| value.get("play").and_then(|v| v.as_bool()))
            .unwrap_or(false),
        queue_next: value
            .get("queue_next")
            .and_then(|v| v.as_bool())
            .or_else(|| value.get("play_after_current").and_then(|v| v.as_bool()))
            .or_else(|| value.get("queue").and_then(|v| v.as_bool()))
            .unwrap_or(false),
        continuous: value
            .get("continuous")
            .and_then(|v| v.as_bool())
            .or_else(|| value.get("keep_generating").and_then(|v| v.as_bool()))
            .unwrap_or(false),
        index: precision::num_field(value, "index")
            .map(|n| n.max(0.0) as usize)
            .unwrap_or(0),
        value: precision::num_field(value, "value").unwrap_or(0.0) as f32,
        seconds: precision::num_field(value, "seconds").unwrap_or(0.0) as f32,
        // An auto_dj step without "enabled" means "turn it on".
        enabled: value
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(kind == AgentStepKind::AutoDj),
        mode: value
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        indices: value
            .get("indices")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_u64().map(|n| n as usize))
                    .collect()
            })
            .unwrap_or_default(),
        genre: str_field(value, "genre"),
        mood: str_field(value, "mood"),
        artists: match value.get("artists") {
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            _ => str_field(value, "artists"),
        },
        prefer_new: value
            .get("prefer_new")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        source: str_field(value, "source").to_ascii_lowercase(),
        ..Default::default()
    };
    if value.get("type").and_then(|v| v.as_str()) == Some("stop_radio") {
        step.enabled = false;
    }
    if step.value == 0.0 {
        if let Some(value) = value.get("value").and_then(|v| v.as_f64()) {
            step.value = value as f32;
        }
    }
    if step.seconds == 0.0 {
        if let Some(seconds) = value.get("seconds").and_then(|v| v.as_f64()) {
            step.seconds = seconds as f32;
        }
    }
    if kind == AgentStepKind::GenerateMusic {
        if step.query.is_empty() {
            step.query = str_field(value, "caption");
        }
        if step.query.is_empty() {
            step.query = str_field(value, "style");
        }
        if step.seconds <= 0.0 {
            if let Some(duration) = precision::num_field(value, "duration") {
                step.seconds = duration as f32;
            }
        }
    }
    Some(step)
}

fn str_field(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Radio settings read from the request itself, for when the model leaves
/// them out ("오늘은 JPOP 위주로 ... 계속 새로운 노래").
#[derive(Debug, Default, PartialEq)]
pub struct RadioHints {
    pub genre: String,
    pub prefer_new: bool,
}

pub fn radio_hints(request: &str) -> RadioHints {
    let lower = request.to_lowercase().replace(['-', ' '], "");
    const GENRES: &[(&[&str], &str)] = &[
        (&["jpop", "제이팝", "일본노래", "일본음악", "일본곡"], "J-POP"),
        (&["kpop", "케이팝", "아이돌"], "K-POP"),
        (&["시티팝", "citypop"], "시티팝"),
        (&["애니", "anime", "애니송"], "애니메이션 OST"),
        (&["발라드", "ballad"], "발라드"),
        (&["힙합", "랩", "hiphop"], "힙합"),
        (&["록", "락", "rock", "밴드"], "록"),
        (&["재즈", "jazz"], "재즈"),
        (&["lofi", "로파이"], "lo-fi"),
        (&["edm", "일렉"], "EDM"),
        (&["팝송", "pop"], "팝"),
    ];
    let genre = GENRES
        .iter()
        .find(|(words, _)| words.iter().any(|word| lower.contains(word)))
        .map(|(_, genre)| genre.to_string())
        .unwrap_or_default();
    let prefer_new = ["새로운", "새노래", "새곡", "신곡", "안들어본", "처음듣는", "새로찾", "찾아서"]
        .iter()
        .any(|word| lower.contains(word));
    RadioHints { genre, prefer_new }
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

    #[test]
    fn parses_a_file_plan() {
        let answer = r#"{"files":[
            {"path":"C:/m/a.mp3","title":"밤편지","artist":"아이유","album":"album","genre":"J-POP","mood":"감성","language":"한국어","year":"2016","folder":"J-POP/아이유","duplicate_of":""},
            {"path":"C:/m/b.mp3","title":"밤편지","artist":"아이유","folder":"","duplicate_of":"C:/m/a.mp3"}
        ]}"#;
        let plans = parse_file_plan(answer);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].file_name(), "아이유 - 밤편지");
        assert_eq!(plans[0].folder, "J-POP/아이유");
        assert_eq!(plans[1].duplicate_of, "C:/m/a.mp3");

        let tags = plans[0].tags();
        assert!(tags.iter().any(|(key, value)| *key == "title" && value == "밤편지"));
        assert!(tags.iter().any(|(key, value)| *key == "artist" && value == "아이유"));
        assert!(tags.iter().any(|(key, value)| *key == "genre" && value == "J-POP"));
        assert!(tags.iter().any(|(key, value)| *key == "comment" && value.contains("감성")));
    }

    #[test]
    fn parses_a_queue_plan() {
        let answer = r#"{"tracks":[{"path":"C:/m/a.mp3","reason":"비 오는 날"},{"path":"C:/m/b.mp3","reason":""}]}"#;
        let tracks = parse_queue_plan(answer);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].0, "C:/m/a.mp3");
        assert_eq!(tracks[0].1, "비 오는 날");
    }

    #[test]
    fn parses_agent_ids_and_autoplay() {
        let answer = r#"{"actions":[
            {"type":"search_youtube","query":"Pretender","id":"r1"},
            {"type":"download","from":"r1","autoplay":true}
        ],"reply":"받아서 틀게요"}"#;
        let (steps, reply) = parse_agent(answer);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].id, "r1");
        assert_eq!(steps[0].query, "Pretender");
        assert_eq!(steps[1].from, "r1");
        assert!(steps[1].autoplay);
        assert_eq!(reply, "받아서 틀게요");
    }

    #[test]
    fn fallback_downloads_instead_of_only_searching_the_library() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::SearchLibrary,
            query: "캐치캐치 받아줘".into(),
            ..Default::default()
        }];
        apply_intent_fallback("캐치캐치 받아줘", &mut steps);

        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::SearchLibrary));
        let search = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::SearchYoutube)
            .expect("a YouTube search step");
        assert_eq!(search.query, "캐치캐치");
        assert_eq!(search.id, "r1");
        let download = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::Download)
            .expect("a download step");
        assert_eq!(download.from, "r1");
        assert!(!download.autoplay);
    }

    #[test]
    fn fallback_autoplays_a_download_and_play_request() {
        let mut steps = Vec::new();
        apply_intent_fallback("프리텐더 받고 틀어줘", &mut steps);

        let download = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::Download)
            .expect("a download step");
        assert!(download.autoplay);
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));
    }

    #[test]
    fn fallback_turns_a_play_of_a_new_song_into_download_and_play() {
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "Pretender".into(),
                id: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Play,
                from: "r1".into(),
                ..Default::default()
            },
        ];
        apply_intent_fallback("프리텐더 받고 틀어줘", &mut steps);

        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].kind, AgentStepKind::Download);
        assert_eq!(steps[1].from, "r1");
        assert!(steps[1].autoplay);
    }

    #[test]
    fn a_radio_request_never_searches_the_whole_sentence() {
        let request = "노래 자동 재생해줘. 오늘은 JPOP 위주로 듣고싶은데 계속 새로운 노래 찾아서 재생해";
        // What Flash-Lite answered: auto_dj on, nothing else.
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::AutoDj,
            enabled: true,
            ..Default::default()
        }];
        apply_intent_fallback(request, &mut steps);
        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].kind, AgentStepKind::AutoDj);
        assert_eq!(steps[0].genre, "J-POP");
        assert!(steps[0].prefer_new);

        // A model that also searched for the sentence: that search is dropped.
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "오늘은 JPOP 위주로 듣고싶은데 계속 새로운 노래 찾아서".into(),
                id: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                autoplay: true,
                ..Default::default()
            },
        ];
        apply_intent_fallback(request, &mut steps);
        assert!(steps.iter().all(|step| step.kind == AgentStepKind::AutoDj), "{steps:?}");
    }

    #[test]
    fn a_radio_request_keeps_a_named_song() {
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::AutoDj,
                enabled: true,
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::QueueAdd,
                query: "와다치".into(),
                ..Default::default()
            },
        ];
        apply_intent_fallback("ai 자동 재생켜줘 그리고 이 노래 다음에 와다치 틀어줘", &mut steps);
        assert!(steps
            .iter()
            .any(|step| step.kind == AgentStepKind::QueueAdd && step.query == "와다치"));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));
    }

    #[test]
    fn parses_radio_settings() {
        let (steps, _) = parse_agent(
            r#"{"actions":[{"type":"auto_dj","genre":"J-POP","artists":["YOASOBI","Aimer"],"prefer_new":true,"source":"YouTube"}],"reply":""}"#,
        );
        assert!(steps[0].enabled, "auto_dj without enabled means on");
        assert_eq!(steps[0].genre, "J-POP");
        assert_eq!(steps[0].artists, "YOASOBI, Aimer");
        assert_eq!(steps[0].source, "youtube");
        let (steps, _) = parse_agent(r#"{"actions":[{"type":"stop_radio"}],"reply":""}"#);
        assert!(!steps[0].enabled);
        assert_eq!(radio_hints("오늘은 제이팝 위주로").genre, "J-POP");
        assert_eq!(radio_hints("아무거나 틀어줘"), RadioHints::default());
    }

    #[test]
    fn fallback_routes_a_mood_request_to_auto_dj() {
        let mut steps = Vec::new();
        apply_intent_fallback(
            "기분 꿀꿀한데 신나는 노래 틀어줘 그리고 자동 추천으로 계속 틀어줘",
            &mut steps,
        );

        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::SearchLibrary));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));
        let dj = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::AutoDj && step.enabled)
            .expect("auto_dj step");
        assert_eq!(dj.source, "mixed");
        assert!(!dj.mood.is_empty());
    }

    #[test]
    fn fallback_replaces_a_raw_mood_play_with_auto_dj() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::Play,
            query: "일할 때 듣기 좋은 노래".into(),
            ..Default::default()
        }];
        apply_intent_fallback("일할 때 듣기 좋은 노래 틀어줘", &mut steps);

        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play), "{steps:?}");
        let dj = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::AutoDj && step.enabled)
            .expect("auto_dj step");
        assert_eq!(dj.source, "mixed");
        assert!(dj.mood.contains("일할"));

        // A raw search + download for the sentence is replaced too.
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "일할 때 듣기 좋은 노래".into(),
                id: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                autoplay: true,
                ..Default::default()
            },
        ];
        apply_intent_fallback("일할 때 듣기 좋은 노래 틀어줘", &mut steps);
        assert!(
            steps
                .iter()
                .all(|step| step.kind == AgentStepKind::AutoDj),
            "{steps:?}"
        );
    }

    #[test]
    fn fallback_overrides_the_model_library_source_for_moods() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::AutoDj,
            enabled: true,
            mood: "일할 때".into(),
            source: "library".into(),
            ..Default::default()
        }];
        apply_intent_fallback("일할 때 듣기 좋은 노래", &mut steps);

        assert_eq!(steps.len(), 1, "{steps:?}");
        let dj = &steps[0];
        assert_eq!(dj.kind, AgentStepKind::AutoDj);
        assert_eq!(dj.source, "mixed");
        assert_eq!(dj.mood, "일할 때");

        // "내 음악에서만" keeps the library radio.
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::AutoDj,
            enabled: true,
            mood: "잔잔한".into(),
            source: "mixed".into(),
            ..Default::default()
        }];
        apply_intent_fallback("내 음악에서 잔잔한 노래 틀어줘", &mut steps);
        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].source, "library");
    }

    #[test]
    fn fallback_seeds_a_similar_song_request() {
        let request = "멜라와 비슷한 노래 틀어줘";
        for initial in [
            vec![AgentStep {
                kind: AgentStepKind::Play,
                query: "멜라".into(),
                ..Default::default()
            }],
            vec![AgentStep {
                kind: AgentStepKind::AutoDj,
                enabled: true,
                ..Default::default()
            }],
        ] {
            let mut steps = initial;
            apply_intent_fallback(request, &mut steps);
            assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play), "{steps:?}");
            let dj = steps
                .iter()
                .find(|step| step.kind == AgentStepKind::AutoDj && step.enabled)
                .expect("auto_dj step");
            assert_eq!(dj.source, "mixed");
            assert!(dj.mood.contains("멜라"), "{dj:?}");
        }
    }

    #[test]
    fn fallback_keeps_a_named_song_play() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::Play,
            query: "멜라".into(),
            ..Default::default()
        }];
        apply_intent_fallback("멜라 틀어줘", &mut steps);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].kind, AgentStepKind::Play);
        assert_eq!(steps[0].query, "멜라");
    }

    #[test]
    fn fallback_links_a_download_without_a_reference() {
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "캐치캐치 받아줘".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                ..Default::default()
            },
        ];
        apply_intent_fallback("캐치캐치 받아줘", &mut steps);

        assert_eq!(steps[0].query, "캐치캐치");
        assert_eq!(steps[0].id, "r1");
        assert_eq!(steps[1].from, "r1");
    }

    #[test]
    fn fallback_does_not_play_after_a_tidy_request() {
        let mut steps = Vec::new();
        apply_intent_fallback("노래 파일 정리해줘", &mut steps);

        assert!(steps.iter().any(|step| step.kind == AgentStepKind::Tidy));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Download));
    }

    #[test]
    fn fallback_builds_a_queue_instead_of_playing() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::SearchLibrary,
            query: "운동 신나는".into(),
            ..Default::default()
        }];
        apply_intent_fallback(
            "운동할 때 듣기 좋은 신나는 노래 5개 큐에 넣어줘",
            &mut steps,
        );

        assert!(steps
            .iter()
            .any(|step| step.kind == AgentStepKind::Queue));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::AutoDj));
    }

    #[test]
    fn fallback_gives_repeated_downloads_distinct_indices() {
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "인기 JPOP".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                ..Default::default()
            },
        ];
        apply_intent_fallback("2곡만 찾아서 받아줘", &mut steps);

        let indices: Vec<usize> = steps
            .iter()
            .filter(|step| step.kind == AgentStepKind::Download)
            .map(|step| step.index)
            .collect();
        assert_eq!(indices, vec![0, 1]);
    }

    #[test]
    fn fallback_reuses_the_existing_library_search() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::SearchLibrary,
            query: "조용한 카페".into(),
            ..Default::default()
        }];
        apply_intent_fallback("조용한 카페 분위기로 계속 틀어줘", &mut steps);

        let searches: Vec<&AgentStep> = steps
            .iter()
            .filter(|step| step.kind == AgentStepKind::SearchLibrary)
            .collect();
        assert_eq!(searches.len(), 1);
        let play = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::Play)
            .expect("a play step");
        assert_eq!(play.from, searches[0].id);
        assert!(!play.from.is_empty());
    }

    #[test]
    fn fallback_does_not_act_on_a_question() {
        for request in ["방금 그 노래 뭐야?", "지금 뭐 들어?", "무슨 노래야"] {
            let mut steps = Vec::new();
            apply_intent_fallback(request, &mut steps);
            assert!(
                !steps.iter().any(|step| step.kind == AgentStepKind::Play),
                "a question must not start playback: {request}"
            );
            assert!(
                !steps.iter().any(|step| step.kind == AgentStepKind::Download),
                "a question must not download: {request}"
            );
        }
    }

    #[test]
    fn fallback_does_not_play_for_a_control_command() {
        let mut steps = Vec::new();
        apply_intent_fallback("다음 노래", &mut steps);
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));

        let mut steps = Vec::new();
        apply_intent_fallback("볼륨 줄여줘", &mut steps);
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Play));
    }

    #[test]
    fn fallback_respects_negation() {
        let mut steps = Vec::new();
        apply_intent_fallback("정리하지 말고 그냥 지금 곡 틀어줘", &mut steps);
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Tidy));
        assert!(steps.iter().any(|step| step.kind == AgentStepKind::Play));

        let mut steps = Vec::new();
        apply_intent_fallback("받지 마", &mut steps);
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::Download));
        assert!(!steps.iter().any(|step| step.kind == AgentStepKind::SearchYoutube));
    }

    #[test]
    fn fallback_acts_on_a_bare_title() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::SearchLibrary,
            query: "캐치캐치".into(),
            ..Default::default()
        }];
        apply_intent_fallback("캐치캐치", &mut steps);

        let search = steps
            .iter()
            .find(|step| step.kind == AgentStepKind::SearchYoutube)
            .expect("a YouTube search step");
        assert_eq!(search.query, "캐치캐치");
        assert!(steps.iter().any(|step| step.kind == AgentStepKind::Download));
    }

    #[test]
    fn extract_title_strips_the_command() {
        assert_eq!(extract_title("프리텐더 받고 틀어줘"), "프리텐더");
        assert_eq!(extract_title("캐치캐치 받아줘"), "캐치캐치");
        assert_eq!(extract_title("Pretender download"), "Pretender");
    }

    #[test]
    fn parses_the_actions() {
        let (actions, reason) = parse_actions(r#"{"actions":["tidy","queue"],"reason":"정리 후 큐"}"#);
        assert_eq!(actions, vec![ActionKind::Tidy, ActionKind::Queue]);
        assert_eq!(reason, "정리 후 큐");

        let (actions, _) = parse_actions(r#"{"actions":["download"],"reason":""}"#);
        assert_eq!(actions, vec![ActionKind::Download]);

        // Broken JSON falls back to the keywords.
        let (actions, _) = parse_actions("I will tidy the files first");
        assert_eq!(actions, vec![ActionKind::Tidy]);
    }

    #[test]
    fn recognizes_music_generation_requests() {
        for request in [
            "노래 만들어줘",
            "신나는 노래 만들어줘",
            "잔잔한 피아노 발라드 30초 만들어서 들려줘",
            "K-pop 곡 생성해줘",
            "작곡해줘",
            "make me a happy jazz song",
            "create a 30 second lofi track",
            "compose music",
            "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런 노래 120초짜리 만들어줘 가사도 너가 알아서 만들어서 넣어줘",
            "50초짜리 노래 만들어줘 가사도 넣어줘",
        ] {
            assert!(is_music_generation_request(request), "{request}");
        }
        for request in [
            "잔잔한 노래 추천해줘",
            "일할 때 듣기 좋은 노래",
            "밤편지 받아줘",
            "유사한 노래 틀어줘",
            "노래 만들지 마",
            "노래 만들어둔 거 틀어줘",
            "노래 가사만 써줘",
            "작곡가가 부른 노래 찾아줘",
            "how to make a song",
            "don't make a song",
            "make a playlist",
            "download a song",
            "make a song list",
        ] {
            assert!(!is_music_generation_request(request), "{request}");
        }
    }

    #[test]
    fn cleans_generation_requests_into_captions() {
        assert_eq!(
            fallback_music_caption("노래 만들어줘"),
            "A pleasant original song with a catchy melody"
        );
        assert_eq!(
            fallback_music_caption("잔잔한 피아노 발라드 30초 만들어서 들려줘"),
            "잔잔한 피아노 발라드"
        );
        assert_eq!(
            fallback_music_caption("신나는 K-pop 노래 만들어줘"),
            "신나는 K-pop"
        );
        assert_eq!(
            fallback_music_caption("make a happy jazz piano song"),
            "happy jazz piano"
        );
        assert_eq!(
            fallback_music_caption(
                "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런 노래 120초짜리 만들어줘 가사도 너가 알아서 만들어서 넣어줘"
            ),
            "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런"
        );
        assert_eq!(
            fallback_music_caption("나 잘거니까 몽환적인노래 120초짜리 만들어서 계속 틀어줘"),
            "몽환적인 노래"
        );
    }

    #[test]
    fn detects_continuous_and_queue_next_intents_regardless_of_order() {
        for request in [
            "만들어서 계속 틀어줘",
            "계속 새 노래 만들어 틀어줘",
            "나 잘거니까 몽환적인노래 120초짜리 만들어서 계속 틀어줘",
            "끊기지 않게 노래 계속 생성해줘",
            "연속으로 피아노 곡 작곡해줘",
            "keep generating ambient songs",
            "non-stop make chill beats",
            "endless music generate",
        ] {
            assert!(wants_continuous_music(request), "expected continuous: {request}");
        }
        assert!(!wants_continuous_music("잔잔한 노래 하나 만들어줘"));
        assert!(!wants_continuous_music("계속 틀어줘"));

        for request in [
            "다음 노래는 120초로 만들어서 틀어줘",
            "지금 곡 끝나면 잔잔한 노래 만들어줘",
            "끝나고 틀어줘",
            "안 끄고 예약해줘",
            "대기열에 넣어줘",
            "큐에 추가해줘",
            "queue the next song without stopping",
            "keep playing after this",
        ] {
            assert!(wants_queue_next(request), "expected queue_next: {request}");
        }
        assert!(!wants_queue_next("만들어서 계속 틀어줘"));
        assert!(!wants_queue_next("다음 가사로 노래 만들어서 틀어줘"));

        let prompt = "나 잘거니까 몽환적인노래 120초짜리 만들어서 계속 틀어줘";
        let mut steps = Vec::new();
        apply_intent_fallback(prompt, &mut steps);
        let gen = steps
            .iter()
            .find(|s| s.kind == AgentStepKind::GenerateMusic)
            .expect("expected GenerateMusic step");
        assert!(gen.continuous);
        assert_eq!(gen.seconds, 120.0);
        assert!(!gen.query.contains("나 잘거니까"));
        assert!(!gen.query.contains("계속"));
        assert_eq!(gen.query, "몽환적인 노래");

        let queue_prompt = "다음 노래는 120초로 만들어서 틀어줘";
        let mut queue_steps = Vec::new();
        apply_intent_fallback(queue_prompt, &mut queue_steps);
        let queue_gen = queue_steps
            .iter()
            .find(|s| s.kind == AgentStepKind::GenerateMusic)
            .expect("expected GenerateMusic step for queue_next");
        assert!(queue_gen.queue_next);
        assert!(!queue_gen.autoplay);
        assert_eq!(queue_gen.seconds, 120.0);
    }

    #[test]
    fn detects_requests_for_auto_written_lyrics() {
        for request in [
            "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런 노래 120초짜리 만들어줘 가사도 너가 알아서 만들어서 넣어줘",
            "노래 만들어줘 가사도 써줘",
            "신나는 노래 만들어줘 가사 포함해줘",
            "노랫말도 지어서 넣어줘",
            "make me a song with original lyrics",
            "compose a track and write the lyrics",
        ] {
            assert!(wants_generated_lyrics(request), "{request}");
        }
        for request in [
            "노래 만들어줘",
            "노래 만들어줘 가사 없이",
            "잔잔한 연주곡 만들어줘",
            "노래 가사만 써줘",
            "가사만 써줘",
            "make an instrumental track",
            "make a song without lyrics",
            "make a song no lyrics",
        ] {
            assert!(!wants_generated_lyrics(request), "{request}");
        }
    }

    #[test]
    fn cleans_generated_lyrics_text() {
        assert_eq!(
            clean_generated_lyrics(r#"{"lyrics":"[Verse]\nhello\n\n[Chorus]\nworld"}"#),
            "[Verse]\nhello\n\n[Chorus]\nworld"
        );
        assert_eq!(
            clean_generated_lyrics(
                "```text\n가사:\n[Verse]\n  hello   world  \n\n\n[Chorus]\nagain\n```"
            ),
            "[Verse]\nhello world\n\n[Chorus]\nagain"
        );
        assert_eq!(
            clean_generated_lyrics("Lyrics:\n\"[Verse]\nline\""),
            "[Verse]\nline"
        );
        assert_eq!(
            clean_generated_lyrics("다음은 새로 쓴 가사입니다:\n[Verse]\nhi"),
            "[Verse]\nhi"
        );
        assert_eq!(clean_generated_lyrics("  \"\"  "), "");
        assert_eq!(clean_generated_lyrics("{broken"), "");
        let long = "가".repeat(3000);
        assert!(clean_generated_lyrics(&long).chars().count() <= 1800);
    }

    #[test]
    fn local_lyrics_match_language_and_length() {
        let ko = local_fallback_lyrics("노래 만들어줘 가사도 써줘", 120.0);
        assert!(ko.contains("[Verse]") && ko.contains("[Chorus]"));
        assert!(contains_hangul(&ko));
        let ko_short = local_fallback_lyrics("노래 만들어줘 가사도 써줘", 30.0);
        assert!(ko_short.chars().count() < ko.chars().count());

        let en = local_fallback_lyrics("make a song with lyrics", 120.0);
        assert!(en.contains("[Verse]") && en.contains("[Chorus]"));
        assert!(!contains_hangul(&en));

        let mut step = AgentStep {
            kind: AgentStepKind::GenerateMusic,
            seconds: 30.0,
            ..Default::default()
        };
        assert!(fill_local_lyrics(&mut step, "노래 만들어줘 가사도 써줘"));
        assert!(step.lyrics.contains("[Verse]"));

        let mut instrumental = AgentStep {
            kind: AgentStepKind::GenerateMusic,
            seconds: 30.0,
            ..Default::default()
        };
        assert!(!fill_local_lyrics(&mut instrumental, "잔잔한 피아노 연주곡 만들어줘"));
        assert!(instrumental.lyrics.is_empty());
    }

    #[test]
    fn writes_generation_replies() {
        let step = AgentStep {
            kind: AgentStepKind::GenerateMusic,
            title: "봄의 노래".into(),
            lyrics: "[Verse]\nhi".into(),
            autoplay: true,
            ..Default::default()
        };
        let reply = generation_reply(&step);
        assert!(reply.contains("'봄의 노래'"));
        assert!(reply.contains("가사도"));
        assert!(reply.contains("바로 들려드릴게요"));

        let step = AgentStep {
            kind: AgentStepKind::GenerateMusic,
            ..Default::default()
        };
        let reply = generation_reply(&step);
        assert!(reply.contains("새 노래를"));
        assert!(reply.contains("다운로드 폴더"));
    }

    #[test]
    fn parses_music_generation_plans() {
        let answer = r#"{"actions":[{"type":"generate_music","caption":"warm jazz piano","lyrics":"[Verse]\nhello","title":"Night","duration":"45","autoplay":true}],"reply":"만들어드릴게요"}"#;
        let (steps, reply) = parse_agent_checked(answer).expect("plan");
        assert_eq!(reply, "만들어드릴게요");
        assert_eq!(steps.len(), 1);
        let step = &steps[0];
        assert_eq!(step.kind, AgentStepKind::GenerateMusic);
        assert_eq!(step.query, "warm jazz piano");
        assert_eq!(step.lyrics, "[Verse]\nhello");
        assert_eq!(step.title, "Night");
        assert_eq!(step.seconds, 45.0);
        assert!(step.autoplay);
        assert_eq!(
            AgentStepKind::from_name("compose_music"),
            Some(AgentStepKind::GenerateMusic)
        );
        assert_eq!(
            AgentStepKind::from_name("make_song"),
            Some(AgentStepKind::GenerateMusic)
        );
    }

    #[test]
    fn fallback_creates_music_instead_of_radio_or_download() {
        // Mood words in a generation request must not turn into AutoDj.
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::AutoDj,
                enabled: true,
                mood: "신나는".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "신나는 노래".into(),
                id: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::GenerateMusic,
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::GenerateMusic,
                query: "duplicate".into(),
                ..Default::default()
            },
        ];
        apply_intent_fallback("신나는 노래 만들어줘", &mut steps);
        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].kind, AgentStepKind::GenerateMusic);
        assert_eq!(steps[0].query, "신나는");
        assert_eq!(steps[0].seconds, 120.0);
        assert!(!steps[0].autoplay);

        let mut steps = Vec::new();
        apply_intent_fallback("노래 만들어줘", &mut steps);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].kind, AgentStepKind::GenerateMusic);
        assert_eq!(
            steps[0].query,
            "A pleasant original song with a catchy melody"
        );

        let mut steps = Vec::new();
        apply_intent_fallback("잔잔한 피아노 발라드 30초 만들어서 들려줘", &mut steps);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].kind, AgentStepKind::GenerateMusic);
        assert_eq!(steps[0].query, "잔잔한 피아노 발라드");
        assert_eq!(steps[0].seconds, 30.0);
        assert!(steps[0].autoplay);

        // Model-provided title and lyrics survive; duration follows the request.
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::GenerateMusic,
            query: "lo-fi".into(),
            lyrics: "[Verse]\nhi".into(),
            title: "Rain".into(),
            seconds: 10.0,
            ..Default::default()
        }];
        apply_intent_fallback("45초짜리 lo-fi 노래 만들어줘", &mut steps);
        assert_eq!(steps[0].query, "lo-fi");
        assert_eq!(steps[0].lyrics, "[Verse]\nhi");
        assert_eq!(steps[0].title, "Rain");
        assert_eq!(steps[0].seconds, 45.0);
    }

    #[test]
    fn fallback_repairs_auto_written_lyrics_request() {
        let request = "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런 노래 120초짜리 만들어줘 가사도 너가 알아서 만들어서 넣어줘";
        assert!(is_music_generation_request(request));
        assert!(wants_generated_lyrics(request));

        // The model wrongly picked radio + search/download/play.
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::AutoDj,
                enabled: true,
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "최유리 숲".into(),
                id: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Play,
                from: "r1".into(),
                ..Default::default()
            },
        ];
        apply_intent_fallback(request, &mut steps);
        precision::enforce(request, &mut steps);

        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(steps[0].kind, AgentStepKind::GenerateMusic);
        assert_eq!(
            steps[0].query,
            "진짜하고 봉이 떠오르는 체유리의 부른 숟같은 그런"
        );
        assert_eq!(steps[0].seconds, 120.0);
        assert!(!steps[0].autoplay);
        assert!(steps[0].lyrics.is_empty());

        assert!(fill_local_lyrics(&mut steps[0], request));
        assert!(steps[0].lyrics.contains("[Verse]"));
        assert!(steps[0].lyrics.contains("[Chorus]"));
        let filled = steps[0].lyrics.clone();
        // Existing lyrics are never overwritten.
        assert!(!fill_local_lyrics(&mut steps[0], request));
        assert_eq!(steps[0].lyrics, filled);
    }

    #[test]
    fn the_assistants_own_choice_is_not_replaced_by_the_whole_sentence() {
        let plan = |request: &str, step: AgentStep| {
            let mut steps = vec![step];
            apply_intent_fallback(request, &mut steps);
            precision::enforce(request, &mut steps);
            steps.iter().map(|s| (s.kind, s.from.clone(), s.index)).collect::<Vec<_>>()
        };
        let pick = |kind| AgentStep { kind, from: "last".into(), index: 1, ..Default::default() };
        let last = |kind| vec![(kind, "last".to_string(), 1)];
        use AgentStepKind::{Download, Next, Play, QueueAdd};
        assert_eq!(plan("두 번째 거 틀어줘", pick(Play)), last(Play));
        assert_eq!(plan("두 번째 거 받아줘", pick(Download)), last(Download));
        assert_eq!(plan("두 번째 거 받아서 틀어줘", pick(Play)), last(Download));
        assert_eq!(plan("지금 노래 끝나면 두 번째 거 틀어줘", pick(QueueAdd)), last(QueueAdd));
        let search = AgentStep {
            kind: AgentStepKind::SearchYoutube,
            query: "아이유".into(),
            id: "r1".into(),
            ..Default::default()
        };
        for request in ["유튜브에서 아이유 노래 4개 검색해줘", "유튜브에서 아이유 밤편지 5개 검색해줘"] {
            assert_eq!(
                plan(request, search.clone()),
                vec![(AgentStepKind::SearchYoutube, String::new(), 0)]
            );
        }
        let next = AgentStep { kind: Next, ..Default::default() };
        assert_eq!(plan("조용하네 다음 곡 틀어줘", next), vec![(Next, String::new(), 0)]);
    }

    #[test]
    fn a_sound_in_the_request_does_not_change_the_volume() {
        let volume = |request: &str| {
            let mut steps = Vec::new();
            apply_intent_fallback(request, &mut steps);
            precision::enforce(request, &mut steps);
            steps.into_iter().find(|s| s.kind == AgentStepKind::Volume).map(|s| (s.value, s.mode))
        };
        assert_eq!(volume("빗소리 들리는 잔잔한 노래 틀어줘"), None);
        assert_eq!(volume("목소리 좋은 가수 노래 추천해줘"), None);
        assert_eq!(volume("소리 꺼줘"), Some((0.0, String::new())));
        assert_eq!(volume("음소거 해제해줘"), Some((0.5, String::new())));
        assert_eq!(volume("소리 조금 줄여줘"), Some((0.05, "down".into())));
    }

    #[test]
    fn next_song_music_request_queues_without_interrupting() {
        let request = "다음 노래는 120초로 만들어서 틀어줘";
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::GenerateMusic,
            query: "chill lofi".into(),
            seconds: 120.0,
            autoplay: true,
            ..Default::default()
        }];
        apply_intent_fallback(request, &mut steps);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].seconds, 120.0);
        assert!(!steps[0].autoplay);
        assert!(steps[0].queue_next);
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
