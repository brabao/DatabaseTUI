//! The agent loop: one tokio task per user question. It asks the
//! [`Provider`], forwards what it streams, and turns every tool call into an
//! [`AppEvent::Agent`] the app answers; it never touches the database or the
//! UI itself.

use std::fmt;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::provider::{ChatRequest, Provider};
use super::tools::specs;
use super::types::{
    AssistantTurn, Delta, ProviderError, StopReason, ToolCall, ToolOutput, Turn, Usage,
};
use crate::app::event::AppEvent;

/// Identifies a conversation among the app's.
pub type ConversationId = u64;

/// Where the answer to one [`AgentEvent::ToolCall`] goes. Clones share it;
/// only the first [`ToolReply::send`] is delivered.
#[derive(Clone)]
pub struct ToolReply(Arc<Mutex<Option<oneshot::Sender<ToolOutput>>>>);

impl ToolReply {
    /// A reply that answers through `tx`.
    pub fn new(tx: oneshot::Sender<ToolOutput>) -> ToolReply {
        ToolReply(Arc::new(Mutex::new(Some(tx))))
    }

    /// Sends `output`, once: later calls do nothing, nor does a call made
    /// after the agent gave up.
    pub fn send(&self, output: ToolOutput) {
        let tx = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(tx) = tx {
            let _ = tx.send(output);
        }
    }
}

impl fmt::Debug for ToolReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolReply").finish_non_exhaustive()
    }
}

/// What the agent task reports to the app.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// A fragment of the reply being streamed.
    Delta(Delta),
    /// A complete assistant message (after its deltas).
    Assistant(AssistantTurn),
    /// The model wants this tool run; the answer goes to `reply`. A reply
    /// dropped without an answer counts as a cancelled call.
    ToolCall {
        /// The call to run.
        call: ToolCall,
        /// Where the result goes.
        reply: ToolReply,
    },
    /// The results of all the calls of the last assistant message, as they
    /// are appended to the history.
    ToolResults(Vec<ToolOutput>),
    /// The question was answered.
    Finished {
        /// Why the model stopped.
        stop: StopReason,
        /// Tokens used by the whole question.
        usage: Usage,
    },
    /// The step limit was reached; the model is not asked again.
    StepLimit {
        /// Tokens used by the whole question.
        usage: Usage,
    },
    /// The provider failed.
    Failed {
        /// What went wrong.
        error: ProviderError,
        /// Tokens used until the failure.
        usage: Usage,
    },
}

/// Everything one question needs.
pub struct TurnSpec {
    /// The model to ask.
    pub provider: Arc<dyn Provider>,
    /// The system prompt.
    pub system: String,
    /// The history, already ending with the new user turn (and the mode
    /// change note, if any).
    pub history: Vec<Turn>,
    /// Maximum number of tool calls for this question.
    pub max_steps: usize,
    /// Which conversation the question belongs to (see
    /// [`ChatRequest::conversation`]).
    pub conversation: u64,
}

/// Runs the agent loop for one question on `rt`. Only
/// [`JoinHandle::abort`] stops the task: dropping the handle detaches it and
/// the loop keeps asking the provider. Events already queued in `events`
/// before an abort are still delivered, so the app must ignore events of
/// conversations (or questions) it no longer waits for.
pub fn spawn_turn(
    rt: &Handle,
    id: ConversationId,
    spec: TurnSpec,
    events: Sender<AppEvent>,
) -> JoinHandle<()> {
    rt.spawn(async move {
        let emit = |ev: AgentEvent| events.send(AppEvent::Agent(id, ev)).is_ok();
        run(spec, emit).await;
    })
}

