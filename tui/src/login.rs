//! Signing the terminal client in through the browser (ADR-0029): the PKCE verifier, the address of the approval page, and the listener
//! on 127.0.0.1 that receives the code; without a browser, the person pastes the code instead.

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::api::Api;

/// Name the client gives itself on the approval page.
pub const CLIENT_NAME: &str = "transferly-tui";

/// Address the listener takes: a free port of the loopback.
pub const LOOPBACK: &str = "127.0.0.1:0";

/// Largest request head the listener reads.
const MAX_REQUEST: usize = 8 * 1024;

/// Page the browser shows once it handed the answer to the terminal: a card that says the terminal is signed in, in Spanish when the
/// browser prefers it and in English otherwise, readable without scripts and in light or dark mode.
const DONE_PAGE: &str = r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Transferly · Terminal signed in</title>
<style>
:root{color-scheme:light dark;--bg:#f6f7f9;--card:#fff;--text:#16181d;--muted:#5b6270;--ok:#16a34a;--line:#e3e6eb}
@media (prefers-color-scheme:dark){:root{--bg:#0f1115;--card:#171a21;--text:#eef0f4;--muted:#9aa3b2;--ok:#4ade80;--line:#262b35}}
*{box-sizing:border-box}
body{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--text);
font:16px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:24px}
main{background:var(--card);border:1px solid var(--line);border-radius:16px;padding:40px 36px;max-width:420px;width:100%;
text-align:center;box-shadow:0 10px 30px rgba(0,0,0,.08)}
svg{width:56px;height:56px;color:var(--ok)}
h1{font-size:1.35rem;margin:16px 0 8px}
p{margin:0;color:var(--muted)}
.brand{margin-top:28px;font-size:.8rem;letter-spacing:.08em;text-transform:uppercase;color:var(--muted)}
</style></head>
<body><main>
<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="10"/><path d="m8 12.5 2.5 2.5L16 9.5"/></svg>
<h1 id="title">Your terminal is signed in</h1>
<p id="body">Go back to transferly-tui. You can close this tab.</p>
<p class="brand">Transferly</p>
</main>
<script>
if((navigator.language||"").toLowerCase().startsWith("es")){document.documentElement.lang="es";
document.title="Transferly · Terminal conectada";
document.getElementById("title").textContent="Tu terminal ya está conectada";
document.getElementById("body").textContent="Vuelve a transferly-tui. Puedes cerrar esta pestaña.";}
</script></body></html>"#;

/// The secrets of one sign-in: the PKCE verifier, its S256 challenge, and the state the answer must carry back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    /// The verifier, sent only with the exchange.
    pub verifier: String,
    /// The S256 challenge of the verifier, sent to the approval page.
    pub challenge: String,
    /// A random value the callback must return unchanged.
    pub state: String,
}

impl Pkce {
    /// Fresh secrets: 32 random bytes of verifier and 16 of state, in base64url.
    #[must_use]
    pub fn new() -> Self {
        let verifier = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
            state: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>()),
        }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

/// The address of the approval page of a server, for a redirect to the listener or, without one, for a code to paste.
///
/// # Panics
///
/// The server is not a base address, which [`crate::config::server_origin`] never returns.
#[must_use]
pub fn authorize_url(server: &Url, pkce: &Pkce, redirect_uri: Option<&str>, host: &str) -> Url {
    let mut url = server.join("/cli/authorize").expect("the approval page");
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &pkce.state);
        query
            .append_pair("client_name", CLIENT_NAME)
            .append_pair("client_host", host);
        if let Some(redirect) = redirect_uri {
            query.append_pair("redirect_uri", redirect);
        }
    }
    url
}

/// The address of the approval page: a short link the server registers, /cli/a/<code>, or the full address of /cli/authorize on a
/// server without short links or that refuses one. A link that would leave the server is not used.
pub async fn approval_url(server: &Url, pkce: &Pkce, redirect: Option<&str>, host: &str) -> Url {
    let link = Api::new(server.clone())
        .link(&pkce.challenge, &pkce.state, redirect, CLIENT_NAME, host)
        .await;
    link.ok()
        .and_then(|link| server.join(&link.path).ok())
        .filter(|url| url.origin() == server.origin())
        .unwrap_or_else(|| authorize_url(server, pkce, redirect, host))
}

/// What the browser handed back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The person approved: the code to exchange.
    Approved(String),
    /// The person denied the sign-in.
    Denied,
}

/// Why waiting for the browser failed.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// The listener failed.
    #[error("the listener on 127.0.0.1: {0}")]
    Io(#[from] io::Error),
    /// The answer carried another state: it did not come from this sign-in.
    #[error("the answer of the browser was not for this sign-in")]
    StateMismatch,
    /// No answer came in time.
    #[error("no answer came from the browser in time")]
    TimedOut,
}

/// The listener on 127.0.0.1 that waits for the callback of the approval page.
pub struct Listener {
    listener: TcpListener,
    redirect_uri: String,
}

