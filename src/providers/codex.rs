//! ChatGPT sign-in: uses the ChatGPT plan (the one Codex uses) of the user.
//!
//! This is OpenAI's documented "Sign in with ChatGPT" flow for open-source and
//! locally run apps: the first sign-in registers this app for the account and
//! returns its own client id. There is no secret and nothing borrowed from the
//! Codex CLI. https://developers.openai.com/siwc/token-sharing-open-source

use std::io::BufRead;
use std::sync::mpsc::Sender;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use super::oauth::{self, Pkce};
use super::{ChatRequest, ChatResponse, LoginEvent, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

/// Entry point for a first registration; never the id to keep.
const NEW_CLIENT: &str = "dynamic_agent_client";
const APP_NAME: &str = "muser";
const ISSUER: &str = "https://auth.openai.com";
const AUTH_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const API_BASE: &str = "https://api.openai.com/v1";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// Where the user sees and limits what this app may use.
pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    id_token: String,
    #[serde(default)]
    scope: String,
}

fn client(seconds: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(seconds))
        .build()
        .map_err(|e| e.to_string())
}

/// A stable id for this computer, which OpenAI requires. Not a credential.
fn host_id() -> Result<String, String> {
    let path = crate::settings::Settings::config_path().with_file_name("chatgpt-host-id");
    if let Ok(id) = std::fs::read_to_string(&path) {
        if id.starts_with("urn:uuid:") {
            return Ok(id.trim().to_string());
        }
    }
    let id = new_host_id();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, &id).map_err(|e| e.to_string())?;
    Ok(id)
}

fn new_host_id() -> String {
    let mut b = rand::random::<[u8; 16]>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|b| format!("{b:02x}")).collect();
    format!("urn:uuid:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// Check the ID token and return the email of the account.
///
/// The token comes straight from the token endpoint over TLS, which OpenID
/// Connect Core 3.1.3.7 accepts in place of checking the signature.
fn verified_email(id_token: &str, client_id: &str, nonce: &str) -> Result<String, String> {
    let payload = id_token.split('.').nth(1).unwrap_or_default();
    let claims: Value =
        serde_json::from_str(&oauth::base64_url_decode(payload)).unwrap_or_default();
    let audience = match &claims["aud"] {
        Value::Array(list) => list.iter().any(|a| a == client_id),
        one => one == client_id,
    };
    let valid = claims["iss"] == ISSUER
        && audience
        && claims["nonce"] == nonce
        && claims["exp"].as_u64().unwrap_or(0) > super::gemini::now_secs();
    let email = claims["email"].as_str().unwrap_or_default();
    if !valid || email.is_empty() {
        return Err("ChatGPT 로그인 응답을 확인하지 못해 중단했습니다.".into());
    }
    Ok(email.to_string())
}

/// Sign in. `previous` is the signed-out account to sign in to again.
pub fn login(
    events: &Sender<LoginEvent>,
    previous: Option<&ProviderAccount>,
) -> Result<ProviderAccount, String> {
    let pkce = Pkce::new();
    let state = oauth::base64_url_encode(&rand::random::<[u8; 16]>());
    let nonce = oauth::base64_url_encode(&rand::random::<[u8; 16]>());
    let host = host_id()?;
    let (port, rx) = oauth::start_loopback_server().map_err(|e| e.to_string())?;
    let redirect_uri = format!("http://127.0.0.1:{port}/auth/callback");
    let known_client = previous.map(|a| a.client.as_str()).unwrap_or_default();

    let query = oauth::build_query(&[
        ("client_id", if known_client.is_empty() { NEW_CLIENT } else { known_client }),
        ("agent_name_hint", if known_client.is_empty() { APP_NAME } else { "" }),
        ("ext_agent_host_id", &host),
        ("login_hint", previous.map(|a| a.account.as_str()).unwrap_or_default()),
        ("response_type", "code"),
        ("redirect_uri", &redirect_uri),
        (
            "scope",
            &format!("openid profile email offline_access resource.invoke {PLAN_SCOPE}"),
        ),
        ("resource", API_BASE),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &pkce.challenge),
        ("code_challenge_method", "S256"),
    ]);
    let url = format!("{AUTH_URL}?{query}");
    let _ = events.send(LoginEvent::OpenedBrowser { url: url.clone() });
    oauth::open_browser(&url);
    let _ = events.send(LoginEvent::Waiting);

    let callback = rx
        .recv_timeout(Duration::from_secs(300))
        .map_err(|_| "로그인 대기 시간이 초과되었습니다.".to_string())?;
    if callback.state != state {
        return Err("상태 값이 일치하지 않아 로그인을 중단했습니다.".into());
    }
    if callback.error == "access_denied" {
        return Err("ChatGPT 연결을 허용하지 않아 로그인을 마치지 못했어요.".into());
    }
    if !callback.error.is_empty() {
        return Err(format!("로그인 실패: {}", callback.error));
    }
    let client_id = issued_client(known_client, &callback.client_id)?;

    let response = client(30)?
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id.as_str()),
            ("code", &callback.code),
            ("code_verifier", &pkce.verifier),
            ("redirect_uri", &redirect_uri),
            ("resource", API_BASE),
        ])
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        return Err(format!("ChatGPT 로그인 실패: {}", api_error(status.as_u16(), &body)));
    }
    let token: TokenResponse = response.json().map_err(|e| e.to_string())?;
    let email = verified_email(&token.id_token, &client_id, &nonce)?;
    if previous.is_some_and(|a| a.account != email) {
        return Err("다른 ChatGPT 계정으로 로그인했어요. 새 계정은 'ChatGPT로 계속하기'로 추가해 주세요.".into());
    }
    if !token.scope.split(' ').any(|s| s == PLAN_SCOPE) {
        return Err("ChatGPT 플랜 사용을 허용해야 연결할 수 있어요. 다시 로그인하면서 허용해 주세요.".into());
    }

    let mut account = ProviderAccount {
        id: format!("codex:{email}"),
        kind: "codex".into(),
        name: format!("ChatGPT - {email}"),
        account: email,
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: super::gemini::now_secs() + token.expires_in.max(0) as u64,
        model: previous.map(|a| a.model.clone()).unwrap_or_default(),
        api_key: String::new(),
        client: client_id,
        notice: String::new(),
        notice_url: String::new(),
        usage: Default::default(),
    };
    if account.model.is_empty() {
        account.model = default_model(&account);
    }
    Ok(account)
}

