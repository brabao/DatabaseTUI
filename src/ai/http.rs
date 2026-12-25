//! HTTP transport of every provider: one streaming `POST` per
//! [`Provider::send`], retried on transient failures before any of the
//! reply body has been read. The service decides the format (the
//! [`anthropic`] or the [`responses`]
//! one), how the key goes and what an error means.
//!
//! The key goes only where the request goes: redirects are never followed
//! (one would carry the key and the body to another host), and with
//! a service's own endpoint the client speaks HTTPS only. A reply that
//! stops coming for `READ_TIMEOUT` (120 s; more for a local model) fails.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::header::HeaderValue;
use reqwest::{Client, Response, StatusCode};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::OnceCell;

use super::anthropic::{self, SseReader};
use super::provider::{ChatRequest, Provider};
use super::responses::{self, ResponsesReader};
use super::types::{Delta, ProviderError, Reply};
use crate::config::settings::{ProviderKind, ProviderSettings};
use crate::secrets::Secret;

/// The API format a service speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// Anthropic's `POST /v1/messages`.
    Messages,
    /// OpenAI's `POST /v1/responses`.
    Responses,
}

impl Format {
    fn of(kind: ProviderKind) -> Format {
        match kind {
            ProviderKind::Anthropic | ProviderKind::OpenRouter | ProviderKind::Ollama => {
                Format::Messages
            }
            ProviderKind::OpenAi | ProviderKind::XAi => Format::Responses,
        }
    }

    fn path(self) -> &'static str {
        match self {
            Format::Messages => "/v1/messages",
            Format::Responses => "/v1/responses",
        }
    }
}

/// The reader of a streaming reply.
enum Reader {
    Messages(SseReader),
    Responses(ResponsesReader),
}