impl Listener {
    /// Listens on an address, `127.0.0.1:0` for a free port of the loopback; the redirect always names 127.0.0.1 and the port.
    ///
    /// # Errors
    ///
    /// No port can be opened.
    ///
    /// # Panics
    ///
    /// Never in practice: a bound listener always has an address.
    pub async fn bind(address: &str) -> io::Result<Self> {
        let listener = TcpListener::bind(address).await?;
        let redirect_uri = format!(
            "http://127.0.0.1:{}/callback",
            listener
                .local_addr()
                .expect("a bound listener has an address")
                .port()
        );
        Ok(Self {
            listener,
            redirect_uri,
        })
    }

    /// The address to send the answer to.
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the answer of the browser, ignoring requests for other paths, and checks its state.
    ///
    /// # Errors
    ///
    /// The listener fails, the state does not match, or nothing comes before the time runs out.
    pub async fn wait(self, state: &str, within: Duration) -> Result<Answer, LoginError> {
        tokio::time::timeout(within, self.accept(state))
            .await
            .unwrap_or(Err(LoginError::TimedOut))
    }

    /// Accepts connections until one is the callback.
    async fn accept(&self, state: &str) -> Result<Answer, LoginError> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let Some(query) = read_callback(&mut stream).await else {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                continue;
            };
            let page = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{DONE_PAGE}",
                DONE_PAGE.len()
            );
            let _ = stream.write_all(page.as_bytes()).await;
            if query.get("state").map(String::as_str) != Some(state) {
                return Err(LoginError::StateMismatch);
            }
            return Ok(match (query.get("code"), query.get("error")) {
                (Some(code), _) => Answer::Approved(code.clone()),
                _ => Answer::Denied,
            });
        }
    }
}

/// Reads the head of a request and returns the query of `GET /callback`, or `None` for anything else.
async fn read_callback(stream: &mut tokio::net::TcpStream) -> Option<HashMap<String, String>> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < MAX_REQUEST {
        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    let line = String::from_utf8_lossy(&head);
    let target = line
        .lines()
        .next()?
        .strip_prefix("GET ")?
        .split(' ')
        .next()
        .expect("a split yields at least one piece");
    let url = Url::parse("http://127.0.0.1")
        .expect("the loopback")
        .join(target)
        .ok()?;
    (url.path() == "/callback").then(|| url.query_pairs().into_owned().collect())
}

/// Whether a browser can open on this computer: not over SSH, and on Linux and BSD only with a graphical session.
#[must_use]
pub fn can_open_browser(env: impl Fn(&str) -> Option<String>) -> bool {
    let over_ssh = env("SSH_CONNECTION").is_some() || env("SSH_TTY").is_some();
    let graphical = !cfg!(all(unix, not(target_os = "macos")))
        || env("DISPLAY").is_some()
        || env("WAYLAND_DISPLAY").is_some();
    !over_ssh && graphical
}

