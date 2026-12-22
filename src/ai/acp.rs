//! An ACP agent as a [`Provider`]: the AI tab talks to an external agent —
//! `opencode acp`, for instance — over the Agent Client Protocol (ACP) on
//! stdio, instead of calling a language-model API itself.
//!
//! The agent brings its own tools and keeps the conversation's context:
//! one ACP session per conversation, started with the first question and
//! reused by the later ones, which carry only what is new. A question is
//! one `session/prompt`: the reply streams as text and thought chunks, the
//! agent's tool calls appear as trace lines in the thinking, and the reply
//! asks for no tool call of the app's, so the agent loop ends in one round.
//! Dropping the [`Provider::send`] future (the user cancelled) sends
//! `session/cancel`.
//!
//! The requests of the agent are answered on its reader task, without the
//! UI: a permission is granted unless the tool edits files, and the file
//! and terminal requests are refused (the client declares neither
//! capability). An agent that exits is reported, and the next question
//! starts it again with the whole conversation as text.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::provider::{ChatRequest, Provider};
use super::types::{AssistantTurn, Delta, ProviderError, Reply, StopReason, Turn, Usage};
use crate::config::settings::{AcpMode, Effort, LadderRung, ProviderKind, ProviderSettings};

/// The ACP revision spoken.
const PROTOCOL_VERSION: u8 = 1;
/// How long `initialize` may take (the agent starts its runtime).
const INIT_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `session/new` may take.
const SESSION_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `session/set_config_option` may take.
const CONFIG_TIMEOUT: Duration = Duration::from_secs(30);
/// A prompt has no limit of its own: the user cancels it.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
/// The most stderr kept for the error when the agent exits.
const STDERR_TAIL: usize = 2000;