/// The client id to keep: issued on a first sign-in, unchanged afterwards.
fn issued_client(known: &str, returned: &str) -> Result<String, String> {
    match (known, returned) {
        ("", "" | NEW_CLIENT) => Err("ChatGPT가 앱 등록을 마치지 못했습니다. 다시 시도해 주세요.".into()),
        ("", new) => Ok(new.into()),
        (known, "") => Ok(known.into()),
        (known, returned) if known == returned => Ok(known.into()),
        _ => Err("ChatGPT가 다른 등록 정보를 돌려줘 로그인을 중단했습니다.".into()),
    }
}

/// Renew the access token (it lasts an hour). The refresh token changes too.
pub fn refresh(account: &mut ProviderAccount) -> bool {
    if account.refresh_token.is_empty() || account.client.is_empty() {
        return false;
    }
    let now = super::gemini::now_secs();
    // The app asks on every frame: after a failure, wait a minute.
    account.expires_at = now + 180;
    let Ok(response) = client(15).and_then(|http| {
        http.post(TOKEN_URL)
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", &account.client),
                ("refresh_token", &account.refresh_token),
                ("resource", API_BASE),
            ])
            .send()
            .map_err(|e| e.to_string())
    }) else {
        return false;
    };
    if !response.status().is_success() {
        let body = response.text().unwrap_or_default();
        if is_signed_out(&body) {
            account.access_token.clear();
            account.refresh_token.clear();
            account.expires_at = 0;
            return true;
        }
        return false;
    }
    let Ok(token) = response.json::<TokenResponse>() else {
        return false;
    };
    account.access_token = token.access_token;
    account.expires_at = now + token.expires_in.max(180) as u64;
    if !token.refresh_token.is_empty() {
        account.refresh_token = token.refresh_token;
    }
    true
}

