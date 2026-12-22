//! A scripted [`Provider`] for tests: it answers a fixed list of steps in
//! order and records every request it receives.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Notify;

use super::provider::{ChatRequest, Provider, ProviderFactory};
use super::types::{AssistantTurn, Delta, ProviderError, Reply, StopReason, ToolCall, Usage};
use crate::config::settings::{LadderRung, ProviderSettings};
use crate::secrets::Secret;

/// One scripted answer.
#[derive(Debug, Clone)]
pub enum FakeStep {
    /// Answer right away.
    Reply(Reply),
    /// Emit the deltas, then answer.
    Deltas(Vec<Delta>, Reply),
    /// Fail.
    Error(ProviderError),
    /// Wait for `notify_one`, then answer.
    Hold(Arc<Notify>, Reply),
}

/// A provider that plays a script.
#[derive(Debug)]
pub struct FakeProvider {
    script: Mutex<VecDeque<FakeStep>>,
    requests: Mutex<Vec<ChatRequest>>,
    /// Whether it stands for an agent with tools of its own
    /// ([`Provider::has_own_tools`]).
    own_tools: AtomicBool,
    /// Its ladder and the index of its step in use, if any.
    ladder: Mutex<(Vec<LadderRung>, Option<usize>)>,
}

impl FakeProvider {
    /// A fake that answers `script` in order.
    pub fn new(script: Vec<FakeStep>) -> Arc<Self> {
        Arc::new(FakeProvider {
            script: Mutex::new(script.into()),
            requests: Mutex::new(Vec::new()),
            own_tools: AtomicBool::new(false),
            ladder: Mutex::new((Vec::new(), None)),
        })
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<ChatRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Makes it an agent with tools of its own (an ACP provider).
    pub fn set_own_tools(&self, yes: bool) {
        self.own_tools.store(yes, Ordering::Relaxed);
    }

    /// Gives it a ladder; its step in use is the first one whose model and
    /// effort are the ones asked for, else none.
    pub fn set_ladder(&self, rungs: Vec<LadderRung>) {
        *self.ladder.lock().unwrap_or_else(|e| e.into_inner()) = (rungs, None);
    }

    /// The name of its step in use.
    pub fn current_rung(&self) -> Option<String> {
        let (rungs, step) = &*self.ladder.lock().unwrap_or_else(|e| e.into_inner());
        step.and_then(|i| rungs.get(i)).map(|r| r.name.clone())
    }
}

#[async_trait]
impl Provider for FakeProvider {
    fn label(&self) -> String {
        let (rungs, step) = &*self.ladder.lock().unwrap_or_else(|e| e.into_inner());
        match step.and_then(|i| rungs.get(i)) {
            Some(r) => format!("fake · {}", r.model),
            None => "fake".to_string(),
        }
    }

    /// The ladder it was given.
    fn ladder(&self) -> Vec<LadderRung> {
        self.ladder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .clone()
    }

    /// The name of its step in use.
    fn rung(&self) -> Option<String> {
        self.current_rung()
    }

    /// Steps to the rung named `name`.
    fn set_rung(&self, name: &str) -> bool {
        let mut ladder = self.ladder.lock().unwrap_or_else(|e| e.into_inner());
        match ladder.0.iter().position(|r| r.name == name) {
            Some(i) => {
                ladder.1 = Some(i);
                true
            }
            None => false,
        }
    }

    /// Whether it was made an agent with tools of its own.
    fn has_own_tools(&self) -> bool {
        self.own_tools.load(Ordering::Relaxed)
    }

    async fn send(
        &self,
        req: &ChatRequest,
        deltas: &UnboundedSender<Delta>,
    ) -> Result<Reply, ProviderError> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(req.clone());
        let step = self
            .script
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front();
        match step {
            None => Err(ProviderError::Protocol("script exhausted".to_string())),
            Some(FakeStep::Reply(r)) => Ok(r),
            Some(FakeStep::Deltas(ds, r)) => {
                for d in ds {
                    let _ = deltas.send(d);
                }
                Ok(r)
            }
            Some(FakeStep::Error(e)) => Err(e),
            Some(FakeStep::Hold(n, r)) => {
                n.notified().await;
                Ok(r)
            }
        }
    }
}

/// A [`ProviderFactory`] that always hands out the same fake.
pub struct FakeFactory(pub Arc<FakeProvider>);

