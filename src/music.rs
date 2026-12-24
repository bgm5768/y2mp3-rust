//! Local AI music generation.
//!
//! Two backends are supported:
//! 1. ComfyUI HTTP API with the ACE Music V1 Flash nodes (preferred when an
//!    existing local ComfyUI already has the ACE checkpoint and nodes).
//! 2. The standalone `acemusic` program/service, which can be installed
//!    automatically when ComfyUI is not available.
//!
//! Finished songs are always saved into the user's Downloads folder.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const DEFAULT_DURATION: f32 = 30.0;
pub const CANCELLED_MESSAGE: &str = "음악 생성을 취소했습니다.";

const DEFAULT_CAPTION: &str = "A pleasant original song with a catchy melody";
const COMFYUI_DEFAULT_URL: &str = "http://127.0.0.1:8188";
const COMFYUI_DEFAULT_MODEL: &str = "ace_music_v1_flash_int8_convrot.safetensors";
const INSTALL_SCRIPT_URL: &str =
    "https://github.com/ACE-Music/ACE-Music-V1-Flash/releases/latest/download/install.ps1";
const ACE_PORT_START: u16 = 23765;
const ACE_PORT_END: u16 = 23784;

/// What to generate.
#[derive(Debug, Clone)]
pub struct SongRequest {
    /// Style / instruments / mood description.
    pub caption: String,
    /// Lyrics with section tags (empty = instrumental).
    pub lyrics: Option<String>,
    /// Title used for the saved file name.
    pub title: Option<String>,
    /// Wanted duration in seconds.
    pub duration: f32,
    pub seed: Option<u32>,
}

/// A generated song saved on disk.
#[derive(Debug, Clone)]
pub struct GeneratedSong {
    pub path: PathBuf,
    pub title: String,
    /// "ComfyUI" or "ACE Music".
    pub backend: String,
}

/// Music settings snapshot handed to background threads.
#[derive(Debug, Clone)]
pub struct MusicConfig {
    /// "auto", "comfyui" or "ace".
    pub backend: String,
    pub comfyui_url: String,
    pub comfyui_model: String,
    pub acemusic_path: String,
    pub auto_install: bool,
}

impl MusicConfig {
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        let backend = match settings.music_backend.trim().to_ascii_lowercase().as_str() {
            "comfyui" => "comfyui",
            "ace" => "ace",
            _ => "auto",
        };
        Self {
            backend: backend.to_string(),
            comfyui_url: settings.comfyui_url.clone(),
            comfyui_model: settings.comfyui_model.clone(),
            acemusic_path: settings.acemusic_path.clone(),
            auto_install: settings.music_auto_install,
        }
    }
}

/// Result of checking both backends, shown in the settings tab.
#[derive(Debug, Clone)]
pub struct MusicBackendStatus {
    pub comfyui_ready: bool,
    pub comfyui_detail: String,
    pub ace_service: Option<String>,
    pub ace_exe: Option<String>,
    pub ace_detail: String,
    /// "comfyui", "ace" or "none".
    pub selected: String,
    pub summary: String,
}

impl MusicBackendStatus {
    pub fn unavailable() -> Self {
        Self {
            comfyui_ready: false,
            comfyui_detail: "확인하지 못했습니다.".into(),
            ace_service: None,
            ace_exe: None,
            ace_detail: "확인하지 못했습니다.".into(),
            selected: "none".into(),
            summary: "음악 백엔드 상태를 확인하지 못했습니다.".into(),
        }
    }

    pub fn will_install(&self) -> bool {
        self.selected == "ace" && self.ace_service.is_none() && self.ace_exe.is_none()
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

/// Clean the caption and lyrics and keep them within the model's prompt limit.
pub fn normalize_prompt(caption: &str, lyrics: &str) -> (String, String) {
    let caption = collapse_whitespace(caption);
    let caption = if caption.is_empty() {
        DEFAULT_CAPTION.to_string()
    } else {
        caption
    };
    let lyrics = lyrics.trim().to_string();
    const LIMIT: usize = 4096;
    let caption_chars = caption.chars().count();
    let lyrics_chars = lyrics.chars().count();
    if caption_chars + lyrics_chars <= LIMIT {
        return (caption, lyrics);
    }
    let lyrics_budget = LIMIT.saturating_sub(caption_chars).max(LIMIT / 2);
    if caption_chars >= LIMIT {
        return (truncate_chars(&caption, LIMIT), String::new());
    }
    let lyrics = truncate_chars(&lyrics, lyrics_budget.min(LIMIT.saturating_sub(caption_chars)));
    (caption, lyrics)
}

/// Keep the duration in the range the models accept (0.08..600 s for Flash);
/// missing values fall back to 30 seconds.
pub fn normalize_duration(seconds: f32) -> f32 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return DEFAULT_DURATION;
    }
    let clamped = seconds.clamp(1.0, 600.0);
    (clamped * 100.0).round() / 100.0
}

/// Write basic ID3 metadata (title, artist, comment/prompt, lyrics) to a
/// generated MP3 file. Non-MP3 files and write errors are ignored gracefully.
pub fn write_generated_metadata(path: &Path, title: &str, caption: &str, lyrics: &str) {
    use id3::{frame, TagLike};
    let is_mp3 = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
    if !is_mp3 {
        return;
    }
    let mut tag = id3::Tag::read_from_path(path).unwrap_or_default();
    if !title.trim().is_empty() {
        tag.set_title(title.trim());
    }
    tag.set_artist("AI DJ");
    if !caption.trim().is_empty() {
        tag.add_frame(frame::Comment {
            lang: "eng".into(),
            description: "prompt".into(),
            text: caption.trim().to_string(),
        });
    }
    if !lyrics.trim().is_empty() {
        tag.add_frame(frame::Lyrics {
            lang: "kor".into(),
            description: "AI Lyrics".into(),
            text: lyrics.trim().to_string(),
        });
    }
    let _ = tag.write_to_path(path, id3::Version::Id3v24);
}

/// Best-effort query of ComfyUI's `/queue` endpoint to report how many jobs are
/// ahead of `prompt_id` when it is still waiting in `queue_pending`.
fn comfy_queue_ahead(
    client: &reqwest::blocking::Client,
    base: &str,
    prompt_id: &str,
) -> Option<usize> {
    let resp = client.get(format!("{base}/queue")).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().ok()?;
    comfy_queue_ahead_from_json(&body, prompt_id)
}

fn comfy_queue_ahead_from_json(body: &serde_json::Value, prompt_id: &str) -> Option<usize> {
    let pending = body.get("queue_pending")?.as_array()?;
    let idx = pending.iter().position(|item| {
        item.get(1)
            .and_then(|v| v.as_str())
            .is_some_and(|id| id == prompt_id)
    })?;
    let running = body
        .get("queue_running")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    Some(running + idx)
}

fn random_seed() -> u32 {
    use rand::Rng;
    rand::thread_rng().gen::<u32>()
}

/// Generate a random seed guaranteed to differ from `prev` (if any).
pub fn fresh_seed(prev: Option<u32>) -> u32 {
    let mut seed = random_seed();
    if let Some(previous) = prev {
        if seed == previous {
            seed = seed.wrapping_add(1);
        }
    }
    seed
}

