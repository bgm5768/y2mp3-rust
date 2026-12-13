//! Download / convert pipeline driven by yt-dlp and ffmpeg.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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

/// Windows flag that starts a child process without a console window.
///
/// yt-dlp and ffmpeg are console programs; without this flag every download
/// flashes a black CMD window on top of the app.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A command that never opens a console window.
pub fn hidden_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Locate yt-dlp / ffmpeg binaries.
///
/// The app's own `bin` folder wins over `PATH`, so a bundled (up-to-date)
/// copy is always preferred over an outdated system install.
pub fn find_binary(explicit: &str, name: &str, _extra: &[&str]) -> Option<PathBuf> {
    crate::deps::find(name, explicit)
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

/// Run a program with a timeout and return (success, stdout, stderr).
///
/// `yt-dlp` can hang when YouTube stalls; without a timeout the whole
/// request would never finish.
pub fn run_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<(bool, String, String)> {
    let mut child = hidden_command(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;

    let stdout = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buffer);
            buffer
        })
    });
    let stderr = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buffer);
            buffer
        })
    });

    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => return None,
        }
    };

    let out = stdout
        .and_then(|handle| handle.join().ok())
        .map(|buffer| String::from_utf8_lossy(&buffer).to_string())
        .unwrap_or_default();
    let err = stderr
        .and_then(|handle| handle.join().ok())
        .map(|buffer| String::from_utf8_lossy(&buffer).to_string())
        .unwrap_or_default();
    Some((status.map(|s| s.success()).unwrap_or(false), out, err))
}

/// Search YouTube using yt-dlp and return `(title, url)` pairs.
pub fn search_youtube(ytdlp: &Path, query: &str, limit: usize) -> Vec<(String, String)> {
    let args = [
        format!("ytsearch{limit}:{query}"),
        "--dump-json".to_string(),
        "--skip-download".to_string(),
        "--no-warnings".to_string(),
        "--flat-playlist".to_string(),
    ];
    let borrowed: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let Some((_, stdout, _)) = run_with_timeout(
        ytdlp,
        &borrowed,
        std::time::Duration::from_secs(60),
    ) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for line in stdout.lines() {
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
    const KEYWORDS: [&str; 16] = [
        "playlist",
        "playlists",
        "플레이리스트",
        "모음",
        "모음집",
        "메들리",
        "best of",
        "top tracks",
        "all songs",
        "전체 앨범",
        "full album",
        "collection",
        "compilation",
        "모든 노래",
        "mix ",
        "mixmix",
    ];
    KEYWORDS.iter().any(|k| lower.contains(k))
}

/// Run a single download job, streaming progress back through the channel.
/// How many downloads may run at the same time. More than this makes
/// YouTube throttle or refuse (403) and slows every job down.
pub const MAX_PARALLEL_JOBS: usize = 3;

static SLOTS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// One running download. Dropping it frees the slot for a waiting job.
struct SlotGuard;

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &SLOTS;
        if let Ok(mut used) = lock.lock() {
            *used = used.saturating_sub(1);
        }
        cvar.notify_one();
    }
}

fn is_cancelled(cancel: &Arc<Mutex<bool>>) -> bool {
    cancel.lock().map(|flag| *flag).unwrap_or(false)
}

/// Wait for a free download slot. Returns `None` when the job was cancelled
/// while it waited.
fn acquire_slot(cancel: &Arc<Mutex<bool>>) -> Option<SlotGuard> {
    let (lock, cvar) = &SLOTS;
    let mut used = lock.lock().ok()?;
    loop {
        if is_cancelled(cancel) {
            return None;
        }
        if *used < MAX_PARALLEL_JOBS {
            *used += 1;
            return Some(SlotGuard);
        }
        used = cvar.wait_timeout(used, Duration::from_millis(250)).ok()?.0;
    }
}

