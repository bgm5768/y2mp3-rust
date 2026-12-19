use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn lock() -> &'static Mutex<()> {
    LOG_LOCK.get_or_init(|| Mutex::new(()))
}

pub fn path() -> PathBuf {
    let base = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("muser");
    base.join("muser-debug.log")
}

fn now_text() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Simple local-ish UTC timestamp is enough for a debug log.
    format!("ts={secs}")
}

fn trim_to_max_bytes(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    while text.len() > max_bytes {
        if text.pop().is_none() {
            break;
        }
    }
    text.push_str("...");
    text
}

fn sanitize_line(text: &str) -> String {
    trim_to_max_bytes(
        text.replace('\r', " ")
            .replace('\n', " | ")
            .trim()
            .to_string(),
        1200,
    )
}

pub fn append(kind: &str, message: impl AsRef<str>) {
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let line = format!("{} [{}] {}\n", now_text(), kind, sanitize_line(message.as_ref()));
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
    // Keep the log bounded so it stays readable and cheap to send to AI.
    let _ = trim_file(&path, 256 * 1024);
}

fn trim_file(path: &PathBuf, max_bytes: u64) -> std::io::Result<()> {
    let meta = fs::metadata(path)?;
    if meta.len() <= max_bytes {
        return Ok(());
    }
    let text = fs::read_to_string(path).unwrap_or_default();
    let keep_from = text.len().saturating_sub((max_bytes as usize) / 2);
    let mut start = keep_from;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let trimmed = format!(
        "...(log trimmed)...\n{}",
        &text[start..]
    );
    fs::write(path, trimmed)
}

pub fn read_tail(max_chars: usize) -> String {
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    let text = fs::read_to_string(path()).unwrap_or_default();
    if text.chars().count() <= max_chars {
        return text;
    }
    let tail: String = text
        .chars()
        .rev()
        .take(max_chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("...(최근 로그 일부)...\n{tail}")
}

pub fn clear() {
    let _guard = lock().lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs::write(path(), "");
}