/// The name of this computer, as the approval page shows it.
#[must_use]
pub fn host_name() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The verifier is 43 characters of base64url and the challenge is its SHA-256, so the server can check it; each sign-in differs.
    #[test]
    fn makes_pkce_secrets() {
        let pkce = Pkce::default();
        assert_eq!(pkce.verifier.len(), 43);
        assert_eq!(
            pkce.challenge,
            URL_SAFE_NO_PAD.encode(Sha256::digest(pkce.verifier.as_bytes()))
        );
        assert_eq!(pkce.state.len(), 22);
        assert_ne!(Pkce::new(), pkce);
    }

    /// The approval address carries the challenge, the state, the name and host of the client, and the redirect when there is one.
    #[test]
    fn builds_the_approval_address() {
        let pkce = Pkce {
            verifier: "v".into(),
            challenge: "c".into(),
            state: "s".into(),
        };
        let server = Url::parse("https://files.example.com").expect("server");
        let with = authorize_url(
            &server,
            &pkce,
            Some("http://127.0.0.1:5/callback"),
            "my laptop",
        );
        assert_eq!(
            with.as_str(),
            "https://files.example.com/cli/authorize?code_challenge=c&code_challenge_method=S256&state=s&client_name=transferly-tui&client_host=my+laptop&redirect_uri=http%3A%2F%2F127.0.0.1%3A5%2Fcallback"
        );
        assert!(
            !authorize_url(&server, &pkce, None, "h")
                .as_str()
                .contains("redirect_uri")
        );
    }

    /// Sends a GET to the listener and returns the answer of the browser's side.
    async fn get(redirect: &str, target: &str) -> reqwest::Response {
        let base = Url::parse(redirect).expect("redirect");
        reqwest::get(base.join(target).expect("target"))
            .await
            .expect("request")
    }

    /// The listener ignores other paths, hands over the code with the right state, and shows the page that sends back to the terminal.
    #[tokio::test]
    async fn receives_the_code() {
        let listener = Listener::bind(LOOPBACK).await.expect("bind");
        let redirect = listener.redirect_uri().to_owned();
        assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));
        let waiting = tokio::spawn(listener.wait("s1", Duration::from_secs(5)));
        assert_eq!(get(&redirect, "/favicon.ico").await.status(), 404);
        let page = get(&redirect, "/callback?code=abc&state=s1").await;
        assert!(page.text().await.expect("page").contains("close this tab"));
        assert_eq!(
            waiting.await.expect("task").expect("answer"),
            Answer::Approved("abc".into())
        );
    }

    /// A denial is reported as such, an answer with another state is refused, and silence times out.
    #[tokio::test]
    async fn reports_denials_forgeries_and_silence() {
        let listener = Listener::bind(LOOPBACK).await.expect("bind");
        let redirect = listener.redirect_uri().to_owned();
        let waiting = tokio::spawn(listener.wait("s1", Duration::from_secs(5)));
        get(&redirect, "/callback?error=access_denied&state=s1").await;
        assert_eq!(
            waiting.await.expect("task").expect("answer"),
            Answer::Denied
        );

        let listener = Listener::bind(LOOPBACK).await.expect("bind");
        let redirect = listener.redirect_uri().to_owned();
        let waiting = tokio::spawn(listener.wait("s1", Duration::from_secs(5)));
        get(&redirect, "/callback?code=abc&state=other").await;
        assert!(matches!(
            waiting.await.expect("task"),
            Err(LoginError::StateMismatch)
        ));

        let silent = Listener::bind(LOOPBACK)
            .await
            .expect("bind")
            .wait("s1", Duration::from_millis(50))
            .await;
        assert!(matches!(silent, Err(LoginError::TimedOut)));
        assert!(LoginError::TimedOut.to_string().contains("in time"));
    }

    /// Requests that are not a GET of the callback, cut or oversized, are answered 404 and the listener keeps waiting.
    #[tokio::test]
    async fn ignores_other_requests() {
        let listener = Listener::bind(LOOPBACK).await.expect("bind");
        let redirect = listener.redirect_uri().to_owned();
        let address = Url::parse(&redirect)
            .expect("redirect")
            .socket_addrs(|| None)
            .expect("address")[0];
        let waiting = tokio::spawn(listener.wait("s1", Duration::from_secs(5)));
        for raw in [
            &b"POST /callback?code=x&state=s1 HTTP/1.1\r\n\r\n"[..],
            b"GET http://[ HTTP/1.1\r\n\r\n",
            b"",
            &vec![b'a'; MAX_REQUEST + 10],
        ] {
            let mut stream = tokio::net::TcpStream::connect(address)
                .await
                .expect("connect");
            stream.write_all(raw).await.expect("write");
            stream.shutdown().await.expect("shutdown");
            let mut answer = String::new();
            let _ = stream.read_to_string(&mut answer).await;
            assert!(
                answer.starts_with("HTTP/1.1 404") || answer.is_empty(),
                "{answer}"
            );
        }
        get(&redirect, "/callback?code=ok&state=s1").await;
        assert_eq!(
            waiting.await.expect("task").expect("answer"),
            Answer::Approved("ok".into())
        );
    }

    /// Over SSH there is no browser; on Linux one needs a graphical session.
    #[test]
    fn knows_when_a_browser_can_open() {
        let with = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        assert!(!can_open_browser(with(&[
            ("SSH_CONNECTION", "1"),
            ("DISPLAY", ":0")
        ])));
        assert!(!can_open_browser(with(&[("SSH_TTY", "/dev/pts/1")])));
        assert!(can_open_browser(with(&[("DISPLAY", ":0")])));
        assert!(can_open_browser(with(&[("WAYLAND_DISPLAY", "wayland-0")])));
        assert_eq!(
            can_open_browser(with(&[])),
            !cfg!(all(unix, not(target_os = "macos")))
        );
        assert_ne!(host_name(), "");
    }

    /// The approval page is the short link the server registers for the request; a server without short links, or one that answers a
    /// link off its own origin, gets the full address of /cli/authorize instead.
    #[tokio::test]
    async fn prefers_short_links() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let pkce = Pkce::new();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/cli/links"))
            .and(body_partial_json(serde_json::json!({"codeChallenge": pkce.challenge, "state": pkce.state, "redirectUri": "http://127.0.0.1:5/callback", "clientName": CLIENT_NAME, "clientHost": "laptop"})))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"code": "K7P2-9QXM", "path": "/cli/a/K7P2-9QXM", "expiresAt": "2026-11-25T00:10:00Z"})))
            .mount(&server)
            .await;
        let origin = Url::parse(&server.uri()).expect("url");
        let short = approval_url(
            &origin,
            &pkce,
            Some("http://127.0.0.1:5/callback"),
            "laptop",
        )
        .await;
        assert_eq!(short.as_str(), format!("{}/cli/a/K7P2-9QXM", server.uri()));

        let old = approval_url(&origin, &pkce, None, "laptop").await;
        assert_eq!(
            old,
            authorize_url(&origin, &pkce, None, "laptop"),
            "no link for this request: the full address"
        );

        let leaving = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"code": "X", "path": "https://evil.example.com/x", "expiresAt": "2026-11-25T00:10:00Z"})))
            .mount(&leaving)
            .await;
        let origin = Url::parse(&leaving.uri()).expect("url");
        assert!(
            approval_url(&origin, &pkce, None, "laptop")
                .await
                .as_str()
                .contains("/cli/authorize?")
        );
    }
}
