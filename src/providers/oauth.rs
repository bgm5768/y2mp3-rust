//! Shared OAuth 2.0 (Authorization Code + PKCE) plumbing.
//!
//! The app lets users sign in to Gemini / ChatGPT with a normal browser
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
    /// Set by providers that register the app during sign-in (ChatGPT).
    pub client_id: String,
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
        let deadline = std::time::Instant::now() + Duration::from_secs(300);
        // Browsers sometimes request /favicon.ico before the OAuth redirect.
        // Keep listening until a request that actually carries a code/error
        // arrives instead of consuming the first connection.
        while std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = listener.accept() else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));

            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();

            let target = request
                .lines()
                .find(|l| l.starts_with("GET "))
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_string();

            let query = target
                .split_once('?')
                .map(|(_, q)| q.to_string())
                .unwrap_or_default();

            if !query.contains("code=") && !query.contains("error=") {
                let body = "<!doctype html><meta charset=utf-8><title>Not found</title>Not found";
                let response = format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
                continue;
            }

            let mut code = String::new();
            let mut state = String::new();
            let mut error = String::new();
            let mut client_id = String::new();
            for pair in query.split('&') {
                let Some((k, v)) = pair.split_once('=') else {
                    continue;
                };
                match k {
                    "code" => code = url_decode(v),
                    "state" => state = url_decode(v),
                    "error" => error = url_decode(v),
                    "client_id" => client_id = url_decode(v),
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

            let _ = tx.send(OAuthCallback { code, state, error, client_id });
            break;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Hit the loopback server directly (no browser needed).
    fn hit(port: u16, path: &str) {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect failed");
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).expect("write failed");
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
    }

    #[test]
    fn loopback_server_captures_code() {
        let (port, rx) = start_loopback_server().unwrap();

        // Simulate the browser redirecting back to us.
        hit(port, "/oauth2callback?code=the-code&state=the-state");

        let callback = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("callback not received");

        assert_eq!(callback.code, "the-code");
        assert_eq!(callback.state, "the-state");
        assert!(callback.error.is_empty());
    }

    #[test]
    fn loopback_server_ignores_other_requests() {
        let (port, rx) = start_loopback_server().unwrap();

        // A favicon request must not consume the callback.
        hit(port, "/favicon.ico");
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(500)).is_err(),
            "the favicon request must be ignored"
        );

        hit(port, "/oauth2callback?code=the-code&state=the-state");
        let callback = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("callback not received");
        assert_eq!(callback.code, "the-code");
    }

    #[test]
    fn loopback_server_captures_error() {
        let (port, rx) = start_loopback_server().unwrap();

        hit(port, "/oauth2callback?error=access_denied");

        let callback = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("callback not received");

        assert_eq!(callback.error, "access_denied");
    }

    #[test]
    fn pkce_challenge_matches_verifier() {
        use sha2::Digest;
        let pkce = Pkce::new();
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(pkce.verifier.as_bytes()));
        assert_eq!(pkce.challenge, expected);
        assert!(pkce.verifier.len() >= 43);
    }

    #[test]
    fn query_builder_skips_empty_values() {
        let query = build_query(&[("a", "1"), ("b", ""), ("c", "x y")]);
        assert!(query.contains("a=1"));
        assert!(!query.contains("b="));
        assert!(query.contains("c=x%20y"));
    }

    #[test]
    fn url_decode_handles_escapes() {
        assert_eq!(url_decode("a%20b+c"), "a b c");
        assert_eq!(url_decode("%ED%95%9C"), "한");
    }
}
