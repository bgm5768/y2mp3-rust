//! muser - AI music player and YouTube streamer (Rust / egui).

// Hide the console window on Windows release builds (no CMD popping up).
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

// Some helper APIs are kept for upcoming features (metadata parsing, extra
// provider endpoints, ...).
#![allow(dead_code)]

mod audio_file;
mod converter;
mod deps;
mod folders;
mod fonts;
mod library_ops;
mod library;
mod logging;
mod media_keys;
mod music;
mod player;
mod providers;
mod settings;
mod song_lengths;
mod sponsor;
mod ui;
mod updater;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;

use converter::{Job, JobMode, JobOptions, JobStatus, QueueEvent};
use player::Player;
use providers::{LoginEvent, ProviderKind};
use settings::Settings;
use updater::UpdateState;

use ui::ai_tab::{AiAction, AiTabState, AiTabView, ChatMessage, DownloadActivity};
use ui::common;
use ui::convert_tab::{ConvertAction, ConvertTabState, ConvertTabView};
use ui::player_tab::{PlayerTabState, PlayerTabView};
use ui::settings_tab::{SettingsAction, SettingsTabState, SettingsTabView};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    /// Chat with the AI DJ. This is the main screen.
    Home,
    Player,
    /// URL / MP3 / video conversion and the job queue.
    Downloader,
    Settings,
}

/// How many recently played tracks auto DJ must not repeat.
const AUTO_DJ_NO_REPEAT: usize = 5;

/// Messages produced by background workers.
enum WorkerMessage {
    Queue(QueueEvent),
    Usage(String, String),
    ProbedModels(String, Vec<providers::ModelInfo>),
    Models(String, Vec<providers::ModelInfo>),
    ApiKey(ProviderKind, Result<crate::settings::ProviderAccount, String>),
    /// Result of re-checking Google's verification for an OAuth account:
    /// the (possibly refreshed) account and its `(notice, notice_url)`.
    GeminiNotice(crate::settings::ProviderAccount, (String, String)),
    /// Progress note of the AI chat.
    AiChatNote(String),
    /// The chat finished: the songs to download (or an error).
    AiChatDone(u64, Result<(Vec<PlannedItem>, providers::UsageInfo, String), String>),
    /// The library clean-up plan is ready.
    LibraryPlan(u64, Result<(Vec<providers::FilePlan>, providers::UsageInfo, String), String>),
    /// The clean-up plan has been applied (background).
    LibraryApplied(u64, Vec<crate::library_ops::ApplyResult>),
    /// The queue plan is ready.
    QueuePlan(u64, Result<(Vec<(String, String)>, providers::UsageInfo, String), String>),
    /// The assistant picked the next song (auto DJ).
    NextTrack(Option<String>),
    /// The radio found songs on YouTube: (label, YouTube title, url).
    RadioPicks {
        generation: u64,
        play_now: bool,
        picks: Vec<(String, String, String)>,
    },
    /// The assistant decided what has to be done with the request.
    AgentPlan(
        u64,
        Result<(Vec<providers::AgentStep>, String, String, providers::UsageInfo, String), String>,
    ),
    /// Background YouTube search (+ optional AI pick) finished for an agent step.
    AgentSearchDone {
        id: u64,
        step: providers::AgentStep,
        query: String,
        items: Vec<(String, String)>,
        remaining: Vec<providers::AgentStep>,
        context: HashMap<String, Vec<(String, String)>>,
        results: Vec<String>,
        has_async: bool,
        radio_was_on: bool,
    },
    /// Installing `yt-dlp` / `ffmpeg` finished.
    ToolInstalled(String, Result<String, String>),
    /// A YouTube thumbnail finished downloading.
    Thumbnail(String, Vec<u8>),
    /// AI music generation progress (request id, status line).
    MusicProgress(u64, String),
    /// AI music generation finished: the saved song or an error, whether
    /// to play immediately, and whether to queue it after the current song.
    MusicDone(u64, Result<music::GeneratedSong, String>, bool, bool),
    /// Music backend probe finished.
    MusicStatusChecked(music::MusicBackendStatus),
    /// Progress line of the standalone ACE Music install.
    MusicInstallProgress(String),
    /// Standalone ACE Music install finished.
    MusicInstallDone(Result<PathBuf, String>),
}

/// A song the assistant found on YouTube.
#[derive(Debug, Clone)]
struct PlannedItem {
    label: String,
    url: String,
    kind: providers::PlanKind,
    /// `Some(reason)` when the song was skipped (duplicate, not found, ...).
    skipped: Option<String>,
}

/// The model to ask `account`. `picked` may still belong to another account,
/// so it only counts when this account can use it.
fn model_for(
    account: &settings::ProviderAccount,
    picked: &str,
    models: &[providers::ModelInfo],
) -> String {
    use providers::gemini::{is_free_tier_model, DEFAULT_MODEL};
    if account.kind == "gemini" {
        return [picked, account.model.as_str()]
            .into_iter()
            .find(|m| is_free_tier_model(m))
            .unwrap_or(DEFAULT_MODEL)
            .to_string();
    }
    if models.iter().any(|m| m.id == picked) {
        return picked.to_string();
    }
    if !account.model.is_empty() {
        return account.model.clone();
    }
    models.first().map(|m| m.id.clone()).unwrap_or_default()
}

/// Does the error message mean that the OAuth token is not valid any more?
fn is_auth_error(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("401")
        || error.contains("unauthenticated")
        || error.contains("invalid authentication")
        || error.contains("unauthorized")
        || error.contains("invalid_grant")
}

/// Normalize a title so "IU - 밤편지" and "iu 밤편지" compare equal.
fn normalize_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Words that say nothing about which song a title names.
const TITLE_NOISE: &[&str] = &[
    "the", "a", "an", "of", "mv", "m", "v", "official", "music", "video", "audio", "lyrics",
    "lyric", "ft", "feat", "hd", "full", "ver", "version", "mp3", "가사", "자막", "해석",
    "발음", "한글",
];

/// The meaningful words of a title, normalized ("Leina - 선잠(utatane)" -> leina, 선잠, utatane).
fn title_words(title: &str) -> Vec<String> {
    let mut words: Vec<String> = title
        .split(|c: char| !c.is_alphanumeric())
        .map(normalize_title)
        .filter(|w| w.chars().count() >= 2 && !TITLE_NOISE.contains(&w.as_str()))
        .collect();
    words.dedup();
    words
}

/// Find the library track that `wanted` (a request or a YouTube title) names.
///
/// A single shared word is not enough: "SPYAIR - TURN ON THE RADIO" must not
/// match another SPYAIR song just because the artist name is the same.
fn match_library_track<'a>(
    tracks: &'a [library::Track],
    wanted: &str,
) -> Option<&'a library::Track> {
    let wanted_norm = normalize_title(wanted);
    if wanted_norm.chars().count() < 2 {
        return None;
    }
    let stem = |track: &library::Track| -> String {
        match track.file_name.rsplit_once('.') {
            Some((stem, ext)) if ext.len() <= 4 => stem.to_string(),
            _ => track.file_name.clone(),
        }
    };

    // 1. The whole title on one side contains the whole title on the other.
    for track in tracks {
        let title_norm = normalize_title(&track.title);
        let file_norm = normalize_title(&stem(track));
        let hit = |name: &str| {
            name.chars().count() >= 2 && (name.contains(&wanted_norm) || wanted_norm.contains(name))
        };
        if hit(&title_norm) || hit(&file_norm) {
            return Some(track);
        }
    }

    // 2. Every meaningful word of the request appears in the track's name
    //    ("염라" -> "달의하루 『염라』 MV").
    let wanted_words = title_words(wanted);
    if !wanted_words.is_empty() {
        for track in tracks {
            let haystack = format!(
                "{}{}{}",
                normalize_title(&track.title),
                normalize_title(&track.artist),
                normalize_title(&stem(track))
            );
            let hits = wanted_words
                .iter()
                .filter(|w| haystack.contains(w.as_str()))
                .count();
            // All words, or at least two that make up two thirds of them: a
            // single shared word (the artist) is never enough.
            if hits == wanted_words.len() || (hits >= 2 && hits * 3 >= wanted_words.len() * 2) {
                return Some(track);
            }
        }
    }

    // 3. Every meaningful word of the track's name appears in the request
    //    (local "Leina - 선잠" for a long YouTube title).
    for track in tracks {
        let words = title_words(&stem(track));
        if words.len() >= 2 && words.iter().all(|w| wanted_norm.contains(w.as_str())) {
            return Some(track);
        }
    }
    None
}

/// Where the radio looks for its songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RadioSource {
    /// Only songs already in the library.
    Library,
    /// New songs found on YouTube (downloaded as they come up).
    Youtube,
    /// Either: library songs are fine, new ones are fetched when needed.
    Mixed,
}

/// What the user asked the auto DJ to play ("오늘은 J-POP 위주로, 새로운 곡").
#[derive(Debug, Clone)]
struct RadioSession {
    genre: String,
    mood: String,
    artists: String,
    /// Song a "similar songs" radio is based on ("멜라"), if any.
    seed: String,
    prefer_new: bool,
    source: RadioSource,
    /// Normalized names of everything the radio already picked.
    picked: Vec<String>,
}

impl RadioSession {
    /// `None` for a plain "auto DJ on" (no conditions): the library DJ.
    fn from_step(step: &providers::AgentStep) -> Option<Self> {
        let source = match step.source.as_str() {
            "library" | "local" => Some(RadioSource::Library),
            "youtube" | "online" | "new" => Some(RadioSource::Youtube),
            "mixed" | "both" => Some(RadioSource::Mixed),
            _ => None,
        };
        let has_theme =
            !step.genre.is_empty() || !step.mood.is_empty() || !step.artists.is_empty();
        let source = source.or(if step.prefer_new {
            Some(RadioSource::Youtube)
        } else if !step.genre.is_empty() || !step.artists.is_empty() {
            Some(RadioSource::Mixed)
        } else if has_theme {
            Some(RadioSource::Mixed)
        } else {
            None
        })?;
        Some(Self {
            genre: step.genre.clone(),
            mood: step.mood.clone(),
            artists: step.artists.clone(),
            seed: String::new(),
            prefer_new: step.prefer_new,
            source,
            picked: Vec::new(),
        })
    }

    /// Short label: "J-POP · 새로운 곡".
    fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for part in [&self.genre, &self.mood, &self.artists] {
            if !part.is_empty() {
                parts.push(part.clone());
            }
        }
        if !self.seed.is_empty() && !parts.iter().any(|part| part.contains(&self.seed)) {
            parts.push(self.seed.clone());
        }
        if self.prefer_new {
            parts.push("새로운 곡".into());
        }
        if parts.is_empty() {
            "자동 DJ".into()
        } else {
            parts.join(" · ")
        }
    }

    /// Songs are fetched from YouTube (not only picked from the library).
    fn fetches_new_songs(&self) -> bool {
        self.source != RadioSource::Library
    }

    /// The request that asks the model for the next songs.
    fn recommend_request(&self, avoid: &[String], count: usize) -> String {
        let mut request = format!("다음 조건에 맞는 노래 {count}곡을 추천해줘.");
        if !self.seed.is_empty() {
            request.push_str(&format!(
                " 기준 곡: {}. 이 곡과 비슷한 느낌의 다른 곡을 추천해줘 (기준 곡 자체는 넣지 마세요).",
                self.seed
            ));
        }
        if !self.genre.is_empty() {
            request.push_str(&format!(" 장르: {}.", self.genre));
        }
        if !self.mood.is_empty() {
            request.push_str(&format!(" 분위기: {}.", self.mood));
        }
        if !self.artists.is_empty() {
            request.push_str(&format!(" 이런 가수 위주 (다른 가수도 섞어서): {}.", self.artists));
        }
        if self.prefer_new {
            request.push_str(" 유명한 곡만 반복하지 말고 다양한 가수의 곡을 골라줘.");
        }
        request.push_str(" 서로 다른 가수의 곡으로 골라줘. 실제로 존재하는 곡의 정확한 제목과 가수를 써줘.");
        request.push_str(" 포괄적인 요청(예: OST, 모음)은 피하고 구체적인 곡 제목과 가수를 써줘.");
        if !avoid.is_empty() {
            request.push_str(&format!(" 이 곡들은 제외: {}.", avoid.join(", ")));
        }
        request
    }
}

/// The extension-less name used as a similar-song seed from the player.
fn strip_media_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && ext.len() <= 4
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => name,
    }
}

/// Fill a "similar songs" radio with the named song, the current track, or
/// the last chat topic, in that order, and always look in both places.
fn prepare_similar_radio(
    radio: &mut RadioSession,
    request: &str,
    now_title: &str,
    last_topic: &str,
) {
    if !providers::precision::is_similar_request(request) {
        return;
    }
    let seed = providers::precision::similar_seed(request)
        .or_else(|| {
            let title = strip_media_extension(now_title.trim());
            if title.is_empty() {
                None
            } else {
                Some(title.to_string())
            }
        })
        .or_else(|| {
            let topic = last_topic.trim();
            if topic.is_empty() {
                None
            } else {
                Some(topic.to_string())
            }
        });
    if let Some(seed) = seed {
        radio.seed = seed.clone();
        radio.mood = format!("'{seed}'와 비슷한 느낌의 노래");
    } else if radio.mood.trim().is_empty() {
        radio.mood = "지금 듣고 있는 노래와 비슷한 느낌의 노래".into();
    }
    radio.source = RadioSource::Mixed;
}

/// Where the song a step names lives.
#[derive(Debug)]
enum Resolved {
    /// Already on disk.
    Local { path: String, title: String },
    /// Being downloaded right now.
    Downloading { job_id: usize, title: String },
    /// Found on YouTube; needs a download.
    Remote { url: String, title: String },
    NotFound(String),
}

/// The earlier result a step points at ("from": "r1").
///
/// "last" (the most recent result) is only a guess, so it is used only when
/// the step names no song of its own: `play{query:"B"}` after a search for "A"
/// must play B, not A.
fn context_item(
    context: &HashMap<String, Vec<(String, String)>>,
    from: &str,
    index: usize,
    query: &str,
) -> Option<(String, String)> {
    let mut keys = vec![from];
    if query.trim().is_empty() {
        keys.push("last");
    }
    keys.into_iter()
        .filter(|key| !key.is_empty())
        .find_map(|key| context.get(key).filter(|items| !items.is_empty()))
        .map(|items| items[index.min(items.len() - 1)].clone())
}

/// The song as a library file, or as a download that is already running.
/// `active_jobs` are (job id, url, title) of waiting/running downloads.
fn find_local_or_downloading(
    tracks: &[library::Track],
    active_jobs: &[(usize, &str, &str)],
    wanted: &str,
    url: &str,
) -> Option<Resolved> {
    if let Some(track) = match_library_track(tracks, wanted) {
        let title = if track.title.is_empty() {
            track.file_name.clone()
        } else {
            track.title.clone()
        };
        return Some(Resolved::Local { path: track.path.clone(), title });
    }
    let wanted_norm = normalize_title(wanted);
    active_jobs
        .iter()
        .find(|(_, job_url, job_title)| {
            (!url.is_empty() && *job_url == url)
                || (wanted_norm.chars().count() >= 2
                    && normalize_title(job_title).contains(&wanted_norm))
        })
        .map(|(id, _, title)| Resolved::Downloading { job_id: *id, title: title.to_string() })
}

/// Library songs whose name appears in the request ("선잠으로 노래 바꿔줘"
/// -> "Leina - 선잠"). Shown to the planner so a song name is not read as a mood.
fn library_hits(tracks: &[library::Track], request: &str) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "노래", "음악", "곡", "틀어줘", "틀어", "바꿔줘", "바꿔", "재생", "재생해줘", "지금", "바로",
        "다음", "다른", "좋은", "듣기", "자동", "계속", "알아서", "추천", "라디오", "jpop", "kpop",
        "pop", "music", "play", "song",
    ];
    let mut hits: Vec<String> = Vec::new();
    for token in request.split_whitespace() {
        let token = token.trim_matches(|c: char| !c.is_alphanumeric());
        let token = providers::trim_particle(token);
        let lower = token.to_lowercase();
        if token.chars().count() < 2 || GENERIC.contains(&lower.as_str()) {
            continue;
        }
        if let Some(track) = match_library_track(tracks, token) {
            let label = if track.title.is_empty() {
                track.file_name.clone()
            } else {
                track.title.clone()
            };
            if !hits.contains(&label) {
                hits.push(label);
            }
        }
        if hits.len() >= 3 {
            break;
        }
    }
    hits
}

/// The request asks to hear something now ("바로 틀어줘", "다른 걸로 바꿔줘").
fn wants_play_now(request: &str) -> bool {
    [
        "틀어", "재생", "바꿔", "다른", "바로", "지금", "당장", "넘겨", "스킵", "다음 곡", "켜",
        "듣기", "듣고", "추천", "비슷", "유사", "잔잔", "신나", "슬픈", "기분", "분위기",
    ]
    .iter()
    .any(|word| request.contains(word))
}

/// What a `play` step without a title should do.
#[derive(Debug, PartialEq)]
enum EmptyPlay {
    /// Play this title (taken from the request).
    Title(String),
    /// Replay / continue the current song ("틀어줘", "다시 틀어줘").
    Current,
    /// A multi-part request: guessing would play the wrong song.
    Unknown,
}

fn empty_play_title(request: &str) -> EmptyPlay {
    const FILLER: &[&str] = &[
        "다시", "그냥", "계속", "이어서", "노래", "음악", "곡", "이거", "그거", "아무거나",
        "아무", "지금", "좀", "한번", "다시한번", "틀어줘", "틀어", "재생해줘", "재생", "들려줘",
        "플레이", "play",
    ];
    let multi_part = ["그리고", "다음에", "다음 곡", "하고 ", ",", "랑 ", "이랑"]
        .iter()
        .any(|word| request.contains(word));
    let title = providers::extract_title(request);
    let useful: Vec<&str> = title
        .split_whitespace()
        .filter(|word| !FILLER.contains(word))
        .collect();
    if useful.is_empty() {
        return EmptyPlay::Current;
    }
    if multi_part {
        return EmptyPlay::Unknown;
    }
    EmptyPlay::Title(useful.join(" "))
}

/// Add a played track to the history (newest last, no duplicates, capped).
/// How many chat messages are kept between runs.
const CHAT_HISTORY_LIMIT: usize = 60;

/// The newest chat messages, for the settings file.
fn chat_to_keep(messages: &[ui::ai_tab::ChatMessage]) -> Vec<ui::ai_tab::ChatMessage> {
    let start = messages.len().saturating_sub(CHAT_HISTORY_LIMIT);
    messages[start..].to_vec()
}

fn remember_recent_play(recent: &mut Vec<String>, path: &str, max: usize) {
    if path.is_empty() {
        return;
    }
    recent.retain(|recent| recent != path);
    recent.push(path.to_string());
    if recent.len() > max {
        let drop = recent.len() - max;
        recent.drain(0..drop);
    }
}

/// Paths auto DJ must avoid: the current track plus the last `window` plays.
fn blocked_recent_paths(recent: &[String], current: &str, window: usize) -> Vec<String> {
    let mut blocked: Vec<String> = recent.iter().rev().take(window).cloned().collect();
    if !current.is_empty() {
        blocked.push(current.to_string());
    }
    blocked
}

/// The YouTube video id of a watch/short link.
pub(crate) fn video_id(url: &str) -> String {
    let from_query = |query: &str| -> String {
        for pair in query.split('&') {
            if let Some(value) = pair.strip_prefix("v=") {
                return value.to_string();
            }
        }
        String::new()
    };
    if let Some((_, query)) = url.split_once('?') {
        let id = from_query(query);
        if !id.is_empty() {
            return id;
        }
    }
    for marker in ["youtu.be/", "/shorts/", "/embed/", "/live/", "/v/"] {
        if let Some(rest) = url.split(marker).nth(1) {
            let id = rest
                .split(['?', '&', '/'])
                .next()
                .unwrap_or("")
                .to_string();
            if !id.is_empty() {
                return id;
            }
        }
    }
    String::new()
}

/// Score penalty for junk YouTube results (compilations, reactions, covers, MR,
/// slowed/nightcore, shorts, teasers, news) unless the user asked for them.
fn junk_penalty(title_lower: &str, wanted_lower: &str) -> i32 {
    const JUNK: &[(&[&str], i32)] = &[
        (&["playlist", "플레이리스트", "모음", "모음집", "연속재생", "전곡"], 60),
        (&["1시간", "2시간", "3시간", "1hour", "1 hour", "2 hour", "3 hour"], 60),
        (&["compilation", "mixtape", "megamix", "nonstop"], 50),
        (&["reaction", "리액션", "반응", "reacts to"], 55),
        (&["karaoke", "노래방", "금영", "태진", "tj", "ky"], 50),
        (&["mr", "inst", "instrumental", "반주", "off vocal", "offvocal"], 45),
        (&["nightcore", "slowed", "reverb", "sped up", "8d audio", "bass boosted"], 45),
        (&["#shorts", "shorts"], 35),
        (&["teaser", "티저", "trailer", "예고편", "preview"], 45),
        (&["뉴스", "news", "인터뷰", "interview"], 40),
        (&["cover", "커버", "불러보았다", "불러봤"], 35),
        (&["직캠", "fancam"], 30),
        (&["live", "라이브", "콘서트", "concert"], 10),
    ];
    // Short English tags count as whole words only: "Sky" is not the karaoke "KY".
    let mentions = |text: &str, words: &[&str]| {
        words.iter().any(|w| {
            if w.chars().all(|c| c.is_ascii_alphanumeric()) {
                providers::has_ascii_word(text, &[*w])
            } else {
                text.contains(w)
            }
        })
    };
    let mut penalty = 0;
    for (words, cost) in JUNK {
        if !mentions(wanted_lower, words) && mentions(title_lower, words) {
            penalty += cost;
        }
    }
    penalty
}

/// Pick the search result that matches the wanted item best.
fn pick_best_match(
    candidates: &[(String, String)],
    wanted: &str,
    kind: providers::PlanKind,
) -> Option<(String, String)> {
    let wanted_original = wanted;
    let wanted_lower = wanted.to_lowercase();
    let wanted = normalize_title(wanted);
    // For videos the first result of the query is the best guess.
    if kind == providers::PlanKind::Video {
        return candidates.first().cloned();
    }
    if wanted.is_empty() {
        return None;
    }

    let mut best_score: Option<(i32, usize)> = None;
    let mut has_match = false;
    for (idx, (title, _url)) in candidates.iter().enumerate() {
        let title_lower = title.to_lowercase();
        let normalized = normalize_title(title);
        let exact_or_sub = normalized.contains(&wanted) || wanted.contains(&normalized);
        let overlap = titles_overlap(&wanted, &normalized);
        if exact_or_sub || overlap {
            has_match = true;
        }
        let mut score: i32 = if exact_or_sub {
            100
        } else if overlap {
            40
        } else {
            0
        };
        if title_lower.contains("official") || title_lower.contains("공식") {
            score += 10;
        }
        // Slight preference for YouTube's higher ranking on ties.
        score += (candidates.len().saturating_sub(idx)).min(8) as i32;
        score -= junk_penalty(&title_lower, &wanted_lower);
        match best_score {
            None => best_score = Some((score, idx)),
            Some((cur, _)) if score > cur => best_score = Some((score, idx)),
            _ => {}
        }
    }

    // A mood/theme sentence must never fall back to an unrelated result.
    if !has_match && providers::precision::is_theme_request(wanted_original) {
        return None;
    }
    best_score.map(|(_, idx)| candidates[idx].clone())
}

/// True when two normalized titles share a fragment of at least two
/// characters (filters out totally unrelated search results).
fn titles_overlap(a: &str, b: &str) -> bool {
    if a.len() < 2 || b.len() < 2 {
        return false;
    }
    let a_chars: Vec<char> = a.chars().collect();
    for i in 0..a_chars.len().saturating_sub(1) {
        let frag: String = a_chars[i..i + 2].iter().collect();
        if b.contains(&frag) {
            return true;
        }
    }
    false
}

struct MuserApp {
    tab: Tab,
    settings: Settings,
    player: Player,
    tracks: Vec<library::Track>,
    tree: library::FolderNode,
    jobs: Vec<Job>,
    next_job_id: usize,
    worker_tx: std::sync::mpsc::Sender<WorkerMessage>,
    worker_rx: std::sync::mpsc::Receiver<WorkerMessage>,
    cancel_flags: HashMap<usize, Arc<Mutex<bool>>>,
    player_tab: PlayerTabState,
    convert_tab: ConvertTabState,
    ai_tab: AiTabState,
    settings_tab: SettingsTabState,
    update_state: UpdateState,
    update_wake: std::sync::mpsc::Sender<()>,
    update_rx: std::sync::mpsc::Receiver<UpdateState>,
    /// Start the updated program once this one has saved and closed.
    restart_into: Option<std::path::PathBuf>,
    login_handle: Option<providers::LoginHandle>,
    models_by_account: Vec<(String, Vec<providers::ModelInfo>)>,
    usage_by_account: Vec<(String, String)>,
    tool_status: deps::ToolStatus,
    installing_tool: Option<String>,
    /// Id of the running AI request (older results are ignored).
    ai_request_id: u64,
    /// When the running request started (watchdog).
    ai_busy_since: Option<Instant>,
    /// Cancel flag of the running AI music generation (kept while active).
    music_cancel: Option<Arc<AtomicBool>>,
    /// Metadata captured for the in-flight AI music generation.
    pending_music_meta: Option<crate::ui::ai_tab::GeneratedMeta>,
    /// Active continuous AI music generation session (keeps generating next tracks).
    continuous_music_spec: Option<providers::AgentStep>,
    /// Number of tracks started in the current continuous session (1-indexed).
    continuous_music_count: u32,
    /// Last seed used for AI music generation so consecutive tracks never repeat.
    last_music_seed: Option<u32>,
    /// Download jobs that should start playing as soon as they finish.
    agent_autoplay_jobs: std::collections::HashSet<usize>,
    /// Download jobs that should be added to the queue when they finish.
    agent_queue_jobs: HashMap<usize, String>,
    /// What the auto DJ plays (genre, new songs...). `None`: library DJ.
    radio: Option<RadioSession>,
    /// Labels of the songs the radio picked (so it does not repeat them).
    radio_labels: Vec<String>,
    /// A radio recommendation is being fetched.
    radio_busy: bool,
    /// Downloads of the radio's next song (played when the current one ends).
    radio_prefetch_jobs: std::collections::HashSet<usize>,
    /// Radio songs (title, URL) ready to stream next.
    radio_stream_ready: std::collections::VecDeque<(String, String)>,
    /// The current song ended while the radio was still picking: play the
    /// next pick as soon as it arrives.
    radio_waiting: bool,
    /// Songs the user asked for "next" ("이 노래 다음에 X"): auto DJ plays
    /// these before picking anything itself.
    up_next: std::collections::VecDeque<String>,
    /// Radio songs that are downloaded and ready to play next.
    radio_ready: std::collections::VecDeque<String>,
    /// Bumped when the radio changes: older recommendations are dropped.
    radio_gen: u64,
    /// Jobs started from the chat, with their display title. Used for the
    /// download indicator at the top right of the chat.
    chat_jobs: HashMap<usize, String>,
    /// Tracks that actually played recently (oldest first).
    recent_plays: Vec<String>,
    /// The track seen on the previous frame, used to detect track changes.
    last_seen_path: String,
    /// Whether the sidebar menu is expanded.
    sidebar_open: bool,
    /// YouTube video id per downloaded file path.
    video_ids: HashMap<String, String>,
    /// Raw thumbnail bytes per file path.
    thumbnail_bytes: HashMap<String, Vec<u8>>,
    /// Uploaded thumbnail textures per file path.
    thumbnail_textures: HashMap<String, egui::TextureHandle>,
    /// File paths whose thumbnail has already been requested.
    thumbnail_requested: std::collections::HashSet<String>,
    toast: Option<(String, bool, Instant)>,
    /// Fingerprint of the music folder at the last reload.
    library_signature: (usize, usize, u64),
    /// Was the window focused last frame (to notice changes made outside).
    window_focused: bool,
    /// Last time the settings were written while the app runs.
    last_autosave: Instant,
    /// Song lengths for the list (read in the background).
    song_lengths: song_lengths::SongLengths,
    /// Keyboard media keys, while they are switched on.
    media_keys: Option<media_keys::MediaKeys>,
    /// The media key setting the keys were last set up for.
    media_keys_for: Option<bool>,
}