impl Reader {
    fn of(format: Format) -> Reader {
        match format {
            Format::Messages => Reader::Messages(SseReader::new()),
            Format::Responses => Reader::Responses(ResponsesReader::default()),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Delta>, ProviderError> {
        match self {
            Reader::Messages(r) => r.push(bytes),
            Reader::Responses(r) => r.push(bytes),
        }
    }

    fn finish(self) -> Result<Reply, ProviderError> {
        match self {
            Reader::Messages(r) => r.finish(),
            Reader::Responses(r) => r.finish(),
        }
    }
}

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
/// The same for a local model: it is loaded and reads the whole question
/// before its first byte, which takes minutes on a machine without a GPU.
const LOCAL_READ_TIMEOUT: Duration = Duration::from_secs(600);
/// Retries after the first attempt, for transient failures.
const MAX_RETRIES: usize = 2;
/// Upper bound honoured for a `retry-after` header.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// The wait before the first retry without a `retry-after`; it doubles for
/// each one after.
const RETRY_UNIT: Duration = Duration::from_secs(1);

/// Why an attempt failed.
enum Failure {
    /// As the user is told, and how long the service asked to wait.
    Error(ProviderError, Option<Duration>),
    /// OpenAI does not give this organization the reasoning's summary.
    NoSummary,
}

impl From<ProviderError> for Failure {
    fn from(e: ProviderError) -> Failure {
        Failure::Error(e, None)
    }
}

/// One service's API, over HTTPS (rustls with the ring provider); plain
/// HTTP only to an Ollama server.
pub struct HttpProvider {
    cfg: ProviderSettings,
    key: Secret,
    base_url: String,
    /// Built by the first `send` (reading the system's certificates can
    /// block, so never in `new`, which the UI thread calls); `Err` holds
    /// why it could not be built, reported by every `send`.
    client: OnceCell<Result<Client, String>>,
    /// Whether to ask for the reasoning's summary (see
    /// [`Failure::NoSummary`]).
    summary: AtomicBool,
    /// [`RETRY_UNIT`], shorter in tests, which run on the real clock: a
    /// paused one jumps to the client's timeouts while a local server is
    /// still answering.
    retry_unit: Duration,
}

impl HttpProvider {
    /// Makes a provider for `cfg`, authenticating with `key` (blanks
    /// around it are dropped: a pasted key often ends in a line break).
    pub fn new(cfg: ProviderSettings, key: Secret) -> Self {
        HttpProvider {
            base_url: cfg.base_url.clone(),
            cfg,
            key: Secret::new(key.expose().trim().to_owned()),
            client: OnceCell::new(),
            summary: AtomicBool::new(true),
            retry_unit: RETRY_UNIT,
        }
    }

    /// The HTTP client, built on a blocking thread the first time.
    async fn client(&self) -> Result<&Client, ProviderError> {
        self.client
            .get_or_init(|| async {
                let options = self.client_options();
                tokio::task::spawn_blocking(move || build_client(options))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
            })
            .await
            .as_ref()
            .map_err(|e| ProviderError::Network(e.clone()))
    }

    fn client_options(&self) -> ClientOptions {
        if self.cfg.kind == ProviderKind::Ollama {
            return ClientOptions {
                https_only: false,
                direct: self.cfg.on_this_machine(),
                read_timeout: LOCAL_READ_TIMEOUT,
            };
        }
        ClientOptions {
            // Always, but for the local server of a test.
            https_only: self.base_url == self.cfg.kind.default_base_url(),
            ..ClientOptions::default()
        }
    }

    /// The request's body, in the service's format.
    fn body(&self, req: &ChatRequest, summary: bool) -> String {
        match Format::of(self.cfg.kind) {
            Format::Messages => anthropic::request_body(req, &self.cfg),
            Format::Responses => responses::request_body(req, &self.cfg, summary),
        }
        .to_string()
    }

    /// Points the provider at another server (tests use a local one).
    pub fn with_base_url(mut self, url: &str) -> Self {
        self.base_url = url.trim_end_matches('/').to_string();
        self
    }

    /// One attempt up to the response head; non-2xx become errors.
    async fn attempt(&self, client: &Client, body: String) -> Result<Response, Failure> {
        let kind = self.cfg.kind;
        // The one place the key leaves its wrapper. A key that cannot be a
        // header value (a line break inside) is no key the API takes.
        let secret = |text: &str| {
            let mut v = HeaderValue::from_str(text).map_err(|_| ProviderError::Auth)?;
            v.set_sensitive(true);
            Ok::<_, ProviderError>(v)
        };
        let format = Format::of(kind);
        let mut req = client.post(format!("{}{}", self.base_url, format.path()));
        req = match kind {
            ProviderKind::Anthropic => req
                .header("x-api-key", secret(self.key.expose())?)
                .header("anthropic-beta", API_BETA),
            ProviderKind::OpenAi | ProviderKind::XAi | ProviderKind::OpenRouter => {
                let bearer = Secret::new(format!("Bearer {}", self.key.expose()));
                req.header("authorization", secret(bearer.expose())?)
            }
            ProviderKind::Ollama => req,
        };
        if format == Format::Messages {
            req = req.header("anthropic-version", API_VERSION);
        }
        let resp = req
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| {
                if kind == ProviderKind::Ollama && e.is_connect() {
                    ProviderError::NotRunning(self.base_url.clone())
                } else {
                    transport_error(&e)
                }
            })?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let retry_after = parse_retry_after(&resp);
        let text = resp.text().await.unwrap_or_default();
        if kind == ProviderKind::OpenAi
            && status == StatusCode::BAD_REQUEST
            && text.contains("reasoning.summary")
        {
            return Err(Failure::NoSummary);
        }
        Err(Failure::Error(classify(kind, status, &text), retry_after))
    }
}

impl fmt::Debug for HttpProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpProvider")
            .field("model", &self.cfg.model)
            .field("base_url", &self.base_url)
            .field("key", &"***")
            .finish()
    }
}

#[async_trait]
impl Provider for HttpProvider {
    fn label(&self) -> String {
        format!("{} · {}", self.cfg.kind.name(), self.cfg.model)
    }

