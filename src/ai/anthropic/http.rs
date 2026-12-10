//! HTTP transport of the Anthropic adapter: one streaming `POST /v1/messages`
//! per [`Provider::send`], retried on transient failures before any of the
//! reply body has been read.
//!
//! The key goes only where the request goes: redirects are never followed
//! (one would carry `x-api-key` and the body to another host), and with
//! the production endpoint the client speaks HTTPS only. A reply that
//! stops coming for `READ_TIMEOUT` (120 s) fails.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::HeaderValue;
use reqwest::{Client, Response, StatusCode};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::OnceCell;

use super::{request_body, SseReader};
use crate::ai::provider::{ChatRequest, Provider};
use crate::ai::types::{Delta, ProviderError, Reply};
use crate::config::settings::ProviderSettings;
use crate::secrets::Secret;

/// The production endpoint.
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
/// `anthropic-version` header.
const API_VERSION: &str = "2026-10-21";
/// `anthropic-beta` header.
const API_BETA: &str = "server-side-fallback-2026-07-01";
/// How long connecting (TCP and TLS) may take; the reply has no total limit.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a read of the reply may wait for bytes (the head, then each
/// part of the body): the stream sends a `ping` far more often, so a
/// silent connection is a dead one.
const READ_TIMEOUT: Duration = Duration::from_secs(120);
/// Retries after the first attempt, for transient failures.
const MAX_RETRIES: usize = 2;
/// Upper bound honoured for a `retry-after` header.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// The wait before the first retry without a `retry-after`; it doubles for
/// each one after.
const RETRY_UNIT: Duration = Duration::from_secs(1);

/// The Anthropic Messages API over HTTPS (rustls with the ring provider).
pub struct AnthropicProvider {
    cfg: ProviderSettings,
    key: Secret,
    base_url: String,
    /// Built by the first `send` (reading the system's certificates can
    /// block, so never in `new`, which the UI thread calls); `Err` holds
    /// why it could not be built, reported by every `send`.
    client: OnceCell<Result<Client, String>>,
    /// [`RETRY_UNIT`], shorter in tests, which run on the real clock: a
    /// paused one jumps to the client's timeouts while a local server is
    /// still answering.
    retry_unit: Duration,
}

impl AnthropicProvider {
    /// Makes a provider for `cfg`, authenticating with `key` (blanks
    /// around it are dropped: a pasted key often ends in a line break).
    pub fn new(cfg: ProviderSettings, key: Secret) -> Self {
        AnthropicProvider {
            cfg,
            key: Secret::new(key.expose().trim().to_owned()),
            base_url: DEFAULT_BASE_URL.to_string(),
            client: OnceCell::new(),
            retry_unit: RETRY_UNIT,
        }
    }

    /// The HTTP client, built on a blocking thread the first time.
    async fn client(&self) -> Result<&Client, ProviderError> {
        self.client
            .get_or_init(|| async {
                let https_only = self.https_only();
                tokio::task::spawn_blocking(move || build_client(https_only))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
            })
            .await
            .as_ref()
            .map_err(|e| ProviderError::Network(e.clone()))
    }

    /// Whether the client only speaks HTTPS: with the production endpoint.
    fn https_only(&self) -> bool {
        self.base_url == DEFAULT_BASE_URL
    }

    /// Points the provider at another server (tests use a local one).
    pub fn with_base_url(mut self, url: &str) -> Self {
        self.base_url = url.trim_end_matches('/').to_string();
        self
    }

    /// One attempt up to the response head; non-2xx become errors.
    async fn attempt(
        &self,
        client: &Client,
        body: &str,
    ) -> Result<Response, (ProviderError, Option<Duration>)> {
        // The one place the key leaves its wrapper. A key that cannot be a
        // header value (a line break inside) is no key the API takes.
        let mut key =
            HeaderValue::from_str(self.key.expose()).map_err(|_| (ProviderError::Auth, None))?;
        key.set_sensitive(true);
        let resp = client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", key)
            .header("anthropic-version", API_VERSION)
            .header("anthropic-beta", API_BETA)
            .header("content-type", "application/json")
            .body(body.to_owned())
            .send()
            .await
            .map_err(|e| (transport_error(&e), None))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let retry_after = parse_retry_after(&resp);
        let text = resp.text().await.unwrap_or_default();
        Err((classify(status, &text), retry_after))
    }
}

