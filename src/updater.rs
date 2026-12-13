//! Auto update: checks GitHub releases and replaces the running executable.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Public repository that only holds release files (no source code).
/// The source repository is private, so the app cannot read its releases
/// without signing in and GitHub answers "Not Found".
pub const RELEASE_REPOSITORY: &str = "bgm5768/y2mp3-rust-releases";
const CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, Clone, Default)]
pub struct UpdateState {
    pub checking: bool,
    pub latest_version: String,
    pub current_version: String,
    pub update_available: bool,
    pub message: String,
    pub error: String,
    pub release_url: String,
    pub downloaded: bool,
    pub asset: Option<Asset>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn normalize(version: &str) -> String {
    version.trim().trim_start_matches('v').to_string()
}

/// Compare two semantic-ish versions. Returns true when `a` is newer.
pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        normalize(v)
            .split(|c: char| c == '.' || c == '-')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let left = parse(a);
    let right = parse(b);
    for i in 0..left.len().max(right.len()) {
        let l = left.get(i).copied().unwrap_or(0);
        let r = right.get(i).copied().unwrap_or(0);
        if l > r {
            return true;
        }
        if l < r {
            return false;
        }
    }
    false
}

/// Fetch the latest release information.
pub fn fetch_latest() -> Result<(String, String, Vec<Asset>), String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent("muser-updater")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;

    let response = client
        .get(format!(
            "https://api.github.com/repos/{RELEASE_REPOSITORY}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| e.to_string())?;

    if !response.status().is_success() {
        return Err(friendly_status_error(response.status().as_u16()));
    }

    let release: Release = response.json().map_err(|e| e.to_string())?;
    Ok((normalize(&release.tag_name), release.html_url, release.assets))
}

/// Turn an HTTP status from the release check into a short message.
fn friendly_status_error(status: u16) -> String {
    match status {
        404 => "아직 올라온 업데이트가 없어요. 나중에 다시 확인해 주세요.".into(),
        403 | 429 => "확인 요청이 너무 많아요. 잠시 뒤 다시 확인해 주세요.".into(),
        s if s >= 500 => format!("GitHub 서버 문제로 확인하지 못했어요 ({s})."),
        s => format!("업데이트를 확인하지 못했어요 ({s})."),
    }
}

/// Pick the best asset for the current platform.
pub fn pick_asset(assets: &[Asset]) -> Option<&Asset> {
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| "muser.exe".into());

    assets
        .iter()
        .find(|a| a.name == exe_name)
        .or_else(|| assets.iter().find(|a| a.name.ends_with(".exe")))
        .or_else(|| assets.iter().find(|a| a.name.ends_with(".zip")))
}

/// Download an asset next to the current executable.
pub fn download_asset(asset: &Asset) -> Result<PathBuf, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent("muser-updater")
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;

    let bytes = client
        .get(&asset.browser_download_url)
        .send()
        .map_err(|e| e.to_string())?
        .bytes()
        .map_err(|e| e.to_string())?;

    if bytes.len() < 1024 {
        return Err("다운로드한 파일이 너무 작습니다.".into());
    }

    let target_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .ok_or_else(|| "실행 파일 경로를 확인할 수 없습니다.".to_string())?;

    let file_name = asset.name.clone();
    let target = target_dir.join(&file_name);
    std::fs::write(&target, &bytes).map_err(|e| e.to_string())?;
    Ok(target)
}

/// Download the matching asset and replace the running executable.
pub fn download_and_apply(asset: &Asset) -> Result<(), String> {
    let downloaded = download_asset(asset)?;
    replace_and_restart(&downloaded)?;
    Ok(())
}

/// Replace the running executable with the downloaded one and restart.
pub fn replace_and_restart(downloaded: &Path) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    if downloaded == current {
        return Ok(());
    }

    let backup = current.with_extension("old");
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(&current, &backup).map_err(|e| format!("실행 파일 교체 실패: {e}"))?;

    match std::fs::copy(downloaded, &current) {
        Ok(_) => {
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&backup, &current);
            Err(format!("실행 파일 교체 실패: {e}"))
        }
    }
}

/// Whether enough time has passed since the last check.
pub fn should_check(last_check: u64) -> bool {
    let now = now_secs();
    now.saturating_sub(last_check) > CHECK_INTERVAL_SECS
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod release_repo_tests {
    use super::*;

    #[test]
    fn updates_come_from_the_public_release_repository() {
        assert_eq!(RELEASE_REPOSITORY, "bgm5768/y2mp3-rust-releases");
        assert!(!friendly_status_error(404).contains("Not Found"));
        assert!(friendly_status_error(500).contains("500"));
    }
}