/// Refresh errors after which only a new sign-in helps.
fn is_signed_out(body: &str) -> bool {
    [
        "invalid_grant",
        "invalid_refresh_token",
        "token_expired",
        "refresh_token_expired",
        "refresh_token_invalidated",
        "refresh_token_reused",
    ]
    .iter()
    .any(|code| body.contains(&format!("\"{code}\"")))
}

fn default_model(account: &ProviderAccount) -> String {
    list_models(account).into_iter().next().map(|m| m.id).unwrap_or_default()
}

/// The models OpenAI offers to this account, in its order.
pub fn list_models(account: &ProviderAccount) -> Vec<ModelInfo> {
    if account.access_token.is_empty() {
        return Vec::new();
    }
    client(20)
        .and_then(|http| {
            http.get(format!("{API_BASE}/models"))
                .bearer_auth(&account.access_token)
                .send()
                .and_then(|r| r.error_for_status())
                .and_then(|r| r.json::<Value>())
                .map_err(|e| e.to_string())
        })
        .map(|list| parse_models(&list))
        .unwrap_or_default()
}

fn parse_models(list: &Value) -> Vec<ModelInfo> {
    list["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| {
            let id = m["slug"].as_str()?;
            Some(ModelInfo::new(id, m["display_name"].as_str().unwrap_or(id)))
        })
        .collect()
}

/// OpenAI has no usage lookup for this sign-in; its settings page shows it.
pub fn fetch_usage(_account: &ProviderAccount) -> Result<UsageInfo, String> {
    Ok(UsageInfo {
        plan: "ChatGPT 플랜 사용 중".into(),
        detail: "남은 양은 '사용량 관리'에서 볼 수 있어요".into(),
        ..Default::default()
    })
}

/// Turn an OpenAI error into something the user can act on.
fn api_error(status: u16, body: &str) -> String {
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    let error = if json["error"].is_object() { &json["error"] } else { &json };
    let code = error["code"].as_str().or(json["error"].as_str()).unwrap_or_default();
    match code {
        "subscription_sharing_usage_limit_exceeded" => {
            "ChatGPT 사용 한도에 닿았어요. ChatGPT 설정의 사용량에서 플랜이나 이 앱의 한도를 확인해 주세요.".into()
        }
        "subscription_sharing_user_not_eligible" => {
            "이 ChatGPT 계정은 다른 앱에서 플랜을 쓸 수 없어요. 다른 계정이나 API 키로 연결해 주세요.".into()
        }
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
            "ChatGPT가 잠시 응답하지 못하고 있어요. 조금 뒤에 다시 시도해 주세요.".into()
        }
        _ if status == 401 => "ChatGPT 로그인이 만료됐어요. 설정에서 로그아웃한 뒤 다시 로그인해 주세요.".into(),
        _ => {
            let detail = error["message"]
                .as_str()
                .or(json["detail"].as_str())
                .or(json["error_description"].as_str())
                .unwrap_or(code);
            format!("ChatGPT 요청 실패 ({status}): {detail}")
        }
    }
}