/// Make a string safe as a Windows file name stem.
pub fn sanitize_filename(name: &str) -> String {
    let mut cleaned = String::new();
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed = collapse_whitespace(&cleaned);
    let trimmed = collapsed
        .trim_matches(|c: char| c == '.' || c == ' ')
        .trim();
    let mut stem: String = trimmed.chars().take(80).collect();
    if stem.trim().is_empty() {
        stem = "muser_song".into();
    }
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        stem.push('_');
    }
    stem
}

/// First non-existing `stem.mp3`, `stem (2).mp3`, ... in `dir`.
pub fn unique_path(dir: &Path, stem: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}.mp3"));
    let mut counter = 2u32;
    while candidate.exists() {
        candidate = dir.join(format!("{stem} ({counter}).mp3"));
        counter += 1;
    }
    candidate
}

/// The user's Downloads folder.
pub fn downloads_dir() -> PathBuf {
    if let Some(dir) = dirs::download_dir() {
        return dir;
    }
    if let Some(home) = dirs::home_dir() {
        return home.join("Downloads");
    }
    PathBuf::from("Downloads")
}

/// Save MP3 bytes into the Downloads folder with a unique sanitized name.
pub fn save_audio_bytes(bytes: &[u8], title: &str) -> Result<PathBuf, String> {
    save_audio_bytes_in(&downloads_dir(), bytes, title)
}

pub fn save_audio_bytes_in(dir: &Path, bytes: &[u8], title: &str) -> Result<PathBuf, String> {
    if bytes.is_empty() {
        return Err("생성된 오디오가 비어 있습니다.".to_string());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("다운로드 폴더를 만들 수 없습니다: {e}"))?;
    let stem = sanitize_filename(title);
    let path = unique_path(dir, &stem);
    std::fs::write(&path, bytes).map_err(|e| format!("파일을 저장할 수 없습니다: {e}"))?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

fn local_client(connect_secs: u64, timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(connect_secs.max(1)))
        .timeout(Duration::from_secs(timeout_secs.max(1)))
        .no_proxy()
        .build()
        .map_err(|e| format!("로컬 HTTP 클라이언트 오류: {e}"))
}

fn net_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(180))
        .user_agent("muser")
        .build()
        .map_err(|e| format!("HTTP 클라이언트 오류: {e}"))
}

fn short_err(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "시간 초과".to_string()
    } else if error.is_connect() {
        "연결 실패".to_string()
    } else {
        truncate_chars(&error.to_string(), 160)
    }
}

fn truncate_for_display(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    format!("{}…", truncate_chars(trimmed, max_chars))
}

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

/// Accept "127.0.0.1:8188", "http://localhost:8188/" or an empty string.
pub fn normalize_base_url(raw: &str, default: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let chosen = if trimmed.is_empty() { default } else { trimmed };
    let with_scheme = if chosen.contains("://") {
        chosen.to_string()
    } else {
        format!("http://{chosen}")
    };
    with_scheme.trim_end_matches('/').to_string()
}

// ---------------------------------------------------------------------------
// ComfyUI backend
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ComfyProbe {
    ready: bool,
    detail: String,
    checkpoint: Option<String>,
}

