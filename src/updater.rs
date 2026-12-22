//! Auto update. A background thread looks for a newer GitHub release, downloads
//! and checks it, and puts it in place of the program file while the app keeps
//! running. The top bar then offers a restart; without one, the next start is
//! already the new version.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Public repository that only holds release files (no source code).
pub const RELEASE_REPOSITORY: &str = "bgm5768/y2mp3-rust-releases";
const ASSET: &str = "muser.exe";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Default)]
pub struct UpdateState {
    pub checking: bool,
    pub latest_version: String,
    pub current_version: String,
    pub message: String,
    pub error: String,
    pub release_url: String,
    /// The new program is in place at this path: a restart finishes the update.
    pub ready: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    /// "sha256:<hex>", computed by GitHub.
    #[serde(default)]
    digest: Option<String>,
}

pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Compare two versions such as "v0.1.7". Returns true when `a` is newer.
fn is_newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        let mut parts: Vec<u64> = v
            .trim()
            .trim_start_matches('v')
            .split(['.', '-'])
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        parts.resize(parts.len().max(4), 0);
        parts
    };
    parse(a) > parse(b)
}

/// Start checking in the background. Send `()` to check right now.
pub fn start() -> (Sender<()>, Receiver<UpdateState>) {
    let (wake_tx, wake_rx) = channel::<()>();
    let (state_tx, state_rx) = channel();
    std::thread::spawn(move || {
        // Taken before any swap, while the path still names this program.
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(_) => return,
        };
        clean_up(&exe);
        let url = format!("https://api.github.com/repos/{RELEASE_REPOSITORY}/releases/latest");
        loop {
            let mut state = UpdateState {
                checking: true,
                current_version: current_version(),
                message: "업데이트 확인 중...".into(),
                ..Default::default()
            };
            let _ = state_tx.send(state.clone());
            // A development build must not be replaced by a release.
            let replace = cfg!(windows) && !cfg!(debug_assertions);
            if let Err(error) = update(&url, &exe, replace, &mut state) {
                state.message = "업데이트하지 못했습니다. 나중에 다시 시도합니다.".into();
                state.error = error;
            }
            state.checking = false;
            let failed = !state.error.is_empty();
            let done = state.ready.is_some();
            // Ready: the running file is already set aside, so nothing more until a restart.
            if state_tx.send(state).is_err() || done {
                return;
            }
            let wait = if failed { RETRY_INTERVAL } else { CHECK_INTERVAL };
            if wake_rx.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected) {
                return;
            }
        }
    });
    (wake_tx, state_rx)
}

/// One round: check, download, verify, put in place.
fn update(url: &str, exe: &Path, replace: bool, state: &mut UpdateState) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent("muser-updater")
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| e.to_string())?;
    if response.status().as_u16() == 404 {
        state.message = "아직 올라온 업데이트가 없어요.".into();
        return Ok(());
    }
    if !response.status().is_success() {
        return Err(friendly_status_error(response.status().as_u16()));
    }
    let release: Release = response.json().map_err(|e| e.to_string())?;
    state.latest_version = release.tag_name.trim_start_matches('v').to_string();
    state.release_url = release.html_url;
    if !is_newer(&state.latest_version, &state.current_version) {
        state.message = "최신 버전입니다.".into();
        return Ok(());
    }
    if !replace {
        state.message = format!("새 버전 {} 이 있습니다.", state.latest_version);
        return Ok(());
    }

    let asset = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(ASSET))
        .ok_or("새 버전에 프로그램 파일이 없습니다.")?;
    let expected = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or("새 버전에 확인용 지문(SHA-256)이 없어 쓰지 않습니다.")?;
    let bytes = client
        .get(&asset.browser_download_url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())
        .map_err(|e| e.to_string())?;
    let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if bytes.len() as u64 != asset.size || !actual.eq_ignore_ascii_case(expected) {
        return Err("받은 파일이 GitHub에 올라간 것과 달라 쓰지 않습니다.".into());
    }
    install(&bytes, exe)?;
    state.message = format!("새 버전 {} 준비됨. 다시 시작하면 바뀝니다.", state.latest_version);
    state.ready = Some(exe.to_path_buf());
    Ok(())
}

/// Windows does not allow overwriting a running program, but it can be renamed.
fn install(bytes: &[u8], exe: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("실행 파일 교체 실패: {e}");
    let staged = exe.with_extension("new");
    let old = exe.with_extension("old");
    std::fs::write(&staged, bytes).map_err(failed)?;
    if old.exists() {
        std::fs::remove_file(&old).map_err(failed)?;
    }
    std::fs::rename(exe, &old).map_err(failed)?;
    std::fs::rename(&staged, exe).map_err(|e| {
        let _ = std::fs::rename(&old, exe); // put the working program back
        failed(e)
    })
}

/// Remove what the last update left. The old program may still be closing.
fn clean_up(exe: &Path) {
    let _ = std::fs::remove_file(exe.with_extension("new"));
    let old = exe.with_extension("old");
    for _ in 0..20 {
        if !old.exists() || std::fs::remove_file(&old).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Turn an HTTP status from the release check into a short message.
fn friendly_status_error(status: u16) -> String {
    match status {
        403 | 429 => "확인 요청이 너무 많아요. 잠시 뒤 다시 확인해 주세요.".into(),
        s if s >= 500 => format!("GitHub 서버 문제로 확인하지 못했어요 ({s})."),
        s => format!("업데이트를 확인하지 못했어요 ({s})."),
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(is_newer("0.2", "0.1.9"));
        assert!(!is_newer("0.1.6", "0.1.6"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(!is_newer("0.1.5", "0.1.6"));
    }

    /// Serves the release JSON at "/" and `file` everywhere else.
    fn serve(file: &'static [u8], digest: String) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let json = format!(
            r#"{{"tag_name":"v99.0.0","html_url":"x","assets":[{{"name":"muser.exe","browser_download_url":"{base}/f","size":{},"digest":"sha256:{digest}"}}]}}"#,
            file.len()
        );
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = [0u8; 2048];
                let n = stream.read(&mut head).unwrap();
                let body = if head[..n].starts_with(b"GET / ") { json.as_bytes() } else { file };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        base
    }

    fn run(name: &str, digest: Option<String>) -> (Result<(), String>, UpdateState, PathBuf) {
        let file = b"new program";
        let good: String = Sha256::digest(file).iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("muser-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("my muser.exe"); // renamed by the user
        std::fs::write(&exe, "old program").unwrap();
        let mut state = UpdateState { current_version: "0.1.6".into(), ..Default::default() };
        let result = update(&serve(file, digest.unwrap_or(good)), &exe, true, &mut state);
        (result, state, exe)
    }

    #[test]
    fn a_new_release_takes_the_place_of_the_program() {
        let (result, state, exe) = run("good", None);
        assert_eq!(result, Ok(()));
        assert_eq!(state.ready.as_deref(), Some(exe.as_path()));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new program");
        clean_up(&exe);
        assert_eq!(std::fs::read_dir(exe.parent().unwrap()).unwrap().count(), 1);
        std::fs::remove_dir_all(exe.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_file_that_does_not_match_is_refused() {
        let (result, state, exe) = run("bad", Some("0".repeat(64)));
        assert!(result.is_err());
        assert!(state.ready.is_none());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old program");
        std::fs::remove_dir_all(exe.parent().unwrap()).unwrap();
    }
}