impl MuserApp {
    fn new(settings: Settings) -> Result<Self, String> {
        let saved_chat = settings.chat_history.clone();
        let player = Player::new()?;
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        let (update_wake, update_rx) = updater::start();
        let tracks = library::scan(&settings.audio_root());
        let tree = library::build_tree_with_dirs(
            &settings.audio_root(),
            &tracks,
            &folders::list_dirs(&settings.audio_root()),
        );

        // Allows starting on a specific tab (useful for testing / shortcuts).
        let tab_env = std::env::var("MUSER_TAB")
            .or_else(|_| std::env::var("Y2MP3_TAB"))
            .unwrap_or_default();
        let tab = match tab_env.as_str() {
            "player" => Tab::Player,
            "convert" | "downloader" | "downloads" => Tab::Downloader,
            "settings" => Tab::Settings,
            // "ai", "home", "chat", "download" and anything else start on Home.
            _ => Tab::Home,
        };
        let recent_plays = settings.recent_plays.clone();

        // Check the download tools before the settings are moved into the app.
        let tool_status = deps::status(&settings.ytdlp_path, &settings.ffmpeg_path);

        let mut app = Self {
            tab,
            settings,
            player,
            tracks,
            tree,
            jobs: Vec::new(),
            next_job_id: 1,
            worker_tx,
            worker_rx,
            cancel_flags: HashMap::new(),
            player_tab: PlayerTabState::default(),
            convert_tab: ConvertTabState::default(),
            ai_tab: AiTabState {
                messages: saved_chat,
                ..AiTabState::default()
            },
            settings_tab: SettingsTabState::default(),
            update_wake,
            update_rx,
            restart_into: None,
            update_state: UpdateState {
                current_version: updater::current_version(),
                ..Default::default()
            },
            login_handle: None,
            models_by_account: Vec::new(),
            usage_by_account: Vec::new(),
            tool_status,
            installing_tool: None,
            ai_request_id: 0,
            ai_busy_since: None,
            music_cancel: None,
            pending_music_meta: None,
            continuous_music_spec: None,
            continuous_music_count: 0,
            last_music_seed: None,
            agent_autoplay_jobs: std::collections::HashSet::new(),
            agent_queue_jobs: HashMap::new(),
            radio: None,
            radio_labels: Vec::new(),
            radio_busy: false,
            radio_prefetch_jobs: std::collections::HashSet::new(),
            radio_stream_ready: std::collections::VecDeque::new(),
            radio_waiting: false,
            up_next: std::collections::VecDeque::new(),
            radio_ready: std::collections::VecDeque::new(),
            radio_gen: 0,
            chat_jobs: HashMap::new(),
            recent_plays,
            last_seen_path: String::new(),
            sidebar_open: true,
            video_ids: HashMap::new(),
            thumbnail_bytes: HashMap::new(),
            thumbnail_textures: HashMap::new(),
            library_signature: (0, 0, 0),
            window_focused: true,
            last_autosave: Instant::now(),
            song_lengths: song_lengths::SongLengths::load(),
            media_keys: None,
            media_keys_for: None,
            thumbnail_requested: std::collections::HashSet::new(),
            toast: None,
        };

        // A ChatGPT token lasts an hour: renew it before asking for the models.
        app.refresh_expiring_tokens();
        // Restore the model list for already signed-in accounts.
        app.refresh_models();
        // The library root starts expanded.
        app.expand_root();
        app.library_signature = library::signature(&app.settings.audio_root());
        app.restore_session();
        // Fetch the quota of the default account in the background so the
        // settings tab shows it right away.
        if let Some(account) = app.settings.default_account().cloned() {
            app.refresh_usage(&account.id);
        }
        Ok(app)
    }

    fn show_toast(&mut self, message: &str, error: bool) {
        self.toast = Some((message.to_string(), error, Instant::now()));
    }

    fn reload_library(&mut self) {
        self.tracks = library::scan(&self.settings.audio_root());
        self.tree = library::build_tree_with_dirs(
            &self.settings.audio_root(),
            &self.tracks,
            &folders::list_dirs(&self.settings.audio_root()),
        );
        self.library_signature = library::signature(&self.settings.audio_root());
        self.expand_root();
        self.song_lengths.request(&self.tracks);
        self.player_tab.lengths = self.song_lengths.seconds.clone();
    }

    /// Bring back volume, play order, repeat, the last folder and the last
    /// song (paused where it was) from the previous run.
    fn restore_session(&mut self) {
        self.player.set_volume(self.settings.volume);
        self.player.set_skip_sponsors(self.settings.skip_sponsors);
        if !self.settings.playback_modes_saved {
            // The stored value is the old default, not a choice.
            self.settings.order_mode = "normal".into();
            self.settings.repeat_mode = "play-through".into();
        }
        self.player.set_order_mode(match self.settings.order_mode.as_str() {
            "shuffle" => player::OrderMode::Shuffle,
            _ => player::OrderMode::Normal,
        });
        self.player.set_repeat_mode(match self.settings.repeat_mode.as_str() {
            "repeat-one" => player::RepeatMode::RepeatOne,
            "play-through" => player::RepeatMode::PlayThrough,
            "repeat-queue" => player::RepeatMode::RepeatQueue,
            _ => player::RepeatMode::StopCurrent,
        });
        let folder = self.settings.last_folder.clone();
        if ui::player_tab::is_smart_scope(&folder)
            || (!folder.is_empty() && std::path::Path::new(&folder).is_dir())
        {
            self.player_tab.scope = folder;
        }
        self.player_tab.favorites = self.settings.favorites.iter().cloned().collect();
        self.player_tab.play_counts = self
            .settings
            .play_counts
            .iter()
            .map(|(p, n)| (p.clone(), *n))
            .collect();
        self.player_tab.recent = self.recent_plays.clone();
        self.player_tab.media_keys = self.settings.media_keys;
        let last = self.settings.last_track_path.clone();
        if !last.is_empty()
            && !last.starts_with("http")
            && self.tracks.iter().any(|t| t.path == last)
        {
            let position = Duration::from_secs_f64(self.settings.last_position.max(0.0));
            let _ = self.player.load_paused(&last, position);
        }
    }

    /// Write what the next run should start from.
    fn save_session(&mut self) {
        self.settings.volume = self.player.volume();
        let current = self.player.current_path().to_string();
        if current.starts_with("http") {
            self.settings.last_track_path.clear();
            self.settings.last_position = 0.0;
        } else {
            self.settings.last_track_path = current;
            self.settings.last_position = self.player.position().as_secs_f64();
        }
        self.settings.order_mode = match self.player.order_mode() {
            player::OrderMode::Shuffle => "shuffle",
            player::OrderMode::Normal => "normal",
        }
        .into();
        self.settings.repeat_mode = match self.player.repeat_mode() {
            player::RepeatMode::RepeatOne => "repeat-one",
            player::RepeatMode::PlayThrough => "play-through",
            player::RepeatMode::RepeatQueue => "repeat-queue",
            player::RepeatMode::StopCurrent => "stop-current",
        }
        .into();
        self.settings.last_folder = self.player_tab.scope.clone();
        self.settings.playback_modes_saved = true;
        self.settings.recent_plays = self.recent_plays.clone();
        self.settings.chat_history = chat_to_keep(&self.ai_tab.messages);
        self.settings.favorites = self.player_tab.favorites.iter().cloned().collect();
        self.settings.play_counts = self
            .player_tab
            .play_counts
            .iter()
            .map(|(p, n)| (p.clone(), *n))
            .collect();
        self.settings.media_keys = self.player_tab.media_keys;
        let _ = self.settings.save();
        self.song_lengths.save(&self.tracks);
    }

    /// Switch the media keys on or off to match the setting.
    /// Switch between the dark and the light theme and remember it.
    fn set_light_theme(&mut self, ctx: &egui::Context, light: bool) {
        self.settings.light_theme = light;
        common::set_light(ctx, light);
        let _ = self.settings.save();
    }

    fn sync_media_keys(&mut self, ctx: &egui::Context) {
        let wanted = self.player_tab.media_keys;
        if self.media_keys_for != Some(wanted) {
            self.media_keys_for = Some(wanted);
            // Dropping the old one gives the keys back to Windows.
            self.media_keys = None;
            if wanted {
                self.media_keys = media_keys::start(ctx.clone());
            }
            self.player_tab.media_keys_active =
                self.media_keys.as_ref().map(|k| k.registered).unwrap_or(0);
        }
        let presses = self.media_keys.as_ref().map(|k| k.poll()).unwrap_or_default();
        for key in presses {
            match key {
                media_keys::MediaKey::PlayPause => {
                    if self.player.current_path().is_empty() {
                        self.step_queue(true);
                    } else {
                        self.player.toggle();
                    }
                }
                media_keys::MediaKey::Next => self.step_queue(true),
                media_keys::MediaKey::Previous => self.step_queue(false),
                media_keys::MediaKey::Stop => self.player.pause(),
            }
        }
    }