/// What the agent streams during a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Update {
    /// More visible text.
    Text(String),
    /// More reasoning.
    Thought(String),
    /// The agent started a tool call (its title).
    Tool(String),
    /// A permission request of the agent was answered (`title: granted`).
    Permission(String),
}

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RpcError {
    /// The agent answered with a JSON-RPC error.
    Rejected(i64, String),
    /// The agent is gone (it exited, or its stream broke); why.
    Gone(String),
    /// No answer came in time.
    TimedOut(&'static str),
}

impl From<RpcError> for ProviderError {
    fn from(e: RpcError) -> ProviderError {
        match e {
            RpcError::Rejected(code, message) => {
                ProviderError::BadRequest(format!("{message} (code {code})"))
            }
            RpcError::Gone(why) => ProviderError::Agent(why),
            RpcError::TimedOut(method) => {
                ProviderError::Agent(format!("no answer to {method} in time"))
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One ACP session: the agent's memory of a conversation.
struct Session {
    /// The agent's id of it.
    id: String,
    /// The model, effort and mode last set on it.
    configured: Option<(String, Effort, AcpMode)>,
    /// Where the updates of the prompt in flight go.
    events: Option<UnboundedSender<Update>>,
}

/// The state shared by a client, its tasks and every clone of it.
struct Shared {
    /// Lines on their way to the agent's stdin.
    outbound: UnboundedSender<String>,
    /// The requests waiting for an answer, by id.
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>,
    /// The sessions, by conversation.
    sessions: Mutex<HashMap<u64, Session>>,
    /// The next request id.
    next_id: AtomicU64,
    /// The last of the agent's stderr.
    stderr: Mutex<String>,
    /// Set once the agent's output ends: why it is gone.
    gone: Mutex<Option<String>>,
}

/// The tasks reading, writing for and waiting on the agent. Aborted when
/// the last client goes: that closes the agent's stdin and lets the
/// child's handles go (the child was asked to die with them).
struct Tasks {
    running: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for Tasks {
    fn drop(&mut self) {
        for task in lock(&self.running).drain(..) {
            task.abort();
        }
    }
}

/// A client of one agent process. Clones share it; the process is asked to
/// end when the last clone is dropped.
#[derive(Clone)]
pub struct AcpAgent {
    shared: Arc<Shared>,
    /// Not inside [`Shared`]: the reader task holds that, and dropping the
    /// handles is what stops it.
    tasks: Arc<Tasks>,
}

impl fmt::Debug for AcpAgent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpAgent")
            .field("alive", &self.is_alive())
            .field("sessions", &lock(&self.shared.sessions).len())
            .finish()
    }
}

/// Starts the agent and speaks ACP with it.
pub type Connect = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<AcpAgent, ProviderError>> + Send>> + Send + Sync,
>;

impl AcpAgent {
    /// Speaks ACP on `reader` and `writer` (the agent's stdout and stdin),
    /// keeping the tail of `stderr` for the day it exits. `initialize` is
    /// answered before this returns.
    pub async fn connect<R, W, E>(
        reader: R,
        writer: W,
        stderr: Option<E>,
    ) -> Result<Self, ProviderError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
        E: AsyncRead + Unpin + Send + 'static,
    {
        let (outbound, outbound_rx) = unbounded_channel::<String>();
        let shared = Arc::new(Shared {
            outbound,
            pending: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            stderr: Mutex::new(String::new()),
            gone: Mutex::new(None),
        });
        let tasks = Arc::new(Tasks {
            running: Mutex::new(Vec::new()),
        });
        lock(&tasks.running).push(tokio::spawn(write_loop(writer, outbound_rx)));
        lock(&tasks.running).push(tokio::spawn(read_loop(
            shared.clone(),
            BufReader::new(reader),
        )));
        if let Some(stderr) = stderr {
            let into = shared.clone();
            lock(&tasks.running).push(tokio::spawn(async move {
                keep_tail(BufReader::new(stderr), &into.stderr).await;
            }));
        }
        let agent = AcpAgent { shared, tasks };
        agent
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientInfo": {
                        "name": "databasetui",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "clientCapabilities": {},
                }),
                INIT_TIMEOUT,
            )
            .await?;
        Ok(agent)
    }

    /// Whether the agent's output is still open.
    pub fn is_alive(&self) -> bool {
        lock(&self.shared.gone).is_none()
    }

    fn next_id(&self) -> u64 {
        self.shared.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn write(&self, msg: &Value) -> bool {
        self.shared.outbound.send(msg.to_string()).is_ok()
    }

    /// A message the agent does not answer.
    fn notify(&self, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Sends a request and waits at most `timeout` for its answer.
    async fn request(
        &self,
        method: &'static str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        if let Some(why) = lock(&self.shared.gone).clone() {
            return Err(RpcError::Gone(why));
        }
        let id = self.next_id();
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.pending).insert(id, tx);
        if !self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })) {
            lock(&self.shared.pending).remove(&id);
            return Err(RpcError::Gone("the agent's input is closed".into()));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => answer,
            // The reader dropped the sender without answering: it is gone.
            Ok(Err(_)) => Err(RpcError::Gone("the agent exited".into())),
            Err(_) => {
                lock(&self.shared.pending).remove(&id);
                Err(RpcError::TimedOut(method))
            }
        }
    }

    /// The session of `conversation`, started on first use with `cwd` as
    /// its working directory, and whether it was started now. It is set to
    /// the model, effort and mode of `cfg` when they changed (an agent
    /// without the effort or the mode option is left as it is).
    async fn session(
        &self,
        conversation: u64,
        cfg: &ProviderSettings,
        cwd: &Path,
    ) -> Result<(String, bool), RpcError> {
        let existing = lock(&self.shared.sessions)
            .get(&conversation)
            .filter(|s| s.configured.is_some())
            .map(|s| s.id.clone());
        let (id, created) = match existing {
            Some(id) => (id, false),
            None => {
                let answer = self
                    .request(
                        "session/new",
                        json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] }),
                        SESSION_TIMEOUT,
                    )
                    .await?;
                let Some(id) = answer["sessionId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                else {
                    return Err(RpcError::Gone(
                        "session/new answered without a session id".into(),
                    ));
                };
                lock(&self.shared.sessions).insert(
                    conversation,
                    Session {
                        id: id.clone(),
                        configured: None,
                        events: None,
                    },
                );
                (id, true)
            }
        };
        let wanted = (cfg.model.clone(), cfg.effort, cfg.mode);
        let unchanged = lock(&self.shared.sessions)
            .get(&conversation)
            .is_some_and(|s| s.configured.as_ref() == Some(&wanted));
        if !unchanged {
            for (config_id, value, needed) in [
                ("model", json!(cfg.model), true),
                ("effort", json!(cfg.effort.acp_value()), false),
                ("mode", json!(cfg.mode.value()), false),
            ] {
                let call = self.request(
                    "session/set_config_option",
                    json!({ "sessionId": id, "configId": config_id, "value": value }),
                    CONFIG_TIMEOUT,
                );
                if let Err(e) = call.await {
                    if needed || matches!(e, RpcError::Gone(_)) {
                        return Err(e);
                    }
                }
            }
            if let Some(s) = lock(&self.shared.sessions).get_mut(&conversation) {
                s.configured = Some(wanted);
            }
        }
        Ok((id, created))
    }

    /// Where the updates of the next prompt of `session` go.
    fn listen(&self, session: &str) -> UnboundedReceiver<Update> {
        let (tx, rx) = unbounded_channel();
        if let Some(s) = lock(&self.shared.sessions)
            .values_mut()
            .find(|s| s.id == session)
        {
            s.events = Some(tx);
        }
        rx
    }

    /// Stops forwarding the updates of `session` (its prompt is over).
    fn silence(&self, session: &str) {
        if let Some(s) = lock(&self.shared.sessions)
            .values_mut()
            .find(|s| s.id == session)
        {
            s.events = None;
        }
    }
}

/// Sends `session/cancel` if dropped before the prompt's answer came:
/// dropping the `send` future is how the agent loop cancels a question.
struct CancelOnDrop {
    agent: AcpAgent,
    session: String,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.agent
                .notify("session/cancel", json!({ "sessionId": self.session }));
        }
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(mut writer: W, mut lines: UnboundedReceiver<String>) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
            break;
        }
    }
    // A closed stdin is how the agent is told to end.
    let _ = writer.shutdown().await;
}

/// Keeps the last [`STDERR_TAIL`] bytes of a stream, for the error.
async fn keep_tail<E: AsyncRead + Unpin>(mut stderr: BufReader<E>, into: &Mutex<String>) {
    let mut line = String::new();
    loop {
        line.clear();
        match stderr.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let mut tail = lock(into);
                tail.push_str(&line);
                let excess = tail.len().saturating_sub(STDERR_TAIL);
                if excess > 0 {
                    let mut start = excess;
                    while !tail.is_char_boundary(start) {
                        start += 1;
                    }
                    *tail = tail[start..].to_owned();
                }
            }
        }
    }
}