pub fn run_job(
    id: usize,
    url: &str,
    options: &JobOptions,
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    tx: Sender<QueueEvent>,
    cancel: Arc<Mutex<bool>>,
) {
    let Some(_slot) = acquire_slot(&cancel) else {
        let _ = tx.send(QueueEvent {
            id,
            status: JobStatus::Cancelled,
            percent: 0.0,
            eta: String::new(),
            title: String::new(),
            file_path: String::new(),
        });
        return;
    };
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
        "--no-playlist".into(),
        "--print".into(),
        "after_move:filepath".into(),
        "--output".into(),
        template.to_string_lossy().to_string(),
        url.to_string(),
    ];

    let mut note = String::new();
    match options.mode {
        JobMode::Audio => {
            let bitrate = format!("{}k", options.quality);
            args.push("-f".into());
            args.push("bestaudio/best".into());
            if let Some(ffmpeg) = ffmpeg {
                args.push("--ffmpeg-location".into());
                args.push(ffmpeg.to_string_lossy().to_string());
                args.push("--extract-audio".into());
                args.push("--audio-format".into());
                args.push(options.format.clone());
                args.push("--audio-quality".into());
                args.push(bitrate);
                args.push("--embed-thumbnail".into());
                args.push("--embed-metadata".into());
                args.push("--add-metadata".into());
            } else {
                // No ffmpeg: keep the original audio stream instead of failing.
                note = "ffmpeg 없음 · 변환 대신 원본 오디오 저장".into();
            }
        }
        JobMode::Video => {
            if let Some(ffmpeg) = ffmpeg {
                args.push("--ffmpeg-location".into());
                args.push(ffmpeg.to_string_lossy().to_string());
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
            } else {
                // Without ffmpeg only pre-merged streams are available.
                note = "ffmpeg 없음 · 합쳐진 영상만 저장".into();
                args.push("-f".into());
                args.push("best".into());
            }
        }
    }

    // YouTube sometimes answers with HTTP 403 for a stale media URL; a
    // second attempt fetches a fresh one.
    let mut attempt = 0;
    let mut printed_path = String::new();
    let mut args = args.clone();
    loop {
        attempt += 1;
        match run_ytdlp(&args, ytdlp, &tx, &cancel, id) {
            Ok(path) => {
                if !path.is_empty() {
                    printed_path = path;
                }
                let file = if !printed_path.is_empty() {
                    printed_path.clone()
                } else {
                    find_latest_output(&save_path)
                };
                let _ = tx.send(QueueEvent {
                    id,
                    status: JobStatus::Done,
                    percent: 100.0,
                    eta: note,
                    title: String::new(),
                    file_path: file,
                });
                break;
            }
            Err(DownloadFailure::Cancelled) => {
                let _ = tx.send(QueueEvent {
                    id,
                    status: JobStatus::Cancelled,
                    percent: 0.0,
                    eta: String::new(),
                    title: String::new(),
                    file_path: String::new(),
                });
                break;
            }
            Err(DownloadFailure::Error(message)) => {
                let lower_msg = message.to_lowercase();
                // Older yt-dlp builds may not understand `--print after_move:...`.
                // Drop that option and retry instead of failing the whole job.
                if (lower_msg.contains("print")
                    || lower_msg.contains("after_move")
                    || lower_msg.contains("unrecognized"))
                    && args.iter().any(|a| a == "--print")
                {
                    let mut new_args = Vec::new();
                    let mut i = 0;
                    while i < args.len() {
                        if args[i] == "--print" {
                            i += 2;
                            continue;
                        }
                        new_args.push(args[i].clone());
                        i += 1;
                    }
                    args = new_args;
                    continue;
                }
                let retryable = message.contains("403")
                    || message.contains("Errno")
                    || message.contains("Unable to download")
                    || message.contains("timed out");
                if attempt < 2 && retryable {
                    let _ = tx.send(QueueEvent {
                        id,
                        status: JobStatus::Running,
                        percent: 0.0,
                        eta: "연결 재시도 중...".into(),
                        title: String::new(),
                        file_path: String::new(),
                    });
                    continue;
                }
                let _ = tx.send(QueueEvent {
                    id,
                    status: JobStatus::Error(message),
                    percent: 0.0,
                    eta: String::new(),
                    title: String::new(),
                    file_path: String::new(),
                });
                break;
            }
        }
    }
}

/// Why a single yt-dlp run did not succeed.
enum DownloadFailure {
    Cancelled,
    Error(String),
}