    /// Keyboard shortcuts for the player (not while typing).
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.player_tab.dialog.is_some() {
            return;
        }
        use egui::{Key, Modifiers};
        let ctrl_f = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F));
        if ctrl_f {
            self.tab = Tab::Player;
            self.player_tab.focus_search = true;
            return;
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        let (space, left, right, prev, next, up, down) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Space),
                i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                i.consume_key(Modifiers::NONE, Key::ArrowRight),
                i.consume_key(Modifiers::COMMAND, Key::ArrowLeft),
                i.consume_key(Modifiers::COMMAND, Key::ArrowRight),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        });
        if space {
            if self.player.current_path().is_empty() {
                self.step_queue(true);
            } else {
                self.player.toggle();
            }
        }
        if left {
            self.player.seek_by(-5.0);
        }
        if right {
            self.player.seek_by(5.0);
        }
        if prev {
            self.step_queue(false);
        }
        if next {
            self.step_queue(true);
        }
        if up || down {
            let delta = if up { 0.05 } else { -0.05 };
            let volume = (self.player.volume() + delta).clamp(0.0, 1.0);
            self.player.set_volume(volume);
            self.show_toast(&format!("볼륨 {}%", (volume * 100.0).round()), false);
        }
    }

    /// A song ended (auto DJ off): follow the repeat choice.
    fn on_song_finished(&mut self) {
        // Songs asked for "next" (by the assistant) come first.
        while let Some(path) = self.up_next.pop_front() {
            if !std::path::Path::new(&path).exists() {
                continue;
            }
            if let Err(e) = self.player.play_file(&path) {
                self.player_tab.status = format!("재생할 수 없습니다: {e}");
                continue;
            }
            return;
        }
        let current = self.player.current_path().to_string();
        if current.is_empty() || current.starts_with("http") {
            return;
        }
        match self.player.repeat_mode() {
            player::RepeatMode::StopCurrent => self.player.stop(),
            player::RepeatMode::RepeatOne => {
                if let Err(e) = self.player.play_file(&current) {
                    self.player_tab.status = format!("재생할 수 없습니다: {e}");
                }
            }
            player::RepeatMode::PlayThrough | player::RepeatMode::RepeatQueue => {
                let wrap = self.player.repeat_mode() == player::RepeatMode::RepeatQueue;
                let queue = if self.player_tab.queue.is_empty() {
                    self.tracks.clone()
                } else {
                    self.player_tab.queue.clone()
                };
                let audio_root = self.settings.audio_root();
                let mut view = PlayerTabView {
                    tracks: &self.tracks,
                    tree: &self.tree,
                    player: &mut self.player,
                    state: &mut self.player_tab,
                    queue,
                    on_open_folder: &audio_root,
                    thumbnail_bytes: None,
                    thumbnail_textures: None,
                };
                if !wrap && view.at_end_of_queue() {
                    view.state.shuffle_history.clear();
                    view.state.status = "재생 목록을 끝까지 들었어요.".into();
                    view.player.stop();
                    return;
                }
                view.play_next();
            }
        }
    }

    /// Next / previous song of the current queue.
    fn step_queue(&mut self, forward: bool) {
        // A song reserved as "next" goes first, like when a song ends.
        while forward && !self.up_next.is_empty() {
            let path = self.up_next.pop_front().unwrap_or_default();
            if self.player.play_file(&path).is_ok() {
                self.maybe_schedule_continuous_music(false);
                return;
            }
        }
        let queue = if self.player_tab.queue.is_empty() {
            self.tracks.clone()
        } else {
            self.player_tab.queue.clone()
        };
        let audio_root = self.settings.audio_root();
        let mut view = PlayerTabView {
            tracks: &self.tracks,
            tree: &self.tree,
            player: &mut self.player,
            state: &mut self.player_tab,
            queue,
            on_open_folder: &audio_root,
            thumbnail_bytes: None,
            thumbnail_textures: None,
        };
        if forward {
            view.play_next();
        } else {
            view.play_previous();
        }
    }

    /// Reload the library when files changed outside the app (Explorer),
    /// checked when the window gets the focus back.
    fn refresh_if_changed(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        let regained = focused && !self.window_focused;
        self.window_focused = focused;
        if !regained {
            return;
        }
        let signature = library::signature(&self.settings.audio_root());
        if signature != self.library_signature {
            self.reload_library();
        }
    }

    /// Carry out a folder change asked for on the player tab.
    fn handle_player_action(&mut self, action: ui::player_tab::PlayerAction) {
        use ui::player_tab::PlayerAction;
        let root = self.settings.audio_root();
        match action {
            PlayerAction::Refresh => {
                self.reload_library();
                self.show_toast("음악 폴더를 다시 읽었어요.", false);
            }
            PlayerAction::ImportFiles { paths, target } => {
                let report = folders::import_files(&paths, &target);
                if !report.copied.is_empty() {
                    self.reload_library();
                }
                let name = if folders::same_path(&target, &root) {
                    "내 음악".to_string()
                } else {
                    folders::base_name(&target)
                };
                let mut message = if report.copied.is_empty() {
                    "넣을 수 있는 곡이 없었어요.".to_string()
                } else {
                    format!("{}곡을 '{name}'에 넣었어요.", report.copied.len())
                };
                if report.skipped > 0 {
                    message.push_str(&format!(" 곡이 아닌 파일 {}개는 건너뛰었어요.", report.skipped));
                }
                if let Some((file, error)) = report.failed.first() {
                    message.push_str(&format!(
                        " {}개는 복사하지 못했어요 ({}: {error}).",
                        report.failed.len(),
                        folders::base_name(file)
                    ));
                }
                let error = report.copied.is_empty() || !report.failed.is_empty();
                self.show_toast(&message, error);
            }
            PlayerAction::OpenFolder(path) => {
                if let Err(e) = open::that(&path) {
                    self.show_toast(&format!("폴더를 열 수 없습니다: {e}"), true);
                }
            }
            PlayerAction::RevealFile(path) => {
                let parent = folders::parent_dir(&path);
                if let Err(e) = open::that(&parent) {
                    self.show_toast(&format!("폴더를 열 수 없습니다: {e}"), true);
                }
            }
            PlayerAction::CreateFolder { parent, name } => {
                match folders::create_folder(&parent, &name) {
                    Ok(path) => {
                        self.reload_library();
                        if !self.player_tab.expanded.iter().any(|p| folders::same_path(p, &parent)) {
                            self.player_tab.expanded.push(parent.clone());
                        }
                        // Songs ticked before "new folder" in the move dialog
                        // go straight into the new folder.
                        self.player_tab.scope = path;
                        self.show_toast(&format!("'{name}' 폴더를 만들었어요."), false);
                    }
                    Err(e) => self.show_toast(&e, true),
                }
            }
            PlayerAction::RenameFolder { path, name } => {
                let released = self.release_if_inside(&[path.clone()]);
                match folders::rename_folder(&path, &name) {
                    Ok(new_path) => {
                        let (old, new) = (path.clone(), new_path.clone());
                        self.player_tab.remap_paths(&|p: &str| folders::remap(p, &old, &new));
                        self.resume_released(released, &|p: &str| folders::remap(p, &old, &new));
                        self.reload_library();
                        self.show_toast(&format!("폴더 이름을 '{name}'(으)로 바꿨어요."), false);
                    }
                    Err(e) => {
                        self.resume_released(released, &|p: &str| p.to_string());
                        self.show_toast(&e, true);
                    }
                }
            }
            PlayerAction::DeleteFolder { path } => {
                let released = self.release_if_inside(&[path.clone()]);
                match folders::delete_folder(&path) {
                    Ok(report) => {
                        let moved = report.moved.clone();
                        let map = move |p: &str| {
                            moved
                                .iter()
                                .find(|(from, _)| folders::same_path(from, p))
                                .map(|(_, to)| to.clone())
                                .unwrap_or_else(|| p.to_string())
                        };
                        self.player_tab.remap_paths(&map);
                        self.resume_released(released, &map);
                        if folders::is_inside(&self.player_tab.scope, &path) {
                            self.player_tab.scope = folders::parent_dir(&path);
                            if folders::same_path(&self.player_tab.scope, &root) {
                                self.player_tab.scope.clear();
                            }
                        }
                        self.reload_library();
                        let message = if report.moved.is_empty() {
                            "폴더를 지웠어요.".to_string()
                        } else {
                            format!("폴더를 지우고 {}곡을 위 폴더로 옮겼어요.", report.moved.len())
                        };
                        self.show_toast(&message, false);
                    }
                    Err(e) => {
                        self.resume_released(released, &|p: &str| p.to_string());
                        self.show_toast(&e, true);
                    }
                }
            }
            PlayerAction::MoveTracks { paths, target } => {
                let released = self.release_if_inside(&paths);
                let report = folders::move_files(&paths, &target);
                let moved = report.moved.clone();
                let map = move |p: &str| {
                    moved
                        .iter()
                        .find(|(from, _)| folders::same_path(from, p))
                        .map(|(_, to)| to.clone())
                        .unwrap_or_else(|| p.to_string())
                };
                self.player_tab.remap_paths(&map);
                self.resume_released(released, &map);
                self.player_tab.checked.clear();
                self.reload_library();
                let name = if folders::same_path(&target, &root) {
                    "음악 폴더".to_string()
                } else {
                    folders::base_name(&target)
                };
                let mut message = format!("{}곡을 '{name}'(으)로 옮겼어요.", report.moved.len());
                if report.skipped > 0 {
                    message.push_str(&format!(" 이미 그 폴더에 있는 {}곡은 그대로 뒀어요.", report.skipped));
                }
                let error = !report.failed.is_empty();
                if error {
                    message.push_str(&format!(" {}곡은 옮기지 못했어요: {}", report.failed.len(), report.failed[0].1));
                }
                self.show_toast(&message, error);
            }
            PlayerAction::RenameTrack { path, name } => {
                let released = self.release_if_inside(&[path.clone()]);
                match folders::rename_file(&path, &name) {
                    Ok(new_path) => {
                        let (old, new) = (path.clone(), new_path.clone());
                        let map = move |p: &str| {
                            if folders::same_path(p, &old) {
                                new.clone()
                            } else {
                                p.to_string()
                            }
                        };
                        self.player_tab.remap_paths(&map);
                        self.resume_released(released, &map);
                        self.reload_library();
                        self.show_toast(&format!("곡 이름을 '{name}'(으)로 바꿨어요."), false);
                    }
                    Err(e) => {
                        self.resume_released(released, &|p: &str| p.to_string());
                        self.show_toast(&e, true);
                    }
                }
            }
            PlayerAction::DeleteTracks { paths } => {
                let released = self.release_if_inside(&paths);
                let (sent, failed) = folders::trash_files(&paths);
                match released {
                    Some((path, position, playing))
                        if !sent.iter().any(|p| folders::same_path(p, &path)) =>
                    {
                        self.player.resume_file(&path, position, playing);
                    }
                    Some(_) => self.player.stop(),
                    None => {}
                }
                self.player_tab.forget_paths(&sent);
                self.reload_library();
                if failed.is_empty() {
                    self.show_toast(&format!("{}곡을 휴지통으로 보냈어요.", sent.len()), false);
                } else {
                    self.show_toast(
                        &format!(
                            "{}곡을 휴지통으로 보냈고, {}곡은 못 보냈어요: {}",
                            sent.len(),
                            failed.len(),
                            failed[0].1
                        ),
                        true,
                    );
                }
            }
            PlayerAction::SplitByArtist { path, plan } => {
                let sources: Vec<String> = plan.iter().map(|(p, _)| p.clone()).collect();
                let released = self.release_if_inside(&sources);
                let report = folders::apply_split(&path, &plan);
                let moved = report.moved.clone();
                let map = move |p: &str| {
                    moved
                        .iter()
                        .find(|(from, _)| folders::same_path(from, p))
                        .map(|(_, to)| to.clone())
                        .unwrap_or_else(|| p.to_string())
                };
                self.player_tab.remap_paths(&map);
                self.resume_released(released, &map);
                if !self.player_tab.expanded.iter().any(|p| folders::same_path(p, &path)) {
                    self.player_tab.expanded.push(path.clone());
                }
                self.reload_library();
                let error = !report.failed.is_empty();
                let mut message = format!("{}곡을 가수별 폴더로 나눴어요.", report.moved.len());
                if error {
                    message.push_str(&format!(" {}곡은 옮기지 못했어요.", report.failed.len()));
                }
                self.show_toast(&message, error);
            }
        }
    }

    /// Close the playing file when it is one of `paths` (or inside one of
    /// them), so Windows lets it move.
    fn release_if_inside(&mut self, paths: &[String]) -> Option<(String, Duration, bool)> {
        let current = self.player.current_path().to_string();
        if current.is_empty() || !paths.iter().any(|p| folders::is_inside(&current, p)) {
            return None;
        }
        self.player.release_file()
    }

    fn resume_released(
        &mut self,
        released: Option<(String, Duration, bool)>,
        map: &dyn Fn(&str) -> String,
    ) {
        if let Some((path, position, playing)) = released {
            self.player.resume_file(&map(&path), position, playing);
        }
    }

    /// Make sure the library root is expanded (the user can still collapse it).
    fn expand_root(&mut self) {
        let root = self.tree.path.clone();
        if root.is_empty() {
            return;
        }
        let expanded = &mut self.player_tab.expanded;
        expanded.retain(|path| path != &root);
        expanded.insert(0, root);
    }

    fn deps_ready(&self) -> bool {
        // yt-dlp is mandatory; an outdated one fails with HTTP 403.
        self.tool_status.ytdlp_version.is_some() && !self.tool_status.ytdlp_outdated
    }

    /// Download `yt-dlp` / `ffmpeg` in the background.
    fn install_tool(&mut self, what: &'static str) {
        if self.installing_tool.is_some() {
            return;
        }
        self.installing_tool = Some(what.to_string());
        self.show_toast(&format!("{what} 을(를) 설치합니다..."), false);
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = match what {
                "ffmpeg" => deps::install_ffmpeg(),
                _ => deps::install_ytdlp(),
            };
            let _ = tx.send(WorkerMessage::ToolInstalled(what.to_string(), result));
        });
    }

    /// Probe ComfyUI and the standalone ACE Music backend in the background.
    fn check_music_status(&mut self) {
        if self.settings_tab.music_checking {
            return;
        }
        self.settings_tab.music_checking = true;
        let config = music::MusicConfig::from_settings(&self.settings);
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let status = music::check_status(&config);
            let _ = tx.send(WorkerMessage::MusicStatusChecked(status));
        });
    }

    /// Download and install the standalone ACE Music backend.
    fn install_ace_music(&mut self) {
        if self.settings_tab.installing_music {
            return;
        }
        self.settings_tab.installing_music = true;
        self.settings_tab.music_message.clear();
        self.settings_tab.music_progress = "ACE Music 설치를 준비하는 중...".into();
        let tx = self.worker_tx.clone();
        let progress_tx = tx.clone();
        std::thread::spawn(move || {
            let progress = move |line: String| {
                let _ = progress_tx.send(WorkerMessage::MusicInstallProgress(line));
            };
            let cancel = AtomicBool::new(false);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                music::install_ace_standalone(&progress, &cancel)
            }))
            .unwrap_or_else(|_| Err("ACE Music 설치 중 오류가 발생했습니다.".to_string()));
            let _ = tx.send(WorkerMessage::MusicInstallDone(result));
        });
    }

    /// Generate an AI song in the background (ComfyUI first, ACE Music fallback).
    fn start_music_generation(&mut self, step: &providers::AgentStep) {
        if self.music_cancel.is_some() {
            return;
        }
        let duration = if step.seconds > 0.0 {
            step.seconds
        } else {
            music::DEFAULT_DURATION
        };
        let seed = music::fresh_seed(self.last_music_seed);
        self.last_music_seed = Some(seed);
        let request = music::SongRequest {
            caption: step.query.clone(),
            lyrics: if step.lyrics.trim().is_empty() {
                None
            } else {
                Some(step.lyrics.clone())
            },
            title: if step.title.trim().is_empty() {
                None
            } else {
                Some(step.title.clone())
            },
            duration,
            seed: Some(seed),
        };
        logging::append(
            "music",
            format!(
                "start caption='{}' lyrics_chars={} title='{}' duration={:.0}s seed={} autoplay={}",
                request.caption,
                request.lyrics.as_ref().map(|s| s.chars().count()).unwrap_or(0),
                request.title.clone().unwrap_or_default(),
                request.duration,
                seed,
                step.autoplay
            ),
        );
        let config = music::MusicConfig::from_settings(&self.settings);
        let autoplay = step.autoplay;
        let queue_next = step.queue_next;
        let tx = self.worker_tx.clone();
        let id = self.next_request_id();
        let cancel = Arc::new(AtomicBool::new(false));
        self.music_cancel = Some(cancel.clone());
        self.pending_music_meta = Some(crate::ui::ai_tab::GeneratedMeta {
            path: String::new(),
            title: request.title.clone().unwrap_or_default(),
            caption: request.caption.clone(),
            lyrics: request.lyrics.clone().unwrap_or_default(),
            duration: request.duration,
        });
        self.ai_tab.busy = true;
        self.ai_busy_since = Some(Instant::now());
        self.ai_tab.status = "음악을 생성하는 중...".into();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress = move |line: String| {
                let _ = progress_tx.send(WorkerMessage::MusicProgress(id, line));
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                music::generate(&request, &config, &progress, &cancel)
            }))
            .unwrap_or_else(|_| Err("음악 생성 중 오류가 발생했습니다.".to_string()));
            let _ = tx.send(WorkerMessage::MusicDone(id, result, autoplay, queue_next));
        });
    }

    /// Schedule the next track for continuous AI music mode with light variation
    /// so consecutive tracks do not clone the exact same title, vibe, or lyrics.
    fn maybe_schedule_continuous_music(&mut self, autoplay: bool) {
        const VARIATIONS: &[&str] = &[
            "gentle melodic variation",
            "warm acoustic texture variation",
            "softer ambient layer variation",
            "subtle rhythmic shift variation",
            "rich atmospheric progression",
        ];
        if self.music_cancel.is_some() || !self.up_next.is_empty() {
            return;
        }
        let Some(mut next_spec) = self.continuous_music_spec.clone() else {
            return;
        };
        self.continuous_music_count = self.continuous_music_count.saturating_add(1).max(2);
        let track_num = self.continuous_music_count;
        let base_title = if next_spec.title.trim().is_empty() {
            music::default_title(&next_spec.query)
        } else {
            next_spec.title.trim().to_string()
        };
        next_spec.title = format!("{base_title} #{track_num}");
        let variation = VARIATIONS[(track_num as usize) % VARIATIONS.len()];
        next_spec.query = format!("{}, {}", next_spec.query.trim(), variation);
        // Avoid repeating the exact same drafted lyrics verbatim on subsequent tracks.
        if !next_spec.lyrics.trim().is_empty() {
            next_spec.lyrics.clear();
        }
        next_spec.autoplay = autoplay;
        next_spec.queue_next = !autoplay;
        self.start_music_generation(&next_spec);
    }

    /// Returns true for transient network/timeout errors worth retrying once.
    fn is_transient_ai_error(err: &str) -> bool {
        let lower = err.to_lowercase();
        [
            "timeout", "timed out", "시간", "연결", "network", "connection",
            "502", "503", "504", "429", "일시적", "temporary", "reset", "eof",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    }

    /// Plan a music generation request locally (no AI account or model failure).
    ///
    /// Returns true when the request was a song-creation request and generation
    /// has been started.
    fn plan_music_locally(&mut self, prompt: &str, fallback_reason: Option<&str>) -> bool {
        if !providers::is_music_generation_request(prompt) {
            return false;
        }
        let mut steps: Vec<providers::AgentStep> = Vec::new();
        providers::apply_intent_fallback(prompt, &mut steps);
        providers::precision::enforce(prompt, &mut steps);
        if !steps
            .iter()
            .any(|step| step.kind == providers::AgentStepKind::GenerateMusic)
        {
            return false;
        }
        for step in steps.iter_mut() {
            providers::fill_local_lyrics(step, prompt);
        }
        self.ai_tab.last_prompt = prompt.to_string();
        let (reply, thinking) = match fallback_reason {
            Some(reason) => {
                self.ai_tab.status = format!("AI 실패로 로컬 규칙 전환: {reason}");
                (
                    format!("AI 연결 오류로 로컬 규칙으로 전환해 음악을 생성합니다. ({reason})"),
                    format!(
                        "AI 응답 실패로 로컬 규칙으로 폴백했습니다.\n원인: {reason}\n로컬 음악 생성 요청으로 판단해 AI 생성 도구를 실행했습니다."
                    ),
                )
            }
            None => (
                "로컬 음악 생성 규칙으로 실행합니다.".to_string(),
                "로컬 음악 생성 요청으로 판단해 AI 생성 도구를 실행했습니다.".to_string(),
            ),
        };
        self.run_agent_plan(steps, reply, thinking);
        true
    }

    /// The provider the AI downloader uses automatically.
    ///
    /// Whichever account is signed in (default account first) is used, so a
    /// Codex login talks to Codex and a Gemini login talks to Gemini.
    fn active_ai_account(&self) -> Option<crate::settings::ProviderAccount> {
        self.settings
            .default_account()
            .filter(|account| account.is_logged_in())
            .cloned()
            .or_else(|| {
                self.settings
                    .accounts
                    .iter()
                    .find(|a| a.is_logged_in())
                    .cloned()
            })
    }

    /// Use this account from now on, in the chat as well as in the settings.
    fn use_account(&mut self, id: String) {
        self.ai_tab.selected_account = id.clone();
        self.ai_tab.selected_model.clear();
        self.settings.default_account_id = id;
        self.save();
    }

    /// The model to ask: the one picked in the chat, otherwise the account's
    /// saved model or its default.
    fn chosen_model(&self, account: &settings::ProviderAccount) -> String {
        let models = self
            .models_by_account
            .iter()
            .find(|(id, _)| id == &account.id)
            .map(|(_, list)| list.as_slice())
            .unwrap_or_default();
        model_for(account, &self.ai_tab.selected_model, models)
    }

    fn start_jobs(&mut self, urls: &[String], mode: JobMode) {
        let items: Vec<(String, JobMode)> = urls.iter().map(|url| (url.clone(), mode)).collect();
        self.start_job_list(&items);
    }

    /// Queue downloads where every item decides on its own (audio / video).
    fn start_job_list(&mut self, items: &[(String, JobMode)]) {
        self.start_job_list_to(items, "");
    }

    /// Like [`Self::start_job_list`], saving MP3s in `folder` (relative to
    /// the music folder, "" = the music folder itself).
    fn start_job_list_to(&mut self, items: &[(String, JobMode)], folder: &str) {
        let Some(ytdlp) = converter::ytdlp_path(&self.settings.ytdlp_path) else {
            self.show_toast("yt-dlp 를 찾을 수 없습니다.", true);
            return;
        };
        let ffmpeg = converter::ffmpeg_path(&self.settings.ffmpeg_path);

        let mut skipped = 0usize;
        for (url, mode) in items {
            let save_path = match mode {
                JobMode::Audio if !folder.is_empty() => {
                    let dir = std::path::Path::new(&self.settings.audio_root()).join(folder);
                    if std::fs::create_dir_all(&dir).is_ok() {
                        dir.to_string_lossy().to_string()
                    } else {
                        self.settings.audio_root()
                    }
                }
                JobMode::Audio => self.settings.audio_root(),
                JobMode::Video => self.settings.video_root(),
            };
            let options = JobOptions {
                mode: *mode,
                quality: self.convert_tab.quality.clone(),
                format: self.convert_tab.format.clone(),
                video_quality: self.convert_tab.video_quality.clone(),
                video_format: self.convert_tab.video_format.clone(),
                save_path,
            };

            // The same address already waiting or running: don't fetch it twice.
            if self.jobs.iter().any(|j| {
                j.url == *url && matches!(j.status, JobStatus::Waiting | JobStatus::Running)
            }) {
                skipped += 1;
                continue;
            }
            let id = self.next_job_id;
            self.next_job_id += 1;
            self.jobs.push(Job {
                id,
                url: url.clone(),
                title: url.clone(),
                status: JobStatus::Waiting,
                percent: 0.0,
                eta: String::new(),
                file_path: String::new(),
                options: options.clone(),
            });
            self.spawn_job(id, url, options, &ytdlp, ffmpeg.clone());
        }
        if skipped > 0 {
            self.show_toast(&format!("이미 받는 중인 주소 {skipped}개는 건너뛰었어요."), false);
        }
    }

    /// Drop done, failed and cancelled jobs. Running and waiting jobs keep
    /// going and can still be cancelled.
    fn clear_finished_jobs(&mut self) {
        let finished: Vec<usize> = self
            .jobs
            .iter()
            .filter(|j| {
                matches!(j.status, JobStatus::Done | JobStatus::Error(_) | JobStatus::Cancelled)
            })
            .map(|j| j.id)
            .collect();
        self.jobs.retain(|j| !finished.contains(&j.id));
        for id in finished {
            self.cancel_flags.remove(&id);
            self.chat_jobs.remove(&id);
        }
    }

    /// Run a failed or cancelled job again, with the options it had.
    fn retry_job(&mut self, id: usize) {
        let Some(ytdlp) = converter::ytdlp_path(&self.settings.ytdlp_path) else {
            self.show_toast("yt-dlp 를 찾을 수 없습니다.", true);
            return;
        };
        let ffmpeg = converter::ffmpeg_path(&self.settings.ffmpeg_path);
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        if !matches!(job.status, JobStatus::Error(_) | JobStatus::Cancelled) {
            return;
        }
        job.status = JobStatus::Waiting;
        job.percent = 0.0;
        job.eta.clear();
        let url = job.url.clone();
        let options = job.options.clone();
        self.spawn_job(id, &url, options, &ytdlp, ffmpeg);
    }

    /// Start the worker thread for one queued job.
    fn spawn_job(
        &mut self,
        id: usize,
        url: &str,
        options: JobOptions,
        ytdlp: &std::path::Path,
        ffmpeg: Option<std::path::PathBuf>,
    ) {
        {
            let cancel = Arc::new(Mutex::new(false));
            self.cancel_flags.insert(id, cancel.clone());
            let tx = self.worker_tx.clone();
            let url = url.to_string();
            let ytdlp = ytdlp.to_path_buf();
            std::thread::spawn(move || {
                let (job_tx, job_rx) = std::sync::mpsc::channel::<QueueEvent>();
                let worker = tx.clone();
                let forwarder = std::thread::spawn(move || {
                    while let Ok(event) = job_rx.recv() {
                        if worker.send(WorkerMessage::Queue(event)).is_err() {
                            break;
                        }
                    }
                });
                converter::run_job(
                    id,
                    &url,
                    &options,
                    &ytdlp,
                    ffmpeg.as_deref(),
                    job_tx.clone(),
                    cancel,
                );
                drop(job_tx);
                let _ = forwarder.join();
            });
        }
    }

    fn poll_workers(&mut self) {
        while let Ok(message) = self.worker_rx.try_recv() {
            match message {
                WorkerMessage::Queue(event) => {
                    if event.id == usize::MAX {
                        continue;
                    }
                    let status = event.status.clone();
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == event.id) {
                        job.status = status.clone();
                        job.percent = event.percent;
                        job.eta = event.eta.clone();
                        if !event.title.is_empty() {
                            job.title = event.title.clone();
                        }
                        if !event.file_path.is_empty() {
                            job.file_path = event.file_path.clone();
                        }
                    }
                    if matches!(
                        &status,
                        JobStatus::Done | JobStatus::Error(_) | JobStatus::Cancelled
                    ) {
                        self.chat_jobs.remove(&event.id);
                    }
                    if status == JobStatus::Done {
                        self.reload_library();
                        let mut file_path = if event.file_path.is_empty() {
                            self.jobs
                                .iter()
                                .find(|job| job.id == event.id)
                                .map(|job| job.file_path.clone())
                                .unwrap_or_default()
                        } else {
                            event.file_path.clone()
                        };
                        // Fallback if the reported path is missing.
                        if !file_path.is_empty() && !std::path::Path::new(&file_path).exists() {
                            if let Some(job) = self.jobs.iter().find(|job| job.id == event.id) {
                                let fallback = converter::find_latest_output(&std::path::PathBuf::from(&job.options.save_path));
                                if !fallback.is_empty() {
                                    file_path = fallback;
                                }
                            }
                        }
                        let title = if event.title.is_empty() {
                            self.jobs
                                .iter()
                                .find(|job| job.id == event.id)
                                .map(|job| job.title.clone())
                                .unwrap_or_default()
                        } else {
                            event.title.clone()
                        };

                        // Remember the YouTube video id for this file so we can
                        // fetch and show its thumbnail later.
                        if let Some(job) = self.jobs.iter().find(|j| j.id == event.id) {
                            let vid = video_id(&job.url);
                            if !vid.is_empty() && !file_path.is_empty() {
                                self.video_ids.insert(file_path.clone(), vid);
                            }
                        }

                        // "받고 틀어줘": play the file as soon as it is ready.
                        if self.agent_autoplay_jobs.remove(&event.id) {
                            if !file_path.is_empty() && std::path::Path::new(&file_path).exists() {
                                match self.player.play_file(&file_path) {
                                    Ok(()) => {
                                        let note = format!("▶ 자동 재생: {title}");
                                        self.player_tab.status = note.clone();
                                        self.ai_tab.status = note.clone();
                                        self.ai_tab.messages.push(ChatMessage::assistant(note));
                                    }
                                    Err(e) => {
                                        let note = format!("재생할 수 없습니다: {e}");
                                        self.player_tab.status = note.clone();
                                        self.ai_tab.messages.push(ChatMessage::assistant(note));
                                    }
                                }
                            }
                        }

                        // The radio's next song is ready.
                        if self.radio_prefetch_jobs.remove(&event.id) && !file_path.is_empty() {
                            self.radio_ready.push_back(file_path.clone());
                        }

                        // "큐에 추가": the download finished, add it now.
                        if let Some(queue_title) = self.agent_queue_jobs.remove(&event.id) {
                            if self.player_tab.auto_dj && !file_path.is_empty() {
                                self.up_next.push_back(file_path.clone());
                            }
                            let track = self
                                .tracks
                                .iter()
                                .find(|track| track.path == file_path)
                                .cloned()
                                .or_else(|| {
                                    if file_path.is_empty() {
                                        None
                                    } else {
                                        Some(crate::library::Track {
                                            id: file_path.clone(),
                                            path: file_path.clone(),
                                            file_name: queue_title.clone(),
                                            title: queue_title.clone(),
                                            artist: String::new(),
                                            album: String::new(),
                                            ext: "mp3".into(),
                                            size: 0,
                                            modified_at: 0,
                                        })
                                    }
                                });
                            if let Some(track) = track {
                                if !self.player_tab.queue.iter().any(|t| t.path == track.path) {
                                    self.player_tab.queue.push(track);
                                    self.ai_tab.messages.push(ChatMessage::assistant(format!(
                                        "큐에 추가: {queue_title}"
                                    )));
                                }
                            }
                        }
                    } else if matches!(status, JobStatus::Error(_) | JobStatus::Cancelled) {
                        // A failed download must not leave a stale autoplay or
                        // queue promise behind.
                        self.agent_autoplay_jobs.remove(&event.id);
                        self.radio_prefetch_jobs.remove(&event.id);
                        if self.agent_queue_jobs.remove(&event.id).is_some() {
                            self.ai_tab.messages.push(ChatMessage::assistant(
                                "다운로드가 끝나지 않아 큐에 추가하지 못했습니다.".to_string(),
                            ));
                        }
                    }
                }
                WorkerMessage::Usage(id, text) => {
                    self.usage_by_account.retain(|(uid, _)| uid != &id);
                    self.usage_by_account.push((id, text));
                }
                WorkerMessage::ProbedModels(id, models) => {
                    self.models_by_account.retain(|(uid, _)| uid != &id);
                    self.models_by_account.push((id.clone(), models));
                    let usable = self
                        .models_by_account
                        .iter()
                        .find(|(uid, _)| *uid == id)
                        .map(|(_, list)| {
                            list.iter()
                                .filter(|m| m.status == providers::ModelStatus::Works)
                                .count()
                        })
                        .unwrap_or(0);
                    self.show_toast(
                        &format!("사용 가능한 모델 {usable}개 / 전체 {}개", models_len(&self, &id)),
                        usable > 0,
                    );
                }
                WorkerMessage::Models(id, models) => {
                    self.models_by_account.retain(|(other, _)| other != &id);
                    self.models_by_account.push((id, models));
                }
                WorkerMessage::ApiKey(kind, result) => match result {
                    Ok(account) => {
                        // Replace only a previous API-key account of this kind;
                        // OAuth accounts are kept alongside it.
                        let previous_was_default = self
                            .settings
                            .accounts
                            .iter()
                            .find(|a| a.id == self.settings.default_account_id)
                            .map(|a| a.kind == kind.slug() && !a.api_key.is_empty())
                            .unwrap_or(true);
                        self.settings
                            .accounts
                            .retain(|a| !(a.kind == kind.slug() && !a.api_key.is_empty()));
                        self.settings.accounts.push(account.clone());
                        if previous_was_default {
                            self.use_account(account.id.clone());
                        }
                        self.models_by_account
                            .retain(|(id, _)| id != &account.id);
                        let _ = self.settings.save();
                        self.settings_tab.gemini_key_input.clear();
                        self.settings_tab.claude_key_input.clear();
                        self.settings_tab.login_message =
                            format!("{} API 키 연결 완료", kind.label());
                        self.refresh_models();
                        self.show_toast(&format!("{} API 키로 연결했습니다.", kind.label()), false);
                    }
                    Err(e) => {
                        self.settings_tab.login_message = e.clone();
                        self.show_toast(&e, true);
                    }
                },
                WorkerMessage::GeminiNotice(updated, (notice, notice_url)) => {
                    let verified = notice.is_empty();
                    let id = updated.id.clone();
                    if let Some(account) = self.settings.account_mut(&id) {
                        account.access_token = updated.access_token;
                        account.refresh_token = updated.refresh_token;
                        account.expires_at = updated.expires_at;
                        account.notice = notice;
                        account.notice_url = notice_url;
                    }
                    let _ = self.settings.save();
                    self.refresh_usage(&id);
                    self.refresh_models();
                    if verified {
                        self.settings_tab.login_message =
                            "Google 계정 확인 완료 · Gemini 로그인을 쓸 수 있어요.".into();
                        self.show_toast("계정 확인 완료! 이제 Gemini를 쓸 수 있어요.", false);
                    } else {
                        self.settings_tab.login_message =
                            "아직 Google 계정 확인이 필요해요. '계정 확인하기'에서 확인을 마쳐주세요."
                                .into();
                        self.show_toast("아직 계정 확인이 필요해요.", true);
                    }
                }
                WorkerMessage::Thumbnail(path, bytes) => {
                    if !bytes.is_empty() {
                        self.thumbnail_bytes.insert(path, bytes);
                    }
                }
                WorkerMessage::ToolInstalled(what, result) => {
                    self.installing_tool = None;
                    // Re-read the tool versions after the install.
                    self.tool_status =
                        deps::status(&self.settings.ytdlp_path, &self.settings.ffmpeg_path);
                    match result {
                        Ok(path) => {
                            self.show_toast(&format!("{what} 설치 완료: {path}"), false);
                        }
                        Err(e) => {
                            self.show_toast(&format!("{what} 설치 실패: {e}"), true);
                        }
                    }
                }
                WorkerMessage::AiChatNote(note) => {
                    self.ai_tab.status = note;
                }
                WorkerMessage::AgentPlan(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    match result {
                        Ok((steps, reply, thinking, usage, _model)) => {
                            self.apply_usage_info(&usage);
                            logging::append(
                                "ai",
                                format!(
                                    "plan ok: steps={} reply_len={} thinking_len={}",
                                    steps.len(),
                                    reply.chars().count(),
                                    thinking.chars().count()
                                ),
                            );
                            self.run_agent_plan(steps, reply, thinking);
                        }
                        Err(e) => {
                            logging::append("ai", format!("plan error: {}", e));
                            let prompt = self.ai_tab.last_prompt.clone();
                            if !self.plan_music_locally(&prompt, Some(&e)) {
                                self.ai_tab.busy = false;
                                self.ai_tab.live_thinking.clear();
                                self.ai_tab.status = e.clone();
                                self.ai_tab.messages.push(ChatMessage::assistant(e.clone()));
                                self.show_toast(&e, true);
                            }
                        }
                    }
                }
                WorkerMessage::AgentSearchDone {
                    id,
                    step,
                    query,
                    items,
                    remaining,
                    mut context,
                    mut results,
                    has_async,
                    radio_was_on,
                } => {
                    if id != self.ai_request_id {
                        return;
                    }
                    let count = items.len();
                    if !items.is_empty() {
                        self.ai_tab.last_search_results = items.clone();
                    }
                    Self::remember_agent_items(&mut context, &step, items);
                    self.ai_tab
                        .live_thinking
                        .push(format!("YouTube 검색 완료: '{}' ({}개)", query, count));
                    results.push(format!("YouTube에서 '{}' 검색: {}개", query, count));
                    // Only a search was asked: show the numbers to pick from.
                    if remaining.is_empty() {
                        for (i, (_, title)) in self.ai_tab.last_search_results.iter().take(count).enumerate() {
                            results.push(format!("{}. {title}", i + 1));
                        }
                    }
                    self.run_agent_steps(remaining, context, results, has_async, radio_was_on);
                }
                WorkerMessage::LibraryPlan(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    self.ai_tab.busy = false;
                    match result {
                        Ok((plans, usage, _model)) => {
                            self.apply_usage_info(&usage);
                            let mut summary = Vec::new();
                            for plan in &plans {
                                let mut line = format!("· {}", plan.file_name());
                                if !plan.folder.trim().is_empty() {
                                    line.push_str(&format!("  [{}]", plan.folder.trim()));
                                }
                                if !plan.duplicate_of.trim().is_empty() {
                                    line.push_str(" (중복)");
                                }
                                summary.push(line);
                            }
                            self.ai_tab.pending_tidy = plans;
                            self.ai_tab
                                .messages
                                .push(ChatMessage::assistant(format!(
                                    "정리 계획을 만들었습니다. 확인 후 '정리 적용'을 누르세요.\n{}",
                                    summary.join("\n")
                                )));
                            self.ai_tab.status = "정리 계획이 준비되었습니다.".into();
                        }
                        Err(e) => {
                            let message = format!("정리 계획을 만들지 못했습니다: {e}");
                            self.ai_tab.status = message.clone();
                            self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                            self.show_toast(&message, true);
                        }
                    }
                }
                WorkerMessage::LibraryApplied(id, results) => {
                    if id != self.ai_request_id {
                        // Still apply the results; just ignore staleness for UI.
                    }
                    self.ai_tab.busy = false;
                    let mut lines: Vec<String> = Vec::new();
                    let mut changed = 0usize;
                    for result in &results {
                        let name = result
                            .target
                            .as_ref()
                            .and_then(|target| target.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or(&result.label)
                            .to_string();
                        if let Some(error) = &result.error {
                            lines.push(format!("· {} — {error}", result.label));
                            continue;
                        }
                        changed += 1;
                        if result.duplicate {
                            lines.push(format!("· {} — 중복이라 '_중복' 폴더로 옮김", result.label));
                        } else {
                            lines.push(format!("· {} → {name}", result.label));
                        }
                    }
                    self.ai_tab.messages.push(ChatMessage::assistant(format!(
                        "{}개 파일을 정리했습니다.\n{}",
                        changed,
                        lines.join("\n")
                    )));
                    self.ai_tab.status = format!("{changed}개 파일 정리 완료");
                    self.reload_library();
                    self.show_toast(&format!("{changed}개 파일 정리 완료"), false);
                }
                WorkerMessage::QueuePlan(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    self.ai_tab.busy = false;
                    match result {
                        Ok((tracks, usage, _model)) => {
                            self.apply_usage_info(&usage);
                            let mut queue: Vec<library::Track> = Vec::new();
                            let mut lines: Vec<String> = Vec::new();
                            for (path, reason) in &tracks {
                                if let Some(track) =
                                    self.tracks.iter().find(|t| t.path == *path)
                                {
                                    queue.push(track.clone());
                                    let mut line = format!("· {}", track.title);
                                    if !reason.is_empty() {
                                        line.push_str(&format!(" — {reason}"));
                                    }
                                    lines.push(line);
                                }
                            }
                            self.player_tab.queue = queue;
                            self.ai_tab.messages.push(ChatMessage::assistant(format!(
                                "재생 큐를 만들었습니다 ({}곡).\n{}",
                                lines.len(),
                                lines.join("\n")
                            )));
                            self.ai_tab.status = format!("{}곡 큐 완성", lines.len());
                        }
                        Err(e) => {
                            let message = format!("큐를 만들지 못했습니다: {e}");
                            self.ai_tab.status = message.clone();
                            self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                            self.show_toast(&message, true);
                        }
                    }
                }
                WorkerMessage::RadioPicks { generation, play_now, picks } => {
                    if generation == self.radio_gen {
                        self.on_radio_picks(play_now, picks);
                    }
                }
                WorkerMessage::NextTrack(path) => {
                    // Never replay a track from the no-repeat window, even if
                    // the assistant ignored the candidate list. If the
                    // assistant could not pick (offline, quota), keep the
                    // music going with another safe library track.
                    let blocked = self.auto_dj_blocked_paths();
                    let safe = path
                        .filter(|path| {
                            !blocked.contains(path)
                                && self.tracks.iter().any(|track| &track.path == path)
                        })
                        .or_else(|| self.auto_dj_fallback_track().map(|track| track.path));
                    let Some(path) = safe else {
                        continue;
                    };
                    let Some(track) = self.tracks.iter().find(|t| t.path == path) else {
                        continue;
                    };
                    let track = track.clone();
                    if let Err(e) = self.player.play_file(&track.path) {
                        self.player_tab.status = format!("재생할 수 없습니다: {e}");
                    } else {
                        self.player_tab.status = format!("AI가 다음 곡을 골랐습니다: {}", track.title);
                    }
                }
                WorkerMessage::AiChatDone(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    self.ai_tab.busy = false;
                    match result {
                        Ok((planned, usage, model)) => {
                            self.apply_usage_info(&usage);
                            // Remember the model that actually worked.
                            if !model.is_empty() {
                                if let Some(account) = self.settings.default_account_mut() {
                                    if account.model != model {
                                        account.model = model.clone();
                                        let _ = self.settings.save();
                                        self.refresh_models();
                                    }
                                }
                            }

                            let mut lines: Vec<String> = Vec::new();
                            let mut downloads: Vec<(String, JobMode)> = Vec::new();
                            for item in planned {
                                let tag = match item.kind {
                                    providers::PlanKind::Video => "영상",
                                    providers::PlanKind::Music => "곡",
                                };
                                match item.skipped {
                                    Some(reason) => {
                                        lines.push(format!("· {} — {}", item.label, reason));
                                    }
                                    None => {
                                        lines.push(format!(
                                            "· {} ({tag}) — 다운로드 시작",
                                            item.label
                                        ));
                                        let mode = match item.kind {
                                            providers::PlanKind::Video => JobMode::Video,
                                            providers::PlanKind::Music => JobMode::Audio,
                                        };
                                        downloads.push((item.url, mode));
                                    }
                                }
                            }

                            if downloads.is_empty() {
                                lines.push("새로 받을 곡이 없습니다.".into());
                                self.ai_tab.status = "새로 받을 곡이 없습니다.".into();
                            } else {
                                self.ai_tab.status =
                                    format!("{}개를 다운로드합니다.", downloads.len());
                            }
                            self.ai_tab.messages.push(ChatMessage::assistant(lines.join("\n")));
                            self.ai_tab.last_picked =
                                downloads.first().map(|(url, _)| url.clone()).unwrap_or_default();
                            if !downloads.is_empty() {
                                self.start_job_list(&downloads);
                            }
                        }
                        Err(e) => {
                            // A rejected token means the login is gone (it was
                            // revoked or the grant expired). Clear it so the
                            // account shows "로그인 필요" again.
                            if is_auth_error(&e) {
                                if let Some(account) = self.settings.default_account_mut() {
                                    account.access_token.clear();
                                    account.refresh_token.clear();
                                    account.expires_at = 0;
                                }
                                let _ = self.settings.save();
                                self.refresh_models();
                                let message: String =
                                    "로그인이 만료되었습니다. 설정 탭에서 다시 로그인해주세요.".into();
                                self.ai_tab.status = message.clone();
                                self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                                self.show_toast(&message, true);
                            } else {
                                let message = format!("요청을 처리하지 못했습니다: {e}");
                                self.ai_tab.status = message.clone();
                                self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                                self.show_toast(&message, true);
                            }
                        }
                    }
                }
                WorkerMessage::MusicProgress(id, line) => {
                    if id == self.ai_request_id {
                        self.ai_busy_since = Some(Instant::now());
                        push_live_thinking(&mut self.ai_tab.live_thinking, line.clone());
                        self.ai_tab.status = line;
                    }
                }
                WorkerMessage::MusicDone(id, result, autoplay, queue_next) => {
                    if id != self.ai_request_id {
                        continue;
                    }
                    self.music_cancel = None;
                    let pending_meta = self.pending_music_meta.take();
                    self.ai_tab.busy = false;
                    self.ai_tab.live_thinking.clear();
                    self.ai_busy_since = None;
                    match result {
                        Ok(song) => {
                            let path = song.path.to_string_lossy().to_string();
                            let meta_caption = pending_meta
                                .as_ref()
                                .map(|m| m.caption.clone())
                                .unwrap_or_default();
                            let meta_lyrics = pending_meta
                                .as_ref()
                                .map(|m| m.lyrics.clone())
                                .unwrap_or_default();
                            let meta_duration = pending_meta
                                .as_ref()
                                .map(|m| m.duration)
                                .unwrap_or(music::DEFAULT_DURATION);
                            music::write_generated_metadata(
                                &song.path,
                                &song.title,
                                &meta_caption,
                                &meta_lyrics,
                            );
                            let file_size = std::fs::metadata(&song.path)
                                .map(|m| m.len())
                                .unwrap_or(0);
                            let modified_at = std::fs::metadata(&song.path)
                                .and_then(|m| m.modified())
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let ext = song
                                .path
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or("mp3")
                                .to_string();
                            let file_name = song
                                .path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&song.title)
                                .to_string();
                            let new_track = crate::library::Track {
                                id: path.clone(),
                                path: path.clone(),
                                file_name,
                                title: song.title.clone(),
                                artist: "AI DJ".to_string(),
                                album: "AI 생성 곡".to_string(),
                                ext,
                                size: file_size,
                                modified_at,
                            };
                            if let Some(existing) =
                                self.tracks.iter_mut().find(|t| t.path == path)
                            {
                                *existing = new_track;
                            } else {
                                self.tracks.push(new_track);
                            }
                            if !meta_lyrics.trim().is_empty() {
                                self.ai_tab
                                    .lyrics_by_path
                                    .insert(path.clone(), meta_lyrics.clone());
                            }
                            self.ai_tab.last_generated = Some(crate::ui::ai_tab::GeneratedMeta {
                                path: path.clone(),
                                title: song.title.clone(),
                                caption: meta_caption,
                                lyrics: meta_lyrics,
                                duration: meta_duration,
                            });
                            logging::append("music", format!("done title='{}' backend='{}' path='{}'", song.title, song.backend, song.path.display()));
                            let mut message = format!(
                                "🎵 '{}' 생성 완료! ({})\n저장 위치: {}",
                                song.title, song.backend, path
                            );
                            self.ai_tab.status = format!("음악 생성 완료: {}", song.title);
                            if queue_next && !self.player.current_path().is_empty() {
                                let note = self.queue_next_local_track(&path, &song.title);
                                self.player_tab.status = note.clone();
                                self.ai_tab.status = note.clone();
                                message.push('\n');
                                message.push_str(&note);
                            } else if autoplay || queue_next {
                                match self.player.play_file(&path) {
                                    Ok(()) => {
                                        self.remember_play(&path);
                                        let note = format!("▶ 자동 재생: {}", song.title);
                                        self.player_tab.status = note.clone();
                                        self.ai_tab.status = note.clone();
                                        message.push('\n');
                                        message.push_str(&note);
                                    }
                                    Err(e) => {
                                        let note = format!("생성한 곡을 재생할 수 없습니다: {e}");
                                        self.player_tab.status = note.clone();
                                        message.push('\n');
                                        message.push_str(&note);
                                    }
                                }
                            }
                            self.push_or_append_turn_assistant(&message);
                            self.show_toast(&format!("음악 저장 완료: {path}"), false);
                            // Continuous AI music mode: keep the next song pre-generated
                            // (1 track ahead) without interrupting what is currently playing.
                            self.maybe_schedule_continuous_music(false);
                        }
                        Err(e) => {
                            logging::append("music", format!("failed: {}", e));
                            let cancelled = e == music::CANCELLED_MESSAGE;
                            let message = if cancelled {
                                e
                            } else {
                                format!("음악 생성 실패: {e}")
                            };
                            self.ai_tab.status = message.clone();
                            self.push_or_append_turn_assistant(&message);
                            if !cancelled {
                                self.show_toast(&message, true);
                            }
                        }
                    }
                    self.ai_tab.turn_msg_idx = None;
                }
                WorkerMessage::MusicStatusChecked(status) => {
                    self.settings_tab.music_checking = false;
                    self.settings_tab.music_status = Some(status);
                }
                WorkerMessage::MusicInstallProgress(line) => {
                    self.settings_tab.music_progress = line;
                }
                WorkerMessage::MusicInstallDone(result) => {
                    self.settings_tab.installing_music = false;
                    match result {
                        Ok(path) => {
                            self.settings_tab.music_message =
                                format!("ACE Music 설치 완료: {}", path.display());
                            self.settings_tab.music_progress.clear();
                            self.show_toast("ACE Music 설치 완료", false);
                        }
                        Err(e) => {
                            let cancelled = e == music::CANCELLED_MESSAGE;
                            let message = if cancelled {
                                e
                            } else {
                                format!("ACE Music 설치 실패: {e}")
                            };
                            self.settings_tab.music_message = message.clone();
                            if !cancelled {
                                self.show_toast(&message, true);
                            }
                        }
                    }
                    self.check_music_status();
                }
            }
        }
    }

    /// Summary of chat-started downloads for the chat header.
    fn chat_download_activity(&self) -> Option<DownloadActivity> {
        let active: Vec<&Job> = self
            .jobs
            .iter()
            .filter(|job| {
                self.chat_jobs.contains_key(&job.id)
                    && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
            })
            .collect();
        if active.is_empty() {
            return None;
        }
        let count = active.len();
        let percent = active.iter().map(|job| job.percent).sum::<f32>() / count as f32;
        let title = active
            .iter()
            .find(|job| job.status == JobStatus::Running)
            .or_else(|| active.first())
            .map(|job| {
                if job.title.is_empty() {
                    job.url.clone()
                } else {
                    job.title.clone()
                }
            })
            .unwrap_or_default();
        Some(DownloadActivity {
            title,
            percent,
            count,
        })
    }

    fn poll_login(&mut self) {
        // Take the handle out so we are not holding an immutable borrow of self
        // while we mutate the account list.
        let Some(handle) = self.login_handle.take() else {
            return;
        };
        let handle = Some(handle);

        loop {
            let event = match handle
                .as_ref()
                .and_then(|h| h.events.try_recv().ok())
            {
                Some(e) => e,
                None => break,
            };
            match event {
                LoginEvent::Started { kind } => {
                    self.settings_tab.login_message = format!("{} 로그인 중...", kind.label());
                    self.settings_tab.pending_login = Some(kind);
                }
                LoginEvent::OpenedBrowser { .. } => {
                    self.settings_tab.login_message = "브라우저에서 로그인을 완료해주세요.".into();
                }
                LoginEvent::Waiting => {
                    self.settings_tab.login_message = "로그인 대기 중...".into();
                }
                LoginEvent::Done {
                    kind,
                    ok,
                    message,
                    account,
                } => {
                    self.settings_tab.pending_login = None;
                    self.settings_tab.login_message = message.clone();
                    if ok {
                        if let Some(mut account) = account {
                            // Stable id so re-logging replaces the previous entry.
                            account.id = format!(
                                "{}:{}",
                                kind.slug(),
                                providers::oauth::base64_url_encode(account.account.as_bytes())
                            );
                            let account_id = account.id.clone();
                            let notice = account.notice.clone();
                            self.settings.accounts.retain(|a| a.id != account.id);
                            self.settings.accounts.push(account);
                            // The account that was just signed in becomes the
                            // active one, so the AI downloader talks to it
                            // right away (Codex login -> Codex, Gemini login
                            // -> Gemini Google login).
                            self.settings.default_account_id = account_id.clone();
                            self.ai_tab.selected_account = account_id.clone();
                            self.ai_tab.selected_model.clear();
                            let _ = self.settings.save();
                            self.refresh_models();
                            // Show the quota/quota info right away.
                            self.refresh_usage(&account_id);
                            if notice.is_empty() {
                                self.show_toast("로그인 완료", false);
                            } else {
                                self.show_toast("로그인됨 · Google 계정 확인이 필요해요", true);
                            }
                        }
                    } else {
                        self.show_toast(&message, true);
                    }
                }
            }
        }

        self.login_handle = handle;
    }

    /// Fetch the model lists in the background: a slow server must not freeze
    /// the window.
    fn refresh_models(&mut self) {
        for account in self.settings.accounts.clone() {
            let Some(kind) = ProviderKind::from_slug(&account.kind) else {
                continue;
            };
            let tx = self.worker_tx.clone();
            std::thread::spawn(move || {
                let models = providers::list_models(kind, &account);
                let _ = tx.send(WorkerMessage::Models(account.id, models));
            });
        }
    }

    /// Re-fetch the model list of a single account (from the provider API).
    fn refresh_models_for(&mut self, account_id: &str) {
        let Some(account) = self.settings.account(account_id).cloned() else {
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            return;
        };
        let models = providers::list_models(kind, &account);
        let count = models.len();
        self.models_by_account.retain(|(id, _)| id != account_id);
        self.models_by_account.push((account_id.to_string(), models));

        // Pick the first model when the account has none yet.
        if let Some(account) = self.settings.account_mut(account_id) {
            if account.model.is_empty() {
                if let Some((_, list)) = self.models_by_account.iter().find(|(id, _)| id == account_id) {
                    if let Some(first) = list.first() {
                        account.model = first.id.clone();
                    }
                }
            }
        }
        let _ = self.settings.save();

        if count == 0 {
            self.show_toast("모델 목록을 가져오지 못했습니다. 다시 로그인해주세요.", true);
        } else {
            self.show_toast(&format!("모델 {count}개를 불러왔습니다."), false);
        }
    }

    /// Ask the provider which models actually work for the account.
    fn probe_models_for(&mut self, account_id: &str) {
        let Some(account) = self.settings.account(account_id).cloned() else {
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            return;
        };
        let Some((_, models)) = self.models_by_account.iter().find(|(id, _)| id == account_id) else {
            return;
        };
        let models = models.clone();
        if models.is_empty() {
            self.show_toast("먼저 모델 목록을 새로고침해주세요.", true);
            return;
        }

        self.show_toast("모델 사용 가능 여부를 확인하는 중...", false);
        let tx = self.worker_tx.clone();
        let id = account_id.to_string();
        std::thread::spawn(move || {
            let probed = providers::probe_models(kind, &account, &models);
            let _ = tx.send(WorkerMessage::ProbedModels(id, probed));
        });
    }

    fn refresh_usage(&mut self, account_id: &str) {
        let Some(account) = self.settings.account(account_id).cloned() else {
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            return;
        };
        let tx = self.worker_tx.clone();
        let id = account_id.to_string();
        std::thread::spawn(move || {
            let text = match providers::fetch_usage(kind, &account) {
                Ok(info) => format_usage(&info),
                Err(e) => format!("사용량 조회 실패: {e}"),
            };
            let _ = tx.send(WorkerMessage::Usage(id, text));
        });
    }

    /// Store usage information reported by a chat request.
    fn apply_usage_info(&mut self, usage: &providers::UsageInfo) {
        let Some(account) = self.active_ai_account() else {
            return;
        };
        let id = account.id.clone();
        let text = format_usage(usage);
        self.usage_by_account.retain(|(uid, _)| uid != &id);
        self.usage_by_account.push((id, text));
    }

    /// Refresh OAuth access tokens that are about to expire.
    fn refresh_expiring_tokens(&mut self) {
        let now = updater::now_secs();
        let mut changed = false;

        for account in self.settings.accounts.iter_mut() {
            if !account.is_logged_in() {
                continue;
            }
            // API keys never expire.
            if !account.api_key.is_empty() {
                continue;
            }
            if account.expires_at > now + 120 {
                continue;
            }
            let Some(kind) = ProviderKind::from_slug(&account.kind) else {
                continue;
            };
            if providers::refresh_token(kind, account) {
                changed = true;
            }
        }

        if changed {
            let _ = self.settings.save();
        }
    }

    /// Start a new AI request. Older results are ignored from then on.
    fn next_request_id(&mut self) -> u64 {
        self.ai_request_id += 1;
        self.ai_request_id
    }

    /// Append a status/result line to the active request's assistant bubble
    /// when one already exists, otherwise start a new assistant bubble.
    fn push_or_append_turn_assistant(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(idx) = self.ai_tab.turn_msg_idx {
            if let Some(msg) = self.ai_tab.messages.get_mut(idx) {
                if msg.role == crate::ui::ai_tab::ChatRole::Assistant {
                    if !msg.text.is_empty() {
                        msg.text.push('\n');
                    }
                    msg.text.push_str(trimmed);
                    return;
                }
            }
        }
        self.ai_tab.messages.push(ChatMessage::assistant(trimmed));
        self.ai_tab.turn_msg_idx = Some(self.ai_tab.messages.len() - 1);
    }

    /// Stop the running request (the late result is ignored).
    fn cancel_ai_request(&mut self) {
        if let Some(flag) = self.music_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.pending_music_meta = None;
        self.continuous_music_spec = None;
        self.continuous_music_count = 0;
        self.ai_request_id += 1;
        self.ai_tab.busy = false;
        self.ai_tab.live_thinking.clear();
        self.ai_busy_since = None;
        self.ai_tab.status = "요청을 취소했습니다.".into();
        self.push_or_append_turn_assistant("요청을 취소했습니다.");
        self.ai_tab.turn_msg_idx = None;
    }

    /// Start a request. The assistant is the DJ: it decides every action.
    fn start_ai_request(&mut self, prompt: &str) {
        if self.ai_tab.busy {
            return;
        }
        self.ai_tab.turn_msg_idx = None;
        // Plain player commands ("다음 곡", "볼륨 30", "1분 30초로") are done
        // right away, exactly as typed, without asking the AI.
        if let Some(steps) = providers::precision::local_command(prompt) {
            self.ai_tab.messages.push(ChatMessage::user(prompt));
            self.ai_tab.last_prompt = prompt.to_string();
            self.run_agent_plan(steps, String::new(), String::new());
            return;
        }
        let Some(account) = self.active_ai_account() else {
            // Keep what they typed in the chat instead of losing it to a toast.
            self.ai_tab.messages.push(ChatMessage::user(prompt));
            self.ai_tab.last_prompt = prompt.to_string();
            // AI music generation runs locally and does not need an AI account.
            if self.plan_music_locally(prompt, None) {
                return;
            }
            self.ai_tab.messages.push(ChatMessage::assistant(
                "AI 계정이 아직 연결되지 않았어요. 설정 탭에서 로그인하면 이 요청을 처리할게요.\n\
                 지금도 '다음 곡', '일시정지', '볼륨 30', '1분 30초로' 같은 짧은 명령은 바로 돼요.",
            ));
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.messages.push(ChatMessage::user(prompt));
        let lower = prompt.to_lowercase();
        let asks_log = ["로그", "log", "문제 파악", "왜 실패", "왜 안됐", "왜 안돼", "왜 안 됐", "왜 안 돼", "오류 원인", "디버그", "debug"]
            .iter()
            .any(|w| lower.contains(w));
        if asks_log && !providers::is_music_generation_request(prompt) {
            let tail = logging::read_tail(6000);
            let path = logging::path();
            let msg = if tail.trim().is_empty() {
                format!("아직 저장된 로그가 없습니다.\n로그 파일: {}", path.display())
            } else {
                format!("최근 로그입니다 (파일: {}).\n\n{}", path.display(), tail)
            };
            logging::append("ai", format!("log requested: {}", prompt));
            self.ai_tab.messages.push(ChatMessage::assistant(msg));
            self.ai_tab.status = "로그를 표시했습니다.".into();
            return;
        }
        // If a download is still running, do not let a play/resume request
        // hijack it (e.g. "바로 틀어" resuming the previous, wrong track).
        let has_active_download = self
            .jobs
            .iter()
            .any(|job| {
                self.chat_jobs.contains_key(&job.id)
                    && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
            });
        let lower_prompt = prompt.to_lowercase();
        let playish = lower_prompt.contains("틀어")
            || lower_prompt.contains("재생")
            || lower_prompt.contains("플레이")
            || lower_prompt.contains("바로");
        // Only short-circuit vague play requests ("틀어줘", "바로 틀어").
        // A request that names a concrete song is still allowed.
        let vague = providers::extract_title(prompt).is_empty();
        if has_active_download && playish && vague {
            let progress: Vec<String> = self
                .jobs
                .iter()
                .filter(|job| {
                    self.chat_jobs.contains_key(&job.id)
                        && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
                })
                .map(|job| {
                    if job.title.is_empty() {
                        format!("{:.0}%", job.percent)
                    } else {
                        format!("{} ({:.0}%)", job.title, job.percent)
                    }
                })
                .collect();
            let note = format!(
                "다운로드가 아직 진행 중입니다: {}. 완료되면 자동으로 재생됩니다. 잠시만 기다려주세요.",
                progress.join(" · ")
            );
            self.ai_tab.messages.push(ChatMessage::assistant(note.clone()));
            self.ai_tab.status = note;
            return;
        }
        // Remember the topic so vague follow-ups ("다운받아서 틀어줘") can
        // still resolve what the user is talking about, even after the chat
        // scrolls past the original request. A mood/similar description is
        // not a song title, so it must not overwrite the remembered topic.
        let title = providers::extract_title(prompt);
        if let Some(seed) = providers::precision::similar_seed(prompt) {
            self.ai_tab.last_topic = seed;
        } else if !providers::precision::is_theme_request(prompt)
            && !providers::is_music_generation_request(prompt)
            && !title.is_empty()
        {
            self.ai_tab.last_topic = title;
        }
        if !prompt.trim().is_empty()
            && !self.ai_tab.topic_memory.last().map(|s| s == prompt).unwrap_or(false)
        {
            self.ai_tab.topic_memory.push(prompt.to_string());
            if self.ai_tab.topic_memory.len() > 10 {
                let drop = self.ai_tab.topic_memory.len() - 10;
                self.ai_tab.topic_memory.drain(0..drop);
            }
        }
        self.ai_tab.last_prompt = prompt.to_string();
        self.ai_tab.busy = true;
        self.ai_tab.live_thinking.clear();
        self.ai_tab.live_thinking.push("요청 의도 분석 중…".into());
        self.ai_tab.status = "AI가 생각하는 중...".into();

        let mut account = account;
        account.model = self.chosen_model(&account);

        let prompt = prompt.to_string();
        let mut library_summary = self.library_summary();
        let hits = library_hits(&self.tracks, &prompt);
        if !hits.is_empty() {
            library_summary.push_str(&format!("\n요청에 나온 라이브러리 곡: {}", hits.join(", ")));
            self.ai_tab
                .live_thinking
                .push(format!("라이브러리 일치 곡 발견: {}", hits.join(", ")));
        }
        if let Some(gen) = &self.ai_tab.last_generated {
            let lyrics_hint = if gen.lyrics.trim().is_empty() {
                "없음"
            } else {
                "있음"
            };
            library_summary.push_str(&format!(
                "\n최근 생성한 곡: 제목='{}', 길이={:.0}초, 스타일='{}', 가사={}",
                gen.title, gen.duration, gen.caption, lyrics_hint
            ));
        }
        let model_name = if account.model.trim().is_empty() {
            kind.label().to_string()
        } else {
            account.model.clone()
        };
        self.ai_tab
            .live_thinking
            .push(format!("AI DJ({model_name})에게 실행 계획 요청 중…"));
        let mut now_playing = self.now_playing_text();
        // Tell the assistant (and thus the user) about downloads that are
        // still running so a long video does not look like "nothing happens".
        let active_downloads: Vec<String> = self
            .jobs
            .iter()
            .filter(|job| {
                self.chat_jobs.contains_key(&job.id)
                    && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
            })
            .map(|job| {
                if job.title.is_empty() {
                    job.url.clone()
                } else {
                    format!("{} ({:.0}%)", job.title, job.percent)
                }
            })
            .collect();
        if !active_downloads.is_empty() {
            now_playing = format!(
                "{}\n다운로드 진행 중: {}",
                now_playing,
                active_downloads.join(" · ")
            );
        }
        now_playing = format!(
            "{}\n재생 방식: {}",
            now_playing,
            if !self.settings.stream_mode {
                "다운로드 후 재생"
            } else if self.settings.skip_sponsors {
                "YouTube 바로 재생 (다운로드하지 않고 스트리밍, 광고 자동 스킵)"
            } else {
                "YouTube 바로 재생 (다운로드하지 않고 스트리밍, 광고 없음)"
            }
        );
        // Carry the recent conversation so follow-ups like "다운받아서 틀어줘"
        // can resolve what the user is referring to. Keep a wider window (30)
        // plus a rolling topic memory so older context survives the slide.
        let mut history_parts: Vec<String> = Vec::new();
        if !self.ai_tab.topic_memory.is_empty() {
            history_parts.push(format!(
                "기억된 이전 요청: {}",
                self.ai_tab.topic_memory.join(" / ")
            ));
        }
        if !self.ai_tab.last_topic.is_empty() {
            history_parts.push(format!("현재 주제: {}", self.ai_tab.last_topic));
        }
        if !self.ai_tab.last_search_results.is_empty() {
            let numbered: Vec<String> = self
                .ai_tab
                .last_search_results
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, (_, title))| format!("{}. {}", i + 1, title))
                .collect();
            history_parts.push(format!(
                "최근 검색 결과 (from:\"last\", index: 번호-1):\n{}",
                numbered.join("\n")
            ));
        }
        let recent: Vec<String> = self
            .ai_tab
            .messages
            .iter()
            .rev()
            .take(30)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|m| match m.role {
                crate::ui::ai_tab::ChatRole::User => format!("사용자: {}", m.text),
                crate::ui::ai_tab::ChatRole::Assistant => format!("AI: {}", m.text),
            })
            .collect();
        history_parts.extend(recent);
        let recent_log = logging::read_tail(1800);
        if !recent_log.trim().is_empty() {
            history_parts.push(format!("최근 앱 로그(문제 파악용):\n{}", recent_log));
        }
        let history = history_parts.join("\n");
        let tx = self.worker_tx.clone();
        let id = self.next_request_id();
        std::thread::spawn(move || {
            let run_once = || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    providers::plan_agent_with_thinking(
                        kind,
                        &account,
                        &prompt,
                        &library_summary,
                        &now_playing,
                        &history,
                    )
                }))
                .unwrap_or_else(|_| {
                    Err("요청 처리 중 오류가 발생했습니다.".to_string())
                })
            };
            let mut result = run_once();
            if let Err(ref first_err) = result {
                if Self::is_transient_ai_error(first_err) {
                    logging::append(
                        "ai",
                        format!("transient plan error, retrying once: {}", first_err),
                    );
                    result = run_once();
                }
            }
            let _ = tx.send(WorkerMessage::AgentPlan(id, result));
        });
    }

    /// Execute the plan the assistant returned.
    fn run_agent_plan(&mut self, steps: Vec<providers::AgentStep>, reply: String, thinking: String) {
        let radio_was_on = self.player_tab.auto_dj
            && self.radio.as_ref().is_some_and(|radio| radio.fetches_new_songs());
        let plan_summary = steps
            .iter()
            .map(|s| format!("{:?}", s.kind))
            .collect::<Vec<_>>()
            .join(",");
        logging::append(
            "plan",
            format!("steps=[{}] reply={} thinking_len={}", plan_summary, reply.trim(), thinking.chars().count()),
        );
        if !steps.is_empty() {
            push_live_thinking(
                &mut self.ai_tab.live_thinking,
                format!("실행 단계: [{plan_summary}]"),
            );
        }
        // The conversation shows the assistant's reply first; subsequent step
        // statuses for this same request merge into this bubble.
        if !reply.is_empty() {
            self.ai_tab
                .messages
                .push(ChatMessage::assistant_with_thinking(reply, thinking));
            self.ai_tab.turn_msg_idx = Some(self.ai_tab.messages.len() - 1);
        }

        // Pre-seed "last" with the previous turn's search results so follow-ups
        // like "두 번째 거 틀어줘" or "그거 저장해줘" resolve across turns.
        let mut context: std::collections::HashMap<String, Vec<(String, String)>> =
            std::collections::HashMap::new();
        if !self.ai_tab.last_search_results.is_empty() {
            context.insert("last".to_string(), self.ai_tab.last_search_results.clone());
        }
        self.run_agent_steps(steps, context, Vec::new(), false, radio_was_on);
    }

    /// Execute remaining plan steps sequentially, yielding to a background
    /// thread whenever a YouTube search (+ optional AI pick) is needed so the
    /// UI never freezes.
    fn run_agent_steps(
        &mut self,
        steps: Vec<providers::AgentStep>,
        mut context: std::collections::HashMap<String, Vec<(String, String)>>,
        mut results: Vec<String>,
        mut has_async: bool,
        radio_was_on: bool,
    ) {
        for (step_idx, step) in steps.iter().enumerate() {
            match step.kind {
                providers::AgentStepKind::Download => {
                    let result = self.agent_download(step, &mut context);
                    results.push(result);
                }
                providers::AgentStepKind::Tidy => {
                    self.start_library_plan(&self.ai_tab.last_prompt.clone());
                    has_async = true;
                    results.push("파일 정리 계획을 만들었습니다.".into());
                }
                providers::AgentStepKind::Queue => {
                    self.start_queue_plan(&self.ai_tab.last_prompt.clone());
                    has_async = true;
                    results.push("재생 큐를 만드는 중...".into());
                }
                providers::AgentStepKind::Play => {
                    let result = self.agent_play(step, &mut context);
                    results.push(result);
                }
                providers::AgentStepKind::Pause => {
                    self.player.pause();
                    results.push("일시정지".into());
                }
                providers::AgentStepKind::Resume => {
                    self.player.play();
                    results.push("재생을 재개합니다.".into());
                }
                providers::AgentStepKind::Stop => {
                    self.continuous_music_spec = None;
                    self.continuous_music_count = 0;
                    self.player.stop();
                    results.push("정지했습니다.".into());
                }
                providers::AgentStepKind::Next => {
                    self.step_queue(true);
                    results.push("다음 곡".into());
                }
                providers::AgentStepKind::Previous => {
                    self.step_queue(false);
                    results.push("이전 곡".into());
                }
                providers::AgentStepKind::Seek => {
                    if self.player.current_path().is_empty() {
                        results.push("재생 중인 곡이 없어서 이동하지 못했어요.".into());
                    } else {
                        let seconds = step.seconds.max(0.0);
                        let message = match step.mode.as_str() {
                            "forward" => {
                                self.player.seek_by(seconds);
                                format!("{seconds:.0}초 앞으로 갔어요.")
                            }
                            "back" => {
                                self.player.seek_by(-seconds);
                                format!("{seconds:.0}초 뒤로 갔어요.")
                            }
                            _ => {
                                let target = std::time::Duration::from_secs_f32(seconds);
                                self.player.seek(target);
                                format!("{}로 이동했어요.", player::format_time(target))
                            }
                        };
                        results.push(message);
                    }
                }
                providers::AgentStepKind::Volume => {
                    let value = match step.mode.as_str() {
                        "up" => self.player.volume() + step.value.max(0.05),
                        "down" => self.player.volume() - step.value.max(0.05),
                        _ if step.value > 1.0 => step.value / 100.0,
                        _ => step.value,
                    };
                    let value = value.clamp(0.0, 1.0);
                    self.player.set_volume(value);
                    results.push(format!("볼륨을 {}%로 맞췄어요.", (value * 100.0).round()));
                }
                providers::AgentStepKind::QueueAdd => {
                    let added = self.agent_queue_add(step, &mut context);
                    results.push(added);
                }
                providers::AgentStepKind::QueueClear => {
                    self.player_tab.queue.clear();
                    results.push("큐를 비웠습니다.".into());
                }
                providers::AgentStepKind::AutoDj => {
                    self.player_tab.auto_dj = step.enabled;
                    let mut next = if step.enabled { RadioSession::from_step(step) } else { None };
                    if let Some(radio) = next.as_mut() {
                        let request = self.ai_tab.last_prompt.clone();
                        let now_title = self.player.display_title();
                        let last_topic = self.ai_tab.last_topic.clone();
                        prepare_similar_radio(radio, &request, &now_title, &last_topic);
                    }
                    let same = match (&self.radio, &next) {
                        (Some(old), Some(new)) => old.describe() == new.describe(),
                        (None, None) => true,
                        _ => false,
                    };
                    if !same {
                        // A different radio: songs picked for the old one
                        // must not play, but what was played stays excluded.
                        let picked = self.radio.take().map(|r| r.picked).unwrap_or_default();
                        self.radio = next.map(|mut radio| {
                            radio.picked = picked;
                            radio
                        });
                        self.radio_ready.clear();
                        self.radio_prefetch_jobs.clear();
                        self.radio_stream_ready.clear();
                        self.radio_waiting = false;
                        self.radio_gen += 1;
                        self.radio_busy = false;
                    }
                    if !step.enabled {
                        self.radio_labels.clear();
                    }
                    match (&self.radio, step.enabled) {
                        (_, false) => results.push("자동 DJ 모드를 껐습니다.".into()),
                        (Some(radio), true) if radio.fetches_new_songs() => results.push(format!(
                            "📻 {} 라디오를 켰어요. 곡을 찾아서 계속 이어서 틀어드릴게요.",
                            radio.describe()
                        )),
                        (Some(radio), true) => results.push(format!(
                            "자동 DJ 모드를 켰습니다 ({}). 곡이 끝나면 라이브러리에서 이어서 고릅니다.",
                            radio.describe()
                        )),
                        (None, true) => results.push(
                            "자동 DJ 모드를 켰습니다. 곡이 끝나면 AI가 다음 곡을 고릅니다.".into(),
                        ),
                    }
                }
                providers::AgentStepKind::SearchLibrary => {
                    let q = step.query.trim().to_lowercase();
                    let mut matches: Vec<(String, String)> = if q.is_empty() {
                        Vec::new()
                    } else {
                        self.tracks
                            .iter()
                            .filter(|track| {
                                let haystack =
                                    format!("{} {} {}", track.title, track.artist, track.path)
                                        .to_lowercase();
                                haystack.contains(&q)
                            })
                            .map(|track| (track.path.clone(), track.title.clone()))
                            .collect()
                    };
                    // No direct match: try the individual words of the mood.
                    if matches.is_empty() && !q.is_empty() {
                        let words: Vec<&str> = q
                            .split_whitespace()
                            .filter(|word| word.chars().count() >= 2)
                            .collect();
                        if !words.is_empty() {
                            matches = self
                                .tracks
                                .iter()
                                .filter(|track| {
                                    let haystack =
                                        format!("{} {}", track.title, track.artist).to_lowercase();
                                    words.iter().any(|word| haystack.contains(word))
                                })
                                .map(|track| (track.path.clone(), track.title.clone()))
                                .collect();
                        }
                    }
                    // Still nothing (e.g. "신나는 노래"): take a fresh sample
                    // of the library so the DJ always has something to play.
                    // Never for a named song: a random song is not what was asked.
                    if matches.is_empty()
                        && !self.tracks.is_empty()
                        && providers::precision::allows_random_pick(&self.ai_tab.last_prompt)
                    {
                        let total = self.tracks.len();
                        let start = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as usize)
                            .unwrap_or(0)
                            % total;
                        for offset in 0..total.min(20) {
                            let track = &self.tracks[(start + offset) % total];
                            matches.push((track.path.clone(), track.title.clone()));
                        }
                    }
                    let count = matches.len();
                    if !matches.is_empty() {
                        self.ai_tab.last_search_results = matches.clone();
                    }
                    Self::remember_agent_items(&mut context, step, matches);
                    if count == 0 {
                        results.push(format!("내 음악에 '{}' 곡이 없어요.", step.query));
                    } else {
                        results.push(format!("라이브러리에서 '{}' 검색: {}곡", step.query, count));
                    }
                }
                providers::AgentStepKind::SearchYoutube => {
                    let ytdlp = converter::ytdlp_path("");
                    let limit = if step.limit == 0 { 3 } else { step.limit };
                    let query = step.query.clone();
                    let last = self.ai_tab.last_prompt.to_lowercase();
                    let wants_new = last.contains("새로") || last.contains("다른") || last.contains("새");
                    let existing: Vec<String> = if wants_new {
                        self.tracks
                            .iter()
                            .map(|t| {
                                t.title
                                    .chars()
                                    .filter(|c| c.is_alphanumeric())
                                    .flat_map(|c| c.to_lowercase())
                                    .collect::<String>()
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let ai_account = self
                        .active_ai_account()
                        .and_then(|acc| ProviderKind::from_slug(&acc.kind).map(|k| (k, acc)));
                    let step_owned = step.clone();
                    let remaining = steps[step_idx + 1..].to_vec();
                    let tx = self.worker_tx.clone();
                    let id = self.ai_request_id;
                    self.ai_tab.busy = true;
                    self.ai_tab.status = format!("YouTube에서 '{}' 검색 중...", query);
                    std::thread::spawn(move || {
                        let mut items: Vec<(String, String)> = match ytdlp.clone() {
                            Some(tool) => converter::search_youtube(&tool, &query, limit)
                                .into_iter()
                                .map(|(title, url)| (url, title))
                                .collect(),
                            None => Vec::new(),
                        };
                        // If the only result does not even contain the query, retry
                        // with a refined query (helps '심장이아파' -> '심장이 아파').
                        if items.len() == 1 {
                            let normalize = |s: &str| -> String {
                                s.chars()
                                    .filter(|c| c.is_alphanumeric())
                                    .flat_map(|c| c.to_lowercase())
                                    .collect()
                            };
                            let qn = normalize(&query);
                            let tn = normalize(&items[0].1);
                            if !qn.is_empty() && !tn.contains(&qn) && qn.len() >= 2 {
                                if let Some(tool) = ytdlp {
                                    let refined = format!("{} 노래", query.trim());
                                    let extra = converter::search_youtube(&tool, &refined, limit)
                                        .into_iter()
                                        .map(|(title, url)| (url, title))
                                        .collect::<Vec<_>>();
                                    if !extra.is_empty() {
                                        items = extra;
                                    }
                                }
                            }
                        }
                        // For "새로/다른" requests, drop candidates already in the
                        // library so we do not re-download the same song.
                        if wants_new && !items.is_empty() {
                            let filtered: Vec<(String, String)> = items
                                .iter()
                                .filter(|(_, title)| {
                                    let tn: String = title
                                        .chars()
                                        .filter(|c| c.is_alphanumeric())
                                        .flat_map(|c| c.to_lowercase())
                                        .collect();
                                    !existing
                                        .iter()
                                        .any(|e| !e.is_empty() && (tn.contains(e) || e.contains(&tn)))
                                })
                                .cloned()
                                .collect();
                            if !filtered.is_empty() {
                                items = filtered;
                            }
                        }
                        // When several results come back, ask the AI to pick the
                        // actual song (not a sports clip / compilation) so the
                        // first result is the one we download by default.
                        if items.len() > 1 {
                            if let Some((kind, account)) = ai_account {
                                let candidates: Vec<(String, String)> = items
                                    .iter()
                                    .map(|(url, title)| (title.clone(), url.clone()))
                                    .collect();
                                if let Ok((url, _usage, _model)) =
                                    providers::pick_song(kind, &account, &query, &candidates)
                                {
                                    if let Some(pos) = items.iter().position(|(u, _)| *u == url) {
                                        if pos != 0 {
                                            let picked = items.remove(pos);
                                            items.insert(0, picked);
                                        }
                                    }
                                }
                            }
                        }
                        let _ = tx.send(WorkerMessage::AgentSearchDone {
                            id,
                            step: step_owned,
                            query,
                            items,
                            remaining,
                            context,
                            results,
                            has_async,
                            radio_was_on,
                        });
                    });
                    return;
                }
                providers::AgentStepKind::NowPlaying => {
                    results.push(self.now_playing_text());
                }
                providers::AgentStepKind::LibrarySummary => {
                    results.push(self.library_summary());
                }
                providers::AgentStepKind::GenerateMusic => {
                    let seconds = if step.seconds > 0.0 {
                        step.seconds
                    } else {
                        music::DEFAULT_DURATION
                    };
                    if step.continuous {
                        self.continuous_music_spec = Some(step.clone());
                        self.continuous_music_count = 1;
                    } else {
                        self.continuous_music_spec = None;
                        self.continuous_music_count = 0;
                    }
                    if step.continuous {
                        results.push(format!(
                            "🎵 AI 음악을 생성합니다... (곡 길이 약 {:.0}초, 연속 생성 ON · 다음 곡도 자동 생성·예약)",
                            seconds
                        ));
                    } else if step.queue_next && !self.player.current_path().is_empty() {
                        results.push(format!(
                            "🎵 AI 음악을 생성합니다... (곡 길이 약 {:.0}초, 현재 곡 유지 · 끝나면 다음 곡으로 재생)",
                            seconds
                        ));
                    } else {
                        results.push(format!(
                            "🎵 AI 음악을 생성합니다... (곡 길이 약 {:.0}초, 다운로드 폴더에 저장)",
                            seconds
                        ));
                    }
                    self.start_music_generation(step);
                    has_async = true;
                }
                providers::AgentStepKind::None => {}
            }
        }

        // Auto DJ with nothing playing: start a song after all steps have run,
        // so a play or download step is never preempted.
        let radio_fetches = self.radio.as_ref().is_some_and(|radio| radio.fetches_new_songs());
        // Only when this request turned the radio on: "볼륨 줄여" while the
        // radio plays must not fetch songs.
        let radio_started = steps
            .iter()
            .any(|step| step.kind == providers::AgentStepKind::AutoDj && step.enabled);
        if self.player_tab.auto_dj
            && radio_fetches
            && radio_started
            && self.music_cancel.is_none()
        {
            let idle = self.player.current_path().is_empty() && self.agent_autoplay_jobs.is_empty();
            let plays_own_song = steps.iter().any(|step| {
                matches!(
                    step.kind,
                    providers::AgentStepKind::Play
                        | providers::AgentStepKind::Download
                        | providers::AgentStepKind::QueueAdd
                        | providers::AgentStepKind::GenerateMusic
                )
            });
            // "더 좋은 노래 틀어줘 / 바로 틀어줘 / 시티팝으로 바꿔줘" while the
            // radio plays: switch now instead of waiting for the song to end.
            let switch_now = !plays_own_song
                && (radio_was_on || wants_play_now(&self.ai_tab.last_prompt));
            if idle || switch_now {
                self.start_auto_dj();
            } else {
                // Get the next song ready so the radio has no gap.
                self.start_radio_pick(false);
            }
        } else if self.player_tab.auto_dj
            && self.player.current_path().is_empty()
            && self.agent_autoplay_jobs.is_empty()
            && self.music_cancel.is_none()
        {
            let blocked = self.auto_dj_blocked_paths();
            let track = self
                .player_tab
                .queue
                .iter()
                .find(|track| !blocked.contains(&track.path))
                .cloned()
                .or_else(|| self.auto_dj_fallback_track());
            if let Some(track) = track {
                let _ = self.player.play_file(&track.path);
            }
        }

        if !results.is_empty() {
            self.push_or_append_turn_assistant(&results.join("\n"));
        }
        if !has_async {
            self.ai_tab.busy = false;
            self.ai_tab.live_thinking.clear();
            self.ai_tab.status = "완료".into();
            self.ai_tab.turn_msg_idx = None;
        }
    }

    /// Remember search results for later steps (and as "last").
    fn remember_agent_items(
        context: &mut HashMap<String, Vec<(String, String)>>,
        step: &providers::AgentStep,
        items: Vec<(String, String)>,
    ) {
        if items.is_empty() {
            return;
        }
        let key = if !step.id.is_empty() {
            step.id.clone()
        } else if !step.from.is_empty() {
            step.from.clone()
        } else {
            format!("r{}", context.len() + 1)
        };
        context.insert(key, items.clone());
        context.insert("last".to_string(), items);
    }

    /// Queue a download job. `autoplay` plays the file when it finishes.
    fn enqueue_agent_download(
        &mut self,
        url: &str,
        title: &str,
        step: &providers::AgentStep,
        autoplay: bool,
    ) -> Result<usize, String> {
        // Never queue the same URL twice while it is still downloading.
        if self.jobs.iter().any(|job| {
            job.url == url && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
        }) {
            return Err(format!(
                "이미 다운로드 중입니다: {title} — 완료되면 자동으로 재생합니다. 잠시만 기다려주세요."
            ));
        }
        let ytdlp = converter::ytdlp_path("")
            .ok_or_else(|| "yt-dlp 를 찾을 수 없습니다. 설정에서 설치해주세요.".to_string())?;
        let ffmpeg = converter::ffmpeg_path("");
        let mode = match step.kind_hint {
            providers::PlanKind::Video => JobMode::Video,
            _ => JobMode::Audio,
        };
        let save_path = match mode {
            JobMode::Audio => self.settings.audio_root(),
            JobMode::Video => self.settings.video_root(),
        };
        let options = JobOptions {
            mode,
            quality: self.convert_tab.quality.clone(),
            format: self.convert_tab.format.clone(),
            video_quality: self.convert_tab.video_quality.clone(),
            video_format: self.convert_tab.video_format.clone(),
            save_path,
        };

        let (job_tx, job_rx) = std::sync::mpsc::channel::<QueueEvent>();
        let worker_tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            while let Ok(event) = job_rx.recv() {
                if worker_tx.send(WorkerMessage::Queue(event)).is_err() {
                    break;
                }
            }
        });

        let id = self.next_job_id;
        self.next_job_id += 1;
        self.jobs.push(Job {
            id,
            url: url.to_string(),
            title: if title.is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
            status: JobStatus::Waiting,
            percent: 0.0,
            eta: String::new(),
            file_path: String::new(),
            options: options.clone(),
        });
        self.chat_jobs.insert(
            id,
            if title.is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
        );
        let cancel = Arc::new(Mutex::new(false));
        self.cancel_flags.insert(id, cancel.clone());
        if autoplay {
            self.agent_autoplay_jobs.insert(id);
        }

        let url = url.to_string();
        std::thread::spawn(move || {
            converter::run_job(
                id,
                &url,
                &options,
                &ytdlp,
                ffmpeg.as_deref(),
                job_tx,
                cancel,
            );
        });
        Ok(id)
    }

    /// Resolve a step to one song, in a fixed order every action shares:
    /// explicit path -> earlier result -> library -> running download -> YouTube.
    fn resolve_track(
        &self,
        step: &providers::AgentStep,
        context: &HashMap<String, Vec<(String, String)>>,
    ) -> Resolved {
        let query = step.query.trim();

        if !step.path.is_empty() {
            let title = step
                .path
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&step.path)
                .to_string();
            return Resolved::Local { path: step.path.clone(), title };
        }

        if let Some((target, title)) = context_item(context, &step.from, step.index, query) {
            return self.classify_target(target, title, query);
        }

        if query.is_empty() {
            return Resolved::NotFound("재생할 곡을 찾지 못했습니다.".to_string());
        }
        if let Some(found) = self.local_or_downloading(query, "") {
            return found;
        }
        let Some(ytdlp) = converter::ytdlp_path("") else {
            return Resolved::NotFound(
                "yt-dlp 를 찾을 수 없습니다. 설정에서 설치해주세요.".to_string(),
            );
        };
        let candidates = converter::search_youtube(&ytdlp, query, 3);
        match pick_best_match(&candidates, query, step.kind_hint) {
            Some((title, url)) => self.classify_target(url, title, query),
            None => Resolved::NotFound(format!("YouTube에서 '{query}'를 찾지 못했습니다.")),
        }
    }

    /// A found target: a local path stays local, a URL is checked against
    /// the library and the running downloads before it is downloaded.
    fn classify_target(&self, target: String, title: String, query: &str) -> Resolved {
        if !target.starts_with("http") {
            return Resolved::Local { path: target, title };
        }
        let wanted = if title.trim().is_empty() { query } else { title.as_str() };
        if let Some(found) = self.local_or_downloading(wanted, &target) {
            return found;
        }
        Resolved::Remote { url: target, title }
    }

    /// The song as a library file or a download already in progress.
    fn local_or_downloading(&self, wanted: &str, url: &str) -> Option<Resolved> {
        let active: Vec<(usize, &str, &str)> = self
            .jobs
            .iter()
            .filter(|job| matches!(job.status, JobStatus::Waiting | JobStatus::Running))
            .map(|job| (job.id, job.url.as_str(), job.title.as_str()))
            .collect();
        find_local_or_downloading(&self.tracks, &active, wanted, url)
    }

    /// Fill in the title a model left out, from the user's own request.
    fn fill_missing_title(&self, step: &mut providers::AgentStep) -> Result<(), String> {
        if !step.query.trim().is_empty() || !step.from.is_empty() || !step.path.is_empty() {
            return Ok(());
        }
        match empty_play_title(&self.ai_tab.last_prompt) {
            EmptyPlay::Title(title) => {
                step.query = title;
                Ok(())
            }
            _ => Err("어떤 곡인지 알 수 없었어요. 곡 이름을 다시 말해주세요.".to_string()),
        }
    }

    /// Download the item a step refers to.
    fn agent_download(
        &mut self,
        step: &providers::AgentStep,
        context: &mut HashMap<String, Vec<(String, String)>>,
    ) -> String {
        let mut step = step.clone();
        if let Err(e) = self.fill_missing_title(&mut step) {
            return e;
        }
        match self.resolve_track(&step, context) {
            Resolved::Local { path, title } => {
                if step.autoplay {
                    self.play_local_agent_file(&path, &title)
                } else {
                    format!("이미 라이브러리에 있습니다: {title}")
                }
            }
            Resolved::Downloading { job_id, title } => {
                if step.autoplay {
                    self.agent_autoplay_jobs.insert(job_id);
                    format!("'{title}' 이미 다운로드 중이에요. 끝나면 재생합니다.")
                } else {
                    format!("이미 다운로드 중입니다: {title}")
                }
            }
            Resolved::Remote { url, title } => {
                if step.autoplay && self.should_stream_request() {
                    return self.play_stream_agent(&url, &title);
                }
                match self.enqueue_agent_download(&url, &title, &step, step.autoplay) {
                    Ok(_) if step.autoplay => {
                        format!("'{title}' 다운로드 중... 끝나면 자동으로 재생합니다.")
                    }
                    Ok(_) => format!("다운로드 시작: {title}"),
                    Err(e) => e,
                }
            }
            Resolved::NotFound(e) => e,
        }
    }

    /// Play the item a step refers to (downloading first when needed).
    fn agent_play(
        &mut self,
        step: &providers::AgentStep,
        context: &mut HashMap<String, Vec<(String, String)>>,
    ) -> String {
        // "지금 곡 / 이 곡" refers to the current track, not a new search.
        let self_reference = [
            "지금 곡",
            "지금곡",
            "현재 곡",
            "현재곡",
            "이 곡",
            "이곡",
            "듣고 있는",
            "재생 중인",
            "방금 그 곡",
        ];
        let mut step = step.clone();
        let empty = step.query.trim().is_empty() && step.from.is_empty() && step.path.is_empty();
        let mut wants_current = self_reference.iter().any(|word| step.query.contains(word));
        if empty {
            // The model left out the title: take it from this request
            // ("TURN ON THE RADIO 틀어줘"), never silently replay the current song.
            match empty_play_title(&self.ai_tab.last_prompt) {
                EmptyPlay::Title(title) => step.query = title,
                EmptyPlay::Current => wants_current = true,
                EmptyPlay::Unknown => {
                    return "어떤 곡을 틀지 알 수 없었어요. 곡 이름을 다시 말해주세요.".to_string();
                }
            }
        }
        if wants_current {
            let current = self.player.current_path().to_string();
            if current.is_empty() {
                return "재생 중인 곡이 없습니다. 먼저 곡을 골라주세요.".to_string();
            }
            let title = current.rsplit(['\\', '/']).next().unwrap_or(&current).to_string();
            return self.play_local_agent_file(&current, &title);
        }

        match self.resolve_track(&step, context) {
            Resolved::Local { path, title } => self.play_local_agent_file(&path, &title),
            Resolved::Downloading { job_id, title } => {
                self.agent_autoplay_jobs.insert(job_id);
                format!("'{title}' 다운로드 중... 끝나면 자동으로 재생합니다.")
            }
            Resolved::Remote { url, title } => {
                if self.should_stream_request() {
                    self.play_stream_agent(&url, &title)
                } else {
                    match self.enqueue_agent_download(&url, &title, &step, true) {
                        Ok(_) => format!("'{title}' 다운로드 중... 끝나면 자동으로 재생합니다."),
                        Err(e) => e,
                    }
                }
            }
            Resolved::NotFound(e) => e,
        }
    }

    fn play_local_agent_file(&mut self, path: &str, title: &str) -> String {
        if !std::path::Path::new(path).exists() {
            return format!("파일을 찾을 수 없습니다: {path}");
        }
        match self.player.play_file(path) {
            Ok(()) => {
                let note = format!("▶ 재생: {title}");
                self.player_tab.status = note.clone();
                self.ai_tab.status = note.clone();
                note
            }
            Err(e) => format!("재생할 수 없습니다: {e}"),
        }
    }

    /// True when the user explicitly asked to save/download a file, in which
    /// case streaming mode must not take over.
    fn explicit_download_requested(&self) -> bool {
        let prompt = self.ai_tab.last_prompt.to_lowercase();
        if providers::precision::refuses_download(&prompt) {
            return false;
        }
        prompt.contains("다운")
            || prompt.contains("저장")
            || prompt.contains("소장")
            || prompt.contains("내려받")
            || prompt.contains("받아")
            || prompt.contains("받고")
            || prompt.contains("받기")
            || prompt.contains("받으")
            || prompt.contains("mp3")
            || prompt.contains("mp4")
            || prompt.contains("download")
    }

    fn should_stream(&self) -> bool {
        self.settings.stream_mode
    }

    /// Streaming for a direct chat request, unless the user asked to save it.
    fn should_stream_request(&self) -> bool {
        self.should_stream() && !self.explicit_download_requested()
    }

    /// Play a YouTube song immediately, without writing it to disk.
    fn play_stream_agent(&mut self, url: &str, title: &str) -> String {
        let video = video_id(url);
        if !video.is_empty() {
            self.video_ids.insert(url.to_string(), video);
        }
        match self.player.play_stream(url, title) {
            Ok(()) => {
                let note = if self.settings.skip_sponsors {
                    format!("▶ 스트리밍: {title} (광고 구간 자동 스킵)")
                } else {
                    format!("▶ 스트리밍: {title}")
                };
                self.player_tab.status = note.clone();
                self.ai_tab.status = note.clone();
                note
            }
            Err(e) => format!("스트리밍할 수 없습니다: {e}"),
        }
    }

    /// Add an item to the play queue.
    fn agent_queue_add(
        &mut self,
        step: &providers::AgentStep,
        context: &mut HashMap<String, Vec<(String, String)>>,
    ) -> String {
        let mut step = step.clone();
        if let Err(e) = self.fill_missing_title(&mut step) {
            return e;
        }
        match self.resolve_track(&step, context) {
            Resolved::Local { path, title } => self.queue_local_track(&path, &title),
            Resolved::Downloading { job_id, title } => {
                self.agent_queue_jobs.insert(job_id, title.clone());
                format!("'{title}' 다운로드가 끝나면 큐에 추가합니다.")
            }
            Resolved::Remote { url, title } => {
                match self.enqueue_agent_download(&url, &title, &step, false) {
                    Ok(id) => {
                        self.agent_queue_jobs.insert(id, title.clone());
                        format!("'{title}' 다운로드가 끝나면 큐에 추가합니다.")
                    }
                    Err(e) => e,
                }
            }
            Resolved::NotFound(e) => e,
        }
    }

    fn queue_local_track(&mut self, path: &str, title: &str) -> String {
        if self.player_tab.queue.iter().any(|track| track.path == path) {
            return format!("이미 큐에 있습니다: {title}");
        }
        let track = self
            .tracks
            .iter()
            .find(|track| track.path == path)
            .cloned()
            .unwrap_or_else(|| crate::library::Track {
                id: path.to_string(),
                path: path.to_string(),
                file_name: title.to_string(),
                title: title.to_string(),
                artist: String::new(),
                album: String::new(),
                ext: "mp3".into(),
                size: 0,
                modified_at: 0,
            });
        self.player_tab.queue.push(track);
        if self.player_tab.auto_dj {
            // Auto DJ plays it right after the current song.
            self.up_next.push_back(path.to_string());
        }
        format!("큐에 추가: {title}")
    }

    /// Insert a track right after the currently playing song so it plays next
    /// without interrupting what the user is listening to.
    fn queue_next_local_track(&mut self, path: &str, title: &str) -> String {
        let track = self
            .tracks
            .iter()
            .find(|track| track.path == path)
            .cloned()
            .unwrap_or_else(|| crate::library::Track {
                id: path.to_string(),
                path: path.to_string(),
                file_name: title.to_string(),
                title: title.to_string(),
                artist: String::new(),
                album: String::new(),
                ext: "mp3".into(),
                size: 0,
                modified_at: 0,
            });
        self.player_tab.queue.retain(|t| t.path != path);
        let current = self.player.current_path();
        if let Some(pos) = self.player_tab.queue.iter().position(|t| t.path == current) {
            let insert_at = (pos + 1).min(self.player_tab.queue.len());
            self.player_tab.queue.insert(insert_at, track);
        } else {
            self.player_tab.queue.push(track);
        }
        self.up_next.retain(|p| p != path);
        self.up_next.push_front(path.to_string());
        format!("⏭ 다음 곡 예약: {title} (현재 곡이 끝나면 재생)")
    }

    /// A short description of the library (used by the assistant).
    fn library_summary(&self) -> String {
        let total = self.tracks.len();
        let mut artists: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut folders: Vec<String> = Vec::new();
        for track in &self.tracks {
            if !track.artist.is_empty() {
                *artists.entry(track.artist.clone()).or_insert(0) += 1;
            }
            let folder = track
                .path
                .rsplitn(2, '\\')
                .nth(1)
                .unwrap_or("")
                .to_string();
            if !folder.is_empty() && !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        let top_artists: Vec<String> = artists
            .iter()
            .rev()
            .take(8)
            .map(|(name, count)| format!("{name}({count})"))
            .collect();
        format!(
            "총 {}곡, 폴더: {}, 아티스트: {}",
            total,
            if folders.is_empty() {
                "없음".to_string()
            } else {
                folders.join(", ")
            },
            if top_artists.is_empty() {
                "없음".to_string()
            } else {
                top_artists.join(", ")
            }
        )
    }

    /// Find a library track whose title/file name matches `wanted`.
    fn find_library_track_for(&self, wanted: &str) -> Option<crate::library::Track> {
        match_library_track(&self.tracks, wanted).cloned()
    }

    /// Kick off a background fetch of the YouTube thumbnail for `path` (if any).
    fn request_thumbnail(&mut self, path: &str) {
        if path.is_empty() || self.thumbnail_requested.contains(path) {
            return;
        }
        // Streamed songs have a YouTube URL instead of a library path.
        if path.starts_with("http") {
            let vid = video_id(path);
            if vid.is_empty() {
                return;
            }
            self.video_ids.insert(path.to_string(), vid);
        }
        let vid = self.video_ids.get(path).cloned();
        let local = !path.starts_with("http");
        if vid.is_none() && !local {
            return;
        }
        self.thumbnail_requested.insert(path.to_string());
        let tx = self.worker_tx.clone();
        let path = path.to_string();
        std::thread::spawn(move || {
            // The cover stored in the song file comes first (works offline).
            if local {
                if let Some(bytes) = audio_file::cover_art(&path) {
                    let _ = tx.send(WorkerMessage::Thumbnail(path, bytes));
                    return;
                }
            }
            let Some(vid) = vid else {
                return;
            };
            let url = format!("https://img.youtube.com/vi/{vid}/mqdefault.jpg");
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build();
            if let Ok(client) = client {
                if let Ok(resp) = client.get(&url).send() {
                    if let Ok(bytes) = resp.bytes() {
                        let _ = tx.send(WorkerMessage::Thumbnail(path, bytes.to_vec()));
                    }
                }
            }
        });
    }

    /// A short description of what is playing right now.
    fn now_playing_text(&self) -> String {
        if self.player.current_path().is_empty() {
            return "재생 중인 곡 없음".to_string();
        }
        format!(
            "{}{} ({})",
            self.player.display_title(),
            if self.player.is_stream() {
                " · YouTube 스트리밍"
            } else {
                ""
            },
            if self.player.is_playing() { "재생 중" } else { "정지" }
        )
    }
    fn start_library_plan(&mut self, prompt: &str) {
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "라이브러리를 정리하는 중...".into();

        let mut account = account;
        account.model = self.chosen_model(&account);

        // (path, file name) of every track.
        let files: Vec<(String, String)> = self
            .tracks
            .iter()
            .map(|track| (track.path.clone(), track.file_name.clone()))
            .collect();

        let prompt = prompt.to_string();
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::plan_library(kind, &account, &prompt, &files)
            }))
            .unwrap_or_else(|_| Err("정리 계획 생성 중 오류가 발생했습니다.".to_string()));
            let _ = tx.send(WorkerMessage::LibraryPlan(id, result));
        });
    }

    /// Apply the clean-up plan (tags, names, folders, duplicates).
    ///
    /// Runs in a background thread so a large library never freezes the UI.
    fn apply_library_plan(&mut self) {
        let plans = std::mem::take(&mut self.ai_tab.pending_tidy);
        if plans.is_empty() {
            return;
        }
        let Some(ffmpeg) = converter::ffmpeg_path(&self.settings.ffmpeg_path) else {
            self.show_toast("ffmpeg 이 없어 태그를 쓸 수 없습니다.", true);
            self.ai_tab.pending_tidy = plans;
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "파일을 정리하는 중...".into();
        let root = PathBuf::from(self.settings.audio_root());
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let results = library_ops::apply_plan(&ffmpeg, &root, &plans);
            let _ = tx.send(WorkerMessage::LibraryApplied(id, results));
        });
    }

    /// Ask the assistant to build a play queue out of the library.
    fn start_queue_plan(&mut self, prompt: &str) {
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "큐를 만드는 중...".into();

        let mut account = account;
        account.model = self.chosen_model(&account);

        let candidates: Vec<(String, String)> = self
            .tracks
            .iter()
            .map(|track| (track.path.clone(), track.title.clone()))
            .collect();

        let prompt = prompt.to_string();
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::plan_queue(kind, &account, &prompt, &candidates)
            }))
            .unwrap_or_else(|_| Err("큐 생성 중 오류가 발생했습니다.".to_string()));
            let _ = tx.send(WorkerMessage::QueuePlan(id, result));
        });
    }

    /// Remember a track that started playing (newest last, no duplicates).
    fn remember_play(&mut self, path: &str) {
        // Keep enough history for the no-repeat window and the "최근 들은 곡"
        // list without growing forever. The tab's copy follows renames.
        let keep = (AUTO_DJ_NO_REPEAT * 6).max(60);
        remember_recent_play(&mut self.player_tab.recent, path, keep);
        self.recent_plays = self.player_tab.recent.clone();
    }

    /// Record a track change. A track counts as played once it starts.
    fn track_play_history(&mut self) {
        let current = self.player.current_path().to_string();
        if current == self.last_seen_path {
            return;
        }
        let previous = std::mem::replace(&mut self.last_seen_path, current.clone());
        if !previous.is_empty() {
            self.remember_play(&previous);
        }
        if !current.is_empty() {
            self.remember_play(&current);
            // Started some other way than by its reservation: do not play it twice.
            let reserved = self.up_next.len();
            self.up_next.retain(|path| path != &current);
            if self.up_next.len() != reserved {
                self.maybe_schedule_continuous_music(false);
            }
            if !current.starts_with("http") {
                *self.player_tab.play_counts.entry(current).or_insert(0) += 1;
            }
        }
    }

    /// Paths auto DJ must avoid: the current track plus the last five plays.
    fn auto_dj_blocked_paths(&self) -> Vec<String> {
        blocked_recent_paths(
            &self.recent_plays,
            &self.player.current_path(),
            AUTO_DJ_NO_REPEAT,
        )
    }

    /// Pick a library track outside the no-repeat window (offline fallback).
    fn auto_dj_fallback_track(&self) -> Option<library::Track> {
        let blocked = self.auto_dj_blocked_paths();
        let current = self.player.current_path().to_string();
        let pick = |candidates: &[&library::Track]| -> Option<library::Track> {
            if candidates.is_empty() {
                return None;
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as usize)
                .unwrap_or(0);
            Some(candidates[now % candidates.len()].clone())
        };

        let strict: Vec<&library::Track> = self
            .tracks
            .iter()
            .filter(|track| !blocked.contains(&track.path))
            .collect();
        if let Some(track) = pick(&strict) {
            return Some(track);
        }
        // A library smaller than the window: at least avoid the current track.
        let relaxed: Vec<&library::Track> = self
            .tracks
            .iter()
            .filter(|track| track.path != current)
            .collect();
        if let Some(track) = pick(&relaxed) {
            return Some(track);
        }
        let all: Vec<&library::Track> = self.tracks.iter().collect();
        pick(&all)
    }

    /// Keep the music going when the assistant is not available.
    fn play_auto_dj_fallback(&mut self) {
        if let Some(track) = self.auto_dj_fallback_track() {
            if self.player.play_file(&track.path).is_ok() {
                self.player_tab.status = format!("AI 없이 다음 곡: {}", track.title);
            }
        }
    }

    /// Ask the assistant for songs that fit the radio, find them on YouTube
    /// (in the background) and come back with `RadioPicks`.
    /// `play_now`: play the first pick; otherwise only get the next one ready.
    fn start_radio_pick(&mut self, play_now: bool) {
        if self.radio_busy {
            return;
        }
        // The next song is already ready (or downloading).
        if !play_now
            && (!self.radio_ready.is_empty()
                || !self.radio_prefetch_jobs.is_empty()
                || !self.radio_stream_ready.is_empty())
        {
            return;
        }
        let Some(radio) = self.radio.clone() else {
            return;
        };
        let Some(mut account) = self.active_ai_account() else {
            if play_now {
                self.play_auto_dj_fallback();
            }
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            if play_now {
                self.play_auto_dj_fallback();
            }
            return;
        };
        if account.kind == "gemini" {
            account.model = providers::gemini::DEFAULT_MODEL.to_string();
        }
        let Some(ytdlp) = converter::ytdlp_path("") else {
            self.ai_tab.messages.push(ChatMessage::assistant(
                "yt-dlp 가 없어 새 곡을 찾을 수 없습니다. 설정에서 설치해주세요.".to_string(),
            ));
            if play_now {
                self.play_auto_dj_fallback();
            }
            return;
        };

        // Do not suggest what was just played or already picked.
        let mut avoid: Vec<String> = self
            .recent_plays
            .iter()
            .rev()
            .take(15)
            .filter_map(|path| self.tracks.iter().find(|track| &track.path == path))
            .map(|track| {
                if track.title.is_empty() {
                    track.file_name.clone()
                } else {
                    track.title.clone()
                }
            })
            .collect();
        avoid.extend(self.radio_labels.iter().rev().take(20).cloned());
        if !radio.seed.is_empty() {
            avoid.push(radio.seed.clone());
        }
        if radio.prefer_new {
            // "새로운 곡": nothing the user already owns.
            avoid.extend(
                self.tracks
                    .iter()
                    .take(40)
                    .map(|track| if track.title.is_empty() { track.file_name.clone() } else { track.title.clone() }),
            );
        }
        let request = radio.recommend_request(&avoid, 4);

        self.radio_busy = true;
        if play_now {
            self.player_tab.status = format!("📻 {} — 다음 곡을 찾는 중...", radio.describe());
        }
        let generation = self.radio_gen;
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let mut picks: Vec<(String, String, String)> = Vec::new();
            if let Ok((items, _, _)) = providers::plan_items(kind, &account, &request) {
                for item in items {
                    if picks.len() >= 3 {
                        break;
                    }
                    let query = item.search_query();
                    if query.trim().is_empty() {
                        continue;
                    }
                    let candidates = converter::search_youtube(&ytdlp, &query, 3);
                    if let Some((title, url)) =
                        pick_best_match(&candidates, &item.title, providers::PlanKind::Music)
                    {
                        picks.push((item.label(), title, url));
                    }
                }
            }
            let _ = tx.send(WorkerMessage::RadioPicks { generation, play_now, picks });
        });
    }

    /// The radio found songs: play one now and/or get the next one ready.
    fn on_radio_picks(&mut self, play_now: bool, picks: Vec<(String, String, String)>) {
        self.radio_busy = false;
        if !self.player_tab.auto_dj {
            self.radio_waiting = false;
            return;
        }
        let Some(radio) = self.radio.clone() else {
            return;
        };
        let blocked = self.auto_dj_blocked_paths();
        let mut want_play = play_now || self.radio_waiting;
        self.radio_waiting = false;
        let mut want_prefetch = self.radio_ready.is_empty()
            && self.radio_prefetch_jobs.is_empty()
            && self.radio_stream_ready.is_empty();

        for (label, title, url) in picks {
            if !want_play && !want_prefetch {
                break;
            }
            let names = [normalize_title(&label), normalize_title(&title)];
            if names
                .iter()
                .any(|name| !name.is_empty() && self.radio.as_ref().is_some_and(|r| r.picked.contains(name)))
            {
                continue;
            }
            let found = self
                .local_or_downloading(&title, &url)
                .unwrap_or(Resolved::Remote { url: url.clone(), title: title.clone() });
            if let Resolved::Local { path, .. } = &found {
                // Just played, or "새로운 곡" and the user already has it.
                if blocked.contains(path)
                    || (radio.prefer_new && radio.source == RadioSource::Youtube)
                {
                    continue;
                }
            }
            if let Some(radio) = self.radio.as_mut() {
                radio.picked.extend(names.into_iter().filter(|name| !name.is_empty()));
            }
            self.radio_labels.push(label.clone());

            if want_play {
                want_play = false;
                let note = match found {
                    Resolved::Local { path, title } => self.play_local_agent_file(&path, &title),
                    Resolved::Downloading { job_id, .. } => {
                        self.agent_autoplay_jobs.insert(job_id);
                        format!("'{label}' 다운로드 중... 끝나면 재생합니다.")
                    }
                    Resolved::Remote { url, title } => {
                        if self.should_stream() {
                            self.play_stream_agent(&url, &title)
                        } else {
                            match self.enqueue_agent_download(
                                &url,
                                &title,
                                &providers::AgentStep::default(),
                                true,
                            ) {
                                Ok(_) => format!("'{label}' 다운로드 중... 끝나면 재생합니다."),
                                Err(e) => e,
                            }
                        }
                    }
                    Resolved::NotFound(e) => e,
                };
                self.ai_tab
                    .messages
                    .push(ChatMessage::assistant(format!("📻 {}: {note}", radio.describe())));
            } else {
                want_prefetch = false;
                match found {
                    Resolved::Local { path, .. } => self.radio_ready.push_back(path),
                    Resolved::Downloading { job_id, .. } => {
                        self.radio_prefetch_jobs.insert(job_id);
                    }
                    Resolved::Remote { url, title } => {
                        if self.should_stream() {
                            self.radio_stream_ready.push_back((title, url));
                        } else if let Ok(id) = self.enqueue_agent_download(
                            &url,
                            &title,
                            &providers::AgentStep::default(),
                            false,
                        ) {
                            self.radio_prefetch_jobs.insert(id);
                        }
                    }
                    Resolved::NotFound(_) => {}
                }
            }
        }

        if want_play {
            // Nothing new came back (offline, quota): keep the music going.
            self.ai_tab.messages.push(ChatMessage::assistant(
                "📻 새 곡을 찾지 못해 라이브러리에서 다음 곡을 틀어요.".to_string(),
            ));
            self.play_auto_dj_fallback();
        }
    }

    /// Let the assistant pick the next song (auto DJ).
    fn start_auto_dj(&mut self) {
        // 1. Songs the user asked for next come first.
        while let Some(path) = self.up_next.pop_front() {
            if !std::path::Path::new(&path).exists() {
                continue;
            }
            let title = self
                .tracks
                .iter()
                .find(|track| track.path == path)
                .map(|track| {
                    if track.title.is_empty() {
                        track.file_name.clone()
                    } else {
                        track.title.clone()
                    }
                })
                .unwrap_or_else(|| path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string());
            let note = self.play_local_agent_file(&path, &title);
            self.player_tab.status = note;
            if self.radio.as_ref().is_some_and(|radio| radio.fetches_new_songs())
                && self.up_next.is_empty()
            {
                self.start_radio_pick(false);
            }
            return;
        }
        // 2. Radio: a song that is already downloaded plays at once; one that
        //    is still downloading plays when it is ready.
        if self.radio.as_ref().is_some_and(|radio| radio.fetches_new_songs()) {
            // Streaming mode: the next YouTube song is already picked.
            if let Some((title, url)) = self.radio_stream_ready.pop_front() {
                let note = self.play_stream_agent(&url, &title);
                self.ai_tab
                    .messages
                    .push(ChatMessage::assistant(format!("📻 {note}")));
                self.start_radio_pick(false);
                return;
            }
            while let Some(path) = self.radio_ready.pop_front() {
                if !std::path::Path::new(&path).exists() {
                    continue;
                }
                let title = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
                let note = self.play_local_agent_file(&path, &title);
                self.ai_tab.messages.push(ChatMessage::assistant(format!("📻 {note}")));
                self.start_radio_pick(false);
                return;
            }
            if let Some(id) = self.radio_prefetch_jobs.iter().next().copied() {
                self.radio_prefetch_jobs.remove(&id);
                self.agent_autoplay_jobs.insert(id);
                self.player_tab.status = "📻 다음 곡 다운로드가 끝나면 재생합니다.".into();
                return;
            }
            if self.radio_busy {
                // A pick is already on its way; play it when it arrives.
                self.radio_waiting = true;
            } else {
                self.start_radio_pick(true);
            }
            return;
        }
        self.start_library_dj();
    }

    /// Library auto DJ: the assistant picks the next song from the library.
    fn start_library_dj(&mut self) {
        // Auto DJ runs in its own thread: a chat request must not stop the
        // music. Without this the DJ would silently stop when the user is
        // talking to the assistant.
        let Some(account) = self.active_ai_account() else {
            self.play_auto_dj_fallback();
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.play_auto_dj_fallback();
            return;
        };

        let mut account = account;
        if account.kind == "gemini" {
            account.model = providers::gemini::DEFAULT_MODEL.to_string();
        }

        // The no-repeat window is based on what actually played, not on the
        // queue (the queue may be the whole library).
        let recent_titles: Vec<String> = self
            .recent_plays
            .iter()
            .rev()
            .take(AUTO_DJ_NO_REPEAT)
            .filter_map(|path| {
                self.tracks
                    .iter()
                    .find(|track| &track.path == path)
                    .map(|track| track.title.clone())
            })
            .collect();
        let last = self.player.current_path().to_string();
        let last_title = self
            .tracks
            .iter()
            .find(|track| track.path == last)
            .map(|track| track.title.clone())
            .unwrap_or_else(|| {
                last.rsplit(['\\', '/'])
                    .next()
                    .unwrap_or("")
                    .to_string()
            });
        let blocked = self.auto_dj_blocked_paths();
        let mut candidates: Vec<(String, String)> = self
            .tracks
            .iter()
            .filter(|track| !blocked.contains(&track.path))
            .map(|track| (track.path.clone(), track.title.clone()))
            .collect();
        if candidates.is_empty() {
            // A library smaller than the window: at least avoid the current track.
            candidates = self
                .tracks
                .iter()
                .filter(|track| track.path != last)
                .map(|track| (track.path.clone(), track.title.clone()))
                .collect();
        }
        if candidates.is_empty() {
            candidates = self
                .tracks
                .iter()
                .map(|track| (track.path.clone(), track.title.clone()))
                .collect();
        }
        if candidates.is_empty() {
            return;
        }

        let request = format!(
            "지금 마지막으로 들은 곡은 \"{last_title}\" 입니다. \
             최근에 들은 곡: {}. 이 곡들은 다시 고르지 마세요. \
             이 흐름에 이어서 듣기 좋은 곡을 1곡만 골라주세요.{}",
            if recent_titles.is_empty() {
                "없음".to_string()
            } else {
                recent_titles.join(", ")
            },
            match &self.radio {
                Some(radio) => format!(" 사용자가 원하는 조건: {}.", radio.describe()),
                None => String::new(),
            }
        );

        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = providers::plan_queue(kind, &account, &request, &candidates);
            let next = result
                .ok()
                .and_then(|(tracks, _, _)| tracks.first().map(|(path, _)| path.clone()));
            let _ = tx.send(WorkerMessage::NextTrack(next));
        });
    }
    /// Turn a free-form request into a list of songs and download them.
    /// Turn a free-form request into a list of items and download them.
    fn start_ai_download(&mut self, prompt: &str) {
        // Use whatever provider is signed in (default account first).
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "AI가 곡 목록을 만드는 중...".into();

        // Titles that are already in the music folder. Duplicate skipping is
        // always on, so a request never downloads a song twice.
        let existing: Vec<String> = self
            .tracks
            .iter()
            .map(|track| normalize_title(&track.title))
            .collect();

        let mut account = account;
        account.model = self.chosen_model(&account);

        let prompt = prompt.to_string();
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerMessage::AiChatNote(
                "AI가 어떤 곡을 찾아야 할지 정리하는 중...".into(),
            ));

            let (items, usage, model) = match providers::plan_items(kind, &account, &prompt) {
                Ok(result) => result,
                Err(e) => {
                    let _ = tx.send(WorkerMessage::AiChatDone(id, Err(e)));
                    return;
                }
            };

            let _ = tx.send(WorkerMessage::AiChatNote(format!(
                "{}개를 찾았습니다. YouTube에서 찾는 중...",
                items.len()
            )));

            let Some(ytdlp) = converter::ytdlp_path("") else {
                let _ = tx.send(WorkerMessage::AiChatDone(
                    id,
                    Err("yt-dlp 를 찾을 수 없습니다. 변환 탭에서 설치해주세요.".into()),
                ));
                return;
            };

            let mut planned: Vec<PlannedItem> = Vec::new();
            let mut seen_ids: Vec<String> = Vec::new();
            let mut seen_titles: Vec<String> = Vec::new();

            for item in items.iter() {
                let query = item.search_query();
                if query.is_empty() {
                    continue;
                }
                let candidates = converter::search_youtube(&ytdlp, &query, 3);
                let Some((title, url)) = pick_best_match(&candidates, &item.title, item.kind) else {
                    planned.push(PlannedItem {
                        label: item.label(),
                        url: String::new(),
                        kind: item.kind,
                        skipped: Some("YouTube에서 찾지 못했습니다.".into()),
                    });
                    continue;
                };

                let id = video_id(&url);
                if !id.is_empty() && seen_ids.contains(&id) {
                    planned.push(PlannedItem {
                        label: title,
                        url,
                        kind: item.kind,
                        skipped: Some("같은 영상 중복이라 건너뜁니다.".into()),
                    });
                    continue;
                }
                seen_ids.push(id);

                let normalized = normalize_title(&title);
                if seen_titles.contains(&normalized) {
                    planned.push(PlannedItem {
                        label: title,
                        url,
                        kind: item.kind,
                        skipped: Some("같은 곡 중복이라 건너뜁니다.".into()),
                    });
                    continue;
                }
                seen_titles.push(normalized);

                if existing.contains(&normalize_title(&item.title)) {
                    planned.push(PlannedItem {
                        label: title,
                        url,
                        kind: item.kind,
                        skipped: Some("이미 있는 곡이라 건너뜁니다.".into()),
                    });
                    continue;
                }

                planned.push(PlannedItem {
                    label: title,
                    url,
                    kind: item.kind,
                    skipped: None,
                });
            }

            let _ = tx.send(WorkerMessage::AiChatDone(id, Ok((planned, usage, model))));
        });
    }

    /// The top bar button of an update that is downloaded and in place.
    fn update_button(&mut self, ui: &mut egui::Ui) {
        if self.update_state.ready.is_none() {
            return;
        }
        let label = format!("업데이트 준비됨 (v{}) · 다시 시작", self.update_state.latest_version);
        if ui
            .add(common::primary_button(label))
            .on_hover_text("듣던 곡과 위치를 기억하고 새 버전으로 다시 켭니다")
            .clicked()
        {
            self.restart_for_update(ui.ctx());
        }
    }

    fn restart_for_update(&mut self, ctx: &egui::Context) {
        self.restart_into = self.update_state.ready.clone();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn save(&mut self) {
        self.settings.recent_plays = self.recent_plays.clone();
        self.settings.chat_history = chat_to_keep(&self.ai_tab.messages);
        let _ = self.settings.save();
    }

    /// Switch between YouTube streaming and download-then-play.
    fn set_stream_mode(&mut self, enabled: bool) {
        self.settings.stream_mode = enabled;
        self.radio_stream_ready.clear();
        self.radio_waiting = false;
        self.save();
        self.show_toast(
            if !enabled {
                "다운로드 후 재생 모드로 바꿨습니다."
            } else if self.settings.skip_sponsors {
                "YouTube 바로 재생 모드를 켰습니다. 다운로드 없이 광고 구간을 건너뛰고 재생합니다."
            } else {
                "YouTube 바로 재생 모드를 켰습니다. 다운로드 없이 바로 재생합니다."
            },
            false,
        );
    }

    /// Turn SponsorBlock ad/sponsor skipping on or off for streams.
    fn set_skip_sponsors(&mut self, enabled: bool) {
        self.settings.skip_sponsors = enabled;
        self.player.set_skip_sponsors(enabled);
        self.save();
        self.show_toast(
            if enabled {
                "다음 스트리밍부터 영상 속 광고·스폰서 구간을 자동으로 건너뜁니다."
            } else {
                "다음 스트리밍부터 영상 속 광고·스폰서 구간을 건너뛰지 않습니다."
            },
            false,
        );
    }
}