impl fmt::Debug for AnthropicProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicProvider")
            .field("model", &self.cfg.model)
            .field("base_url", &self.base_url)
            .field("key", &"***")
            .finish()
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn label(&self) -> String {
        format!("Anthropic · {}", self.cfg.model)
    }

    async fn send(
        &self,
        req: &ChatRequest,
        deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError> {
        let client = self.client().await?;
        let body = request_body(req, &self.cfg).to_string();
        let mut retries = 0;
        let resp = loop {
            match self.attempt(client, &body).await {
                Ok(resp) => break resp,
                Err((err, retry_after)) => {
                    let transient = matches!(
                        err,
                        ProviderError::RateLimited
                            | ProviderError::Overloaded
                            | ProviderError::Network(_)
                    );
                    if !transient || retries >= MAX_RETRIES {
                        return Err(err);
                    }
                    let backoff = self.retry_unit * (1 << retries);
                    tokio::time::sleep(retry_after.unwrap_or(backoff)).await;
                    retries += 1;
                }
            }
        };
        // From here on the body is being consumed: no more retries.
        let mut reader = SseReader::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| transport_error(&e))?;
            for delta in reader.push(&chunk)? {
                // The receiver may be gone (the UI dropped it); keep reading.
                let _ = deltas.send(delta);
            }
        }
        reader.finish()
    }
}

/// Builds the HTTP client: rustls, ring, the system's root certificates;
/// no redirects, [`READ_TIMEOUT`], and HTTPS only when `https_only`.
fn build_client(https_only: bool) -> Result<Client, String> {
    let mut roots = rustls::RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    roots.add_parsable_certificates(loaded.certs);
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| e.to_string())?
    .with_root_certificates(roots)
    .with_no_client_auth();
    // No `http2` feature: HTTP/1.1 only.
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .https_only(https_only)
        .build()
        .map_err(|e| describe(&e))
}

/// A transport error: [`ProviderError::Network`] (retried before the reply
/// is read), except a request that could not even be built (a bad URL, a
/// plain `http://` one where only HTTPS goes), which no retry mends.
fn transport_error(e: &reqwest::Error) -> ProviderError {
    if e.is_builder() {
        ProviderError::Protocol(describe(e))
    } else {
        ProviderError::Network(describe(e))
    }
}

/// A transport error's message, with its causes.
fn describe(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        source = s.source();
    }
    msg
}

/// Reads `retry-after` (seconds, possibly fractional), clamped to a minute.
fn parse_retry_after(resp: &Response) -> Option<Duration> {
    let secs: f64 = resp
        .headers()
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(secs).min(MAX_RETRY_AFTER))
}