fn comfy_checkpoints(body: &serde_json::Value) -> Vec<String> {
    body.pointer("/CheckpointLoaderSimple/input/required/ckpt_name/0")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Pick the checkpoint matching the configured name (or any ACE Music Flash
/// checkpoint when the setting is empty). Comparison ignores case and slashes.
pub fn comfy_match_checkpoint(checkpoints: &[String], model: &str) -> Option<String> {
    let wanted = model.trim().replace('\\', "/").to_ascii_lowercase();
    if wanted.is_empty() {
        return checkpoints
            .iter()
            .find(|name| {
                let lower = name.replace('\\', "/").to_ascii_lowercase();
                lower.contains("ace") && (lower.contains("music") || lower.contains("flash"))
            })
            .cloned();
    }
    if let Some(exact) = checkpoints.iter().find(|name| {
        name.replace('\\', "/").to_ascii_lowercase() == wanted
    }) {
        return Some(exact.clone());
    }
    let wanted_base = wanted.rsplit('/').next().unwrap_or(&wanted);
    checkpoints
        .iter()
        .find(|name| {
            let lower = name.replace('\\', "/").to_ascii_lowercase();
            lower.rsplit('/').next().unwrap_or(&lower) == wanted_base
        })
        .cloned()
}

fn probe_comfyui(base_url: &str, model: &str) -> ComfyProbe {
    let base = normalize_base_url(base_url, COMFYUI_DEFAULT_URL);
    let client = match local_client(1, 3) {
        Ok(client) => client,
        Err(e) => {
            return ComfyProbe {
                ready: false,
                detail: e,
                checkpoint: None,
            }
        }
    };
    let response = match client
        .get(format!("{base}/object_info/CheckpointLoaderSimple"))
        .send()
    {
        Ok(response) => response,
        Err(e) => {
            return ComfyProbe {
                ready: false,
                detail: format!("ComfyUI에 연결하지 못했습니다 ({base}): {}", short_err(&e)),
                checkpoint: None,
            }
        }
    };
    if !response.status().is_success() {
        return ComfyProbe {
            ready: false,
            detail: format!("ComfyUI 응답 오류 ({})", response.status().as_u16()),
            checkpoint: None,
        };
    }
    let body: serde_json::Value = match response.json() {
        Ok(body) => body,
        Err(e) => {
            return ComfyProbe {
                ready: false,
                detail: format!("ComfyUI 응답을 읽지 못했습니다: {e}"),
                checkpoint: None,
            }
        }
    };
    let checkpoints = comfy_checkpoints(&body);
    let Some(checkpoint) = comfy_match_checkpoint(&checkpoints, model) else {
        let detail = if checkpoints.is_empty() {
            "ComfyUI에 설치된 체크포인트가 없습니다.".to_string()
        } else if model.trim().is_empty() {
            "ACE Music Flash 체크포인트를 찾을 수 없습니다.".to_string()
        } else {
            format!("ACE Music 체크포인트가 없습니다: {}", model.trim())
        };
        return ComfyProbe {
            ready: false,
            detail,
            checkpoint: None,
        };
    };

    let required = [
        "AceMusicFlashGenerateABC",
        "TextEncodeAceMusicFlash",
        "EmptyAceMusicFlashLatentAudio",
        "SaveAudioAdvanced",
    ];
    for node in required {
        let ok = match client.get(format!("{base}/object_info/{node}")).send() {
            Ok(response) if response.status().is_success() => {
                match response.json::<serde_json::Value>() {
                    Ok(value) => value.get(node).is_some_and(|item| item.is_object()),
                    Err(_) => false,
                }
            }
            _ => false,
        };
        if !ok {
            return ComfyProbe {
                ready: false,
                detail: format!("ComfyUI에 {node} 노드가 없습니다. ComfyUI를 업데이트해주세요."),
                checkpoint: Some(checkpoint),
            };
        }
    }

    ComfyProbe {
        ready: true,
        detail: format!("ComfyUI 준비됨 · {checkpoint}"),
        checkpoint: Some(checkpoint),
    }
}

/// Build the ComfyUI prompt graph for one song.
pub fn comfy_graph(
    caption: &str,
    lyrics: &str,
    duration: f32,
    seed: u32,
    checkpoint: &str,
    filename_prefix: &str,
) -> serde_json::Value {
    let seed = seed as u64;
    let duration = ((duration as f64) * 100.0).round() / 100.0;
    serde_json::json!({
        "1": {
            "class_type": "CheckpointLoaderSimple",
            "inputs": { "ckpt_name": checkpoint }
        },
        "2": {
            "class_type": "AceMusicFlashGenerateABC",
            "inputs": {
                "clip": ["1", 1],
                "caption": caption,
                "lyrics": lyrics,
                "duration": duration,
                "seed": seed,
                "max_abc_tokens": 8192,
                "plan_mode": "generate",
                "plan_mode.plan_temperature": 1.0,
                "plan_mode.plan_top_k": 30,
                "plan_mode.plan_top_p": 0.9,
                "plan_mode.plan_repetition_penalty": 1.0,
                "plan_mode.plan_penalty_window": 0,
                "abc_temperature": 0.7,
                "abc_top_k": 30,
                "abc_top_p": 0.9,
                "abc_repetition_penalty": 1.005,
                "abc_penalty_window": 100,
                "loop_depth": 2
            }
        },
        "3": {
            "class_type": "TextEncodeAceMusicFlash",
            "inputs": {
                "clip": ["1", 1],
                "caption": caption,
                "lyrics": lyrics,
                "duration": duration,
                "seed": seed,
                "use_abc": false,
                "plan_mode": "use supplied plan",
                "plan_mode.plan": ["2", 1],
                "abc": ["2", 0],
                "music_temperature": 1.0,
                "music_top_k": 100,
                "music_top_p": 0.95,
                "music_repetition_penalty": 1.2,
                "music_penalty_window": 50,
                "abc_temperature": 0.7,
                "abc_top_k": 30,
                "abc_top_p": 0.9,
                "abc_repetition_penalty": 1.005,
                "abc_penalty_window": 100,
                "loop_depth": 2
            }
        },
        "4": {
            "class_type": "EmptyAceMusicFlashLatentAudio",
            "inputs": { "seconds": ["3", 1], "batch_size": 1 }
        },
        "5": {
            "class_type": "ConditioningZeroOut",
            "inputs": { "conditioning": ["3", 0] }
        },
        "6": {
            "class_type": "KSampler",
            "inputs": {
                "model": ["1", 0],
                "seed": seed,
                "steps": 15,
                "cfg": 1.0,
                "sampler_name": "ab3",
                "scheduler": "simple",
                "denoise": 1.0,
                "positive": ["3", 0],
                "negative": ["5", 0],
                "latent_image": ["4", 0]
            }
        },
        "7": {
            "class_type": "VAEDecodeAudio",
            "inputs": { "samples": ["6", 0], "vae": ["1", 2] }
        },
        "8": {
            "class_type": "SaveAudioAdvanced",
            "inputs": {
                "audio": ["7", 0],
                "filename_prefix": filename_prefix,
                "format": "mp3",
                "format.quality": "V0"
            }
        }
    })
}

fn json_id(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn comfy_error_text(value: &serde_json::Value) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(message) = value.pointer("/error/message").and_then(|v| v.as_str()) {
        let details = value
            .pointer("/error/details")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let text = if details.trim().is_empty() {
            message.trim().to_string()
        } else {
            format!("{}: {}", message.trim(), details.trim())
        };
        if !text.is_empty() {
            parts.push(text);
        }
    }
    if let Some(nodes) = value.get("node_errors").and_then(|v| v.as_object()) {
        for (node, info) in nodes {
            if let Some(errors) = info.get("errors").and_then(|v| v.as_array()) {
                for error in errors {
                    let message = error.get("message").and_then(|v| v.as_str()).unwrap_or("");
                    let details = error.get("details").and_then(|v| v.as_str()).unwrap_or("");
                    if !message.trim().is_empty() {
                        let text = if details.trim().is_empty() {
                            message.trim().to_string()
                        } else {
                            format!("{}: {}", message.trim(), details.trim())
                        };
                        parts.push(format!("노드 {node}: {text}"));
                    }
                }
            }
        }
    }
    if let Some(messages) = value.pointer("/status/messages").and_then(|v| v.as_array()) {
        for entry in messages {
            let Some(items) = entry.as_array() else { continue };
            let kind = items.first().and_then(|v| v.as_str()).unwrap_or("");
            if kind == "execution_error" {
                if let Some(detail) = items.get(1) {
                    let message = detail
                        .get("exception_message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let node = detail.get("node_id").map(json_id).unwrap_or_default();
                    if !message.is_empty() {
                        parts.push(if node.is_empty() {
                            message.to_string()
                        } else {
                            format!("노드 {node}: {message}")
                        });
                    }
                }
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" / "))
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ComfyAudio {
    filename: String,
    subfolder: String,
    kind: String,
}

#[derive(Debug, Clone, PartialEq)]
enum ComfyPoll {
    Running,
    Done(ComfyAudio),
    Failed(String),
}

fn parse_comfy_history(history: &serde_json::Value, prompt_id: &str) -> ComfyPoll {
    let Some(entry) = history.get(prompt_id) else {
        return ComfyPoll::Running;
    };
    if let Some(audio) = entry.pointer("/outputs/8/audio/0") {
        if let Some(filename) = audio
            .get("filename")
            .and_then(|v| v.as_str())
            .filter(|name| !name.is_empty())
        {
            return ComfyPoll::Done(ComfyAudio {
                filename: filename.to_string(),
                subfolder: audio
                    .get("subfolder")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                kind: audio
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("output")
                    .to_string(),
            });
        }
    }
    if let Some(error) = comfy_error_text(entry) {
        return ComfyPoll::Failed(error);
    }
    let status_str = entry
        .pointer("/status/status_str")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let completed = entry
        .pointer("/status/completed")
        .and_then(|v| v.as_bool());
    if status_str == "error" {
        return ComfyPoll::Failed("ComfyUI가 오류를 반환했습니다.".into());
    }
    if completed == Some(true) {
        return ComfyPoll::Failed("ComfyUI 출력에서 오디오를 찾지 못했습니다.".into());
    }
    ComfyPoll::Running
}

fn generate_with_comfy(
    base_url: &str,
    model: &str,
    caption: &str,
    lyrics: &str,
    duration: f32,
    seed: u32,
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let probe = probe_comfyui(base_url, model);
    if !probe.ready {
        return Err(probe.detail);
    }
    let checkpoint = probe
        .checkpoint
        .unwrap_or_else(|| model.trim().to_string());
    let base = normalize_base_url(base_url, COMFYUI_DEFAULT_URL);
    let client = local_client(2, 60)?;
    progress("ComfyUI에 음악 생성을 요청하는 중...".into());
    let prefix = format!("audio/muser_{seed:08x}");
    let graph = comfy_graph(caption, lyrics, duration, seed, &checkpoint, &prefix);
    let response = client
        .post(format!("{base}/prompt"))
        .json(&serde_json::json!({ "prompt": graph }))
        .send()
        .map_err(|e| format!("ComfyUI 요청 실패: {}", short_err(&e)))?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    let body: serde_json::Value =
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let detail = comfy_error_text(&body)
            .unwrap_or_else(|| truncate_for_display(&text, 240));
        return Err(format!(
            "ComfyUI가 요청을 거부했습니다 ({}): {detail}",
            status.as_u16()
        ));
    }
    if let Some(error) = comfy_error_text(&body) {
        return Err(format!("ComfyUI 오류: {error}"));
    }
    let prompt_id = body
        .get("prompt_id")
        .and_then(|v| v.as_str())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "ComfyUI 응답에 prompt_id가 없습니다.".to_string())?
        .to_string();

    progress("ComfyUI에서 음악 생성 중... (0초)".into());
    let started = Instant::now();
    let mut last_note = Instant::now();
    let mut transient_retries = 0u8;
    let audio = loop {
        if is_cancelled(cancel) {
            let _ = client
                .post(format!("{base}/interrupt"))
                .json(&serde_json::json!({}))
                .send();
            return Err(CANCELLED_MESSAGE.to_string());
        }
        if started.elapsed() > Duration::from_secs(1800) {
            let _ = client.post(format!("{base}/interrupt")).send();
            return Err("ComfyUI 음악 생성 시간이 너무 오래 걸려 중단했습니다.".into());
        }
        let history = match client.get(format!("{base}/history/{prompt_id}")).send() {
            Ok(resp) => {
                transient_retries = 0;
                resp
            }
            Err(e) if transient_retries < 1 => {
                transient_retries += 1;
                progress(format!(
                    "ComfyUI 연결 재시도 중... ({}초)",
                    started.elapsed().as_secs()
                ));
                std::thread::sleep(Duration::from_millis(800));
                if is_cancelled(cancel) {
                    let _ = client.post(format!("{base}/interrupt")).send();
                    return Err(CANCELLED_MESSAGE.to_string());
                }
                let _ = e;
                continue;
            }
            Err(e) => return Err(format!("ComfyUI 상태 확인 실패: {}", short_err(&e))),
        };
        if !history.status().is_success() {
            return Err(format!(
                "ComfyUI 상태 확인 오류 ({})",
                history.status().as_u16()
            ));
        }
        let history_body: serde_json::Value = history
            .json()
            .map_err(|e| format!("ComfyUI 응답 해석 실패: {e}"))?;
        match parse_comfy_history(&history_body, &prompt_id) {
            ComfyPoll::Done(audio) => break audio,
            ComfyPoll::Failed(message) => {
                return Err(format!("ComfyUI 생성 실패: {message}"))
            }
            ComfyPoll::Running => {}
        }
        if last_note.elapsed() >= Duration::from_secs(5) {
            last_note = Instant::now();
            let elapsed = started.elapsed().as_secs();
            if let Some(ahead) = comfy_queue_ahead(&client, &base, &prompt_id) {
                progress(format!(
                    "ComfyUI 대기 중... (앞에 {ahead}개, {elapsed}초)"
                ));
            } else {
                progress(format!("ComfyUI에서 음악 생성 중... ({elapsed}초)"));
            }
        }
        std::thread::sleep(Duration::from_millis(400));
    };
    if is_cancelled(cancel) {
        let _ = client.post(format!("{base}/interrupt")).send();
        return Err(CANCELLED_MESSAGE.to_string());
    }
    progress("ComfyUI에서 오디오를 내려받는 중...".into());
    let long_client = local_client(2, 180)?;
    let download = long_client
        .get(format!("{base}/view"))
        .query(&[
            ("filename", audio.filename.as_str()),
            ("subfolder", audio.subfolder.as_str()),
            ("type", audio.kind.as_str()),
        ])
        .send()
        .map_err(|e| format!("ComfyUI 오디오 다운로드 실패: {}", short_err(&e)))?;
    if !download.status().is_success() {
        return Err(format!(
            "ComfyUI 오디오 다운로드 오류 ({})",
            download.status().as_u16()
        ));
    }
    let bytes = download
        .bytes()
        .map_err(|e| format!("ComfyUI 오디오 읽기 실패: {e}"))?
        .to_vec();
    if bytes.is_empty() {
        return Err("ComfyUI가 빈 오디오 파일을 반환했습니다.".into());
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Standalone ACE Music backend
// ---------------------------------------------------------------------------

/// Find `acemusic.exe`. The explicit setting may be a file or a folder.
pub fn find_ace_exe(explicit: &str) -> Option<PathBuf> {
    let trimmed = explicit.trim();
    if !trimmed.is_empty() {
        let path = PathBuf::from(trimmed);
        if path.is_file() {
            return Some(path);
        }
        if path.is_dir() {
            let candidate = path.join("acemusic.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(path) = crate::deps::find("acemusic.exe", "") {
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".local/bin/acemusic.exe",
            ".local/bin/acemusic",
            ".acemusic/bin/acemusic.exe",
        ] {
            let candidate = home.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn ace_candidate_bases() -> Vec<String> {
    let mut bases: Vec<String> = Vec::new();
    if let Ok(host) = std::env::var("ACEMUSIC_HOST") {
        let host = host.trim();
        if !host.is_empty() {
            let with_scheme = if host.contains("://") {
                host.to_string()
            } else {
                format!("http://{host}")
            };
            let trimmed = with_scheme.trim_end_matches('/');
            let authority = trimmed.splitn(2, "://").nth(1).unwrap_or(trimmed);
            let has_port = match authority.rsplit_once(':') {
                Some((_, port)) => port.parse::<u16>().is_ok(),
                None => false,
            };
            if has_port {
                bases.push(trimmed.to_string());
            } else {
                bases.push(format!("{trimmed}:{ACE_PORT_START}"));
            }
        }
    }
    for port in ACE_PORT_START..=ACE_PORT_END {
        bases.push(format!("http://127.0.0.1:{port}"));
    }
    bases
}

fn ace_is_service(base: &str) -> bool {
    let Ok(client) = local_client(1, 2) else {
        return false;
    };
    let Ok(response) = client.get(format!("{base}/api/identity")).send() else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    response
        .json::<serde_json::Value>()
        .ok()
        .and_then(|body| {
            body.get("service")
                .and_then(|v| v.as_str())
                .map(|s| s == "acemusic")
        })
        .unwrap_or(false)
}

/// Address of a running ACE Music service, if one answers.
pub fn find_ace_service() -> Option<String> {
    ace_candidate_bases()
        .into_iter()
        .find(|base| ace_is_service(base))
}

fn ace_json_error(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| truncate_for_display(body, 240))
}

#[cfg(windows)]
fn kill_process_tree(child: &mut Child) {
    let pid = child.id().to_string();
    let _ = crate::converter::hidden_command(Path::new("taskkill"))
        .args(["/PID", pid.as_str(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(windows))]
fn kill_process_tree(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Run a console program while streaming its output lines to `progress`.
/// Cancelling kills the whole process tree.
fn run_streaming_command(
    program: &Path,
    args: &[&str],
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<(), String> {
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let mut command = crate::converter::hidden_command(program);
    command
        .args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("{} 실행 실패: {e}", program.display()))?;

    let (tx, rx) = mpsc::channel::<String>();
    if let Some(pipe) = child.stdout.take() {
        let tx_out = tx.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim().to_string();
                        if !line.is_empty() {
                            let _ = tx_out.send(line);
                        }
                    }
                }
            }
        });
    }
    if let Some(pipe) = child.stderr.take() {
        let tx_err = tx.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim().to_string();
                        if !line.is_empty() {
                            let _ = tx_err.send(line);
                        }
                    }
                }
            }
        });
    }
    drop(tx);

    let mut tail: Vec<String> = Vec::new();
    let record = |line: String, tail: &mut Vec<String>| {
        tail.push(line.clone());
        if tail.len() > 8 {
            tail.remove(0);
        }
        progress(format!("ACE Music: {}", truncate_for_display(&line, 180)));
    };
    let mut cancelled = false;
    let exit_status = loop {
        while let Ok(line) = rx.try_recv() {
            record(line, &mut tail);
        }
        if is_cancelled(cancel) {
            cancelled = true;
            kill_process_tree(&mut child);
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => return Err(format!("프로세스 상태 확인 실패: {e}")),
        }
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(line) => record(line, &mut tail),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(120));
            }
        }
    };
    if cancelled {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    while let Ok(line) = rx.try_recv() {
        tail.push(line);
        if tail.len() > 8 {
            tail.remove(0);
        }
    }
    // Reader threads are intentionally left alone: a background service
    // started by `acemusic service start` may keep inherited pipes open.
    match exit_status {
        Some(status) if status.success() => Ok(()),
        Some(status) => {
            let detail = tail.join(" | ");
            if detail.is_empty() {
                Err(format!("{}이(가) 실패했습니다 ({status})", program.display()))
            } else {
                Err(format!(
                    "{} 실패 ({status}): {}",
                    program.display(),
                    truncate_for_display(&detail, 400)
                ))
            }
        }
        None => Err(CANCELLED_MESSAGE.to_string()),
    }
}