/// Push a live progress step, updating the last line in-place when it belongs
/// to the same progress stage (e.g. "ComfyUI에서 음악 생성 중... (5초)" -> "(10초)").
fn push_live_thinking(steps: &mut Vec<String>, line: String) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let stage = progress_stage_prefix(trimmed);
    if let Some(last) = steps.last_mut() {
        if last == trimmed {
            return;
        }
        if !stage.is_empty() && progress_stage_prefix(last) == stage {
            *last = trimmed.to_string();
            return;
        }
    }
    steps.push(trimmed.to_string());
    if steps.len() > 8 {
        let drop = steps.len() - 8;
        steps.drain(0..drop);
    }
}

/// Extract the stage prefix from lines ending with an elapsed/progress suffix
/// such as " (0초)", " (72초)", or " (45%)".
fn progress_stage_prefix(line: &str) -> &str {
    if let Some(idx) = line.rfind(" (") {
        let suffix = &line[idx + 2..];
        if let Some(inner) = suffix.strip_suffix(')') {
            let looks_like_counter = inner
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | '초' | '%' | '/' | ' '))
                && inner.chars().any(|c| c.is_ascii_digit());
            if looks_like_counter {
                return line[..idx].trim_end();
            }
        }
    }
    ""
}

#[cfg(test)]
mod tests {
    use super::{blocked_recent_paths, progress_stage_prefix, push_live_thinking, remember_recent_play};
    use super::{
        context_item, empty_play_title, find_local_or_downloading, match_library_track,
        pick_best_match, prepare_similar_radio, EmptyPlay, Resolved,
    };
    use std::collections::HashMap;