/// Read the event stream. Only `response.completed` counts as an answer.
fn read_stream(stream: impl BufRead) -> Result<(String, u64, u64), String> {
    let mut text = String::new();
    for line in stream.lines() {
        let line = line.map_err(|e| format!("ChatGPT 응답이 중간에 끊겼어요: {e}"))?;
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let event: Value = serde_json::from_str(data.trim()).unwrap_or_default();
        match event["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => {
                text.push_str(event["delta"].as_str().unwrap_or_default());
            }
            "response.completed" => {
                let usage = &event["response"]["usage"];
                return Ok((
                    text,
                    usage["input_tokens"].as_u64().unwrap_or(0),
                    usage["output_tokens"].as_u64().unwrap_or(0),
                ));
            }
            "response.failed" => return Err(api_error(200, &event["response"].to_string())),
            "error" => return Err(api_error(200, data)),
            "response.incomplete" => return Err("ChatGPT가 답을 끝까지 만들지 못했어요.".into()),
            _ => {}
        }
    }
    Err("ChatGPT 응답이 중간에 끊겼어요.".into())
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let model = [request.model, account.model.clone()]
        .into_iter()
        .find(|m| !m.is_empty())
        .unwrap_or_else(|| default_model(account));
    if model.is_empty() {
        return Err("ChatGPT 모델 목록을 가져오지 못했습니다. 설정에서 다시 로그인해 주세요.".into());
    }
    let response = client(300)?
        .post(format!("{API_BASE}/responses"))
        .bearer_auth(&account.access_token)
        .json(&json!({
            "model": model,
            "input": [{ "role": "user", "content": request.prompt }],
            "store": false,
            "stream": true
        }))
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(api_error(status.as_u16(), &response.text().unwrap_or_default()));
    }
    let (text, input_tokens, output_tokens) = read_stream(std::io::BufReader::new(response))?;
    Ok(ChatResponse {
        text,
        usage: UsageInfo {
            plan: "ChatGPT 플랜 사용 중".into(),
            detail: format!("입력 {input_tokens} 토큰 · 출력 {output_tokens} 토큰"),
            ..Default::default()
        },
        input_tokens,
        output_tokens,
        model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_completed_stream_is_an_answer() {
        let delta = "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"안녕\"}\n\n";
        let done = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}}\n\n";
        let read = |s: String| read_stream(s.as_bytes());
        assert_eq!(read(format!("{delta}{delta}{done}")), Ok(("안녕안녕".into(), 3, 2)));
        assert!(read(delta.into()).is_err());
        let limit = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"x\"}}}\n";
        assert!(read(format!("{delta}{limit}")).unwrap_err().contains("한도"));
    }

    #[test]
    fn errors_come_in_three_shapes() {
        assert!(api_error(403, r#"{"error":{"code":"subscription_sharing_user_not_eligible"}}"#).contains("다른 계정"));
        assert!(api_error(403, r#"{"detail":"region"}"#).contains("region"));
        assert!(api_error(400, r#"{"error":"invalid_grant","error_description":"old code"}"#).contains("old code"));
        assert!(is_signed_out(r#"{"error":"invalid_grant"}"#));
        assert!(!is_signed_out("Bad gateway"));
    }

    #[test]
    fn id_token_must_match_this_sign_in() {
        let token = |nonce: &str, exp: u64| {
            let claims = json!({"iss": ISSUER, "aud": ["oaiapp_1"], "nonce": nonce, "exp": exp, "email": "a@b.c"});
            format!("h.{}.s", oauth::base64_url_encode(claims.to_string().as_bytes()))
        };
        let later = crate::providers::gemini::now_secs() + 60;
        assert_eq!(verified_email(&token("n", later), "oaiapp_1", "n"), Ok("a@b.c".into()));
        assert!(verified_email(&token("other", later), "oaiapp_1", "n").is_err());
        assert!(verified_email(&token("n", later), "oaiapp_2", "n").is_err());
        assert!(verified_email(&token("n", 1), "oaiapp_1", "n").is_err());
        assert!(verified_email("", "oaiapp_1", "n").is_err());
    }

    #[test]
    fn the_issued_client_is_kept() {
        assert_eq!(issued_client("", "oaiapp_1"), Ok("oaiapp_1".into()));
        assert_eq!(issued_client("oaiapp_1", ""), Ok("oaiapp_1".into()));
        assert!(issued_client("", "").is_err());
        assert!(issued_client("", NEW_CLIENT).is_err());
        assert!(issued_client("oaiapp_1", "oaiapp_2").is_err());
    }

    #[test]
    fn hidden_models_are_left_out() {
        let list = json!({"models": [
            {"slug": "b", "display_name": "B", "visibility": "list"},
            {"slug": "x", "display_name": "X", "visibility": "hide"},
            {"slug": "a", "visibility": "list"}
        ]});
        let ids: Vec<_> = parse_models(&list).into_iter().map(|m| m.label).collect();
        assert_eq!(ids, ["B", "a"]);
    }

    #[test]
    fn host_id_is_a_uuid_urn() {
        let id = new_host_id();
        assert_eq!(id.len(), "urn:uuid:".len() + 36);
        assert_eq!(&id[23..24], "4");
        assert_ne!(id, new_host_id());
    }
}
