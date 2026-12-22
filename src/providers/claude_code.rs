//! Claude on the user's own subscription, through their own Claude Code.
//!
//! The app never signs in to claude.ai and never sees a token. It runs the
//! unmodified Claude Code the user installed and signed in to, as
//! https://code.claude.com/docs/en/legal-and-compliance asks.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

/// Value of `ProviderAccount::client` for this connection.
pub const CLIENT: &str = "claude-code";
const DEFAULT_MODEL: &str = "haiku";
const INSTALL_URL: &str = "https://code.claude.com/docs/en/setup";

pub fn is_claude_code(account: &ProviderAccount) -> bool {
    account.client == CLIENT
}

fn find_program() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    // Where the official installer puts it, in case PATH is not updated yet.
    dirs.extend(dirs::home_dir().map(|home| home.join(".local").join("bin")));
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
}

/// Run Claude Code and return what it printed.
fn run(program: &Path, args: &[&str], input: &str, limit: Duration) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("Claude Code를 실행하지 못했습니다: {e}");
    let mut child = crate::converter::hidden_command(program)
        .args(args)
        // Not the folder of the music app or of some project.
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    if let Some(mut stdin) = child.stdin.take() {
        // A program that stops early says why on stdout.
        let _ = stdin.write_all(input.as_bytes());
    }
    let deadline = Instant::now() + limit;
    while child.try_wait().map_err(failed)?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Claude Code가 제때 응답하지 않았어요. 다시 시도해 주세요.".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(reader.join().unwrap_or_default())
}

/// The plan Claude Code is signed in with, or None when it is signed out.
fn signed_in_plan(status: &str) -> Option<String> {
    let status: Value = serde_json::from_str(status).ok()?;
    (status["loggedIn"] == true)
        .then(|| status["subscriptionType"].as_str().unwrap_or("API").to_string())
}

/// Connect to the installed Claude Code. When it is signed out, its own
/// sign-in opens in the browser.
pub fn login(events: &Sender<LoginEvent>) -> Result<ProviderAccount, String> {
    let Some(program) = find_program() else {
        super::oauth::open_browser(INSTALL_URL);
        return Err("Claude Code가 설치돼 있지 않아요. 열린 안내 페이지에서 설치한 뒤 다시 눌러 주세요.".into());
    };
    let status = || run(&program, &["auth", "status"], "", Duration::from_secs(30));
    let mut plan = signed_in_plan(&status()?);
    if plan.is_none() {
        let _ = events.send(LoginEvent::Waiting);
        run(&program, &["auth", "login"], "", Duration::from_secs(300))?;
        plan = signed_in_plan(&status()?);
    }
    let plan = plan.ok_or(
        "Claude Code 로그인을 마치지 못했어요. 터미널에서 claude auth login 으로 로그인한 뒤 다시 눌러 주세요.",
    )?;
    Ok(ProviderAccount {
        id: "claude:claude-code".into(),
        kind: "claude".into(),
        name: format!("Claude Code ({plan})"),
        account: CLIENT.into(),
        access_token: String::new(),
        refresh_token: String::new(),
        // Claude Code keeps and renews its own sign-in.
        expires_at: u64::MAX,
        model: DEFAULT_MODEL.into(),
        api_key: String::new(),
        client: CLIENT.into(),
        notice: String::new(),
        notice_url: String::new(),
        usage: Default::default(),
    })
}

/// Claude Code picks the current model behind each of these names.
pub fn list_models() -> Vec<ModelInfo> {
    [("haiku", "Haiku (빠름)"), ("sonnet", "Sonnet"), ("opus", "Opus")]
        .into_iter()
        .map(|(id, label)| ModelInfo::new(id, label))
        .collect()
}

pub fn fetch_usage() -> UsageInfo {
    UsageInfo {
        plan: "Claude 구독 사용 중".into(),
        detail: "Claude Code와 한도를 같이 써요".into(),
        ..Default::default()
    }
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let program = find_program()
        .ok_or("Claude Code를 찾지 못했어요. 설정에서 다시 연결해 주세요.")?;
    let model = [request.model.as_str(), account.model.as_str(), DEFAULT_MODEL]
        .into_iter()
        .find(|m| !m.is_empty())
        .unwrap_or(DEFAULT_MODEL);
    // No tools, no user customizations: it only answers the text it is given.
    let args = [
        "-p",
        "--output-format",
        "json",
        "--model",
        model,
        "--tools",
        "",
        "--safe-mode",
        "--no-session-persistence",
        "--system-prompt",
        "Answer the request directly.",
    ];
    let output = run(&program, &args, &request.prompt, Duration::from_secs(180))?;
    let (text, input_tokens, output_tokens) = parse_answer(&output)?;
    Ok(ChatResponse {
        text,
        usage: UsageInfo {
            detail: format!("입력 {input_tokens} 토큰 · 출력 {output_tokens} 토큰"),
            ..fetch_usage()
        },
        input_tokens,
        output_tokens,
        model: model.to_string(),
    })
}

fn parse_answer(output: &str) -> Result<(String, u64, u64), String> {
    let answer: Value = serde_json::from_str(output.trim())
        .map_err(|_| "Claude Code의 답을 읽지 못했어요. Claude Code를 업데이트한 뒤 다시 시도해 주세요.")?;
    let text = answer["result"].as_str().unwrap_or_default();
    if answer["is_error"] != false {
        return Err(format!("Claude Code: {text}"));
    }
    let count = |name: &str| answer["usage"][name].as_u64().unwrap_or(0);
    let input = count("input_tokens")
        + count("cache_creation_input_tokens")
        + count("cache_read_input_tokens");
    Ok((text.to_string(), input, count("output_tokens")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_answers_and_failures() {
        let ok = r#"{"type":"result","is_error":false,"result":"안녕","usage":{"input_tokens":2,"cache_creation_input_tokens":769,"output_tokens":44}}"#;
        assert_eq!(parse_answer(ok), Ok(("안녕".into(), 771, 44)));
        let limit = r#"{"type":"result","subtype":"success","is_error":true,"result":"limit reached"}"#;
        assert!(parse_answer(limit).unwrap_err().contains("limit reached"));
        assert!(parse_answer("Error: unknown option").is_err());
    }

    #[test]
    fn knows_whether_claude_code_is_signed_in() {
        assert_eq!(signed_in_plan(r#"{"loggedIn":true,"subscriptionType":"pro"}"#), Some("pro".into()));
        assert_eq!(signed_in_plan(r#"{"loggedIn":false}"#), None);
        assert_eq!(signed_in_plan(""), None);
    }

    /// Uses the Claude Code of this computer: `cargo test claude_code -- --ignored`
    #[test]
    #[ignore]
    fn asks_the_installed_claude_code() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let account = login(&tx).unwrap();
        let request = ChatRequest { prompt: "\"사과\"라고만 답해".into(), model: String::new() };
        let answer = chat(&account, request).unwrap();
        println!("{} -> {} ({})", account.name, answer.text, answer.usage.detail);
        assert!(answer.text.contains("사과"));
        let (steps, reply, _, _) = crate::providers::plan_agent(
            crate::providers::ProviderKind::Claude,
            &account,
            "아이유 밤편지 받아서 틀어줘",
            "",
            "",
            "",
        )
        .unwrap();
        println!("{steps:?} / {reply}");
        assert!(!steps.is_empty());
    }
}