/// Run yt-dlp once and report the progress through the queue.
///
/// Returns the final file path printed by `--print after_move:filepath` (if any).
fn run_ytdlp(
    args: &[String],
    ytdlp: &Path,
    tx: &Sender<QueueEvent>,
    cancel: &Arc<Mutex<bool>>,
    id: usize,
) -> Result<String, DownloadFailure> {
    let child = hidden_command(ytdlp)
        .args(args)
        // Ask yt-dlp for UTF-8 so Korean titles survive the pipe.
        .env("PYTHONIOENCODING", "utf-8")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();

    let Ok(mut child) = child else {
        return Err(DownloadFailure::Error("yt-dlp 실행 실패".into()));
    };

    // yt-dlp reports problems on stderr — keep the last lines so the UI can
    // show the real reason instead of a generic "다운로드 실패".
    let stderr = Arc::new(Mutex::new(String::new()));
    let stderr_sink = Arc::clone(&stderr);
    let stderr_thread = child.stderr.take().map(|pipe| {
        std::thread::spawn(move || {
            let mut lines: Vec<String> = Vec::new();
            for line in read_lines_lossy(pipe) {
                if line.trim().is_empty() {
                    continue;
                }
                lines.push(line);
                if lines.len() > 12 {
                    lines.remove(0);
                }
            }
            if let Ok(mut sink) = stderr_sink.lock() {
                *sink = lines.join("\n");
            }
        })
    });

    // Collect the file path printed by `--print after_move:filepath`. It is
    // the only stdout line that is not a bracketed status/progress message.
    let mut printed_path = String::new();
    if let Some(stdout) = child.stdout.take() {
        for line in read_lines_lossy(stdout) {
            if is_cancelled(cancel) {
                let _ = child.kill();
                return Err(DownloadFailure::Cancelled);
            }
            let trimmed = line.trim();
            // Only treat a line as the printed file path when it actually
            // looks like one. yt-dlp may also emit warnings or info lines that
            // do not start with '[' and those must not overwrite the path.
            let looks_like_path = !trimmed.is_empty()
                && !trimmed.starts_with('[')
                && (trimmed.contains('\\') || trimmed.contains('/'))
                && trimmed
                    .rsplit('.')
                    .next()
                    .map(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "mp3" | "m4a" | "wav" | "flac" | "ogg" | "opus" | "aac"
                                | "mp4" | "mkv" | "webm"
                        )
                    })
                    .unwrap_or(false);
            if looks_like_path {
                printed_path = trimmed.to_string();
            }
            // Only real progress lines may update the bar. Metadata lines
            // (e.g. "[youtube] Extracting URL") must not reset it to 0%.
            if let Some((percent, eta)) = parse_progress(&line) {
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
    }

    let status = child.wait();
    if let Some(thread) = stderr_thread {
        let _ = thread.join();
    }

    if matches!(status, Ok(s) if s.success()) {
        return Ok(printed_path);
    }

    let details = stderr.lock().ok().map(|guard| guard.clone()).unwrap_or_default();
    #[cfg(test)]
    eprintln!("--- yt-dlp stderr ---\n{details}\n---");
    let reason = extract_error(&details);
    let message = if reason.is_empty() {
        "다운로드 실패".to_string()
    } else {
        reason
    };
    Err(DownloadFailure::Error(message))
}

/// Read a child process' output line by line without ever failing.
///
/// `BufRead::lines()` stops at the first invalid UTF-8 byte, which happens
/// with Korean file names on Windows. Closing the pipe that early makes
/// yt-dlp abort with "Unable to download video: [Errno 22]", so the bytes
/// are decoded leniently instead.
fn read_lines_lossy<R: std::io::Read>(reader: R) -> impl Iterator<Item = String> {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(reader);
    let mut buffer = Vec::new();
    std::iter::from_fn(move || {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => None,
            Ok(_) => Some(String::from_utf8_lossy(&buffer).trim_end().to_string()),
            Err(_) => None,
        }
    })
}

/// Pick the most useful line out of yt-dlp's stderr output.
fn extract_error(stderr: &str) -> String {
    let interesting: Vec<&str> = stderr
        .lines()
        .map(|line| line.trim())
        .filter(|line| {
            !line.is_empty()
                && (line.starts_with("ERROR")
                    || line.contains("HTTP Error")
                    || line.contains("ffmpeg")
                    || line.contains("Unable to")
                    || line.contains("Sign in")
                    || line.contains("requested format"))
        })
        .collect();

    let chosen = interesting.last().copied().unwrap_or("");
    let mut message = chosen
        .trim_start_matches("ERROR:")
        .trim()
        .to_string();
    if message.is_empty() {
        message = stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .last()
            .unwrap_or("")
            .trim()
            .to_string();
    }
    // Keep the message short enough for the queue list.
    if message.chars().count() > 220 {
        message = message.chars().take(220).collect::<String>() + "…";
    }
    message
}