async fn read_loop<R: AsyncRead + Unpin>(shared: Arc<Shared>, mut reader: BufReader<R>) {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Some(msg) = serde_json::from_str::<Value>(&line).ok() else {
            continue;
        };
        dispatch(&shared, &msg);
    }
    agent_gone(&shared);
}

/// The agent's output ended: why it is gone, every request in flight
/// fails, and its sessions are forgotten.
fn agent_gone(shared: &Shared) {
    let tail = lock(&shared.stderr);
    let why = if tail.trim().is_empty() {
        "the agent exited".to_string()
    } else {
        format!("the agent exited: {}", tail.trim())
    };
    drop(tail);
    *lock(&shared.gone) = Some(why.clone());
    for (_, tx) in lock(&shared.pending).drain() {
        let _ = tx.send(Err(RpcError::Gone(why.clone())));
    }
    lock(&shared.sessions).clear();
}

/// Routes one message of the agent.
fn dispatch(shared: &Shared, msg: &Value) {
    match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
        // A request of the agent: answered here, off the UI.
        (Some(method), Some(_)) => on_request(shared, method, msg),
        (Some(_), None) => on_notification(shared, msg),
        // The answer to a request.
        (None, Some(id)) => {
            if let Some(id) = id.as_u64() {
                let answer = match msg.get("error") {
                    Some(e) => Err(RpcError::Rejected(
                        e["code"].as_i64().unwrap_or(0),
                        e["message"].as_str().unwrap_or("error").to_string(),
                    )),
                    None => Ok(msg["result"].clone()),
                };
                if let Some(tx) = lock(&shared.pending).remove(&id) {
                    let _ = tx.send(answer);
                }
            }
        }
        (None, None) => {}
    }
}

fn on_notification(shared: &Shared, msg: &Value) {
    if msg["method"] != "session/update" {
        return;
    }
    let params = &msg["params"];
    let Some(session) = params["sessionId"].as_str() else {
        return;
    };
    let update = &params["update"];
    let text = || update["content"]["text"].as_str().unwrap_or("").to_owned();
    let update = match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => Update::Text(text()),
        Some("agent_thought_chunk") => Update::Thought(text()),
        Some("tool_call") => Update::Tool(update["title"].as_str().unwrap_or("tool").to_owned()),
        _ => return,
    };
    if let Some(tx) = lock(&shared.sessions)
        .values()
        .find(|s| s.id == session)
        .and_then(|s| s.events.as_ref())
    {
        let _ = tx.send(update);
    }
}

fn on_request(shared: &Shared, method: &str, msg: &Value) {
    let id = msg["id"].clone();
    let params = &msg["params"];
    match method {
        "session/request_permission" => {
            let (outcome, granted) = permission(params);
            let title = params["toolCall"]["title"].as_str().unwrap_or("tool");
            let note = Update::Permission(format!(
                "[permission] {title}: {}",
                if granted { "granted" } else { "refused" }
            ));
            let events = params["sessionId"].as_str().and_then(|s| {
                lock(&shared.sessions)
                    .values()
                    .find(|x| x.id == s)
                    .and_then(|x| x.events.as_ref().cloned())
            });
            if let Some(tx) = events {
                let _ = tx.send(note);
            }
            let _ = shared.outbound.send(
                json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }).to_string(),
            );
        }
        // fs/*, terminal/*: the client declared neither capability.
        _ => {
            let _ = shared.outbound.send(
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "method not supported by this client" },
                })
                .to_string(),
            );
        }
    }
}

/// The outcome chosen for a permission request, and whether it grants it:
/// the once-option of the family the tool kind calls for (an edit is
/// refused, anything else is granted), else the first of that family, else
/// cancelled.
fn permission(params: &Value) -> (Value, bool) {
    let refuse = params["toolCall"]["kind"].as_str() == Some("edit");
    let family = if refuse { "reject" } else { "allow" };
    let options = params["options"].as_array().cloned().unwrap_or_default();
    let pick = options
        .iter()
        .find(|o| o["kind"] == format!("{family}_once"))
        .or_else(|| {
            options
                .iter()
                .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(family)))
        });
    match pick {
        Some(o) => (
            json!({ "outcome": "selected", "optionId": o["optionId"] }),
            !refuse,
        ),
        None => (json!({ "outcome": "cancelled" }), false),
    }
}

/// Starts `command` with `args` in `cwd` and speaks ACP with it.
async fn spawn_agent(
    command: &str,
    args: &[String],
    cwd: &Path,
) -> Result<AcpAgent, ProviderError> {
    let mut child = tokio::process::Command::new(command)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| ProviderError::Agent(format!("cannot start `{command}`: {e}")))?;
    let no_pipe = || ProviderError::Agent("the agent was started without pipes".into());
    let stdin = child.stdin.take().ok_or_else(no_pipe)?;
    let stdout = child.stdout.take().ok_or_else(no_pipe)?;
    let stderr = child.stderr.take();
    // Holds the child until it exits (dropping it would kill it).
    let reaper = tokio::spawn(async move {
        let _ = child.wait().await;
    });
    let agent = AcpAgent::connect(BufReader::new(stdout), stdin, stderr).await?;
    lock(&agent.tasks.running).push(reaper);
    Ok(agent)
}