    fn dj_step(genre: &str, prefer_new: bool, source: &str) -> crate::providers::AgentStep {
        crate::providers::AgentStep {
            kind: crate::providers::AgentStepKind::AutoDj,
            enabled: true,
            genre: genre.into(),
            prefer_new,
            source: source.into(),
            ..Default::default()
        }
    }

    #[test]
    fn junk_words_inside_other_words_do_not_count() {
        assert_eq!(super::junk_penalty("sky full of stars", "stars"), 0);
        assert_eq!(super::junk_penalty("olive - discover", "olive"), 0);
        assert!(super::junk_penalty("밤편지 (ky 노래방)", "밤편지") > 0);
        assert!(super::junk_penalty("밤편지 cover by a", "밤편지") > 0);
        assert_eq!(super::junk_penalty("밤편지 cover by a", "밤편지 cover"), 0);
    }

    #[test]
    fn live_thinking_updates_same_progress_stage_in_place() {
        let mut steps = Vec::new();
        push_live_thinking(&mut steps, "ComfyUI에서 음악 생성 중... (0초)".into());
        push_live_thinking(&mut steps, "ComfyUI에서 음악 생성 중... (5초)".into());
        push_live_thinking(&mut steps, "ComfyUI에서 음악 생성 중... (72초)".into());
        assert_eq!(steps, vec!["ComfyUI에서 음악 생성 중... (72초)"]);

        push_live_thinking(&mut steps, "ComfyUI에서 오디오를 내려받는 중...".into());
        assert_eq!(
            steps,
            vec![
                "ComfyUI에서 음악 생성 중... (72초)",
                "ComfyUI에서 오디오를 내려받는 중...",
            ]
        );
        assert_eq!(
            progress_stage_prefix("ComfyUI에서 음악 생성 중... (12초)"),
            "ComfyUI에서 음악 생성 중..."
        );
        assert_eq!(progress_stage_prefix("요청 의도 분석 중…"), "");
    }