fn start_ace_service(
    exe: &Path,
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<String, String> {
    progress("ACE Music 서비스를 시작하는 중...".into());
    run_streaming_command(exe, &["service", "start"], progress, cancel)?;
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    for _ in 0..20 {
        if let Some(base) = find_ace_service() {
            return Ok(base);
        }
        if is_cancelled(cancel) {
            return Err(CANCELLED_MESSAGE.to_string());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("ACE Music 서비스가 시작되었지만 응답하지 않습니다. `acemusic service status`를 확인해주세요.".into())
}

/// Download and run the official installer into the app's tool folder.
pub fn install_ace_standalone(
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    progress("ACE Music 설치 스크립트를 내려받는 중...".into());
    let client = net_client()?;
    let response = client
        .get(INSTALL_SCRIPT_URL)
        .send()
        .map_err(|e| format!("ACE Music 설치 스크립트 다운로드 실패: {}", short_err(&e)))?;
    if !response.status().is_success() {
        return Err(format!(
            "ACE Music 설치 스크립트 다운로드 오류 ({})",
            response.status().as_u16()
        ));
    }
    let script = response
        .text()
        .map_err(|e| format!("ACE Music 설치 스크립트 읽기 실패: {e}"))?;
    if script.trim().is_empty() {
        return Err("ACE Music 설치 스크립트가 비어 있습니다.".into());
    }
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let temp = std::env::temp_dir().join(format!(
        "muser-acemusic-install-{}.ps1",
        std::process::id()
    ));
    // Windows PowerShell 5.1 needs a UTF-8 BOM to read non-ASCII text safely.
    let mut bytes = Vec::with_capacity(script.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&temp, &bytes).map_err(|e| format!("설치 스크립트 저장 실패: {e}"))?;

    let prefix = crate::deps::tool_dir();
    std::fs::create_dir_all(&prefix).map_err(|e| format!("폴더를 만들 수 없습니다: {e}"))?;
    progress("ACE Music 설치 중... (처음 설치 시 모델 다운로드로 시간이 걸립니다)".into());
    let temp_arg = temp.to_string_lossy().to_string();
    let prefix_arg = prefix.to_string_lossy().to_string();
    let result = run_streaming_command(
        Path::new("powershell"),
        &[
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            temp_arg.as_str(),
            "-Prefix",
            prefix_arg.as_str(),
        ],
        progress,
        cancel,
    );
    let _ = std::fs::remove_file(&temp);
    result?;
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let exe = prefix.join("acemusic.exe");
    if exe.is_file() {
        progress(format!("ACE Music 설치 완료: {}", exe.display()));
        Ok(exe)
    } else if let Some(found) = find_ace_exe(&prefix_arg) {
        Ok(found)
    } else {
        Err("ACE Music 설치 후 acemusic.exe를 찾지 못했습니다.".into())
    }
}

fn ace_ensure_ready(
    base: &str,
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let client = local_client(2, 15)?;
    let fetch_readiness = || -> Result<String, String> {
        let response = client
            .get(format!("{base}/api/info"))
            .send()
            .map_err(|e| format!("ACE Music 상태 확인 실패: {}", short_err(&e)))?;
        if !response.status().is_success() {
            return Err(format!(
                "ACE Music 상태 확인 오류 ({})",
                response.status().as_u16()
            ));
        }
        let body: serde_json::Value = response
            .json()
            .map_err(|e| format!("ACE Music 응답 해석 실패: {e}"))?;
        Ok(body
            .get("readiness")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string())
    };

    let mut readiness = fetch_readiness()?;
    if readiness == "failed" {
        return Err(
            "ACE Music 모델 로드에 실패했습니다. `acemusic doctor`로 상태를 확인해주세요.".into(),
        );
    }
    if readiness == "cold" {
        progress("ACE Music 모델을 깨우는 중...".into());
        let response = client
            .post(format!("{base}/api/model/wake"))
            .json(&serde_json::json!({}))
            .send()
            .map_err(|e| format!("ACE Music 모델 깨우기 실패: {}", short_err(&e)))?;
        if !response.status().is_success() {
            let code = response.status().as_u16();
            let text = response.text().unwrap_or_default();
            return Err(format!(
                "ACE Music 모델 깨우기 오류 ({code}): {}",
                ace_json_error(&text)
            ));
        }
    }
    if readiness != "ready" {
        let started = Instant::now();
        let mut last_note = Instant::now();
        progress("ACE Music 모델 준비 중...".into());
        loop {
            if is_cancelled(cancel) {
                return Err(CANCELLED_MESSAGE.to_string());
            }
            if started.elapsed() > Duration::from_secs(1800) {
                return Err("ACE Music 모델 준비 시간이 너무 오래 걸립니다.".into());
            }
            readiness = fetch_readiness()?;
            match readiness.as_str() {
                "ready" => break,
                "failed" => {
                    return Err(
                        "ACE Music 모델 로드에 실패했습니다. `acemusic doctor`로 상태를 확인해주세요."
                            .into(),
                    )
                }
                _ => {}
            }
            if last_note.elapsed() >= Duration::from_secs(3) {
                last_note = Instant::now();
                progress(format!(
                    "ACE Music 모델 준비 중... ({}초)",
                    started.elapsed().as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    Ok(())
}

/// Human-readable progress line for an ACE Music `progress` snapshot.
pub fn ace_progress_text(progress: &serde_json::Value) -> Option<String> {
    if !progress.is_object() {
        return None;
    }
    let stage = progress
        .get("stage")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let current = progress.get("current").and_then(|v| v.as_f64());
    let total = progress.get("total").and_then(|v| v.as_f64());
    let label = match stage {
        "first_window" => "첫 구간 생성 중",
        "music" => "음악 생성 중",
        "dit" => "오디오 합성 중",
        "decoder" => "오디오 디코딩 중",
        "" => "음악 생성 중",
        other => return Some(format!("ACE Music 생성 중 ({other})")),
    };
    let percent = match (current, total) {
        (Some(current), Some(total)) if total > 0.0 => {
            Some(((current / total) * 100.0).clamp(0.0, 100.0).round() as i64)
        }
        _ => None,
    };
    Some(match percent {
        Some(percent) => format!("ACE Music {label}... {percent}%"),
        None => format!("ACE Music {label}..."),
    })
}

#[derive(Debug, Clone, PartialEq)]
struct AcePage {
    status: String,
    max_seq: u64,
    progress: Option<String>,
    error: Option<String>,
}

fn parse_ace_page(page: &serde_json::Value, previous_seq: u64) -> AcePage {
    let status = page
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut max_seq = previous_seq;
    let mut error: Option<String> = None;
    if let Some(events) = page.get("events").and_then(|v| v.as_array()) {
        for event in events {
            if let Some(seq) = event.get("seq").and_then(|v| v.as_u64()) {
                if seq > max_seq {
                    max_seq = seq;
                }
            }
            if event.get("event").and_then(|v| v.as_str()) == Some("error") {
                let message = event
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if !message.is_empty() {
                    error = Some(message.to_string());
                }
            }
        }
    }
    let progress = page
        .get("progress")
        .filter(|v| v.is_object())
        .and_then(ace_progress_text);
    AcePage {
        status,
        max_seq,
        progress,
        error,
    }
}

fn stop_ace_session(base: &str, id: &str) {
    if let Ok(client) = local_client(1, 3) {
        let _ = client
            .post(format!("{base}/api/sessions/{id}/stop"))
            .json(&serde_json::json!({}))
            .send();
    }
}

#[allow(clippy::too_many_arguments)]
fn ace_generate(
    base: &str,
    caption: &str,
    lyrics: &str,
    duration: f32,
    seed: u32,
    title: Option<&str>,
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    ace_ensure_ready(base, progress, cancel)?;
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let client = local_client(2, 60)?;
    progress("ACE Music에 음악 생성을 요청하는 중...".into());
    let mut body = serde_json::json!({
        "caption": caption,
        "duration": duration,
        "seed": seed,
        "abc": true,
    });
    if !lyrics.trim().is_empty() {
        body["lyrics"] = serde_json::Value::String(lyrics.to_string());
    }
    let response = client
        .post(format!("{base}/api/sessions"))
        .json(&body)
        .send()
        .map_err(|e| format!("ACE Music 요청 실패: {}", short_err(&e)))?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "ACE Music가 요청을 거부했습니다 ({}): {}",
            status.as_u16(),
            ace_json_error(&text)
        ));
    }
    let session: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("ACE Music 응답 해석 실패: {e}"))?;
    let id = session
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "ACE Music 응답에 세션 ID가 없습니다.".to_string())?
        .to_string();
    if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
        let _ = client
            .post(format!("{base}/api/sessions/{id}/song"))
            .json(&serde_json::json!({ "title": title }))
            .send();
    }

    progress("ACE Music에서 음악 생성 중...".into());
    let started = Instant::now();
    let mut seen = 0u64;
    let mut last_progress = String::new();
    let mut last_note = Instant::now();
    let mut final_status = String::new();
    let mut failed_error: Option<String> = None;
    loop {
        if is_cancelled(cancel) {
            stop_ace_session(base, &id);
            return Err(CANCELLED_MESSAGE.to_string());
        }
        if started.elapsed() > Duration::from_secs(1800) {
            stop_ace_session(base, &id);
            return Err("ACE Music 음악 생성 시간이 너무 오래 걸려 중단했습니다.".into());
        }
        let poll = client
            .get(format!("{base}/api/sessions/{id}/events"))
            .query(&[
                ("since", seen.to_string()),
                ("progress", "1".to_string()),
            ])
            .send()
            .map_err(|e| format!("ACE Music 상태 확인 실패: {}", short_err(&e)))?;
        if !poll.status().is_success() {
            let code = poll.status().as_u16();
            let text = poll.text().unwrap_or_default();
            return Err(format!(
                "ACE Music 상태 확인 오류 ({code}): {}",
                ace_json_error(&text)
            ));
        }
        let page: serde_json::Value = poll
            .json()
            .map_err(|e| format!("ACE Music 응답 해석 실패: {e}"))?;
        let parsed = parse_ace_page(&page, seen);
        seen = parsed.max_seq;
        if parsed.error.is_some() {
            failed_error = parsed.error;
        }
        if !parsed.status.is_empty() {
            final_status = parsed.status;
        }
        if let Some(text) = parsed.progress {
            if text != last_progress || last_note.elapsed() >= Duration::from_secs(5) {
                last_progress = text.clone();
                last_note = Instant::now();
                progress(text);
            }
        } else if last_note.elapsed() >= Duration::from_secs(5) {
            last_note = Instant::now();
            progress(format!(
                "ACE Music에서 음악 생성 중... ({}초)",
                started.elapsed().as_secs()
            ));
        }
        match final_status.as_str() {
            "complete" | "stopped" => break,
            "failed" => {
                return Err(format!(
                    "ACE Music 생성 실패: {}",
                    failed_error.unwrap_or_else(|| "알 수 없는 오류".into())
                ));
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if is_cancelled(cancel) {
        stop_ace_session(base, &id);
        return Err(CANCELLED_MESSAGE.to_string());
    }
    progress("ACE Music에서 오디오를 내려받는 중...".into());
    let long_client = local_client(2, 180)?;
    let download = long_client
        .get(format!("{base}/api/sessions/{id}/mp3"))
        .send()
        .map_err(|e| format!("ACE Music 오디오 다운로드 실패: {}", short_err(&e)))?;
    if !download.status().is_success() {
        let code = download.status().as_u16();
        let text = download.text().unwrap_or_default();
        return Err(format!(
            "ACE Music 오디오 다운로드 오류 ({code}): {}",
            ace_json_error(&text)
        ));
    }
    let bytes = download
        .bytes()
        .map_err(|e| format!("ACE Music 오디오 읽기 실패: {e}"))?
        .to_vec();
    if bytes.is_empty() {
        return Err("ACE Music이 빈 오디오 파일을 반환했습니다.".into());
    }
    Ok(bytes)
}

fn ensure_ace_service(
    cfg: &MusicConfig,
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<String, String> {
    if let Some(base) = find_ace_service() {
        return Ok(base);
    }
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    let exe = if let Some(exe) = find_ace_exe(&cfg.acemusic_path) {
        exe
    } else if cfg.auto_install {
        install_ace_standalone(progress, cancel)?
    } else {
        return Err(
            "ACE Music이 설치되어 있지 않습니다. 설정에서 자동 설치를 켜거나 acemusic을 설치해주세요."
                .into(),
        );
    };
    if let Some(base) = find_ace_service() {
        return Ok(base);
    }
    start_ace_service(&exe, progress, cancel)
}

// ---------------------------------------------------------------------------
// Public status + generation
// ---------------------------------------------------------------------------

/// Probe both backends and report what the settings tab should show.
pub fn check_status(cfg: &MusicConfig) -> MusicBackendStatus {
    let probe = probe_comfyui(&cfg.comfyui_url, &cfg.comfyui_model);
    let service = find_ace_service();
    let exe_path = find_ace_exe(&cfg.acemusic_path);
    build_status(
        &cfg.backend,
        cfg.auto_install,
        probe.ready,
        probe.detail,
        service,
        exe_path,
    )
}

/// Combine probe results into the backend selection and status summary.
fn build_status(
    backend: &str,
    auto_install: bool,
    comfyui_ready: bool,
    comfyui_detail: String,
    service: Option<String>,
    exe_path: Option<PathBuf>,
) -> MusicBackendStatus {
    let exe = exe_path.as_ref().map(|p| p.to_string_lossy().to_string());
    let ace_detail = match (&service, &exe_path) {
        (Some(base), _) => format!("ACE Music 단독 서비스 실행 중 ({base})"),
        (None, Some(path)) => format!(
            "ACE Music 단독 프로그램 설치됨 (서비스 시작 필요): {}",
            path.display()
        ),
        (None, None) => {
            if auto_install {
                "ACE Music 단독 프로그램이 설치되어 있지 않습니다. 처음 생성할 때 자동으로 설치합니다.".into()
            } else {
                "ACE Music 단독 프로그램이 설치되어 있지 않습니다. 자동 설치가 꺼져 있습니다.".into()
            }
        }
    };
    let ace_available = service.is_some() || exe_path.is_some() || auto_install;
    let selected = match backend {
        "comfyui" => {
            if comfyui_ready {
                "comfyui"
            } else {
                "none"
            }
        }
        "ace" => {
            if ace_available {
                "ace"
            } else {
                "none"
            }
        }
        _ => {
            if comfyui_ready {
                "comfyui"
            } else if ace_available {
                "ace"
            } else {
                "none"
            }
        }
    };
    let summary = match selected {
        "comfyui" => "ComfyUI(ACE Music 모델)로 음악을 생성합니다.".to_string(),
        "ace" => {
            if service.is_some() {
                "ACE Music 단독 서비스로 음악을 생성합니다.".to_string()
            } else if exe_path.is_some() {
                "ACE Music 단독 프로그램으로 음악을 생성합니다. (필요할 때 서비스를 자동으로 시작)"
                    .to_string()
            } else {
                "ACE Music 단독 프로그램을 자동으로 설치한 뒤 음악을 생성합니다.".to_string()
            }
        }
        _ => {
            if backend == "comfyui" {
                format!("ComfyUI를 사용할 수 없습니다: {comfyui_detail}")
            } else if backend == "ace" && comfyui_ready {
                "ACE Music 단독 프로그램이 설치되어 있지 않습니다. \
                 ComfyUI에 ACE Music 모델이 준비되어 있으니 백엔드를 '자동'으로 바꾸면 별도 설치 없이 바로 생성합니다."
                    .to_string()
            } else if backend == "ace" {
                "ACE Music 단독 프로그램이 설치되어 있지 않습니다. \
                 자동 설치를 켜거나 acemusic을 설치해 주세요."
                    .to_string()
            } else {
                "사용 가능한 음악 백엔드가 없습니다. ACE Music 단독 자동 설치를 켜주세요."
                    .to_string()
            }
        }
    };
    MusicBackendStatus {
        comfyui_ready,
        comfyui_detail,
        ace_service: service,
        ace_exe: exe,
        ace_detail,
        selected: selected.to_string(),
        summary,
    }
}

pub fn default_title(caption: &str) -> String {
    let trimmed = caption.trim();
    if trimmed.is_empty() || trimmed == DEFAULT_CAPTION {
        "muser_song".to_string()
    } else {
        let short = truncate_chars(trimmed, 40);
        short.trim().to_string()
    }
}

/// Generate a song, save it in Downloads and return where it went.
pub fn generate(
    req: &SongRequest,
    cfg: &MusicConfig,
    progress: &dyn Fn(String),
    cancel: &AtomicBool,
) -> Result<GeneratedSong, String> {
    let (caption, lyrics) = normalize_prompt(&req.caption, req.lyrics.as_deref().unwrap_or(""));
    let duration = normalize_duration(req.duration);
    let seed = req.seed.unwrap_or_else(random_seed);
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_title(&caption));
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }

    let want_comfy = cfg.backend != "ace";
    let want_ace = cfg.backend != "comfyui";
    let mut comfy_error: Option<String> = None;

    if want_comfy {
        match generate_with_comfy(
            &cfg.comfyui_url,
            &cfg.comfyui_model,
            &caption,
            &lyrics,
            duration,
            seed,
            progress,
            cancel,
        ) {
            Ok(bytes) => {
                if is_cancelled(cancel) {
                    return Err(CANCELLED_MESSAGE.to_string());
                }
                progress("다운로드 폴더에 저장하는 중...".into());
                let path = save_audio_bytes(&bytes, &title)?;
                return Ok(GeneratedSong {
                    path,
                    title,
                    backend: "ComfyUI".into(),
                });
            }
            Err(err) => {
                if err == CANCELLED_MESSAGE || is_cancelled(cancel) {
                    return Err(CANCELLED_MESSAGE.to_string());
                }
                if !want_ace {
                    return Err(err);
                }
                progress(format!("ComfyUI를 사용할 수 없어 ACE Music으로 전환합니다: {err}"));
                comfy_error = Some(err);
            }
        }
    }

    let base = ensure_ace_service(cfg, progress, cancel)?;
    let bytes = match ace_generate(
        &base,
        &caption,
        &lyrics,
        duration,
        seed,
        Some(&title),
        progress,
        cancel,
    ) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err == CANCELLED_MESSAGE || is_cancelled(cancel) {
                return Err(CANCELLED_MESSAGE.to_string());
            }
            return Err(match comfy_error {
                Some(comfy) => format!("ComfyUI 실패: {comfy} / ACE Music 실패: {err}"),
                None => err,
            });
        }
    };
    if is_cancelled(cancel) {
        return Err(CANCELLED_MESSAGE.to_string());
    }
    progress("다운로드 폴더에 저장하는 중...".into());
    let path = save_audio_bytes(&bytes, &title)?;
    Ok(GeneratedSong {
        path,
        title,
        backend: "ACE Music".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_prompts_and_duration() {
        let (caption, lyrics) = normalize_prompt("  warm   jazz  piano ", " [Verse]\nhello ");
        assert_eq!(caption, "warm jazz piano");
        assert_eq!(lyrics, "[Verse]\nhello");

        let (caption, _) = normalize_prompt("   ", "abc");
        assert_eq!(caption, DEFAULT_CAPTION);

        let (caption, lyrics) = normalize_prompt(&"가".repeat(5000), &"나".repeat(5000));
        assert!(caption.chars().count() + lyrics.chars().count() <= 4096);
        assert_eq!(normalize_duration(0.0), DEFAULT_DURATION);
        assert_eq!(normalize_duration(f32::NAN), DEFAULT_DURATION);
        assert_eq!(normalize_duration(12.345), 12.35);
        assert_eq!(normalize_duration(1200.0), 600.0);
        assert_eq!(normalize_duration(0.01), 1.0);
    }

    #[test]
    fn sanitizes_filenames_and_finds_unique_paths() {
        assert_eq!(sanitize_filename("a/b:c*d?e\"f<g>h|i"), "a b c d e f g h i");
        assert_eq!(sanitize_filename("  ...  "), "muser_song");
        assert_eq!(sanitize_filename("CON"), "CON_");
        assert_eq!(sanitize_filename("밤편지"), "밤편지");

        let dir = std::env::temp_dir().join(format!(
            "muser-music-test-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let first = save_audio_bytes_in(&dir, b"abc", "My Song").unwrap();
        let second = save_audio_bytes_in(&dir, b"def", "My Song").unwrap();
        assert_eq!(first.file_name().unwrap(), "My Song.mp3");
        assert_eq!(second.file_name().unwrap(), "My Song (2).mp3");
        assert_eq!(std::fs::read(&second).unwrap(), b"def");
        assert!(save_audio_bytes_in(&dir, b"", "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_urls_and_matches_checkpoints() {
        assert_eq!(
            normalize_base_url("", COMFYUI_DEFAULT_URL),
            "http://127.0.0.1:8188"
        );
        assert_eq!(
            normalize_base_url("127.0.0.1:8188/", COMFYUI_DEFAULT_URL),
            "http://127.0.0.1:8188"
        );
        let list = vec![
            "flux.safetensors".to_string(),
            "ace_music_v1_flash_int8_convrot.safetensors".to_string(),
        ];
        assert_eq!(
            comfy_match_checkpoint(&list, "ACE_MUSIC_V1_FLASH_INT8_CONVROT.safetensors")
                .as_deref(),
            Some("ace_music_v1_flash_int8_convrot.safetensors")
        );
        assert_eq!(
            comfy_match_checkpoint(&list, "sub/ace_music_v1_flash_int8_convrot.safetensors")
                .as_deref(),
            Some("ace_music_v1_flash_int8_convrot.safetensors")
        );
        assert!(comfy_match_checkpoint(&list, "missing.safetensors").is_none());
        assert_eq!(
            comfy_match_checkpoint(&list, "").as_deref(),
            Some("ace_music_v1_flash_int8_convrot.safetensors")
        );
    }

    #[test]
    fn builds_comfy_graph_with_seed_and_duration() {
        let graph = comfy_graph(
            "jazz piano",
            "[Verse]\nla",
            12.5,
            0xABCD,
            "ace.safetensors",
            "audio/muser_0000abcd",
        );
        assert_eq!(
            graph.pointer("/1/inputs/ckpt_name").and_then(|v| v.as_str()),
            Some("ace.safetensors")
        );
        assert_eq!(
            graph.pointer("/2/inputs/caption").and_then(|v| v.as_str()),
            Some("jazz piano")
        );
        assert_eq!(
            graph.pointer("/2/inputs/seed").and_then(|v| v.as_u64()),
            Some(0xABCD)
        );
        assert_eq!(
            graph.pointer("/6/inputs/seed").and_then(|v| v.as_u64()),
            Some(0xABCD)
        );
        assert_eq!(
            graph.pointer("/2/inputs/duration").and_then(|v| v.as_f64()),
            Some(12.5)
        );
        assert_eq!(
            graph.pointer("/8/inputs/filename_prefix").and_then(|v| v.as_str()),
            Some("audio/muser_0000abcd")
        );
        assert_eq!(
            graph.pointer("/6/inputs/positive/0").and_then(|v| v.as_str()),
            Some("3")
        );
    }

    #[test]
    fn parses_comfy_history_states() {
        let history: serde_json::Value = serde_json::from_str(
            r#"{"abc":{"outputs":{"8":{"audio":[{"filename":"muser_1.mp3","subfolder":"audio","type":"output"}]}},"status":{"completed":true,"status_str":"success"}}}"#,
        )
        .unwrap();
        assert_eq!(
            parse_comfy_history(&history, "abc"),
            ComfyPoll::Done(ComfyAudio {
                filename: "muser_1.mp3".into(),
                subfolder: "audio".into(),
                kind: "output".into(),
            })
        );
        assert_eq!(
            parse_comfy_history(&serde_json::json!({}), "abc"),
            ComfyPoll::Running
        );
        let failed: serde_json::Value = serde_json::from_str(
            r#"{"abc":{"status":{"status_str":"error","completed":false,"messages":[["execution_error",{"node_id":6,"exception_message":"boom"}]]}}}"#,
        )
        .unwrap();
        match parse_comfy_history(&failed, "abc") {
            ComfyPoll::Failed(message) => assert!(message.contains("boom")),
            other => panic!("unexpected {other:?}"),
        }
        let rejected = serde_json::json!({
            "error": {"message": "Prompt outputs failed validation", "details": "bad"},
            "node_errors": {"2": {"errors": [{"message": "Required input is missing", "details": "caption"}]}}
        });
        let text = comfy_error_text(&rejected).unwrap();
        assert!(text.contains("Prompt outputs failed validation"));
        assert!(text.contains("caption"));
    }

    #[test]
    fn parses_ace_progress_and_events() {
        let progress = serde_json::json!({
            "stage": "dit",
            "current": 5,
            "total": 20
        });
        assert_eq!(
            ace_progress_text(&progress).as_deref(),
            Some("ACE Music 오디오 합성 중... 25%")
        );
        assert_eq!(
            ace_progress_text(&serde_json::json!({"stage": "music", "current": 3, "total": null}))
                .as_deref(),
            Some("ACE Music 음악 생성 중...")
        );
        assert!(ace_progress_text(&serde_json::Value::Null).is_none());

        let page = serde_json::json!({
            "events": [
                {"seq": 1, "event": "status", "status": "running"},
                {"seq": 4, "event": "audio", "end": 48000}
            ],
            "status": "running",
            "progress": {"stage": "first_window", "current": 1, "total": 4}
        });
        let parsed = parse_ace_page(&page, 0);
        assert_eq!(parsed.status, "running");
        assert_eq!(parsed.max_seq, 4);
        assert_eq!(
            parsed.progress.as_deref(),
            Some("ACE Music 첫 구간 생성 중... 25%")
        );
        assert!(parsed.error.is_none());

        let failed = serde_json::json!({
            "events": [{"seq": 9, "event": "error", "message": "out of memory"}],
            "status": "failed",
            "progress": null
        });
        let parsed = parse_ace_page(&failed, 4);
        assert_eq!(parsed.status, "failed");
        assert_eq!(parsed.max_seq, 9);
        assert_eq!(parsed.error.as_deref(), Some("out of memory"));
    }

    #[test]
    fn status_explains_standalone_ace_vs_comfyui() {
        // Forced standalone ACE with ComfyUI ready: warn and point to auto.
        let status = build_status(
            "ace",
            false,
            true,
            "ComfyUI 준비됨 · ace_music.safetensors".into(),
            None,
            None,
        );
        assert_eq!(status.selected, "none");
        assert!(status.summary.contains("ACE Music 단독"));
        assert!(status.summary.contains("'자동'"));
        assert!(status.ace_detail.contains("ACE Music 단독 프로그램"));

        // Auto picks ComfyUI without needing standalone ACE.
        let status = build_status("auto", false, true, "ComfyUI 준비됨".into(), None, None);
        assert_eq!(status.selected, "comfyui");
        assert!(status.summary.contains("ComfyUI"));

        // Auto falls back to standalone ACE if ComfyUI is down.
        let exe = PathBuf::from(r"C:\tools\acemusic.exe");
        let status = build_status("auto", false, false, "연결 실패".into(), None, Some(exe));
        assert_eq!(status.selected, "ace");
        assert!(status.summary.contains("ACE Music 단독 프로그램으로"));

        // Auto with auto-install says it will install standalone ACE.
        let status = build_status("ace", true, false, "연결 실패".into(), None, None);
        assert_eq!(status.selected, "ace");
        assert!(status.will_install());
        assert!(status.summary.contains("자동으로 설치"));
    }

    #[test]
    fn reads_errors_and_titles() {
        assert_eq!(
            ace_json_error(r#"{"error": "caption is required"}"#),
            "caption is required"
        );
        assert_eq!(ace_json_error("plain failure"), "plain failure");
        assert_eq!(default_title(""), "muser_song");
        assert_eq!(default_title(DEFAULT_CAPTION), "muser_song");
        assert_eq!(default_title("Warm jazz piano"), "Warm jazz piano");
    }
}