async fn run(spec: TurnSpec, emit: impl Fn(AgentEvent) -> bool) {
    let TurnSpec {
        provider,
        system,
        mut history,
        max_steps,
        conversation,
    } = spec;
    let tools = specs();
    let mut usage = Usage::default();
    let mut steps = 0usize;
    loop {
        let req = ChatRequest {
            system: system.clone(),
            tools: tools.clone(),
            turns: history.clone(),
            conversation,
        };
        let (dtx, mut drx) = unbounded_channel();
        let result = {
            let send = provider.send(&req, &dtx);
            tokio::pin!(send);
            loop {
                tokio::select! {
                    r = &mut send => break r,
                    Some(d) = drx.recv() => {
                        if !emit(AgentEvent::Delta(d)) {
                            return;
                        }
                    }
                }
            }
        };
        while let Ok(d) = drx.try_recv() {
            if !emit(AgentEvent::Delta(d)) {
                return;
            }
        }
        let reply = match result {
            Ok(r) => r,
            Err(error) => {
                emit(AgentEvent::Failed { error, usage });
                return;
            }
        };
        usage += reply.usage;
        let turn = reply.turn;
        if !emit(AgentEvent::Assistant(turn.clone())) {
            return;
        }
        if turn.calls.is_empty() {
            emit(AgentEvent::Finished {
                stop: reply.stop,
                usage,
            });
            return;
        }
        let mut outputs = Vec::with_capacity(turn.calls.len());
        for call in &turn.calls {
            let (tx, rx) = oneshot::channel();
            let ev = AgentEvent::ToolCall {
                call: call.clone(),
                reply: ToolReply::new(tx),
            };
            if !emit(ev) {
                return;
            }
            outputs.push(rx.await.unwrap_or_else(|_| ToolOutput {
                call_id: call.id.clone(),
                content: "cancelled".to_string(),
                is_error: true,
            }));
        }
        steps += turn.calls.len();
        if !emit(AgentEvent::ToolResults(outputs.clone())) {
            return;
        }
        history.push(Turn::Assistant(turn));
        history.push(Turn::ToolResults(outputs));
        if steps >= max_steps {
            emit(AgentEvent::StepLimit { usage });
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    use serde_json::json;
    use tokio::sync::Notify;

    use super::*;
    use crate::ai::testing::{call, text, FakeProvider, FakeStep};
    use crate::ai::types::Reply;

    fn spec(fake: &Arc<FakeProvider>, max_steps: usize) -> TurnSpec {
        TurnSpec {
            provider: fake.clone(),
            system: "sys".into(),
            history: vec![Turn::User("q".into())],
            max_steps,
            conversation: 7,
        }
    }

    async fn next(rx: &Receiver<AppEvent>) -> AgentEvent {
        for _ in 0..5000 {
            match rx.try_recv() {
                Ok(AppEvent::Agent(7, ev)) => return ev,
                Ok(other) => panic!("{other:?}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
            }
        }
        panic!("no event");
    }

    fn out(id: &str) -> ToolOutput {
        ToolOutput {
            call_id: id.into(),
            content: "x".into(),
            is_error: false,
        }
    }

    fn two_calls() -> Reply {
        let mut r = call("a", "run_sql", json!({"sql": "select 1"}));
        r.turn.calls.push(ToolCall {
            id: "b".into(),
            name: "run_sql".into(),
            input: json!({"sql": "select 2"}),
        });
        r
    }

    #[tokio::test]
    async fn answers_without_tools() {
        let fake = FakeProvider::new(vec![FakeStep::Reply(text("oi"))]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(t) if t.text == "oi"));
        assert!(matches!(
            next(&rx).await,
            AgentEvent::Finished {
                stop: StopReason::EndTurn,
                ..
            }
        ));
        let reqs = fake.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].system, "sys");
        assert_eq!(reqs[0].tools.len(), 5);
        assert_eq!(reqs[0].turns, vec![Turn::User("q".into())]);
    }

    #[tokio::test]
    async fn forwards_deltas_before_the_assistant() {
        let fake = FakeProvider::new(vec![FakeStep::Deltas(
            vec![Delta::Text("o".into()), Delta::Text("i".into())],
            text("oi"),
        )]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        assert!(matches!(next(&rx).await, AgentEvent::Delta(Delta::Text(t)) if t == "o"));
        assert!(matches!(next(&rx).await, AgentEvent::Delta(Delta::Text(t)) if t == "i"));
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(_)));
    }

    #[tokio::test]
    async fn runs_a_tool_and_asks_again() {
        let fake = FakeProvider::new(vec![
            FakeStep::Reply(call("t1", "run_sql", json!({"sql": "select 1"}))),
            FakeStep::Reply(text("1")),
        ]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(_)));
        let AgentEvent::ToolCall { call, reply } = next(&rx).await else {
            panic!("expected a tool call");
        };
        assert_eq!(call.id, "t1");
        reply.send(out("t1"));
        assert!(matches!(next(&rx).await, AgentEvent::ToolResults(r) if r == vec![out("t1")]));
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(t) if t.text == "1"));
        assert!(matches!(next(&rx).await, AgentEvent::Finished { .. }));
        let reqs = fake.requests();
        assert_eq!(reqs.len(), 2);
        let turns = &reqs[1].turns;
        assert_eq!(turns.len(), 3);
        assert!(matches!(&turns[1], Turn::Assistant(_)));
        assert_eq!(turns[2], Turn::ToolResults(vec![out("t1")]));
    }

    #[tokio::test]
    async fn parallel_calls_are_answered_in_order_and_sent_together() {
        let fake = FakeProvider::new(vec![
            FakeStep::Reply(two_calls()),
            FakeStep::Reply(text("k")),
        ]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(_)));
        for id in ["a", "b"] {
            let AgentEvent::ToolCall { call, reply } = next(&rx).await else {
                panic!("expected a tool call");
            };
            assert_eq!(call.id, id);
            reply.send(out(id));
        }
        assert!(
            matches!(next(&rx).await, AgentEvent::ToolResults(r) if r == vec![out("a"), out("b")])
        );
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(_)));
    }

    #[tokio::test]
    async fn step_limit_stops_the_loop() {
        let fake = FakeProvider::new(vec![
            FakeStep::Reply(call("a", "run_sql", json!({"sql": "1"}))),
            FakeStep::Reply(call("b", "run_sql", json!({"sql": "2"}))),
            FakeStep::Reply(call("c", "run_sql", json!({"sql": "3"}))),
        ]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 2), tx);
        for id in ["a", "b"] {
            assert!(matches!(next(&rx).await, AgentEvent::Assistant(_)));
            let AgentEvent::ToolCall { reply, .. } = next(&rx).await else {
                panic!("expected a tool call");
            };
            reply.send(out(id));
            assert!(matches!(next(&rx).await, AgentEvent::ToolResults(_)));
        }
        assert!(matches!(next(&rx).await, AgentEvent::StepLimit { .. }));
        assert_eq!(fake.requests().len(), 2);
    }

    #[tokio::test]
    async fn provider_error_is_reported() {
        let fake = FakeProvider::new(vec![FakeStep::Error(ProviderError::Overloaded)]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        assert!(matches!(
            next(&rx).await,
            AgentEvent::Failed {
                error: ProviderError::Overloaded,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn dropped_reply_counts_as_cancelled() {
        let fake = FakeProvider::new(vec![
            FakeStep::Reply(call("t1", "run_sql", json!({"sql": "1"}))),
            FakeStep::Reply(text("k")),
        ]);
        let (tx, rx) = channel();
        spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        assert!(matches!(next(&rx).await, AgentEvent::Assistant(_)));
        let ev = next(&rx).await;
        drop(ev);
        let AgentEvent::ToolResults(r) = next(&rx).await else {
            panic!("expected results");
        };
        assert_eq!(r.len(), 1);
        assert!(r[0].is_error);
        assert_eq!(r[0].call_id, "t1");
        assert_eq!(r[0].content, "cancelled");
    }

    #[tokio::test]
    async fn abort_stops_quietly() {
        let notify = Arc::new(Notify::new());
        let fake = FakeProvider::new(vec![FakeStep::Hold(notify.clone(), text("late"))]);
        let (tx, rx) = channel();
        let handle = spawn_turn(&Handle::current(), 7, spec(&fake, 5), tx);
        tokio::time::sleep(Duration::from_millis(20)).await;
        handle.abort();
        notify.notify_one();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(rx.try_recv().is_err());
    }
}
