//! Anthropic Claude, connected with an API key.

use serde::Deserialize;

use super::{ChatRequest, ChatResponse, ModelInfo, UsageInfo};
use crate::settings::ProviderAccount;

const API_BASE: &str = "https://api.anthropic.com/v1";

pub const DEFAULT_MODEL: &str = "claude-haiku-5-5";

#[derive(Deserialize)]
struct MessageResponse {
    #[serde(default)]
    content: Vec<ContentBlock>,
    #[serde(default)]
    usage: Option<ApiUsage>,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct ApiUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())
}

/// Connect with a Claude API key.
///
/// Anthropic does not let other apps offer the claude.ai (Pro/Max) sign-in, so
/// there is none here. https://code.claude.com/docs/en/legal-and-compliance
pub fn login_with_key(key: &str) -> Result<ProviderAccount, String> {
    let response = client()?
        .get(format!("{API_BASE}/models"))
        .header("x-api-key", key.trim())
        .header("anthropic-version", "2023-06-01")
        .send()
        .map_err(|e| format!("API 키 확인 실패: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(api_error(status.as_u16(), &response.text().unwrap_or_default()));
    }
    Ok(ProviderAccount {
        id: "claude:api-key".into(),
        kind: "claude".into(),
        name: "Claude (API 키)".into(),
        account: "api-key".into(),
        access_token: String::new(),
        refresh_token: String::new(),
        expires_at: 0,
        model: DEFAULT_MODEL.into(),
        api_key: key.trim().to_string(),
        client: String::new(),
        notice: String::new(),
        notice_url: String::new(),
        usage: Default::default(),
    })
}

fn api_error(status: u16, body: &str) -> String {
    if status == 401 {
        return "Claude API 키가 올바르지 않습니다. Claude Console에서 새 키를 만들어 주세요.".into();
    }
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let detail = json["error"]["message"].as_str().unwrap_or(body);
    format!("Claude 요청 실패 ({status}): {detail}")
}

#[derive(Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    display_name: String,
}

/// Fetch the real model list from the Anthropic API.
pub fn list_models(account: &ProviderAccount) -> Vec<ModelInfo> {
    let Ok(http) = client() else {
        return Vec::new();
    };
    let Ok(response) = http
        .get(format!("{API_BASE}/models"))
        .header("x-api-key", &account.api_key)
        .header("anthropic-version", "2023-06-01")
        .send()
    else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(list) = response.json::<ModelsResponse>() else {
        return Vec::new();
    };

    list.data
        .into_iter()
        .filter(|m| !m.id.is_empty())
        .map(|m| {
            let label = if m.display_name.is_empty() {
                m.id.clone()
            } else {
                m.display_name.clone()
            };
            ModelInfo::new(m.id, label)
        })
        .collect()
}

pub fn fetch_usage(_account: &ProviderAccount) -> Result<UsageInfo, String> {
    Ok(UsageInfo {
        plan: "Claude API".into(),
        detail: "쓴 만큼 요금이 나가요. 금액은 Claude Console에서 볼 수 있어요".into(),
        ..Default::default()
    })
}

/// Parse the Anthropic rate limit headers (per-minute TPM / RPM limits).
fn parse_rate_limit_headers(headers: &reqwest::header::HeaderMap) -> Option<UsageInfo> {
    let get = |name: &str| -> Option<f64> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok())
    };

    let tokens_limit = get("anthropic-ratelimit-tokens-limit");
    let tokens_remaining = get("anthropic-ratelimit-tokens-remaining");
    let requests_limit = get("anthropic-ratelimit-requests-limit");
    let requests_remaining = get("anthropic-ratelimit-requests-remaining");

    let token_percent = match (tokens_limit, tokens_remaining) {
        (Some(limit), Some(remaining)) if limit > 0.0 => Some((limit - remaining) / limit * 100.0),
        _ => None,
    };
    let request_percent = match (requests_limit, requests_remaining) {
        (Some(limit), Some(remaining)) if limit > 0.0 => Some((limit - remaining) / limit * 100.0),
        _ => None,
    };

    if token_percent.is_none() && request_percent.is_none() {
        return None;
    }

    let mut parts = Vec::new();
    if let Some(pct) = token_percent {
        parts.push(format!("분당 토큰 한도 사용률 {pct:.0}%"));
    }
    if let Some(pct) = request_percent {
        parts.push(format!("분당 요청 한도 사용률 {pct:.0}%"));
    }

    Some(UsageInfo {
        plan: "Claude".into(),
        used_percent: token_percent.or(request_percent),
        resets_at: Some("1분마다 초기화".into()),
        detail: parts.join(" · "),
    })
}

pub fn chat(account: &ProviderAccount, request: ChatRequest) -> Result<ChatResponse, String> {
    let model = if request.model.is_empty() { DEFAULT_MODEL } else { &request.model };
    let http = client()?;
    let body = serde_json::json!({
        "model": model,
        "max_tokens": 8192,
        "messages": [{ "role": "user", "content": request.prompt }]
    });

    let response = http
        .post(format!("{API_BASE}/messages"))
        .header("x-api-key", &account.api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if !status.is_success() {
        return Err(api_error(status.as_u16(), &response.text().unwrap_or_default()));
    }

    let header_usage = parse_rate_limit_headers(response.headers());

    let parsed: MessageResponse = response.json().map_err(|e| e.to_string())?;
    let text = parsed
        .content
        .iter()
        .map(|block| block.text.clone())
        .collect::<String>();
    let usage = parsed.usage.unwrap_or(ApiUsage {
        input_tokens: 0,
        output_tokens: 0,
    });

    let mut usage_info = header_usage.unwrap_or(UsageInfo {
        plan: "Claude".into(),
        used_percent: None,
        resets_at: None,
        detail: String::new(),
    });
    let token_text = format!(
        "입력 {} 토큰 · 출력 {} 토큰",
        usage.input_tokens, usage.output_tokens
    );
    if usage_info.detail.is_empty() {
        usage_info.detail = token_text;
    } else {
        usage_info.detail = format!("{} · {}", usage_info.detail, token_text);
    }

    Ok(ChatResponse {
        text,
        usage: usage_info,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        model: model.to_string(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn errors_say_what_to_do() {
        assert!(super::api_error(401, "{}").contains("새 키"));
        let body = r#"{"error":{"message":"Your credit balance is too low"}}"#;
        assert!(super::api_error(400, body).contains("credit balance"));
    }
}