    #[test]
    fn youtube_video_ids_are_parsed_from_common_links() {
        assert_eq!(
            super::video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            "dQw4w9WgXcQ"
        );
        assert_eq!(
            super::video_id("https://youtu.be/dQw4w9WgXcQ?t=10"),
            "dQw4w9WgXcQ"
        );
        assert_eq!(
            super::video_id("https://www.youtube.com/shorts/abc123"),
            "abc123"
        );
        assert_eq!(
            super::video_id("https://www.youtube.com/live/live123?si=x"),
            "live123"
        );
        assert_eq!(super::video_id("not a url"), "");
    }

    #[test]
    fn a_jpop_radio_with_new_songs_fetches_from_youtube() {
        let radio = super::RadioSession::from_step(&dj_step("J-POP", true, "")).unwrap();
        assert_eq!(radio.source, super::RadioSource::Youtube);
        assert!(radio.fetches_new_songs());
        assert_eq!(radio.describe(), "J-POP · 새로운 곡");
        let request = radio.recommend_request(&["轍～Wadachi～".to_string()], 4);
        assert!(request.contains("J-POP"));
        assert!(request.contains("4곡"));
        assert!(request.contains("轍～Wadachi～"), "already played songs are excluded");
    }

    #[test]
    fn radio_source_follows_the_request() {
        use super::{RadioSession, RadioSource};
        // A plain "auto DJ on" keeps the library DJ.
        assert!(RadioSession::from_step(&dj_step("", false, "")).is_none());
        // A genre without "new songs": library or YouTube, whatever fits.
        assert_eq!(
            RadioSession::from_step(&dj_step("발라드", false, "")).unwrap().source,
            RadioSource::Mixed
        );
        // "내 음악에서만" wins over everything else.
        let radio = RadioSession::from_step(&dj_step("J-POP", true, "library")).unwrap();
        assert_eq!(radio.source, RadioSource::Library);
        assert!(!radio.fetches_new_songs());
    }