/// An ACP agent behind the provider trait (see the module).
pub struct AcpProvider {
    /// The `[ai.providers.<name>]` entry; its `model` and `effort` are the
    /// rung in use.
    cfg: Mutex<ProviderSettings>,
    /// The entry's name, for the label.
    name: String,
    /// The working directory of the agent's sessions (the SQL workspace).
    cwd: PathBuf,
    /// Starts the agent.
    connect: Connect,
    /// The agent, once started; replaced when it is gone.
    agent: tokio::sync::Mutex<Option<AcpAgent>>,
    /// How many turns of each conversation the agent already has.
    sent: Mutex<HashMap<u64, usize>>,
}

impl fmt::Debug for AcpProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpProvider")
            .field("name", &self.name)
            .field("model", &lock(&self.cfg).model)
            .field("cwd", &self.cwd)
            .finish()
    }
}

impl AcpProvider {
    /// A provider for the entry `name` of `cfg`, starting `cfg.command`
    /// with `cfg.args` in `cwd`.
    pub fn new(name: &str, cfg: ProviderSettings, cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        let command = cfg.command.clone();
        let args = cfg.args.clone();
        let agent_cwd = cwd.clone();
        let connect: Connect = Arc::new(move || {
            let (command, args, cwd) = (command.clone(), args.clone(), agent_cwd.clone());
            Box::pin(async move { spawn_agent(&command, &args, &cwd).await })
        });
        AcpProvider::with_connect(name, cfg, cwd, connect)
    }

    /// The provider, started through `connect` (tests use an in-memory agent).
    pub fn with_connect(
        name: &str,
        cfg: ProviderSettings,
        cwd: impl Into<PathBuf>,
        connect: Connect,
    ) -> Self {
        debug_assert_eq!(cfg.kind, ProviderKind::Acp);
        AcpProvider {
            cfg: Mutex::new(cfg),
            name: name.to_string(),
            cwd: cwd.into(),
            connect,
            agent: tokio::sync::Mutex::new(None),
            sent: Mutex::new(HashMap::new()),
        }
    }

    /// The agent, started again when there is none or the last one is gone.
    async fn live_agent(&self) -> Result<AcpAgent, ProviderError> {
        let mut slot = self.agent.lock().await;
        if let Some(agent) = slot.as_ref().filter(|a| a.is_alive()) {
            return Ok(agent.clone());
        }
        let agent = (self.connect)().await?;
        *slot = Some(agent.clone());
        Ok(agent)
    }

    /// Whether the agent is running (tests).
    #[cfg(test)]
    fn agent_alive(&self) -> bool {
        self.agent
            .try_lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(AcpAgent::is_alive))
            .unwrap_or(false)
    }

    /// One question on `agent`.
    async fn ask(
        &self,
        agent: &AcpAgent,
        req: &ChatRequest,
        deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError> {
        let cfg = lock(&self.cfg).clone();
        let (session, created) = agent.session(req.conversation, &cfg, &self.cwd).await?;
        let sent = lock(&self.sent)
            .get(&req.conversation)
            .copied()
            .unwrap_or(0);
        // A session that just replaced a lost one gets the whole story.
        let prompt = if created && sent > 0 {
            transcript(req)
        } else {
            fresh_part(req, sent)
        };
        lock(&self.sent).insert(req.conversation, req.turns.len());

        let mut updates = agent.listen(&session);
        let mut cancel = CancelOnDrop {
            agent: agent.clone(),
            session: session.clone(),
            armed: true,
        };
        let call = agent.request(
            "session/prompt",
            json!({ "sessionId": session, "prompt": [{ "type": "text", "text": prompt }] }),
            PROMPT_TIMEOUT,
        );
        tokio::pin!(call);
        let mut text = String::new();
        let mut thinking = String::new();
        let mut trace = String::new();
        let mut apply = |u: Update| match u {
            Update::Text(t) => {
                text.push_str(&t);
                let _ = deltas.send(Delta::Text(t));
            }
            Update::Thought(t) => {
                thinking.push_str(&t);
                let _ = deltas.send(Delta::Thinking(t));
            }
            Update::Tool(t) => trace.push_str(&format!("[tool] {t}\n")),
            Update::Permission(p) => trace.push_str(&format!("{p}\n")),
        };
        let answer = loop {
            tokio::select! {
                a = &mut call => break a,
                Some(u) = updates.recv() => apply(u),
            }
        };
        cancel.armed = false;
        agent.silence(&session);
        while let Ok(u) = updates.try_recv() {
            apply(u);
        }
        let answer = answer?;
        if !trace.is_empty() {
            if !thinking.is_empty() {
                thinking.push('\n');
            }
            thinking.push_str(&trace);
        }
        Ok(Reply {
            turn: AssistantTurn {
                text,
                thinking,
                calls: Vec::new(),
                raw: Value::Null,
            },
            stop: stop_of(answer["stopReason"].as_str()),
            usage: usage_of(&answer["usage"]),
        })
    }
}

#[async_trait]
impl Provider for AcpProvider {
    fn label(&self) -> String {
        let cfg = lock(&self.cfg);
        format!("{} · {}", self.name, short_model(&cfg.model))
    }

    /// The rungs of the entry's ladder, in order.
    fn ladder(&self) -> Vec<LadderRung> {
        lock(&self.cfg).ladder.clone()
    }