pub fn find_latest_output(dir: &Path) -> String {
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
///
/// A line looks like:
/// `[download]  45.3% of  3.29MiB at  1.20MiB/s ETA 00:12`
/// and yt-dlp pads the number, so the whole numeric token before `%` must be
/// read (not just its last digit).
pub fn parse_progress(line: &str) -> Option<(f32, String)> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with("[download]") {
        return None;
    }
    let idx = line.find('%')?;
    let prefix = &line[..idx];
    let start = prefix
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|i| i + 1)
        .unwrap_or(0);
    let value = prefix[start..].trim().parse::<f32>().ok()?;
    if !value.is_finite() {
        return None;
    }

    let tokens: Vec<&str> = line.split_whitespace().collect();
    let eta = tokens
        .iter()
        .position(|token| *token == "ETA")
        .and_then(|index| tokens.get(index + 1))
        .filter(|eta| !eta.eq_ignore_ascii_case("unknown"))
        .map(|eta| eta.to_string())
        .unwrap_or_default();
    Some((value.clamp(0.0, 100.0), eta))
}

/// Receive queue events in the UI thread.
#[allow(dead_code)]
pub fn spawn_queue() -> (Sender<QueueEvent>, Receiver<QueueEvent>) {
    std::sync::mpsc::channel()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whole_progress_percentage() {
        let line = "[download]  45.3% of  3.29MiB at  1.20MiB/s ETA 00:12";
        let (percent, eta) = parse_progress(line).expect("progress line");
        assert!((percent - 45.3).abs() < 0.01, "percent was {percent}");
        assert_eq!(eta, "00:12");
    }

    #[test]
    fn parses_finished_download() {
        let line = "[download] 100% of    3.29MiB in 00:05";
        let (percent, eta) = parse_progress(line).expect("progress line");
        assert_eq!(percent, 100.0);
        assert!(eta.is_empty());
    }

    #[test]
    fn ignores_non_progress_output() {
        assert!(parse_progress("[youtube] Extracting URL").is_none());
        assert!(parse_progress("[download] Destination: song.mp3").is_none());
        assert!(parse_progress("[info] 100% useless").is_none());
    }

    #[test]
    #[cfg(windows)]
    fn a_hanging_process_is_killed() {
        let start = std::time::Instant::now();
        // `ping -n 6` sleeps for about five seconds.
        let result = run_with_timeout(
            Path::new("cmd"),
            &["/C", "ping -n 6 127.0.0.1 > nul"],
            std::time::Duration::from_secs(2),
        );
        assert!(result.is_none(), "the process should have timed out");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "the timeout did not work"
        );
    }

    /// End-to-end download check (needs network + yt-dlp/ffmpeg).
    ///
    /// Run with: `cargo test --release -- --ignored`
    #[test]
    #[ignore = "requires network access and yt-dlp/ffmpeg"]
    fn downloads_youtube_audio() {
        let ytdlp = ytdlp_path("").expect("yt-dlp not found");
        let ffmpeg = ffmpeg_path("");

        let dir = std::env::temp_dir().join("muser-download-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(Mutex::new(false));
        let options = JobOptions {
            mode: JobMode::Audio,
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            save_path: dir.to_string_lossy().to_string(),
        };

        run_job(
            1,
            "https://www.youtube.com/watch?v=EjMTw4xLcBI",
            &options,
            &ytdlp,
            ffmpeg.as_deref(),
            tx,
            cancel,
        );

        let mut finished = false;
        let mut max_progress = 0.0f32;
        while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(240)) {
            match event.status {
                JobStatus::Done => {
                    finished = true;
                    println!("done: {}", event.file_path);
                }
                JobStatus::Error(error) => panic!("download failed: {error}"),
                JobStatus::Running => {
                    max_progress = max_progress.max(event.percent);
                }
                _ => {}
            }
        }

        assert!(finished, "the job never finished");
        assert!(
            max_progress > 1.0,
            "no download progress was reported (max {max_progress}%)"
        );
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(!files.is_empty(), "no file was written");
        let size = files[0].metadata().unwrap().len();
        assert!(size > 100_000, "file looks empty: {size} bytes");
    }
}