    #[test]
    fn pick_best_match_accepts_a_transliterated_song_but_not_a_mood_sentence() {
        let candidates = vec![(
            "나도 너의 히어로가 되고 싶어🦸: 녹황색사회(Ryoku Shaka) - Mela! [가사/해석/발음]"
                .to_string(),
            "https://youtu.be/mela".to_string(),
        )];
        let picked = pick_best_match(&candidates, "멜라", crate::providers::PlanKind::Music)
            .expect("Mela! is the top result for 멜라");
        assert_eq!(picked.1, "https://youtu.be/mela");
        assert!(pick_best_match(
            &candidates,
            "일할 때 듣기 좋은 노래",
            crate::providers::PlanKind::Music
        )
        .is_none());
    }

    #[test]
    fn similar_radio_uses_named_song_then_current_track_then_topic() {
        use super::{RadioSession, RadioSource};
        let mut radio = RadioSession::from_step(&dj_step("", false, "library")).unwrap();
        prepare_similar_radio(&mut radio, "멜라와 비슷한 노래 틀어줘", "다른 곡.mp3", "이전 주제");
        assert_eq!(radio.seed, "멜라");
        assert!(radio.mood.contains("멜라"));
        assert_eq!(radio.source, RadioSource::Mixed);
        assert!(radio.fetches_new_songs());

        let mut radio = RadioSession::from_step(&dj_step("", false, "library")).unwrap();
        prepare_similar_radio(&mut radio, "유사한 노래 틀어줘", "Leina - 선잠.mp3", "이전 주제");
        assert_eq!(radio.seed, "Leina - 선잠");
        let request = radio.recommend_request(&[], 3);
        assert!(request.contains("기준 곡: Leina - 선잠"));
        assert!(radio.describe().contains("Leina - 선잠"));

        let mut radio = RadioSession::from_step(&dj_step("", false, "library")).unwrap();
        prepare_similar_radio(&mut radio, "유사한 노래 틀어줘", "", "멜라");
        assert_eq!(radio.seed, "멜라");
        assert_eq!(radio.source, RadioSource::Mixed);
    }

    #[test]
    fn a_named_song_never_falls_back_to_the_last_result() {
        let mut context = HashMap::new();
        context.insert(
            "last".to_string(),
            vec![("https://youtu.be/wadachi".to_string(), "Wadachi".to_string())],
        );
        // play{query:"TURN ON THE RADIO"} must search for that song.
        assert!(context_item(&context, "", 0, "TURN ON THE RADIO").is_none());
        // A step without a title may use the last result.
        assert_eq!(context_item(&context, "", 0, "").unwrap().1, "Wadachi");
        // An explicit reference always wins.
        context.insert(
            "r1".to_string(),
            vec![
                ("u0".to_string(), "first".to_string()),
                ("u1".to_string(), "second".to_string()),
            ],
        );
        assert_eq!(context_item(&context, "r1", 1, "anything").unwrap().1, "second");
        assert_eq!(context_item(&context, "r1", 9, "").unwrap().1, "second");
    }

    #[test]
    fn resolving_prefers_the_library_then_a_running_download() {
        let tracks = library();
        let jobs = [(7, "https://youtu.be/radio", "SPYAIR - TURN ON THE RADIO")];

        // In the library: play the file, never download. A Korean spelling
        // ("와다치") is matched via the YouTube title the search returns.
        assert!(matches!(
            find_local_or_downloading(&tracks, &jobs, "Wadachi", ""),
            Some(Resolved::Local { .. })
        ));
        assert!(matches!(
            find_local_or_downloading(
                &tracks,
                &jobs,
                "SPYAIR 『轍～Wadachi～』Music Video（1/8公開映画『銀魂 THE FINAL』主題歌）",
                "https://youtu.be/wadachi"
            ),
            Some(Resolved::Local { .. })
        ));
        // Already downloading (same URL, or the title matches): reuse the job.
        assert!(matches!(
            find_local_or_downloading(&tracks, &jobs, "anything", "https://youtu.be/radio"),
            Some(Resolved::Downloading { job_id: 7, .. })
        ));
        assert!(matches!(
            find_local_or_downloading(&tracks, &jobs, "TURN ON THE RADIO", ""),
            Some(Resolved::Downloading { job_id: 7, .. })
        ));
        // Neither: the caller searches YouTube.
        assert!(find_local_or_downloading(&tracks, &jobs, "Pretender", "").is_none());
    }

    fn track(file_name: &str, title: &str, artist: &str) -> crate::library::Track {
        crate::library::Track {
            id: file_name.into(),
            path: format!("C:/music/{file_name}"),
            file_name: file_name.into(),
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            ext: "mp3".into(),
            size: 0,
            modified_at: 0,
        }
    }

    fn library() -> Vec<crate::library::Track> {
        vec![
            track(
                "SPYAIR 『轍～Wadachi～』Music Video（1/8公開映画『銀魂 THE FINAL』主題歌）.mp3",
                "轍～Wadachi～",
                "SPYAIR",
            ),
            track("달의하루 『염라』 MV.mp3", "", ""),
            track("Leina - 선잠.mp3", "", ""),
        ]
    }

    #[test]
    fn a_different_upload_of_a_local_song_is_found() {
        let tracks = vec![track(
            "날 격렬하게 연주해줘🎸 Leina - 선잠(utatane) [가사발음한글 자막해석].mp3",
            "",
            "",
        )];
        assert!(match_library_track(&tracks, "Leina『うたたね - utatane』MV").is_some());
    }