    /// The rung whose model and effort are in use.
    fn rung(&self) -> Option<String> {
        let cfg = lock(&self.cfg);
        cfg.ladder
            .iter()
            .find(|r| r.model == cfg.model && r.effort == cfg.effort)
            .map(|r| r.name.clone())
    }

    /// Switches to the rung named `name` (the live sessions follow at
    /// their next question).
    fn set_rung(&self, name: &str) -> bool {
        let mut cfg = lock(&self.cfg);
        match cfg.ladder.iter().find(|r| r.name == name).cloned() {
            Some(r) => {
                cfg.model = r.model;
                cfg.effort = r.effort;
                true
            }
            None => false,
        }
    }

    /// The agent brings its own tools.
    fn has_own_tools(&self) -> bool {
        true
    }

    async fn send(
        &self,
        req: &ChatRequest,
        deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError> {
        // An agent that died under the question is started again, once.
        for attempt in 0..2 {
            let agent = self.live_agent().await?;
            match self.ask(&agent, req, deltas).await {
                Err(ProviderError::Agent(_)) if attempt == 0 && !agent.is_alive() => {
                    *self.agent.lock().await = None;
                }
                other => return other,
            }
        }
        unreachable!("the second attempt returns")
    }
}

/// The model's name without its provider (`provider/model`).
fn short_model(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

/// What a question adds to a session that has `sent` turns: the system
/// prompt with the first one, then only the notes and questions after.
fn fresh_part(req: &ChatRequest, sent: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    if sent == 0 {
        parts.push(req.system.clone());
    }
    parts.extend(req.turns.iter().skip(sent).filter_map(|t| match t {
        Turn::System(note) => Some(note.clone()),
        Turn::User(q) => Some(q.clone()),
        Turn::Assistant(_) | Turn::ToolResults(_) => None,
    }));
    parts.join("\n\n")
}

/// The whole conversation as text, for a session that lost it.
fn transcript(req: &ChatRequest) -> String {
    let mut p = req.system.clone();
    for t in &req.turns {
        match t {
            Turn::User(q) => p.push_str(&format!("\n\nUser: {q}")),
            Turn::Assistant(a) if !a.text.is_empty() => {
                p.push_str(&format!("\n\nAssistant: {}", a.text))
            }
            Turn::System(n) => p.push_str(&format!("\n\n({n})")),
            Turn::Assistant(_) | Turn::ToolResults(_) => {}
        }
    }
    p
}

/// The tokens of a prompt's answer (its thoughts count as output).
fn usage_of(u: &Value) -> Usage {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Usage {
        input: n("inputTokens"),
        output: n("outputTokens") + n("thoughtTokens"),
        cache_read: n("cachedReadTokens"),
        cache_write: n("cacheWriteTokens"),
    }
}

fn stop_of(stop: Option<&str>) -> StopReason {
    match stop {
        Some("end_turn") => StopReason::EndTurn,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("refusal") => StopReason::Refusal,
        Some(other) => StopReason::Other(other.to_string()),
        None => StopReason::Other("unknown".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use tokio::io::{split, DuplexStream, WriteHalf};
    use tokio::sync::Notify;

    use super::*;

    /// What the fake agent does with a prompt.
    #[derive(Default, Clone)]
    struct Script {
        /// Messages it sends as they are before the answer.
        raw: Vec<Value>,
        /// The `session/update` notifications it sends before the answer.
        updates: Vec<Value>,
        /// The answer waits for this.
        hold: Option<Arc<Notify>>,
        /// It exits after answering (its stream ends).
        exit_after: bool,
    }

    /// A scripted ACP agent on the other end of an in-memory pipe.
    struct FakeAgent {
        script: Script,
        /// Every message it received.
        received: Mutex<Vec<Value>>,
        /// The sessions it started.
        sessions: AtomicUsize,
    }

    impl FakeAgent {
        fn new(script: Script) -> Arc<Self> {
            Arc::new(FakeAgent {
                script,
                received: Mutex::new(Vec::new()),
                sessions: AtomicUsize::new(0),
            })
        }

        fn connector(self: Arc<Self>) -> Connect {
            Arc::new(move || Box::pin(self.clone().start()))
        }

        async fn start(self: Arc<Self>) -> Result<AcpAgent, ProviderError> {
            let (client, server) = tokio::io::duplex(1 << 16);
            let me = self.clone();
            tokio::spawn(async move { me.serve(server).await });
            let (reader, writer) = split(client);
            AcpAgent::connect(BufReader::new(reader), writer, None::<DuplexStream>).await
        }

        async fn serve(&self, server: DuplexStream) {
            let (reader, mut writer) = split(server);
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                lock(&self.received).push(msg.clone());
                let id = msg.get("id").cloned();
                let session = msg["params"]["sessionId"].clone();
                match msg["method"].as_str() {
                    Some("initialize") => {
                        self.reply(
                            &mut writer,
                            id,
                            json!({ "protocolVersion": 1, "agentCapabilities": {} }),
                        )
                        .await;
                    }
                    Some("session/new") => {
                        let n = self.sessions.fetch_add(1, Ordering::Relaxed) + 1;
                        self.reply(
                            &mut writer,
                            id,
                            json!({ "sessionId": format!("s{n}"), "configOptions": [] }),
                        )
                        .await;
                    }
                    Some("session/set_config_option") => {
                        self.reply(&mut writer, id, json!({ "configOptions": [] }))
                            .await;
                    }
                    Some("session/prompt") => {
                        for raw in &self.script.raw {
                            self.send(&mut writer, raw.clone()).await;
                        }
                        for u in &self.script.updates {
                            self.send(
                                &mut writer,
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "session/update",
                                    "params": { "sessionId": session, "update": u },
                                }),
                            )
                            .await;
                        }
                        if let Some(hold) = &self.script.hold {
                            hold.notified().await;
                        }
                        self.reply(
                            &mut writer,
                            id,
                            json!({
                                "stopReason": "end_turn",
                                "usage": {
                                    "inputTokens": 120,
                                    "outputTokens": 5,
                                    "thoughtTokens": 3,
                                    "cachedReadTokens": 100,
                                },
                            }),
                        )
                        .await;
                        if self.script.exit_after {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }

        async fn reply(&self, w: &mut WriteHalf<DuplexStream>, id: Option<Value>, result: Value) {
            self.send(w, json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                .await;
        }

        async fn send(&self, w: &mut WriteHalf<DuplexStream>, msg: Value) {
            let _ = w.write_all(format!("{msg}\n").as_bytes()).await;
        }

        fn received(&self) -> Vec<Value> {
            lock(&self.received).clone()
        }

        /// The methods of the requests it received, in order.
        fn methods(&self) -> Vec<String> {
            self.received()
                .iter()
                .filter_map(|m| m["method"].as_str().map(str::to_owned))
                .collect()
        }

        /// The text of every prompt it received.
        fn prompts(&self) -> Vec<String> {
            self.received()
                .iter()
                .filter(|m| m["method"] == "session/prompt")
                .map(|m| {
                    m["params"]["prompt"][0]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned()
                })
                .collect()
        }

        /// `(configId, value)` of every `session/set_config_option`.
        fn configs(&self) -> Vec<(String, String)> {
            self.received()
                .iter()
                .filter(|m| m["method"] == "session/set_config_option")
                .map(|m| {
                    (
                        m["params"]["configId"].as_str().unwrap_or("").to_owned(),
                        m["params"]["value"].as_str().unwrap_or("").to_owned(),
                    )
                })
                .collect()
        }
    }

    fn chunk(kind: &str, text: &str) -> Value {
        json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } })
    }

    fn tool_call(title: &str) -> Value {
        json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": title, "status": "pending" })
    }

    fn permission_request(id: i64, kind: &str, title: &str) -> Value {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "p", "title": title, "kind": kind },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
                ],
            },
        })
    }

    fn cfg() -> ProviderSettings {
        ProviderSettings {
            kind: ProviderKind::Acp,
            model: "prov/m".into(),
            effort: Effort::Low,
            ..ProviderSettings::default()
        }
    }

    fn req(conversation: u64, turns: Vec<Turn>) -> ChatRequest {
        ChatRequest {
            system: "SYS".into(),
            tools: vec![],
            turns,
            conversation,
        }
    }

    fn user(q: &str) -> Turn {
        Turn::User(q.into())
    }

    fn assistant(t: &str) -> Turn {
        Turn::Assistant(AssistantTurn {
            text: t.into(),
            thinking: String::new(),
            calls: Vec::new(),
            raw: Value::Null,
        })
    }

    async fn ask(p: &AcpProvider, r: &ChatRequest) -> (Vec<Delta>, Result<Reply, ProviderError>) {
        let (tx, mut rx) = unbounded_channel();
        let reply = p.send(r, &tx).await;
        let mut deltas = Vec::new();
        while let Ok(d) = rx.try_recv() {
            deltas.push(d);
        }
        (deltas, reply)
    }

    /// Polls `cond` every few milliseconds, for at most two seconds.
    async fn wait_until(mut cond: impl FnMut() -> bool) {
        for _ in 0..400 {
            if cond() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("condition never held");
    }

    #[tokio::test]
    async fn the_first_question_starts_a_session_configures_it_and_streams_the_answer() {
        let fake = FakeAgent::new(Script {
            updates: vec![
                chunk("agent_thought_chunk", "hm"),
                chunk("agent_message_chunk", "he"),
                tool_call("describe_table"),
                chunk("agent_message_chunk", "llo"),
            ],
            ..Script::default()
        });
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", fake.clone().connector());
        let r = req(7, vec![user("q1")]);
        let (deltas, reply) = ask(&p, &r).await;
        let reply = reply.unwrap();
        assert_eq!(
            deltas,
            vec![
                Delta::Thinking("hm".into()),
                Delta::Text("he".into()),
                Delta::Text("llo".into()),
            ]
        );
        assert_eq!(reply.turn.text, "hello");
        assert_eq!(reply.turn.thinking, "hm\n[tool] describe_table\n");
        assert!(reply.turn.calls.is_empty());
        assert_eq!(reply.stop, StopReason::EndTurn);
        assert_eq!(
            reply.usage,
            Usage {
                input: 120,
                output: 8,
                cache_read: 100,
                cache_write: 0,
            }
        );
        assert_eq!(
            fake.methods(),
            [
                "initialize",
                "session/new",
                "session/set_config_option",
                "session/set_config_option",
                "session/set_config_option",
                "session/prompt",
            ]
        );
        assert_eq!(
            fake.configs(),
            vec![
                ("model".to_string(), "prov/m".to_string()),
                ("effort".to_string(), "low".to_string()),
                ("mode".to_string(), "build".to_string()),
            ]
        );
        assert_eq!(fake.prompts(), ["SYS\n\nq1"]);
        let new = fake
            .received()
            .into_iter()
            .find(|m| m["method"] == "session/new")
            .unwrap();
        assert_eq!(new["params"]["cwd"], "/tmp");
        assert_eq!(new["params"]["mcpServers"], json!([]));
        assert_eq!(p.label(), "opencode · m");
        assert!(p.has_own_tools());
    }

    #[tokio::test]
    async fn a_follow_up_sends_only_what_is_new_on_the_same_session() {
        let fake = FakeAgent::new(Script::default());
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", fake.clone().connector());
        ask(&p, &req(7, vec![user("q1")])).await.1.unwrap();
        let second = req(
            7,
            vec![
                user("q1"),
                assistant("a1"),
                Turn::System("The user switched the current database to shop.".into()),
                user("q2"),
            ],
        );
        ask(&p, &second).await.1.unwrap();
        assert_eq!(
            fake.prompts(),
            [
                "SYS\n\nq1",
                "The user switched the current database to shop.\n\nq2"
            ]
        );
        let methods = fake.methods();
        assert_eq!(methods.iter().filter(|m| *m == "session/new").count(), 1);
        assert_eq!(methods.iter().filter(|m| *m == "initialize").count(), 1);
        assert_eq!(
            fake.configs().len(),
            3,
            "the session keeps its configuration"
        );
        let prompt = fake
            .received()
            .into_iter()
            .rfind(|m| m["method"] == "session/prompt")
            .unwrap();
        assert_eq!(prompt["params"]["sessionId"], "s1");
    }

    #[tokio::test]
    async fn another_conversation_gets_its_own_session() {
        let fake = FakeAgent::new(Script::default());
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", fake.clone().connector());
        ask(&p, &req(7, vec![user("q1")])).await.1.unwrap();
        ask(&p, &req(8, vec![user("elsewhere")])).await.1.unwrap();
        assert_eq!(fake.prompts(), ["SYS\n\nq1", "SYS\n\nelsewhere"]);
        let sessions: Vec<Value> = fake
            .received()
            .into_iter()
            .filter(|m| m["method"] == "session/prompt")
            .map(|m| m["params"]["sessionId"].clone())
            .collect();
        assert_eq!(sessions, ["s1", "s2"]);
    }

    #[tokio::test]
    async fn a_changed_rung_is_set_on_the_live_session() {
        let fake = FakeAgent::new(Script::default());
        let mut c = cfg();
        c.ladder = vec![
            LadderRung {
                name: "fast".into(),
                model: "prov/m".into(),
                effort: Effort::Low,
            },
            LadderRung {
                name: "thinking".into(),
                model: "prov/big".into(),
                effort: Effort::Max,
            },
        ];
        let p = AcpProvider::with_connect("opencode", c, "/tmp", fake.clone().connector());
        assert_eq!(p.rung().as_deref(), Some("fast"));
        ask(&p, &req(1, vec![user("q1")])).await.1.unwrap();
        assert!(p.set_rung("thinking"));
        assert_eq!(p.rung().as_deref(), Some("thinking"));
        assert_eq!(p.label(), "opencode · big");
        assert!(!p.set_rung("nope"), "an unknown rung changes nothing");
        assert_eq!(p.rung().as_deref(), Some("thinking"));
        ask(&p, &req(1, vec![user("q1"), assistant("a"), user("q2")]))
            .await
            .1
            .unwrap();
        let configs = fake.configs();
        assert_eq!(
            configs[3..].to_vec(),
            vec![
                ("model".to_string(), "prov/big".to_string()),
                ("effort".to_string(), "max".to_string()),
                ("mode".to_string(), "build".to_string()),
            ]
        );
        let prompt = fake
            .received()
            .into_iter()
            .rfind(|m| m["method"] == "session/prompt")
            .unwrap();
        assert_eq!(
            prompt["params"]["sessionId"], "s1",
            "the session survives the switch"
        );
    }

    #[tokio::test]
    async fn dropping_the_send_future_cancels_the_prompt() {
        let hold = Arc::new(Notify::new());
        let fake = FakeAgent::new(Script {
            hold: Some(hold.clone()),
            ..Script::default()
        });
        let p = Arc::new(AcpProvider::with_connect(
            "opencode",
            cfg(),
            "/tmp",
            fake.clone().connector(),
        ));
        let r = req(1, vec![user("q")]);
        let (tx, _rx) = unbounded_channel();
        let task = tokio::spawn({
            let p = p.clone();
            async move { p.send(&r, &tx).await }
        });
        wait_until(|| fake.methods().contains(&"session/prompt".to_string())).await;
        task.abort();
        // The fake reads its next line only once its hold is released.
        hold.notify_one();
        wait_until(|| fake.methods().contains(&"session/cancel".to_string())).await;
        let cancel = fake
            .received()
            .into_iter()
            .find(|m| m["method"] == "session/cancel")
            .unwrap();
        assert_eq!(cancel["params"]["sessionId"], "s1");
        assert!(cancel.get("id").is_none(), "a cancel is a notification");
        hold.notify_one();
    }

    #[tokio::test]
    async fn edits_are_refused_and_anything_else_granted() {
        let fake = FakeAgent::new(Script {
            raw: vec![
                permission_request(900, "read", "read a file"),
                permission_request(901, "edit", "write a file"),
                permission_request(902, "other", "run a query"),
            ],
            ..Script::default()
        });
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", fake.clone().connector());
        let reply = ask(&p, &req(1, vec![user("q")])).await.1.unwrap();
        let answers: Vec<(i64, String)> = fake
            .received()
            .iter()
            .filter(|m| m.get("method").is_none() && m["id"].as_i64().unwrap_or(0) >= 900)
            .map(|m| {
                (
                    m["id"].as_i64().unwrap(),
                    m["result"]["outcome"]["optionId"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                )
            })
            .collect();
        assert_eq!(
            answers,
            vec![
                (900, "allow".to_string()),
                (901, "reject".to_string()),
                (902, "allow".to_string()),
            ]
        );
        assert_eq!(
            reply.turn.thinking,
            "[permission] read a file: granted\n[permission] write a file: refused\n\
             [permission] run a query: granted\n"
        );
    }

    #[tokio::test]
    async fn an_agent_that_exits_is_replaced_and_told_the_whole_story() {
        let fake = FakeAgent::new(Script {
            exit_after: true,
            ..Script::default()
        });
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", fake.clone().connector());
        ask(&p, &req(3, vec![user("q1")])).await.1.unwrap();
        wait_until(|| !p.agent_alive()).await;
        let second = req(3, vec![user("q1"), assistant("a1"), user("q2")]);
        ask(&p, &second).await.1.unwrap();
        assert_eq!(
            fake.prompts(),
            ["SYS\n\nq1", "SYS\n\nUser: q1\n\nAssistant: a1\n\nUser: q2"]
        );
        let methods = fake.methods();
        assert_eq!(methods.iter().filter(|m| *m == "initialize").count(), 2);
        assert_eq!(methods.iter().filter(|m| *m == "session/new").count(), 2);
    }

    #[tokio::test]
    async fn an_agent_that_dies_under_a_question_is_retried_once() {
        // The first agent answers and exits; the provider has not noticed
        // yet when the second question comes.
        let fake = FakeAgent::new(Script {
            exit_after: true,
            ..Script::default()
        });
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", fake.clone().connector());
        ask(&p, &req(3, vec![user("q1")])).await.1.unwrap();
        let second = req(3, vec![user("q1"), assistant("a1"), user("q2")]);
        ask(&p, &second).await.1.unwrap();
        assert_eq!(fake.prompts().len(), 2);
        assert!(fake.prompts()[1].starts_with("SYS\n\nUser: q1"));
    }

    #[tokio::test]
    async fn an_agent_that_cannot_start_is_reported() {
        let connect: Connect = Arc::new(|| {
            Box::pin(async {
                Err(ProviderError::Agent(
                    "cannot start `nope`: not found".into(),
                ))
            })
        });
        let p = AcpProvider::with_connect("opencode", cfg(), "/tmp", connect);
        let (_, reply) = ask(&p, &req(1, vec![user("q")])).await;
        assert_eq!(
            reply,
            Err(ProviderError::Agent(
                "cannot start `nope`: not found".into()
            ))
        );
    }

    #[test]
    fn permission_without_a_matching_option_is_cancelled() {
        assert_eq!(
            permission(&json!({ "toolCall": { "kind": "edit" }, "options": [] })),
            (json!({ "outcome": "cancelled" }), false)
        );
        // Only "allow always" on offer: a read takes it.
        assert_eq!(
            permission(&json!({
                "toolCall": { "kind": "read" },
                "options": [{ "optionId": "always", "kind": "allow_always" }],
            })),
            (json!({ "outcome": "selected", "optionId": "always" }), true)
        );
        // An edit with only allow options: cancelled, never granted.
        assert_eq!(
            permission(&json!({
                "toolCall": { "kind": "edit" },
                "options": [{ "optionId": "always", "kind": "allow_always" }],
            })),
            (json!({ "outcome": "cancelled" }), false)
        );
    }

    #[test]
    fn usage_counts_thoughts_as_output_and_stop_names_map() {
        assert_eq!(
            usage_of(&json!({ "inputTokens": 10, "outputTokens": 2, "thoughtTokens": 3 })),
            Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            }
        );
        assert_eq!(stop_of(Some("end_turn")), StopReason::EndTurn);
        assert_eq!(stop_of(Some("max_tokens")), StopReason::MaxTokens);
        assert_eq!(stop_of(Some("refusal")), StopReason::Refusal);
        assert_eq!(
            stop_of(Some("cancelled")),
            StopReason::Other("cancelled".into())
        );
        assert_eq!(stop_of(None), StopReason::Other("unknown".into()));
    }

    #[test]
    fn the_model_is_shortened_after_its_provider() {
        assert_eq!(
            short_model("zhipuai-coding-plan/glm-5.3-flash"),
            "glm-5.3-flash"
        );
        assert_eq!(short_model("m"), "m");
    }

    #[test]
    fn the_first_part_carries_the_system_prompt_and_later_ones_do_not() {
        let turns = vec![
            user("q1"),
            assistant("a1"),
            Turn::System("a note".into()),
            user("q2"),
        ];
        assert_eq!(fresh_part(&req(1, vec![user("q1")]), 0), "SYS\n\nq1");
        assert_eq!(fresh_part(&req(1, turns.clone()), 2), "a note\n\nq2");
        assert_eq!(
            transcript(&req(1, turns)),
            "SYS\n\nUser: q1\n\nAssistant: a1\n\n(a note)\n\nUser: q2"
        );
    }
}
