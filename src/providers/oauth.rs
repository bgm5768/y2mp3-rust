//! Shared OAuth 2.0 (Authorization Code + PKCE) plumbing.
//!
//! The app lets users sign in to Gemini / Codex / Claude with a normal browser
//! login. We spin up a tiny loopback HTTP listener, open the system browser
//! and wait for the authorization code to come back.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use base64::Engine;
use sha2::{Digest, Sha256};

/// Result of a completed (or failed) browser login.
#[derive(Debug, Clone)]
pub struct OAuthCallback {
    pub code: String,
    pub state: String,
    pub error: String,
}

/// PKCE verifier / challenge pair.
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Self {
        let verifier = random_urlsafe(64);
        let challenge = base64_url(&Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

fn random_bytes(len: usize) -> Vec<u8> {
    use rand::RngCore;
    let mut buf = vec![0u8; len];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf
}

fn random_urlsafe(len: usize) -> String {
    base64_url(&random_bytes(len))
}

fn base64_url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn base64_url_encode(bytes: &[u8]) -> String {
    base64_url(bytes)
}

/// Decode a base64url (padded or unpadded) string.
pub fn base64_url_decode(value: &str) -> String {
    let mut normalized = value.replace('-', "+").replace('_', "/");
    while normalized.len() % 4 != 0 {
        normalized.push('=');
    }
    base64::engine::general_purpose::STANDARD
        .decode(normalized)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

/// Percent-encode a query parameter value.
pub fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

/// Build a query string from key/value pairs, skipping empty values.
pub fn build_query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Start a loopback listener and return (port, receiver).
///
/// The receiver yields the authorization code once the browser hits the
/// redirect URI.
pub fn start_loopback_server() -> std::io::Result<(u16, Receiver<OAuthCallback>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (tx, rx) = mpsc::channel();

    std::thread::spawn(move || {
        let _ = listener.set_nonblocking(false);
        // Only the first request (the OAuth redirect) matters.
        for stream in listener.incoming().take(1) {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));

            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();

            let target = request
                .lines()
                .find(|l| l.starts_with("GET "))
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_string();

            let query = target.split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
            let mut code = String::new();
            let mut state = String::new();
            let mut error = String::new();
            for pair in query.split('&') {
                let Some((k, v)) = pair.split_once('=') else {
                    continue;
                };
                match k {
                    "code" => code = url_decode(v),
                    "state" => state = url_decode(v),
                    "error" => error = url_decode(v),
                    _ => {}
                }
            }

            let ok = error.is_empty() && !code.is_empty();
            let body = if ok {
                "<!doctype html><meta charset=utf-8><title>Login complete</title>\
                 <body style=\"font-family:sans-serif;padding:40px\">\
                 <h2>Login complete</h2><p>You can close this window and go back to the app.</p>"
            } else {
                "<!doctype html><meta charset=utf-8><title>Login failed</title>\
                 <body style=\"font-family:sans-serif;padding:40px\">\
                 <h2>Login failed</h2><p>Please try again inside the app.</p>"
            };

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();

            let _ = tx.send(OAuthCallback { code, state, error });
        }
    });

    Ok((port, rx))
}

pub fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Open the URL in the default browser.
pub fn open_browser(url: &str) {
    let _ = open::that(url);
}
