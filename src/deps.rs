//! External tool management: `yt-dlp` and `ffmpeg`.
//!
//! The app never requires the user to install anything by hand: when a tool
//! is missing (or too old for YouTube) the settings/convert tab offers a
//! one-click install that drops the binaries next to the executable.

use std::path::{Path, PathBuf};
use std::process::Stdio;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const FFMPEG_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";

/// Version of `yt-dlp` that is known to work with the current YouTube.
pub const MIN_YTDLP_VERSION: &str = "2026.10.26";

/// Directories the app looks at for its own copies of the tools.
pub fn tool_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        // Walk a few levels up so the tools are found next to the executable
        // as well as in the repository's `bin` folder (dev layout).
        let mut current = exe.parent();
        for _ in 0..4 {
            let Some(dir) = current else { break };
            dirs.push(dir.join("bin"));
            dirs.push(dir.join("resources").join("bin"));
            current = dir.parent();
        }
    }

    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&local).join("muser").join("bin"));
        // Keep using tools installed by the old app name.
        dirs.push(PathBuf::from(local).join("y2mp3-rust").join("bin"));
    }

    dirs
}

/// Directory the app installs its own copies into.
pub fn tool_dir() -> PathBuf {
    for dir in tool_dirs() {
        if is_writable(&dir) {
            return dir;
        }
    }
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    PathBuf::from(local).join("muser").join("bin")
}

fn is_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-probe");
    match std::fs::write(&probe, b"") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Locate a tool binary.
///
/// Search order: explicit setting, the app's own `bin` folders, then `PATH`.
pub fn find(name: &str, explicit: &str) -> Option<PathBuf> {
    if !explicit.is_empty() {
        let path = PathBuf::from(explicit);
        if path.exists() {
            return Some(path);
        }
    }

    for dir in tool_dirs() {
        let candidate = dir.join(name);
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
    find("yt-dlp.exe", explicit)
}

pub fn ffmpeg_path(explicit: &str) -> Option<PathBuf> {
    find("ffmpeg.exe", explicit)
}

/// Ask a tool for its version string (`None` when it cannot be run).
pub fn version_of(path: &Path, args: &[&str]) -> Option<String> {
    let output = crate::converter::hidden_command(path)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let first = text.lines().next()?.trim().to_string();
    if first.is_empty() {
        None
    } else {
        Some(first)
    }
}

/// Status of the download tools, as shown in the UI.
#[derive(Debug, Clone, Default)]
pub struct ToolStatus {
    pub ytdlp_version: Option<String>,
    pub ffmpeg_version: Option<String>,
    /// True when the installed yt-dlp is too old for YouTube.
    pub ytdlp_outdated: bool,
}

pub fn status(explicit_ytdlp: &str, explicit_ffmpeg: &str) -> ToolStatus {
    let mut status = ToolStatus::default();

    if let Some(path) = ytdlp_path(explicit_ytdlp) {
        if let Some(version) = version_of(&path, &["--version"]) {
            let trimmed = version.trim().to_string();
            status.ytdlp_outdated = version_is_older(&trimmed, MIN_YTDLP_VERSION);
            status.ytdlp_version = Some(trimmed);
        }
    }

    if let Some(path) = ffmpeg_path(explicit_ffmpeg) {
        if let Some(version) = version_of(&path, &["-version"]) {
            // "ffmpeg version 9.0.2-essentials_build-www.gyan.dev ..." -> "9.0.2"
            let first = version.lines().next().unwrap_or_default();
            let number = first
                .split_whitespace()
                .find(|token| token.chars().next().is_some_and(|c| c.is_ascii_digit()))
                .unwrap_or("")
                .split('-')
                .next()
                .unwrap_or("")
                .to_string();
            status.ffmpeg_version = Some(if number.is_empty() {
                first.trim().to_string()
            } else {
                number
            });
        }
    }

    status
}

/// Compare two dotted version strings (`2026.3.17` < `2026.10.26`).
pub fn version_is_older(version: &str, minimum: &str) -> bool {
    fn parts(value: &str) -> Vec<u32> {
        value
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().unwrap_or(0))
            .collect()
    }

    let left = parts(version);
    let right = parts(minimum);
    for index in 0..left.len().max(right.len()) {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        if a != b {
            return a < b;
        }
    }
    false
}

/// Download the latest standalone `yt-dlp.exe` into the app's tool folder.
pub fn install_ytdlp() -> Result<String, String> {
    let dir = tool_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("폴더를 만들 수 없습니다: {e}"))?;
    let target = dir.join("yt-dlp.exe");

    download(YTDLP_URL, &target)?;
    Ok(target.to_string_lossy().to_string())
}

/// Download a static ffmpeg build and unpack `ffmpeg.exe` / `ffprobe.exe`.
pub fn install_ffmpeg() -> Result<String, String> {
    let dir = tool_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("폴더를 만들 수 없습니다: {e}"))?;

    let temp = std::env::temp_dir().join(format!("muser-ffmpeg-{}.zip", std::process::id()));
    download(FFMPEG_URL, &temp)?;

    let extract_dir = std::env::temp_dir().join(format!("muser-ffmpeg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir).map_err(|e| format!("압축 해제 실패: {e}"))?;

    if !unzip(&temp, &extract_dir) {
        let _ = std::fs::remove_file(&temp);
        return Err("압축 해제에 실패했습니다. (tar / PowerShell 모두 사용 불가)".into());
    }
    let _ = std::fs::remove_file(&temp);

    let mut copied = 0;
    for entry in walk_dir(&extract_dir) {
        let name = entry
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name != "ffmpeg.exe" && name != "ffprobe.exe" {
            continue;
        }
        let target = dir.join(&name);
        if std::fs::copy(&entry, &target).is_ok() {
            copied += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&extract_dir);

    if copied == 0 {
        return Err("ffmpeg 실행 파일을 찾지 못했습니다.".into());
    }
    Ok(dir.join("ffmpeg.exe").to_string_lossy().to_string())
}

/// Download `url` into `target`.
fn download(url: &str, target: &Path) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(1800))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(url)
        .send()
        .map_err(|e| format!("다운로드 실패: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("다운로드 실패 ({}): {url}", response.status()));
    }
    let mut file = std::fs::File::create(target).map_err(|e| format!("파일 저장 실패: {e}"))?;
    let mut reader = response;
    std::io::copy(&mut reader, &mut file).map_err(|e| format!("파일 저장 실패: {e}"))?;
    Ok(())
}

/// Unpack a zip archive using `tar` (Windows 10+) or PowerShell.
fn unzip(archive: &Path, target: &Path) -> bool {
    let tar = crate::converter::hidden_command(Path::new("tar"))
        .args(["-xf", &archive.to_string_lossy(), "-C", &target.to_string_lossy()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if tar {
        return true;
    }

    crate::converter::hidden_command(Path::new("powershell"))
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                archive.to_string_lossy(),
                target.to_string_lossy()
            ),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Collect every file below `dir`.
fn walk_dir(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk_dir(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(version_is_older("2026.03.17", "2026.10.26"));
        assert!(!version_is_older("2026.10.26", "2026.10.26"));
        assert!(!version_is_older("2026.11.1", "2026.10.26"));
        assert!(version_is_older("2025.12.31", "2026.1.1"));
    }
}