    #[test]
    fn a_song_name_in_the_request_is_reported() {
        let tracks = library();
        let hits = super::library_hits(&tracks, "선잠으로 노래 바꿔줘");
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("선잠"));
        assert!(super::library_hits(&tracks, "비오는날 듣기 좋은 JPOP 틀어줘").is_empty());
        assert!(super::wants_play_now("더 좋은 노래 틀어줘"));
        assert!(!super::wants_play_now("고마워"));
    }

    #[test]
    fn a_shared_artist_is_not_the_same_song() {
        let tracks = library();
        assert!(match_library_track(&tracks, "SPYAIR - TURN ON THE RADIO (Official Video)").is_none());
        assert!(match_library_track(&tracks, "TURN ON THE LADIO").is_none());
    }

    #[test]
    fn finds_songs_already_in_the_library() {
        let tracks = library();
        let found = |q: &str| match_library_track(&tracks, q).map(|t| t.file_name.clone());
        assert!(found("SPYAIR 『轍～Wadachi～』Music Video（1/8公開映画『銀魂 THE FINAL』主題歌）").unwrap().contains("Wadachi"));
        assert!(found("Wadachi").unwrap().contains("Wadachi"));
        assert!(found("염라").unwrap().contains("염라"));
        assert!(found("날 격렬하게 연주해줘: Leina - 선잠(utatane) [가사/발음/한글 자막/해석]").unwrap().contains("선잠"));
    }

    #[test]
    fn an_empty_play_takes_the_title_from_the_request() {
        assert_eq!(
            empty_play_title("TURN ON THE LADIO 틀어줘"),
            EmptyPlay::Title("TURN ON LADIO".into())
        );
        assert_eq!(empty_play_title("틀어줘"), EmptyPlay::Current);
        assert_eq!(empty_play_title("다시 틀어줘"), EmptyPlay::Current);
        assert_eq!(
            empty_play_title("ai 자동 재생켜줘 그리고 이 노래 다음에 와다치 틀어줘"),
            EmptyPlay::Unknown
        );
    }

    /// Full AI flow: search YouTube, let the provider pick a song, download it.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_picks_a_song_and_downloads_it() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .accounts
            .iter()
            .find(|a| a.is_logged_in())
            .cloned()
        else {
            panic!("no signed-in account found in {}", crate::settings::Settings::config_path().display());
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        println!("using account: {} ({})", account.name, account.kind);

        let ytdlp = crate::converter::ytdlp_path("").expect("yt-dlp not found");
        let ffmpeg = crate::converter::ffmpeg_path("");

        let candidates = crate::converter::search_youtube(&ytdlp, "아이유 밤편지", 5);
        assert!(!candidates.is_empty(), "yt-dlp search returned nothing");

        let (url, _usage, _model) =
            crate::providers::pick_song(kind, &account, "아이유 밤편지", &candidates)
                .expect("the provider did not pick a song");
        println!("picked: {url}");

        let dir = std::env::temp_dir().join("muser-ai-download-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let options = crate::converter::JobOptions {
            mode: crate::converter::JobMode::Audio,
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            save_path: dir.to_string_lossy().to_string(),
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::Mutex::new(false));
        crate::converter::run_job(
            1,
            &url,
            &options,
            &ytdlp,
            ffmpeg.as_deref(),
            tx,
            cancel,
        );

        let mut finished = false;
        while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(240)) {
            match event.status {
                crate::converter::JobStatus::Done => {
                    finished = true;
                    println!("downloaded: {}", event.file_path);
                }
                crate::converter::JobStatus::Error(error) => panic!("download failed: {error}"),
                _ => {}
            }
        }
        assert!(finished, "the download never finished");
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(!files.is_empty(), "no file was written");
    }

    /// The chat flow: request -> song plan -> YouTube search.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_chat_turns_a_request_into_songs() {
        let settings = crate::settings::Settings::load();
        // Use the account the app would use (the default one).
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }
        println!("using account: {} ({})", account.name, account.kind);

        let request = "J-POP 노래중 스파이에어 은혼 노래 중복안되게 받아줘.";
        let (items, usage, model) = crate::providers::plan_items(kind, &account, request)
            .expect("the provider did not plan any songs");
        println!("plan ({}):", items.len());
        for item in &items {
            println!("  - {:?} {} / {}", item.kind, item.artist, item.title);
        }
        println!("usage: {} (model {})", usage.detail, model);
        assert!(!items.is_empty());

        let ytdlp = crate::converter::ytdlp_path("").expect("yt-dlp not found");
        for item in items.iter().take(2) {
            let candidates = crate::converter::search_youtube(&ytdlp, &item.search_query(), 3);
            println!("  query '{}' -> {} results", item.search_query(), candidates.len());
            assert!(!candidates.is_empty(), "no youtube result for {}", item.search_query());
        }
    }

    /// A video request has to end up as video downloads.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_chat_understands_video_requests() {
        let settings = crate::settings::Settings::load();
        // Use the account the app would use (the default one).
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let request = "현재 유튜브에서 가장 핫한 트렌드한 영상 받아줘";
        let (items, _usage, _model) = crate::providers::plan_items(kind, &account, request)
            .expect("the provider did not plan anything");
        println!("plan ({}):", items.len());
        for item in &items {
            println!("  - {:?} query='{}' {}", item.kind, item.search_query(), item.title);
        }
        assert!(!items.is_empty());
    }

    /// A video request has to end up as an mp4 download.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_chat_downloads_a_video() {
        let settings = crate::settings::Settings::load();
        // Use the account the app would use (the default one).
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let request = "현재 유튜브에서 가장 핫한 트렌드한 영상 받아줘";
        let (items, _usage, _model) = crate::providers::plan_items(kind, &account, request)
            .expect("the provider did not plan anything");
        println!("plan ({}):", items.len());
        for item in &items {
            println!("  - {:?} query='{}'", item.kind, item.search_query());
        }
        assert!(!items.is_empty());

        let ytdlp = crate::converter::ytdlp_path("").expect("yt-dlp not found");
        let ffmpeg = crate::converter::ffmpeg_path("");

        let item = items
            .iter()
            .find(|item| item.kind == crate::providers::PlanKind::Video)
            .or_else(|| items.first())
            .expect("no item");

        let candidates = crate::converter::search_youtube(&ytdlp, &item.search_query(), 3);
        assert!(!candidates.is_empty(), "no youtube result");
        let (title, url) = candidates.first().cloned().unwrap();
        println!("downloading video: {title} -> {url}");

        let dir = std::env::temp_dir().join("muser-video-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let options = crate::converter::JobOptions {
            mode: crate::converter::JobMode::Video,
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            save_path: dir.to_string_lossy().to_string(),
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::Mutex::new(false));
        crate::converter::run_job(
            1,
            &url,
            &options,
            &ytdlp,
            ffmpeg.as_deref(),
            tx,
            cancel,
        );

        let mut finished = false;
        while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(300)) {
            match event.status {
                crate::converter::JobStatus::Done => {
                    finished = true;
                    println!("downloaded: {}", event.file_path);
                }
                crate::converter::JobStatus::Error(error) => panic!("download failed: {error}"),
                _ => {}
            }
        }
        assert!(finished, "the download never finished");

        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(!files.is_empty(), "no file was written");
        for file in &files {
            let ext = file
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            println!("  file: {:?} ({} bytes)", file.file_name(), file.metadata().unwrap().len());
            assert!(
                ext == "mp4" || ext == "webm" || ext == "mkv",
                "expected a video file, got {ext}"
            );
        }
    }

    /// The assistant cleans up a real (small) library.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access, ffmpeg and a signed-in provider"]
    fn ai_tidies_the_library() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let ffmpeg = crate::converter::ffmpeg_path("").expect("ffmpeg not found");

        // A small library with two copies of the same song.
        let dir = std::env::temp_dir().join("muser-tidy-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, freq) in [
            ("IU - 밤편지 (밤편지).mp3", 440.0),
            ("iu 밤편지 copy.mp3", 880.0),
            ("Meet Her At The Love Parade.mp3", 660.0),
        ] {
            let out = dir.join(name);
            let status = crate::converter::hidden_command(&ffmpeg)
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={freq}:duration=1"),
                ])
                .arg(&out)
                .status()
                .expect("ffmpeg failed");
            assert!(status.success(), "could not create {name}");
        }

        let files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| {
                let path = entry.path();
                (
                    path.to_string_lossy().to_string(),
                    path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                )
            })
            .collect();
        println!("library ({} files):", files.len());
        for (_, name) in &files {
            println!("  - {name}");
        }

        // The assistant plans the clean-up.
        let (plans, _usage, _model) = crate::providers::plan_library(
            kind,
            &account,
            "파일명을 '가수 - 제목' 으로 정리하고 태그(가수/앨범/장르/무드/언어)를 채워줘. 같은 곡이 있으면 중복 표시해줘.",
            &files,
        )
        .expect("the assistant did not plan anything");
        println!("plan ({}):", plans.len());
        for plan in &plans {
            println!(
                "  - {} -> {} [{}] dup={}",
                plan.path,
                plan.file_name(),
                plan.folder,
                plan.duplicate_of
            );
        }
        assert!(!plans.is_empty());

        // The app applies the plan (same code path as the UI).
        let results = crate::library_ops::apply_plan(&ffmpeg, &dir, &plans);
        for result in &results {
            println!(
                "  applied: {} -> {:?} dup={} err={:?}",
                result.label, result.target, result.duplicate, result.error
            );
        }

        // The result: renamed files, tags written, duplicates moved aside.
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push(path);
                }
            }
        }

        let mut all = Vec::new();
        walk(&dir, &mut all);
        let ffprobe = crate::deps::find("ffprobe.exe", "");
        let mut tagged = 0;
        let mut duplicates = 0;
        for path in &all {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            println!("  file: {name}");
            if name.contains("_중복") || path.to_string_lossy().contains("_중복") {
                duplicates += 1;
            }
            if let Some(ffprobe) = &ffprobe {
                let output = crate::converter::hidden_command(ffprobe)
                    .args([
                        "-v",
                        "quiet",
                        "-print_format",
                        "json",
                        "-show_format",
                        path.to_str().unwrap(),
                    ])
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&output.stdout).to_string();
                if text.contains("\"title\"") || text.contains("\"artist\"") {
                    tagged += 1;
                    println!("    tags: {}", text.replace('\n', " "));
                }
            }
        }
        println!(
            "files={} tagged={} duplicates={}",
            all.len(),
            tagged,
            duplicates
        );
        assert!(all.len() >= 3, "the library lost files");
        assert!(tagged >= 1, "no tags were written");

        let _ = std::fs::remove_dir_all(&dir);
    }


    /// The assistant plans a full interaction (DJ mode).
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_agent_controls_the_player() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let summary = "총 40곡, 폴더: AI, JPOP, ZARD, ...";
        let now_playing = "재생 중인 곡 없음";

        // "프리텐더 받고 틀어줘"
        let (steps, reply, _usage, _model) = crate::providers::plan_agent(
            kind,
            &account,
            "프리텐더 받고 틀어줘",
            summary,
            now_playing,
            "",
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        println!("steps ({}):", steps.len());
        for step in &steps {
            println!("  - {:?}", step.kind);
        }
        assert!(!steps.is_empty(), "no steps returned");
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::SearchYoutube)
                || steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::Play),
            "expected at least one search or play step"
        );

        // "기분 꿀꿀한데 신나는 노래 틀어줘 그리고 자동 추천으로 계속 틀어줘"
        let (steps, reply, ..) = crate::providers::plan_agent(
            kind,
            &account,
            "기분 꿀꿀한데 신나는 노래 틀어줘 그리고 자동 추천으로 계속 틀어줘",
            summary,
            now_playing,
            "",
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        println!("steps ({}):", steps.len());
        for step in &steps {
            println!("  - {:?}", step.kind);
        }
        assert!(!steps.is_empty(), "no steps returned");
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::AutoDj),
            "expected an auto_dj step"
        );

        // "캐치캐치 받아줘" must actually download something.
        let (steps, reply, ..) = crate::providers::plan_agent(
            kind,
            &account,
            "캐치캐치 받아줘",
            summary,
            now_playing,
            "",
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        for step in &steps {
            println!("  - {:?} {:?}", step.kind, step.query);
        }
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::Download),
            "a download request must produce a download step"
        );

        // "프리텐더 받으라고" must download too (it used to only search).
        let (steps, reply, ..) = crate::providers::plan_agent(
            kind,
            &account,
            "프리텐더 받으라고",
            summary,
            now_playing,
            "",
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        for step in &steps {
            println!("  - {:?} {:?}", step.kind, step.query);
        }
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::Download),
            "a download request must produce a download step"
        );
    }

    /// Natural-language variations that do not use the exact example phrases.
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_agent_understands_varied_phrasing() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let summary = "총 40곡, 폴더: AI, JPOP, ZARD, ...";
        let now_playing = "재생 중인 곡 없음";
        let prompts = [
            "지금 듣는 거 볼륨 좀 줄이고 30초 뒤로 돌려줘",
            "이 곡 별로야 다음 곡",
            "방금 그 노래 뭐야?",
            "조용한 카페 분위기로 계속 틀어줘",
            "운동할 때 듣기 좋은 신나는 노래 5개 큐에 넣어줘",
            "어제 라디오에서 들은 잔잔한 여자 발라드 틀어줘",
            "프리텐더 말고 다른 일본 노래 받아줘",
            "정리하지 말고 그냥 지금 곡 틀어줘",
            "2곡만 찾아서 받아줘",
        ];

        let mut results: std::collections::HashMap<&str, Vec<crate::providers::AgentStep>> =
            std::collections::HashMap::new();
        for prompt in prompts {
            let (steps, reply, ..) = crate::providers::plan_agent(
                kind,
                &account,
                prompt,
                summary,
                now_playing,
                "",
            )
            .expect("the assistant did not plan anything");
            println!("\n[{prompt}]");
            println!("  reply: {reply}");
            for step in &steps {
                println!(
                    "  - {:?} query={:?} from={:?} index={} autoplay={}",
                    step.kind, step.query, step.from, step.index, step.autoplay
                );
            }
            results.insert(prompt, steps);
        }

        let steps_for = |prompt: &str| -> &Vec<crate::providers::AgentStep> {
            results.get(prompt).expect("prompt was planned")
        };

        // Clear control commands must not turn into playback.
        let steps = steps_for("지금 듣는 거 볼륨 좀 줄이고 30초 뒤로 돌려줘");
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Volume));
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Seek));

        let steps = steps_for("이 곡 별로야 다음 곡");
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Next));

        let steps = steps_for("방금 그 노래 뭐야?");
        assert!(!steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Play));
        assert!(!steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Download));

        let steps = steps_for("조용한 카페 분위기로 계속 틀어줘");
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::AutoDj));

        let steps = steps_for("운동할 때 듣기 좋은 신나는 노래 5개 큐에 넣어줘");
        let queue_adds: Vec<&crate::providers::AgentStep> = steps
            .iter()
            .filter(|s| s.kind == crate::providers::AgentStepKind::QueueAdd)
            .collect();
        assert!(
            !queue_adds.is_empty()
                || steps
                    .iter()
                    .any(|s| s.kind == crate::providers::AgentStepKind::Queue)
        );
        let mut indices: Vec<usize> = queue_adds.iter().map(|s| s.index).collect();
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(
            indices.len(),
            queue_adds.len(),
            "queue adds must use distinct indices"
        );

        let steps = steps_for("2곡만 찾아서 받아줘");
        let downloads: Vec<&crate::providers::AgentStep> = steps
            .iter()
            .filter(|s| s.kind == crate::providers::AgentStepKind::Download)
            .collect();
        assert!(!downloads.is_empty(), "expected a download");
        let mut indices: Vec<usize> = downloads.iter().map(|s| s.index).collect();
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(
            indices.len(),
            downloads.len(),
            "downloads must use distinct indices"
        );
    }

    #[test]
    fn auto_dj_avoids_the_last_five_plays() {
        let mut recent = Vec::new();
        for i in 0..8 {
            remember_recent_play(&mut recent, &format!("track{i}"), 30);
        }
        let blocked = blocked_recent_paths(&recent, "track8", 5);

        // The current track and the last five plays are blocked.
        for i in 3..8 {
            assert!(
                blocked.contains(&format!("track{i}")),
                "track{i} must not repeat yet"
            );
        }
        assert!(blocked.contains(&"track8".to_string()));
        // Older plays are allowed again.
        assert!(!blocked.contains(&"track2".to_string()));
    }

    #[test]
    fn recent_plays_have_no_duplicates() {
        let mut recent = Vec::new();
        remember_recent_play(&mut recent, "a", 30);
        remember_recent_play(&mut recent, "b", 30);
        remember_recent_play(&mut recent, "a", 30);
        assert_eq!(recent, vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn only_the_newest_chat_messages_are_kept() {
        let messages: Vec<_> = (0..100)
            .map(|i| crate::ui::ai_tab::ChatMessage::user(i.to_string()))
            .collect();
        let kept = super::chat_to_keep(&messages);
        assert_eq!(kept.len(), super::CHAT_HISTORY_LIMIT);
        assert_eq!(kept.last().map(|m| m.text.as_str()), Some("99"));
        assert!(super::chat_to_keep(&messages[..3]).len() == 3);
    }

    #[test]
    fn recent_plays_are_capped() {
        let mut recent = Vec::new();
        for i in 0..40 {
            remember_recent_play(&mut recent, &format!("t{i}"), 30);
        }
        assert_eq!(recent.len(), 30);
        assert_eq!(recent.first().unwrap(), "t10");
        assert_eq!(recent.last().unwrap(), "t39");
    }

    #[test]
    fn every_account_is_asked_for_its_own_model() {
        let account = |kind: &str, model: &str| -> crate::settings::ProviderAccount {
            serde_json::from_value(serde_json::json!({
                "id": kind, "kind": kind, "name": "", "account": "", "access_token": "",
                "refresh_token": "", "expires_at": 0, "model": model,
                "usage": crate::settings::ProviderUsage::default()
            }))
            .unwrap()
        };
        let list = [crate::providers::ModelInfo::new("sonnet", ""), crate::providers::ModelInfo::new("opus", "")];
        let gemini = crate::providers::gemini::DEFAULT_MODEL;
        assert_eq!(super::model_for(&account("claude", "haiku"), "opus", &list), "opus");
        assert_eq!(super::model_for(&account("claude", "haiku"), gemini, &list), "haiku");
        assert_eq!(super::model_for(&account("codex", ""), gemini, &list), "sonnet");
        assert_eq!(super::model_for(&account("codex", ""), "", &[]), "");
        assert_eq!(super::model_for(&account("gemini", ""), "opus", &[]), gemini);
    }
}
fn models_len(app: &MuserApp, id: &str) -> usize {
    app.models_by_account
        .iter()
        .find(|(uid, _)| uid == id)
        .map(|(_, list)| list.len())
        .unwrap_or(0)
}

/// Format a usage snapshot into a single readable line.
fn format_usage(info: &providers::UsageInfo) -> String {
    let mut parts: Vec<String> = Vec::new();

    if !info.plan.is_empty() {
        parts.push(info.plan.clone());
    }
    if let Some(pct) = info.used_percent {
        parts.push(format!("사용률 {pct:.0}%"));
    }
    if let Some(reset) = &info.resets_at {
        if !reset.is_empty() {
            parts.push(reset.clone());
        }
    }
    if !info.detail.is_empty() {
        parts.push(info.detail.clone());
    }

    if parts.is_empty() {
        "사용량 정보 없음".to_string()
    } else {
        parts.join(" · ")
    }
}

impl eframe::App for MuserApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.player.tick();
        self.handle_shortcuts(ctx);
        self.sync_media_keys(ctx);
        self.refresh_if_changed(ctx);
        for (path, secs) in self.song_lengths.poll() {
            self.player_tab.lengths.insert(path, secs);
        }
        // Save the session now and then, so a crash or a forced shutdown
        // still starts at the right song next time.
        if self.last_autosave.elapsed() > Duration::from_secs(30) {
            self.last_autosave = Instant::now();
            self.save_session();
        }
        if let Some(error) = self.player.take_stream_error() {
            self.player.stop();
            self.show_toast(&error, true);
            self.ai_tab.status = error.clone();
            self.ai_tab.messages.push(ChatMessage::assistant(error));
        }
        // Remember what actually played so auto DJ can avoid repeats.
        self.track_play_history();
        self.poll_workers();
        while let Ok(state) = self.update_rx.try_recv() {
            self.update_state = state;
        }
        // Fetch the YouTube thumbnail of whatever is playing right now.
        let current = self.player.current_path().to_string();
        if !current.is_empty() {
            self.request_thumbnail(&current);
        }
        self.poll_login();
        self.refresh_expiring_tokens();

        // Auto DJ: when the track ends the assistant picks the next one.
        if self.player.take_finished() {
            if let Some(next_path) = self.up_next.pop_front() {
                if let Ok(()) = self.player.play_file(&next_path) {
                    self.remember_play(&next_path);
                } else {
                    self.on_song_finished();
                }
            } else if self.music_cancel.is_some() {
                // An AI song is being generated: let it finish first.
            } else if self.player_tab.auto_dj {
                self.start_auto_dj();
            } else {
                self.on_song_finished();
            }
            let autoplay = !self.player_tab.auto_dj && !self.player.is_playing();
            self.maybe_schedule_continuous_music(autoplay);
        }

        // Watchdog: a request that never answers must not block the app.
        // Music generation can take many minutes (model download, synthesis),
        // so its own progress and cancel handle govern it instead.
        if self.ai_tab.busy {
            if self.music_cancel.is_none() {
                let since = self.ai_busy_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(240) {
                    self.ai_request_id += 1;
                    self.ai_tab.busy = false;
                    self.ai_busy_since = None;
                    let message =
                        "요청이 너무 오래 걸려 중단했습니다. 다시 시도해보세요.".to_string();
                    self.ai_tab.status = message.clone();
                    self.ai_tab
                        .messages
                        .push(ChatMessage::assistant(message.clone()));
                    self.show_toast(&message, true);
                }
            }
        } else {
            self.ai_busy_since = None;
        }

        // Background work is polled from a timer so the UI stays responsive.
        ctx.request_repaint_after(Duration::from_millis(200));

        // A collapsible sidebar is the main navigation. When it is closed a
        // compact top bar keeps the toggle and the current screen visible.
        let mut sidebar_toggle: Option<bool> = None;
        let mut theme_toggle: Option<bool> = None;
        if self.sidebar_open {
            egui::SidePanel::left("sidebar")
                .resizable(false)
                .exact_width(196.0)
                .frame(
                    egui::Frame::none()
                        .fill(common::sidebar_fill())
                        .inner_margin(egui::Margin::symmetric(12.0, 14.0))
                        .stroke(egui::Stroke::new(1.0_f32, common::line())),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let (logo, _) =
                            ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                        ui.painter().rect_filled(logo, 9.0, common::accent());
                        ui.painter().text(
                            logo.center(),
                            egui::Align2::CENTER_CENTER,
                            "♫",
                            egui::FontId::proportional(16.0),
                            egui::Color32::WHITE,
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(
                                egui::RichText::new("muser")
                                    .size(16.0)
                                    .strong()
                                    .color(common::text_strong()),
                            );
                            ui.label(
                                egui::RichText::new("AI 뮤직 플레이어")
                                    .size(11.0)
                                    .color(common::muted()),
                            );
                        });
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .add(egui::Button::new("«").frame(false))
                                    .on_hover_text("사이드바 접기")
                                    .clicked()
                                {
                                    sidebar_toggle = Some(false);
                                }
                            },
                        );
                    });
                    ui.add_space(18.0);

                    let items = [
                        (Tab::Home, "💬", "AI 대화", "AI DJ와 대화하며 음악 찾기"),
                        (Tab::Player, "🎵", "내 음악", "폴더별 라이브러리와 플레이어"),
                        (Tab::Downloader, "⬇", "다운로드", "MP3 · 동영상 변환과 작업 목록"),
                        (Tab::Settings, "⚙", "설정", "계정과 앱 설정"),
                    ];
                    for (tab, icon, label, hint) in items {
                        let selected = self.tab == tab;
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 38.0),
                            egui::Sense::click(),
                        );
                        if selected {
                            ui.painter().rect_filled(rect, 9.0, common::selected_fill());
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(rect.left(), rect.top() + 9.0),
                                    egui::vec2(3.0, rect.height() - 18.0),
                                ),
                                2.0,
                                common::accent(),
                            );
                        } else if response.hovered() {
                            ui.painter().rect_filled(rect, 9.0, common::hover_fill());
                        }
                        let color = if selected {
                            common::text_strong()
                        } else {
                            common::subtle()
                        };
                        ui.painter().text(
                            egui::pos2(rect.left() + 22.0, rect.center().y),
                            egui::Align2::CENTER_CENTER,
                            icon,
                            egui::FontId::proportional(15.0),
                            color,
                        );
                        ui.painter().text(
                            egui::pos2(rect.left() + 42.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            egui::FontId::proportional(14.5),
                            color,
                        );
                        if response.on_hover_text(hint).clicked() {
                            self.tab = tab;
                        }
                        ui.add_space(3.0);
                    }

                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "v{}",
                                    self.update_state.current_version
                                ))
                                .small()
                                .color(common::muted()),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let light = self.settings.light_theme;
                                    let (icon, hint) = if light {
                                        ("🌙", "어두운 화면으로")
                                    } else {
                                        ("☀", "밝은 화면으로")
                                    };
                                    if ui
                                        .add(egui::Button::new(icon).frame(false))
                                        .on_hover_text(hint)
                                        .clicked()
                                    {
                                        theme_toggle = Some(!light);
                                    }
                                },
                            );
                        });
                    });
                });
        } else {
            egui::TopBottomPanel::top("topbar").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button("☰")
                        .on_hover_text("사이드바 열기")
                        .clicked()
                    {
                        sidebar_toggle = Some(true);
                    }
                    ui.label(
                        egui::RichText::new(match self.tab {
                            Tab::Home => "AI 대화",
                            Tab::Player => "내 음악",
                            Tab::Downloader => "다운로드",
                            Tab::Settings => "설정",
                        })
                        .size(16.0)
                        .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("v{}", self.update_state.current_version))
                                .small()
                                .color(common::muted()),
                        );
                        self.update_button(ui);
                    });
                });
            });
        }
        // The sidebar replaces the top bar, so an update brings its own.
        if self.sidebar_open && self.update_state.ready.is_some() {
            egui::TopBottomPanel::top("updatebar").show(ctx, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.update_button(ui);
                });
            });
        }
        if let Some(open) = sidebar_toggle {
            self.sidebar_open = open;
        }
        if let Some(light) = theme_toggle {
            self.set_light_theme(ctx, light);
        }

        let central_frame = if self.tab == Tab::Player {
            egui::Frame::central_panel(&ctx.style()).inner_margin(0.0)
        } else {
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(18.0, 12.0))
        };
        egui::CentralPanel::default().frame(central_frame).show(ctx, |ui| match self.tab {
            Tab::Player => {
                let queue = if self.player_tab.queue.is_empty() {
                    self.tracks.clone()
                } else {
                    self.player_tab.queue.clone()
                };
                let mut view = PlayerTabView {
                    tracks: &self.tracks,
                    tree: &self.tree,
                    player: &mut self.player,
                    state: &mut self.player_tab,
                    queue,
                    on_open_folder: &self.settings.audio_root(),
                    thumbnail_bytes: Some(&self.thumbnail_bytes),
                    thumbnail_textures: Some(&mut self.thumbnail_textures),
                };
                let actions = view.show(ui);
                for action in actions {
                    self.handle_player_action(action);
                }
            }
            Tab::Home => {
                ui.add_space(2.0);
                // ---- AI chat (the main experience) ---------------------
                let accounts = self
                    .settings
                    .accounts
                    .iter()
                    .map(|a| (a.id.clone(), a.name.clone(), a.is_logged_in()))
                    .collect::<Vec<_>>();
                // Auto-select the default account (or the first signed-in one)
                // so the account/model combos are never empty on start-up.
                let selected_missing = self.ai_tab.selected_account.is_empty()
                    || !accounts
                        .iter()
                        .any(|(id, _, _)| id == &self.ai_tab.selected_account);
                if selected_missing {
                    let default_id = self.settings.default_account_id.clone();
                    let fallback = if accounts.iter().any(|(id, _, _)| id == &default_id) {
                        default_id
                    } else {
                        accounts
                            .iter()
                            .find(|(_, _, logged)| *logged)
                            .map(|(id, _, _)| id.clone())
                            .or_else(|| accounts.first().map(|(id, _, _)| id.clone()))
                            .unwrap_or_default()
                    };
                    self.ai_tab.selected_account = fallback;
                    self.ai_tab.selected_model.clear();
                }
                let models = self
                    .models_by_account
                    .iter()
                    .find(|(id, _)| *id == self.ai_tab.selected_account)
                    .map(|(_, list)| list.clone())
                    .unwrap_or_default();
                // Name the provider that is used automatically.
                let active_provider = self
                    .settings
                    .account(&self.ai_tab.selected_account)
                    .map(|account| match account.kind.as_str() {
                        "gemini" => "Gemini (Google 로그인)".to_string(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                // Keep the combo on a model that actually exists for this
                // account (e.g. after switching from Gemini to Codex).
                if self.ai_tab.selected_model.is_empty()
                    || !models
                        .iter()
                        .any(|m| m.id == self.ai_tab.selected_model)
                {
                    // Start from the account's saved model, then the default.
                    let saved = self
                        .settings
                        .account(&self.ai_tab.selected_account)
                        .map(|a| a.model.clone())
                        .unwrap_or_default();
                    self.ai_tab.selected_model = [saved.as_str(), providers::gemini::DEFAULT_MODEL]
                        .into_iter()
                        .find(|id| models.iter().any(|m| m.id == *id))
                        .map(str::to_string)
                        .or_else(|| models.first().map(|m| m.id.clone()))
                        .unwrap_or_default();
                }
                // Remember the pick on the account so it survives a restart.
                let picked = self.ai_tab.selected_model.clone();
                if !picked.is_empty() {
                    let account_id = self.ai_tab.selected_account.clone();
                    if let Some(account) = self.settings.account_mut(&account_id) {
                        if account.model != picked {
                            account.model = picked;
                            self.save();
                        }
                    }
                }
                let download_activity = self.chat_download_activity();
                let now_playing_text = self.now_playing_text();
                let current_path = self.player.current_path().to_string();
                let streaming = self.player.is_stream();
                let skipped_ads = self.player.skipped_ads();
                let is_playing = self.player.is_playing();
                let position = self.player.position();
                let duration = self.player.duration();
                let current_lyrics = self
                    .ai_tab
                    .lyrics_by_path
                    .get(&current_path)
                    .cloned()
                    .unwrap_or_default();
                let mut next_up: Vec<(String, String)> = Vec::new();
                let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                if !current_path.is_empty() {
                    seen.insert(current_path.clone());
                }
                let title_for_path = |p: &str| -> String {
                    self.tracks
                        .iter()
                        .find(|t| t.path == p)
                        .or_else(|| self.player_tab.queue.iter().find(|t| t.path == p))
                        .map(|t| {
                            if !t.title.trim().is_empty() {
                                t.title.clone()
                            } else {
                                t.file_name.clone()
                            }
                        })
                        .unwrap_or_else(|| {
                            std::path::Path::new(p)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or(p)
                                .to_string()
                        })
                };
                for p in &self.up_next {
                    if seen.insert(p.clone()) {
                        next_up.push((p.clone(), title_for_path(p)));
                    }
                }
                if let Some(cur_pos) = self
                    .player_tab
                    .queue
                    .iter()
                    .position(|t| t.path == current_path)
                {
                    for t in self.player_tab.queue.iter().skip(cur_pos + 1) {
                        if seen.insert(t.path.clone()) {
                            let label = if !t.title.trim().is_empty() {
                                t.title.clone()
                            } else {
                                t.file_name.clone()
                            };
                            next_up.push((t.path.clone(), label));
                        }
                    }
                } else {
                    for t in &self.player_tab.queue {
                        if seen.insert(t.path.clone()) {
                            let label = if !t.title.trim().is_empty() {
                                t.title.clone()
                            } else {
                                t.file_name.clone()
                            };
                            next_up.push((t.path.clone(), label));
                        }
                    }
                }
                let mut view = AiTabView {
                    state: &mut self.ai_tab,
                    accounts,
                    models,
                    usage_by_account: &self.usage_by_account,
                    active_provider,
                    download_activity,
                    now_playing: now_playing_text,
                    current_path,
                    streaming,
                    skipped_ads,
                    thumbnail_bytes: &self.thumbnail_bytes,
                    thumbnail_textures: &mut self.thumbnail_textures,
                    is_playing,
                    position,
                    duration,
                    next_up,
                    current_lyrics,
                };
                let account_before = view.state.selected_account.clone();
                let actions = view.show(ui);
                let account_picked = self.ai_tab.selected_account.clone();
                if account_picked != account_before {
                    self.use_account(account_picked);
                }
                for action in actions {
                    match action {
                        AiAction::Send(prompt) => self.start_ai_request(&prompt),
                        AiAction::ApplyTidy => self.apply_library_plan(),
                        AiAction::Cancel => self.cancel_ai_request(),
                        AiAction::PlayNow(path) => {
                            if let Ok(()) = self.player.play_file(&path) {
                                self.remember_play(&path);
                            }
                        }
                        AiAction::RemoveFromQueue(path) => {
                            self.up_next.retain(|p| p != &path);
                            self.player_tab.queue.retain(|t| t.path != path);
                        }
                        AiAction::PrevTrack => self.step_queue(false),
                        AiAction::TogglePlay => self.player.toggle(),
                        AiAction::NextTrack => self.step_queue(true),
                        AiAction::Seek(pos) => self.player.seek(pos),
                        AiAction::CopyChat => {
                            let mut out = String::new();
                            for msg in &self.ai_tab.messages {
                                let who = match msg.role {
                                    crate::ui::ai_tab::ChatRole::User => "사용자",
                                    crate::ui::ai_tab::ChatRole::Assistant => "AI DJ",
                                };
                                out.push_str(who);
                                out.push_str(": ");
                                out.push_str(msg.text.trim());
                                out.push_str("\n\n");
                            }
                            if out.trim().is_empty() {
                                out = "(대화 없음)".to_string();
                            }
                            ui.ctx().copy_text(out);
                            self.show_toast("대화를 클립보드에 복사했습니다.", false);
                        }
                        AiAction::NewChat => {
                            self.ai_tab.messages.clear();
                            self.ai_tab.pending_tidy.clear();
                            self.ai_tab.status.clear();
                            self.ai_tab.turn_msg_idx = None;
                            self.save();
                        }
                        AiAction::RefreshUsage => {
                            // Refresh the usage of the account that is
                            // currently selected in the combo.
                            let selected = self.ai_tab.selected_account.clone();
                            let id = if self.settings.account(&selected).is_some() {
                                Some(selected)
                            } else {
                                self.settings.default_account().map(|a| a.id.clone())
                            };
                            if let Some(id) = id {
                                self.refresh_usage(&id);
                            }
                        }
                    }
                }

            }
            Tab::Downloader => {
                common::page_header(
                    ui,
                    "다운로드",
                    "YouTube 주소를 붙여넣으면 음악이나 동영상으로 저장해요.",
                );

                let deps_ready = self.deps_ready();
                let mut view = ConvertTabView {
                    state: &mut self.convert_tab,
                    jobs: &self.jobs,
                    deps_ready,
                    tool_status: &self.tool_status,
                    installing: self.installing_tool.as_deref(),
                    folders: {
                        let mut list = Vec::new();
                        ui::player_tab::collect_folders(&self.tree, 0, &mut list);
                        list.into_iter()
                            .map(|(path, _, _)| folders::relative_to(&self.tree.path, &path))
                            .collect()
                    },
                };
                for action in view.show(ui) {
                    match action {
                        ConvertAction::Convert(urls, mode) => {
                            let folder = self.convert_tab.target_folder.clone();
                            let items: Vec<(String, JobMode)> =
                                urls.iter().map(|url| (url.clone(), mode)).collect();
                            self.start_job_list_to(&items, &folder);
                        }
                        ConvertAction::Cancel(id) => {
                            self.chat_jobs.remove(&id);
                            if let Some(flag) = self.cancel_flags.get(&id) {
                                if let Ok(mut guard) = flag.lock() {
                                    *guard = true;
                                }
                            }
                        }
                        ConvertAction::Clear => self.clear_finished_jobs(),
                        ConvertAction::Retry(id) => self.retry_job(id),
                        ConvertAction::RetryFailed => {
                            let failed: Vec<usize> = self
                                .jobs
                                .iter()
                                .filter(|j| matches!(j.status, JobStatus::Error(_)))
                                .map(|j| j.id)
                                .collect();
                            for id in failed {
                                self.retry_job(id);
                            }
                        }
                        ConvertAction::Play(path) => {
                            let title = std::path::Path::new(&path)
                                .file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default();
                            let note = self.play_local_agent_file(&path, &title);
                            let failed = !note.starts_with('▶');
                            if !failed {
                                self.remember_play(&path);
                            }
                            self.show_toast(&note, failed);
                        }
                        ConvertAction::Reveal(path) => {
                            let parent = folders::parent_dir(&path);
                            if let Err(e) = open::that(&parent) {
                                self.show_toast(&format!("폴더를 열 수 없습니다: {e}"), true);
                            }
                        }
                        ConvertAction::InstallTool(what) => self.install_tool(what),
                    }
                }
            }
            Tab::Settings => {
                if self.settings_tab.music_status.is_none()
                    && !self.settings_tab.music_checking
                {
                    self.check_music_status();
                }
                let mut view = SettingsTabView {
                    state: &mut self.settings_tab,
                    accounts: &self.settings.accounts,
                    default_account_id: &self.settings.default_account_id,
                    music_path: &mut self.settings.music_path,
                    video_path: &mut self.settings.video_path,
                    stream_mode: self.settings.stream_mode,
                    skip_sponsors: self.settings.skip_sponsors,
                    light_theme: self.settings.light_theme,
                    update_state: &self.update_state,
                    models_by_account: &self.models_by_account,
                    usage_by_account: &self.usage_by_account,
                    tool_status: &self.tool_status,
                    installing: self.installing_tool.as_deref(),
                    music_backend: &mut self.settings.music_backend,
                    comfyui_url: &mut self.settings.comfyui_url,
                    comfyui_model: &mut self.settings.comfyui_model,
                    acemusic_path: &mut self.settings.acemusic_path,
                    music_auto_install: &mut self.settings.music_auto_install,
                };
                for action in view.show(ui) {
                    match action {
                        SettingsAction::Login(kind, id) => {
                            self.settings_tab.pending_login = Some(kind);
                            let previous = id.and_then(|id| self.settings.account(&id).cloned());
                            self.login_handle = Some(providers::start_login(kind, previous));
                        }
                        SettingsAction::ConnectKey(kind, key) => {
                            self.settings_tab.login_message =
                                format!("{} API 키를 확인하는 중...", kind.label());
                            let tx = self.worker_tx.clone();
                            std::thread::spawn(move || {
                                let result = match kind {
                                    ProviderKind::Claude => providers::claude::login_with_key(&key),
                                    _ => providers::gemini::login_with_key(&key),
                                };
                                let _ = tx.send(WorkerMessage::ApiKey(kind, result));
                            });
                        }
                        SettingsAction::CheckGemini(id) => {
                            if let Some(mut account) = self.settings.account(&id).cloned() {
                                self.settings_tab.login_message =
                                    "Google 계정 확인 상태를 확인하는 중...".into();
                                let tx = self.worker_tx.clone();
                                std::thread::spawn(move || {
                                    let notice = providers::gemini::check_notice(&mut account);
                                    let _ = tx.send(WorkerMessage::GeminiNotice(account, notice));
                                });
                            }
                        }
                        SettingsAction::Logout(id) => {
                            if let Some(account) = self.settings.account_mut(&id) {
                                account.access_token.clear();
                                account.refresh_token.clear();
                                account.expires_at = 0;
                                if account.kind == "gemini" {
                                    providers::gemini::reset_cache();
                                }
                            }
                            self.save();
                        }
                        SettingsAction::Delete(id) => {
                            self.settings.accounts.retain(|a| a.id != id);
                            providers::gemini::reset_cache();
                            if self.settings.default_account_id == id {
                                self.settings.default_account_id = self
                                    .settings
                                    .accounts
                                    .iter()
                                    .find(|a| a.is_logged_in())
                                    .map(|a| a.id.clone())
                                    .unwrap_or_default();
                            }
                            self.models_by_account.retain(|(aid, _)| *aid != id);
                            self.usage_by_account.retain(|(aid, _)| *aid != id);
                            self.save();
                        }
                        SettingsAction::SetDefault(id) => self.use_account(id),
                        SettingsAction::SetModel(id, model) => {
                            if let Some(account) = self.settings.account_mut(&id) {
                                account.model = model;
                            }
                            self.save();
                        }
                        SettingsAction::RefreshUsage(id) => self.refresh_usage(&id),
                        SettingsAction::RefreshModels(id) => self.refresh_models_for(&id),
                        SettingsAction::ProbeModels(id) => self.probe_models_for(&id),
                        SettingsAction::CheckUpdate => {
                            let _ = self.update_wake.send(());
                        }
                        SettingsAction::RestartForUpdate => self.restart_for_update(ctx),
                        SettingsAction::PickFolder(audio) => {
                            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                                let path = path.to_string_lossy().to_string();
                                if audio {
                                    self.settings.music_path = path;
                                } else {
                                    self.settings.video_path = path;
                                }
                                self.save();
                                self.reload_library();
                            }
                        }
                        SettingsAction::InstallTool(what) => self.install_tool(what),
                        SettingsAction::SetStreamMode(enabled) => self.set_stream_mode(enabled),
                        SettingsAction::SetSkipSponsors(enabled) => {
                            self.set_skip_sponsors(enabled)
                        }
                        SettingsAction::SetLightTheme(light) => {
                            let ctx = ui.ctx().clone();
                            self.set_light_theme(&ctx, light);
                        }
                        SettingsAction::SetMusicBackend(backend) => {
                            self.settings.music_backend = backend;
                            self.save();
                            self.settings_tab.music_status = None;
                            self.settings_tab.music_message.clear();
                        }
                        SettingsAction::SetMusicAutoInstall(enabled) => {
                            self.settings.music_auto_install = enabled;
                            self.save();
                            self.settings_tab.music_status = None;
                        }
                        SettingsAction::MusicSettingsChanged => {
                            self.save();
                            self.settings_tab.music_status = None;
                        }
                        SettingsAction::CheckMusicStatus => self.check_music_status(),
                        SettingsAction::InstallAcemusic => self.install_ace_music(),
                    }
                }
            }
        });

        if let Some((message, error, at)) = self.toast.clone() {
            if at.elapsed() < Duration::from_secs(4) {
                let color = if error {
                    common::err_color()
                } else {
                    common::ok_color()
                };
                egui::TopBottomPanel::bottom("toast").show(ctx, |ui| {
                    ui.label(egui::RichText::new(message).color(color));
                });
            } else {
                self.toast = None;
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_session();
        if let Some(exe) = self.restart_into.take() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }
}

fn main() -> eframe::Result<()> {
    let settings = Settings::load();
    let mut options = eframe::NativeOptions::default();
    options.viewport = options.viewport.clone().with_inner_size([1180.0, 760.0]);
    options.viewport = options.viewport.with_min_inner_size([900.0, 620.0]);
    // Songs can be dragged in from Explorer.
    options.viewport = options.viewport.with_drag_and_drop(true);

    eframe::run_native(
        "muser",
        options,
        Box::new(move |cc| {
            // Register a CJK capable font so Korean text renders correctly.
            fonts::setup(&cc.egui_ctx);
            // Dark or light theme, as saved.
            ui::common::set_light(&cc.egui_ctx, settings.light_theme);

            let app = MuserApp::new(settings.clone()).map_err(|e| {
                let error: Box<dyn std::error::Error + Send + Sync> =
                    Box::new(std::io::Error::other(e));
                error
            })?;
            Ok(Box::new(app))
        }),
    )
}