    async fn send(
        &self,
        req: &ChatRequest,
        deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError> {
        let client = self.client().await?;
        let mut summary = self.summary.load(Ordering::Relaxed);
        let mut body = self.body(req, summary);
        let mut retries = 0;
        let resp = loop {
            match self.attempt(client, body.clone()).await {
                Ok(resp) => break resp,
                // Once per question (several may be on their way): without
                // it the answer is the same.
                Err(Failure::NoSummary) if summary => {
                    self.summary.store(false, Ordering::Relaxed);
                    summary = false;
                    body = self.body(req, summary);
                }
                Err(Failure::NoSummary) => {
                    return Err(ProviderError::BadRequest("reasoning.summary".into()));
                }
                Err(Failure::Error(err, retry_after)) => {
                    let transient = match err {
                        ProviderError::RateLimited | ProviderError::Overloaded => true,
                        // A local model that took too long would only start
                        // its work over.
                        ProviderError::Network(_) => self.cfg.kind != ProviderKind::Ollama,
                        _ => false,
                    };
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
        let mut reader = Reader::of(Format::of(self.cfg.kind));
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

/// How a client talks.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClientOptions {
    /// Refuse plain HTTP.
    pub(super) https_only: bool,
    /// Ignore the environment's proxy (`HTTP_PROXY`).
    pub(super) direct: bool,
    /// How long a read may wait for bytes.
    pub(super) read_timeout: Duration,
}

impl Default for ClientOptions {
    fn default() -> Self {
        ClientOptions {
            https_only: true,
            direct: false,
            read_timeout: READ_TIMEOUT,
        }
    }
}

/// Builds the HTTP client: rustls, ring, the system's root certificates
/// and no redirects.
pub(super) fn build_client(options: ClientOptions) -> Result<Client, String> {
    let tls = crate::net::tls_config()?;
    let mut builder = Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(options.read_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .https_only(options.https_only);
    if options.direct {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| describe(&e))
}

/// A transport error: [`ProviderError::Network`] (retried before the reply
/// is read), except a request that could not even be built (a bad URL, a
/// plain `http://` one where only HTTPS goes), which no retry mends.
pub(super) fn transport_error(e: &reqwest::Error) -> ProviderError {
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

/// The most of a model host's own error text shown, in characters.
const DETAIL_CHARS: usize = 200;

/// The message of an error body: `error.message`, or `error` itself (some
/// of xAI's). OpenRouter's may only say that the company running the model
/// failed; what that company said then follows.
fn error_message(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())?
        .to_string();
    let raw = [&v["metadata"]["raw"], &v["error"]["metadata"]["raw"]]
        .into_iter()
        .find_map(|r| r.as_str());
    let Some(raw) = raw else {
        return Some(message);
    };
    let raw = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut detail: String = raw.chars().take(DETAIL_CHARS).collect();
    if detail.len() < raw.len() {
        detail.push('…');
    }
    Some(format!("{message} ({detail})"))
}

/// Maps an error status and body of `kind`'s API to a [`ProviderError`].
fn classify(kind: ProviderKind, status: StatusCode, body: &str) -> ProviderError {
    use ProviderKind::{Anthropic, Ollama, OpenAi, XAi};
    // Of xAI's errors only the text tells them apart.
    let says = |what: &str| body.to_lowercase().contains(what);
    let told = || ProviderError::BadRequest(error_message(body).unwrap_or(status.to_string()));
    match (status.as_u16(), kind) {
        // Never followed (see the module docs).
        (300..=399, _) => ProviderError::Protocol(format!("unexpected redirect ({status})")),
        // It takes no key and has no one else's load: what it says is what
        // went wrong (a model that does not fit in memory, a cloud model
        // without an account).
        (_, Ollama) => told(),
        (400, XAi) if says("api key") => ProviderError::Auth,
        (403 | 429, XAi) if says("credit") || says("spending limit") => ProviderError::NoCredit,
        // Not a rate limit: waiting brings no credit.
        (429, OpenAi) if says("insufficient_quota") => ProviderError::NoCredit,
        (401, _) | (403, Anthropic) => ProviderError::Auth,
        // Elsewhere, a rule of the account or a moderation refusal, which
        // the message tells.
        (402, _) => ProviderError::NoCredit,
        (429, _) => ProviderError::RateLimited,
        (500..=599, _) => ProviderError::Overloaded,
        _ => told(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::{StopReason, Turn};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    const TEXT_SSE: &str = include_str!("anthropic/fixtures/text.sse");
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
    /// requests (head and body) received so far.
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
                    .push(String::from_utf8_lossy(&buf).to_string());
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

    fn provider(url: &str) -> HttpProvider {
        HttpProvider::new(
            ProviderSettings::default(),
            Secret::new("sk-test-key".into()),
        )
        .with_base_url(url)
    }

    /// A provider whose retries wait milliseconds, not seconds: the retry
    /// tests run on the real clock (see `retry_unit`).
    fn retrying(url: &str) -> HttpProvider {
        HttpProvider {
            retry_unit: Duration::from_millis(10),
            ..provider(url)
        }
    }

    async fn send(p: &HttpProvider) -> Result<Reply, ProviderError> {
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
        let p = HttpProvider::new(ProviderSettings::default(), Secret::new("k".into()));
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
        let client = build_client(ClientOptions::default()).unwrap();
        let Err(Failure::Error(err, _)) = p.attempt(&client, "{}".into()).await else {
            panic!("plain HTTP was let through");
        };
        assert!(!matches!(err, ProviderError::Network(_)), "{err:?}");
        assert!(heads.lock().unwrap().is_empty());
        assert!(
            HttpProvider::new(ProviderSettings::default(), Secret::new("k".into()))
                .client_options()
                .https_only
        );
        assert!(!p.client_options().https_only);
    }

    /// The key is trimmed; one that cannot be a header value is an
    /// authentication error, sent nowhere and not retried.
    #[tokio::test]
    async fn the_key_is_trimmed_or_refused() {
        let (url, heads) = serve(vec![ok()]).await;
        let p = HttpProvider::new(
            ProviderSettings::default(),
            Secret::new("  sk-test-key\n".into()),
        )
        .with_base_url(&url);
        send(&p).await.unwrap();
        assert!(heads.lock().unwrap()[0].contains("x-api-key: sk-test-key\r\n"));
        let (url, heads) = serve(vec![ok(), ok(), ok()]).await;
        let p = HttpProvider::new(ProviderSettings::default(), Secret::new("sk-a\nb".into()))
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

    /// OpenRouter: same path and body format, the key as a bearer token
    /// and none of the Anthropic-only parts.
    #[tokio::test]
    async fn openrouter_gets_a_bearer_key() {
        let (url, heads) = serve(vec![ok()]).await;
        let p = HttpProvider::new(
            ProviderSettings::of(ProviderKind::OpenRouter),
            Secret::new(" sk-or-test\n".into()),
        );
        assert!(p.client_options().https_only);
        assert_eq!(p.base_url, "https://openrouter.ai/api");
        assert_eq!(p.label(), "OpenRouter · anthropic/claude-opus-5.5");
        assert!(!format!("{p:?}").contains("sk-or-test"));
        send(&p.with_base_url(&url)).await.unwrap();
        let head = heads.lock().unwrap()[0].clone();
        assert!(head.starts_with("POST /v1/messages "), "{head}");
        assert!(
            head.contains("authorization: Bearer sk-or-test\r\n"),
            "{head}"
        );
        assert!(!head.contains("x-api-key"), "{head}");
        assert!(!head.contains("anthropic-beta"), "{head}");
    }

    #[tokio::test]
    async fn no_credit_is_told_and_not_retried() {
        let body = r#"{"type":"error","error":{"type":"billing_error","message":"This request's maximum cost exceeds your available credits."}}"#;
        let (url, heads) = serve(vec![
            Canned("402 Payment Required", vec![], body.to_string()),
            ok(),
        ])
        .await;
        let p = HttpProvider::new(
            ProviderSettings::of(ProviderKind::OpenRouter),
            Secret::new("k".into()),
        )
        .with_base_url(&url);
        assert_eq!(send(&p).await.unwrap_err(), ProviderError::NoCredit);
        assert_eq!(heads.lock().unwrap().len(), 1);
    }

    /// OpenAI and xAI: the Responses API, with a bearer key.
    #[tokio::test]
    async fn direct_keys_speak_the_responses_api() {
        const CALL: &str = include_str!("responses/fixtures/call.sse");
        for (kind, base) in [
            (ProviderKind::OpenAi, "https://api.openai.com"),
            (ProviderKind::XAi, "https://api.x.ai"),
        ] {
            let sse = Canned("200 OK", vec![], CALL.to_string());
            let (url, seen) = serve(vec![sse]).await;
            let p = HttpProvider::new(ProviderSettings::of(kind), Secret::new("k-test".into()));
            assert!(p.client_options().https_only);
            assert_eq!(p.base_url, base);
            let reply = send(&p.with_base_url(&url)).await.unwrap();
            assert_eq!(reply.turn.calls.len(), 1);
            let req = seen.lock().unwrap()[0].clone();
            assert!(req.starts_with("POST /v1/responses "), "{req}");
            assert!(req.contains("authorization: Bearer k-test\r\n"), "{req}");
            assert!(!req.contains("anthropic"), "{req}");
            assert!(req.contains("\"summary\":\"auto\""), "{req}");
        }
    }

    /// An organization OpenAI has not verified gets no reasoning summary:
    /// the question goes again without asking for it, and so do the next.
    #[tokio::test]
    async fn a_refused_summary_is_not_asked_again() {
        const SSE: &str = include_str!("responses/fixtures/answer.sse");
        let refused = r#"{"error":{"message":"Your organization must be verified to generate reasoning summaries.","type":"invalid_request_error","param":"reasoning.summary","code":"unsupported_value"}}"#;
        let answer = || Canned("200 OK", vec![], SSE.to_string());
        let (url, seen) = serve(vec![
            Canned("400 Bad Request", vec![], refused.into()),
            answer(),
            answer(),
        ])
        .await;
        let p = HttpProvider::new(
            ProviderSettings::of(ProviderKind::OpenAi),
            Secret::new("k".into()),
        )
        .with_base_url(&url);
        send(&p).await.unwrap();
        send(&p).await.unwrap();
        let asked: Vec<bool> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.contains("\"summary\""))
            .collect();
        assert_eq!(asked, [true, false, false]);
    }

    /// Ollama: the Messages API, over plain HTTP and without a key.
    #[tokio::test]
    async fn ollama_gets_no_key() {
        let (url, seen) = serve(vec![ok()]).await;
        let cfg = ProviderSettings {
            model: "qwen3:4b".into(),
            base_url: url,
            ..ProviderSettings::of(ProviderKind::Ollama)
        };
        let p = HttpProvider::new(cfg, Secret::new(String::new()));
        assert_eq!(p.label(), "Ollama · qwen3:4b");
        let options = p.client_options();
        assert!(options.direct && !options.https_only);
        assert_eq!(options.read_timeout, LOCAL_READ_TIMEOUT);
        send(&p).await.unwrap();
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /v1/messages "), "{req}");
        assert!(!req.contains("x-api-key") && !req.contains("authorization"));
    }

    /// Two tabs asking at once both go on without the summary.
    #[tokio::test]
    async fn questions_on_their_way_all_drop_a_refused_summary() {
        const SSE: &str = include_str!("responses/fixtures/answer.sse");
        let refused = || {
            let body = r#"{"error":{"message":"m","param":"reasoning.summary"}}"#;
            Canned("400 Bad Request", vec![], body.into())
        };
        let answer = || Canned("200 OK", vec![], SSE.to_string());
        let (url, _) = serve(vec![refused(), refused(), answer(), answer()]).await;
        let p = HttpProvider::new(
            ProviderSettings::of(ProviderKind::OpenAi),
            Secret::new("k".into()),
        )
        .with_base_url(&url);
        let (a, b) = tokio::join!(send(&p), send(&p));
        a.unwrap();
        b.unwrap();
    }

    /// A local model that took too long is not asked to start over.
    #[tokio::test]
    async fn ollama_is_asked_once() {
        // Closes every connection without an answer.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                *count.lock().unwrap() += 1;
                drop(sock);
            }
        });
        let cfg = ProviderSettings {
            base_url: url,
            ..ProviderSettings::of(ProviderKind::Ollama)
        };
        let p = HttpProvider {
            retry_unit: Duration::from_millis(1),
            ..HttpProvider::new(cfg, Secret::new(String::new()))
        };
        assert!(matches!(send(&p).await, Err(ProviderError::Network(_))));
        assert_eq!(*asked.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn ollama_not_running_is_told() {
        // A port nobody listens on any more.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let cfg = ProviderSettings {
            base_url: url.clone(),
            ..ProviderSettings::of(ProviderKind::Ollama)
        };
        let p = HttpProvider::new(cfg, Secret::new(String::new()));
        assert_eq!(
            send(&p).await.unwrap_err(),
            ProviderError::NotRunning(url.clone())
        );
        assert_eq!(
            crate::ai::ollama::fetch(&url).await.unwrap_err(),
            ProviderError::NotRunning(url)
        );
    }

    #[tokio::test]
    async fn ollama_tells_which_models_call_tools_or_run_elsewhere() {
        let json = |v: serde_json::Value| Canned("200 OK", vec![], v.to_string());
        let (url, seen) = serve(vec![
            json(serde_json::json!({"models": [
                {"name": "qwen3:4b", "capabilities": ["completion", "tools"]},
                // A cloud model under a name of the user's.
                {"name": "mybot:latest", "capabilities": ["tools"],
                 "remote_host": "https://ollama.com:443", "remote_model": "x:120b"},
                {"name": "nomic-embed-text:latest", "capabilities": ["embedding"]},
                {"name": "old:latest"},
                {"name": "older:latest"},
            ]})),
            // Asked one by one when the list does not say.
            json(serde_json::json!({"capabilities": ["tools"]})),
            json(serde_json::json!({"capabilities": ["completion"]})),
        ])
        .await;
        let models = crate::ai::ollama::fetch(&url).await.unwrap();
        let of = |name: &str, tools, cloud| crate::ai::ollama::LocalModel {
            name: name.into(),
            tools,
            cloud,
        };
        assert_eq!(
            models,
            [
                of("qwen3:4b", true, false),
                of("mybot:latest", true, true),
                of("nomic-embed-text:latest", false, false),
                of("old:latest", true, false),
                of("older:latest", false, false),
            ]
        );
        let seen = seen.lock().unwrap().clone();
        assert!(seen[0].starts_with("GET /api/tags "));
        assert!(seen[1].starts_with("POST /api/show ") && seen[1].contains("old:latest"));

        let (url, _) = serve(vec![json(serde_json::json!({"hello": 1}))]).await;
        assert!(matches!(
            crate::ai::ollama::fetch(&url).await,
            Err(ProviderError::Protocol(_))
        ));
    }

    /// The same status means different things at each service.
    #[test]
    fn errors_of_each_service() {
        use ProviderKind::{Ollama, OpenAi, OpenRouter, XAi};
        let bad = |m: &str| ProviderError::BadRequest(m.into());
        for (kind, status, body, want) in [
            (
                OpenAi,
                429,
                r#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#,
                ProviderError::NoCredit,
            ),
            (
                OpenAi,
                429,
                r#"{"error":{"message":"Slow down","code":"rate_limit_exceeded"}}"#,
                ProviderError::RateLimited,
            ),
            (OpenAi, 401, "", ProviderError::Auth),
            (
                OpenAi,
                403,
                r#"{"error":{"message":"Country not supported"}}"#,
                bad("Country not supported"),
            ),
            (
                XAi,
                400,
                r#"{"code":"invalid-argument","error":"Incorrect API key provided: k."}"#,
                ProviderError::Auth,
            ),
            (
                XAi,
                403,
                r#"{"code":"permission-denied","error":"Your team has no credits yet."}"#,
                ProviderError::NoCredit,
            ),
            (
                XAi,
                404,
                r#"{"code":"not-found","error":"The model x does not exist"}"#,
                bad("The model x does not exist"),
            ),
            (
                OpenRouter,
                429,
                "insufficient_quota",
                ProviderError::RateLimited,
            ),
            (
                Ollama,
                404,
                r#"{"type":"error","error":{"type":"not_found_error","message":"model 'x' not found"}}"#,
                bad("model 'x' not found"),
            ),
            (
                Ollama,
                500,
                r#"{"error":{"message":"model requires more system memory"}}"#,
                bad("model requires more system memory"),
            ),
        ] {
            let status = StatusCode::from_u16(status).unwrap();
            assert_eq!(classify(kind, status, body), want, "{kind:?} {status}");
        }
    }

    #[test]
    fn forbidden_is_a_bad_key_only_at_anthropic() {
        let body = r#"{"error":{"message":"Blocked by a guardrail"}}"#;
        let of = |k| classify(k, StatusCode::FORBIDDEN, body);
        assert_eq!(of(ProviderKind::Anthropic), ProviderError::Auth);
        assert_eq!(
            of(ProviderKind::OpenRouter),
            ProviderError::BadRequest("Blocked by a guardrail".into())
        );
    }

    #[test]
    fn the_model_hosts_own_error_is_shown() {
        let body = |raw: &str| {
            serde_json::json!({
                "error": {"message": "Provider returned error"},
                "metadata": {"raw": raw},
            })
            .to_string()
        };
        assert_eq!(
            error_message(&body("context\n  too long")).as_deref(),
            Some("Provider returned error (context too long)")
        );
        let long = error_message(&body(&"é".repeat(500))).unwrap();
        assert!(long.ends_with("…)") && long.chars().count() < 240, "{long}");
        assert_eq!(error_message("<html>"), None);
    }

    #[test]
    fn key_never_in_debug() {
        let p = HttpProvider::new(
            ProviderSettings::default(),
            Secret::new("sk-secret-value".into()),
        );
        assert!(!format!("{p:?}").contains("sk-secret-value"));
        assert_eq!(p.label(), "Anthropic · claude-opus-5-5");
    }
}
