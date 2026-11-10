//! Download / convert pipeline driven by yt-dlp and ffmpeg.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobMode {
    Audio,
    Video,
}

impl JobMode {
    pub fn label(&self) -> &'static str {
        match self {
            JobMode::Audio => "MP3 변환",
            JobMode::Video => "동영상 다운로드",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobOptions {
    pub mode: JobMode,
    pub quality: String,
    pub format: String,
    pub video_quality: String,
    pub video_format: String,
    pub save_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Waiting,
    Running,
    Done,
    Error(String),
    Cancelled,
}

impl JobStatus {
    pub fn label(&self) -> String {
        match self {
            JobStatus::Waiting => "대기".into(),
            JobStatus::Running => "진행 중".into(),
            JobStatus::Done => "완료".into(),
            JobStatus::Error(e) => format!("실패: {e}"),
            JobStatus::Cancelled => "취소됨".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: usize,
    pub url: String,
    pub title: String,
    pub status: JobStatus,
    pub percent: f32,
    pub eta: String,
    pub file_path: String,
    pub options: JobOptions,
}

#[derive(Debug, Clone)]
pub struct QueueEvent {
    pub id: usize,
    pub status: JobStatus,
    pub percent: f32,
    pub eta: String,
    pub title: String,
    pub file_path: String,
}

/// Locate yt-dlp / ffmpeg binaries.
pub fn find_binary(explicit: &str, name: &str, extra: &[&str]) -> Option<PathBuf> {
    if !explicit.is_empty() {
        let path = PathBuf::from(explicit);
        if path.exists() {
            return Some(path);
        }
    }

    // Portable layout: <exe dir>/bin, <exe dir>/resources/bin, plus the
    // directories given by the caller (relative to the current dir).
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            for candidate in [
                dir.join("bin").join(name),
                dir.join("resources").join("bin").join(name),
            ] {
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
    }

    for dir in extra {
        let candidate = Path::new(dir).join(name);
        if candidate.exists() {
            return Some(candidate);
        }
    }

    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(';') {
            if dir.is_empty() {
                continue;
            }
            let candidate = Path::new(dir).join(name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    None
}

pub fn ytdlp_path(explicit: &str) -> Option<PathBuf> {
    find_binary(
        explicit,
        "yt-dlp.exe",
        &["resources\\bin", "bin"],
    )
}

pub fn ffmpeg_path(explicit: &str) -> Option<PathBuf> {
    find_binary(
        explicit,
        "ffmpeg.exe",
        &["resources\\bin", "bin"],
    )
}

/// Parse a YouTube / Instagram / TikTok URL and guess the source name.
pub fn parse_url(url: &str) -> Option<&'static str> {
    let lower = url.to_lowercase();
    if lower.contains("youtube.com") || lower.contains("youtu.be") {
        Some("YouTube")
    } else if lower.contains("instagram.com") {
        Some("Instagram")
    } else if lower.contains("tiktok.com") {
        Some("TikTok")
    } else if lower.contains("douyin.com") {
        Some("Douyin")
    } else if lower.contains("xiaohongshu.com") || lower.contains("xhslink.com") {
        Some("Xiaohongshu")
    } else {
        None
    }
}

/// Split a textarea into unique, valid URLs.
pub fn analyze_input(text: &str) -> (Vec<String>, Vec<String>, usize) {
    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut duplicates = 0;

    for token in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if !token.starts_with("http://") && !token.starts_with("https://") {
            invalid.push(token.to_string());
            continue;
        }
        if parse_url(token).is_none() {
            invalid.push(token.to_string());
            continue;
        }
        let key = token.to_lowercase();
        if !seen.insert(key) {
            duplicates += 1;
            continue;
        }
        valid.push(token.to_string());
    }

    (valid, invalid, duplicates)
}

/// Search YouTube using yt-dlp and return `(title, url)` pairs.
pub fn search_youtube(ytdlp: &Path, query: &str, limit: usize) -> Vec<(String, String)> {
    let output = Command::new(ytdlp)
        .args([
            &format!("ytsearch{limit}:{query}"),
            "--dump-json",
            "--skip-download",
            "--no-warnings",
            "--flat-playlist",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();

    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut results = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let title = value
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let url = value
            .get("url")
            .or_else(|| value.get("webpage_url"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if title.is_empty() || url.is_empty() {
            continue;
        }
        if is_playlist(&title) {
            continue;
        }
        results.push((title, url));
        if results.len() >= limit {
            break;
        }
    }
    results
}

/// Filter out playlist / compilation uploads.
pub fn is_playlist(title: &str) -> bool {
    let lower = title.to_lowercase();
    const KEYWORDS: [&str; 12] = [
        "playlist",
        "playlists",
        "모음",
        "모음집",
        "best of",
        "top tracks",
        "all songs",
        "전체 앨범",
        "full album",
        "collection",
        "compilation",
        "모든 노래",
    ];
    KEYWORDS.iter().any(|k| lower.contains(k))
}

/// Run a single download job, streaming progress back through the channel.
pub fn run_job(
    id: usize,
    url: &str,
    options: &JobOptions,
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    tx: Sender<QueueEvent>,
    cancel: Arc<Mutex<bool>>,
) {
    let _ = tx.send(QueueEvent {
        id,
        status: JobStatus::Running,
        percent: 1.0,
        eta: "정보 수집 중".into(),
        title: String::new(),
        file_path: String::new(),
    });

    let save_path = PathBuf::from(&options.save_path);
    let _ = std::fs::create_dir_all(&save_path);

    let template = save_path.join("%(title)s.%(ext)s");
    let mut args: Vec<String> = vec![
        "--newline".into(),
        "--no-warnings".into(),
        "--progress".into(),
        "--no-part".into(),
        "--output".into(),
        template.to_string_lossy().to_string(),
        url.to_string(),
    ];

    if let Some(ffmpeg) = ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.to_string_lossy().to_string());
    }

    match options.mode {
        JobMode::Audio => {
            let bitrate = format!("{}k", options.quality);
            args.push("-f".into());
            args.push("bestaudio/best".into());
            args.push("--extract-audio".into());
            args.push("--audio-format".into());
            args.push(options.format.clone());
            args.push("--audio-quality".into());
            args.push(bitrate);
            args.push("--embed-thumbnail".into());
            args.push("--embed-metadata".into());
            args.push("--add-metadata".into());
        }
        JobMode::Video => {
            match options.video_quality.as_str() {
                "best" => {
                    args.push("-f".into());
                    args.push("bestvideo+bestaudio/best".into());
                }
                q => {
                    args.push("-f".into());
                    args.push(format!("bestvideo[height<={q}]+bestaudio/best[height<={q}]"));
                }
            }
            args.push("--merge-output-format".into());
            args.push(options.video_format.clone());
        }
    }

    let child = Command::new(ytdlp)
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();

    let Ok(mut child) = child else {
        let _ = tx.send(QueueEvent {
            id,
            status: JobStatus::Error("yt-dlp 실행 실패".into()),
            percent: 0.0,
            eta: String::new(),
            title: String::new(),
            file_path: String::new(),
        });
        return;
    };

    use std::io::{BufRead, BufReader};
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if *cancel.lock().unwrap() {
                let _ = child.kill();
                let _ = tx.send(QueueEvent {
                    id,
                    status: JobStatus::Cancelled,
                    percent: 0.0,
                    eta: String::new(),
                    title: String::new(),
                    file_path: String::new(),
                });
                return;
            }
            let (percent, eta) = parse_progress(&line);
            let _ = tx.send(QueueEvent {
                id,
                status: JobStatus::Running,
                percent,
                eta,
                title: String::new(),
                file_path: String::new(),
            });
        }
    }

    let status = child.wait();
    let ok = matches!(status, Ok(s) if s.success());
    if ok {
        let file = find_latest_output(&save_path);
        let _ = tx.send(QueueEvent {
            id,
            status: JobStatus::Done,
            percent: 100.0,
            eta: String::new(),
            title: String::new(),
            file_path: file,
        });
    } else {
        let _ = tx.send(QueueEvent {
            id,
            status: JobStatus::Error("다운로드 실패".into()),
            percent: 0.0,
            eta: String::new(),
            title: String::new(),
            file_path: String::new(),
        });
    }
}

fn find_latest_output(dir: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return String::new();
    };
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "mp3" | "m4a" | "wav" | "flac" | "ogg" | "opus" | "mp4" | "mkv" | "webm"
        ) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        let newer = best
            .as_ref()
            .map(|(time, _)| modified > *time)
            .unwrap_or(true);
        if newer {
            best = Some((modified, path));
        }
    }
    best.map(|(_, p)| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Parse a yt-dlp progress line into (percent, eta).
pub fn parse_progress(line: &str) -> (f32, String) {
    if let Some(idx) = line.find('%') {
        if let Some(start) = line[..idx].rfind(|c: char| c.is_ascii_digit()) {
            if let Ok(value) = line[start..idx].parse::<f32>() {
                let eta = line
                    .split_whitespace()
                    .find(|t| t.contains("ETA"))
                    .map(|t| t.trim_start_matches("ETA").trim().to_string())
                    .unwrap_or_default();
                return (value.clamp(0.0, 100.0), eta);
            }
        }
    }
    (0.0, String::new())
}

/// Receive queue events in the UI thread.
#[allow(dead_code)]
pub fn spawn_queue() -> (Sender<QueueEvent>, Receiver<QueueEvent>) {
    std::sync::mpsc::channel()
}