impl ProviderFactory for FakeFactory {
    fn make(&self, _name: &str, _cfg: &ProviderSettings, _key: Secret) -> Arc<dyn Provider> {
        self.0.clone()
    }
}

/// A plain text reply that ends the turn.
pub fn text(t: &str) -> Reply {
    Reply {
        turn: AssistantTurn {
            text: t.to_string(),
            thinking: String::new(),
            calls: Vec::new(),
            raw: json!([{ "type": "text", "text": t }]),
        },
        stop: StopReason::EndTurn,
        usage: Usage::default(),
    }
}

/// A reply with one tool call (`StopReason::ToolUse`).
pub fn call(id: &str, name: &str, input: Value) -> Reply {
    Reply {
        turn: AssistantTurn {
            text: String::new(),
            thinking: String::new(),
            calls: vec![ToolCall {
                id: id.to_string(),
                name: name.to_string(),
                input: input.clone(),
            }],
            raw: json!([{ "type": "tool_use", "id": id, "name": name, "input": input }]),
        },
        stop: StopReason::ToolUse,
        usage: Usage::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::Turn;
    use std::time::Duration;
    use tokio::sync::mpsc::unbounded_channel;

    fn req(msg: &str) -> ChatRequest {
        ChatRequest {
            system: "sys".into(),
            tools: vec![],
            turns: vec![Turn::User(msg.into())],
            conversation: 0,
        }
    }

    #[tokio::test]
    async fn answers_in_order_and_records_requests() {
        let fake = FakeProvider::new(vec![
            FakeStep::Reply(text("one")),
            FakeStep::Reply(call("c1", "run_sql", json!({"sql": "select 1"}))),
        ]);
        let (tx, _rx) = unbounded_channel();
        let a = fake.send(&req("a"), &tx).await.unwrap();
        assert_eq!(a.turn.text, "one");
        assert_eq!(a.stop, StopReason::EndTurn);
        let b = fake.send(&req("b"), &tx).await.unwrap();
        assert_eq!(b.stop, StopReason::ToolUse);
        assert_eq!(b.turn.calls[0].id, "c1");
        assert_eq!(fake.requests(), vec![req("a"), req("b")]);
    }

    #[tokio::test]
    async fn emits_deltas_before_the_reply() {
        let fake = FakeProvider::new(vec![FakeStep::Deltas(
            vec![Delta::Thinking("hm".into()), Delta::Text("he".into())],
            text("hello"),
        )]);
        let (tx, mut rx) = unbounded_channel();
        let r = fake.send(&req("a"), &tx).await.unwrap();
        assert_eq!(r.turn.text, "hello");
        assert_eq!(rx.try_recv().unwrap(), Delta::Thinking("hm".into()));
        assert_eq!(rx.try_recv().unwrap(), Delta::Text("he".into()));
    }

    #[tokio::test]
    async fn error_step_fails() {
        let fake = FakeProvider::new(vec![FakeStep::Error(ProviderError::Auth)]);
        let (tx, _rx) = unbounded_channel();
        assert_eq!(fake.send(&req("a"), &tx).await, Err(ProviderError::Auth));
    }

    #[tokio::test]
    async fn hold_waits_for_notify() {
        let n = Arc::new(Notify::new());
        let fake = FakeProvider::new(vec![FakeStep::Hold(n.clone(), text("late"))]);
        let (tx, _rx) = unbounded_channel();
        let r = req("a");
        let mut fut = Box::pin(fake.send(&r, &tx));
        let early = tokio::time::timeout(Duration::from_millis(50), &mut fut).await;
        assert!(early.is_err(), "must not answer before notify");
        n.notify_one();
        let done = tokio::time::timeout(Duration::from_secs(2), fut)
            .await
            .unwrap();
        assert_eq!(done.unwrap().turn.text, "late");
    }

    #[tokio::test]
    async fn exhausted_script_is_a_protocol_error() {
        let fake = FakeProvider::new(vec![]);
        let (tx, _rx) = unbounded_channel();
        assert_eq!(
            fake.send(&req("a"), &tx).await,
            Err(ProviderError::Protocol("script exhausted".into()))
        );
    }

    #[test]
    fn factory_returns_the_fake() {
        let fake = FakeProvider::new(vec![]);
        let p = FakeFactory(fake).make(
            "anthropic",
            &ProviderSettings::default(),
            Secret::new("k".into()),
        );
        assert_eq!(p.label(), "fake");
    }
}