/// Maps an error status and body to a [`ProviderError`].
fn classify(status: StatusCode, body: &str) -> ProviderError {
    match status.as_u16() {
        401 | 403 => ProviderError::Auth,
        // Never followed (see the module docs).
        300..=399 => ProviderError::Protocol(format!("unexpected redirect ({status})")),
        429 => ProviderError::RateLimited,
        500..=599 => ProviderError::Overloaded,
        _ => {
            let message = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| status.to_string());
            ProviderError::BadRequest(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::{StopReason, Turn};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    const TEXT_SSE: &str = include_str!("fixtures/text.sse");
    /// How late a busy machine's server answers, in real time.
    const LATE: Duration = Duration::from_millis(50);

    /// One scripted response: status line text, extra headers, body.
    struct Canned(&'static str, Vec<(&'static str, &'static str)>, String);

    fn ok() -> Canned {
        Canned(
            "200 OK",
            vec![("content-type", "text/event-stream")],
            TEXT_SSE.to_string(),
        )
    }

    fn status(s: &'static str) -> Canned {
        Canned(s, vec![], String::new())
    }

    /// Serves `script` one connection each; returns the base URL and the
    /// request heads received so far.
    async fn serve(script: Vec<Canned>) -> (String, Arc<Mutex<Vec<String>>>) {
        serve_after(Duration::ZERO, script)
    }

    /// Like [`serve`], answering each request `delay` of real time after
    /// reading it, as a busy machine might. The server runs on a thread of
    /// its own, outside the test's runtime, so a test with a paused clock
    /// sees what a real one would: nothing to read for a while.
    fn serve_after(delay: Duration, script: Vec<Canned>) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let heads = Arc::new(Mutex::new(Vec::new()));
        let seen = heads.clone();
        std::thread::spawn(move || {
            for canned in script {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head_end, content_length) = loop {
                    let n = sock.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break (buf.len(), 0);
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + content_length {
                    let n = sock.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..head_end]).to_string());
                std::thread::sleep(delay);
                let mut out = format!("HTTP/1.1 {}\r\n", canned.0);
                for (k, v) in &canned.1 {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str(&format!(
                    "content-length: {}\r\nconnection: close\r\n\r\n{}",
                    canned.2.len(),
                    canned.2
                ));
                let _ = sock.write_all(out.as_bytes());
                let _ = sock.shutdown(std::net::Shutdown::Write);
            }
        });
        (url, heads)
    }

    fn provider(url: &str) -> AnthropicProvider {
        AnthropicProvider::new(
            ProviderSettings::default(),
            Secret::new("sk-test-key".into()),
        )
        .with_base_url(url)
    }

    /// A provider whose retries wait milliseconds, not seconds: the retry
    /// tests run on the real clock (see `retry_unit`).
    fn retrying(url: &str) -> AnthropicProvider {
        AnthropicProvider {
            retry_unit: Duration::from_millis(10),
            ..provider(url)
        }
    }

    async fn send(p: &AnthropicProvider) -> Result<Reply, ProviderError> {
        let (tx, _rx) = unbounded_channel();
        let req = ChatRequest {
            system: "s".into(),
            tools: vec![],
            turns: vec![Turn::User("hi".into())],
        };
        p.send(&req, &tx).await
    }

    #[tokio::test]
    async fn the_client_is_built_by_the_first_send() {
        let (url, _) = serve(vec![ok(), ok()]).await;
        let p = provider(&url);
        assert!(p.client.get().is_none(), "new() must not build the client");
        send(&p).await.unwrap();
        let first = p.client.get().unwrap().as_ref().unwrap() as *const Client;
        send(&p).await.unwrap();
        let second = p.client.get().unwrap().as_ref().unwrap() as *const Client;
        assert_eq!(first, second, "built once");
    }

    #[tokio::test]
    async fn sends_the_headers() {
        let (url, heads) = serve(vec![ok()]).await;
        let reply = send(&provider(&url)).await.unwrap();
        assert_eq!(reply.stop, StopReason::EndTurn);
        assert!(!reply.turn.text.is_empty());
        let head = heads.lock().unwrap()[0].to_lowercase();
        assert!(head.starts_with("post /v1/messages "));
        assert!(head.contains("x-api-key: sk-test-key"));
        assert!(head.contains("anthropic-version: 2026-10-21"));
        assert!(head.contains("anthropic-beta: server-side-fallback-2026-07-01"));
        assert!(head.contains("content-type: application/json"));
    }

    #[tokio::test]
    async fn retries_overloaded_then_succeeds() {
        let (url, heads) = serve_after(
            LATE,
            vec![status("529 Overloaded"), status("529 Overloaded"), ok()],
        );
        let p = retrying(&url);
        let started = tokio::time::Instant::now();
        let reply = send(&p).await;
        assert!(reply.is_ok(), "{reply:?}");
        assert_eq!(heads.lock().unwrap().len(), 3);
        // One unit, then two: the wait doubles.
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn retries_wait_a_second_then_two() {
        let p = AnthropicProvider::new(ProviderSettings::default(), Secret::new("k".into()));
        assert_eq!(p.retry_unit, Duration::from_secs(1));
    }

    #[tokio::test]
    async fn gives_up_after_two_retries() {
        let (url, heads) = serve_after(
            LATE,
            vec![
                status("529 Overloaded"),
                status("529 Overloaded"),
                status("529 Overloaded"),
            ],
        );
        let err = send(&retrying(&url)).await.unwrap_err();
        assert_eq!(err, ProviderError::Overloaded);
        assert_eq!(heads.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn honours_retry_after() {
        let limited = Canned(
            "429 Too Many Requests",
            vec![("retry-after", "1")],
            String::new(),
        );
        let (url, heads) = serve_after(LATE, vec![limited, ok()]);
        let started = tokio::time::Instant::now();
        let reply = send(&retrying(&url)).await;
        assert!(reply.is_ok(), "{reply:?}");
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(heads.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn unauthorized_is_auth() {
        let (url, heads) = serve(vec![status("401 Unauthorized"), ok()]).await;
        let err = send(&provider(&url)).await.unwrap_err();
        assert_eq!(err, ProviderError::Auth);
        assert_eq!(heads.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn bad_request_carries_the_message() {
        let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens too large"}}"#;
        let (url, _) = serve(vec![Canned("400 Bad Request", vec![], body.to_string())]).await;
        let err = send(&provider(&url)).await.unwrap_err();
        assert_eq!(
            err,
            ProviderError::BadRequest("max_tokens too large".into())
        );
    }

    /// A redirect is not followed: the key (and the body) never reach the
    /// other server, and the request fails without a retry.
    #[tokio::test]
    async fn redirects_are_not_followed() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/v1/messages", elsewhere.local_addr().unwrap());
        let reached = Arc::new(Mutex::new(false));
        let flag = reached.clone();
        tokio::spawn(async move {
            if elsewhere.accept().await.is_ok() {
                *flag.lock().unwrap() = true;
            }
        });
        let location: &'static str = Box::leak(target.into_boxed_str());
        let redirect = |code| Canned(code, vec![("location", location)], String::new());
        let (url, heads) = serve(vec![
            redirect("307 Temporary Redirect"),
            redirect("308 Permanent Redirect"),
            redirect("302 Found"),
        ])
        .await;
        let err = send(&provider(&url)).await.unwrap_err();
        assert!(matches!(err, ProviderError::Protocol(_)), "{err:?}");
        assert_eq!(heads.lock().unwrap().len(), 1, "no retry");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!*reached.lock().unwrap(), "the redirect was followed");
    }

    /// With the production endpoint the client only speaks HTTPS: a plain
    /// `http://` URL fails before anything is sent, and that is not
    /// retried as a network error.
    #[tokio::test]
    async fn https_only_for_the_default_endpoint() {
        let (url, heads) = serve(vec![ok(), ok(), ok()]).await;
        let p = provider(&url);
        let client = build_client(true).unwrap();
        let err = p.attempt(&client, "{}").await.unwrap_err().0;
        assert!(!matches!(err, ProviderError::Network(_)), "{err:?}");
        assert!(heads.lock().unwrap().is_empty());
        assert!(
            AnthropicProvider::new(ProviderSettings::default(), Secret::new("k".into()))
                .https_only()
        );
        assert!(!p.https_only());
    }

    /// The key is trimmed; one that cannot be a header value is an
    /// authentication error, sent nowhere and not retried.
    #[tokio::test]
    async fn the_key_is_trimmed_or_refused() {
        let (url, heads) = serve(vec![ok()]).await;
        let p = AnthropicProvider::new(
            ProviderSettings::default(),
            Secret::new("  sk-test-key\n".into()),
        )
        .with_base_url(&url);
        send(&p).await.unwrap();
        assert!(heads.lock().unwrap()[0].contains("x-api-key: sk-test-key\r\n"));
        let (url, heads) = serve(vec![ok(), ok(), ok()]).await;
        let p = AnthropicProvider::new(ProviderSettings::default(), Secret::new("sk-a\nb".into()))
            .with_base_url(&url);
        assert_eq!(send(&p).await.unwrap_err(), ProviderError::Auth);
        assert!(heads.lock().unwrap().is_empty());
    }

    /// A reply whose body stops coming (a half-open connection) fails
    /// after the read timeout instead of waiting for the user's F9.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_body_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut chunk = [0u8; 4096];
            let _ = sock.read(&mut chunk).await;
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                        content-length: 100000\r\n\r\nevent: ping\n";
            let _ = sock.write_all(head.as_bytes()).await;
            // Nothing more, and the socket stays open.
            tokio::time::sleep(Duration::from_secs(3600)).await;
            drop(sock);
        });
        let started = tokio::time::Instant::now();
        let err = send(&provider(&url)).await.unwrap_err();
        assert!(matches!(err, ProviderError::Network(_)), "{err:?}");
        assert!(started.elapsed() >= READ_TIMEOUT);
        assert!(started.elapsed() < Duration::from_secs(3600));
    }

    #[test]
    fn key_never_in_debug() {
        let p = AnthropicProvider::new(
            ProviderSettings::default(),
            Secret::new("sk-secret-value".into()),
        );
        assert!(!format!("{p:?}").contains("sk-secret-value"));
        assert_eq!(p.label(), "Anthropic · claude-opus-5-5");
    }
}
