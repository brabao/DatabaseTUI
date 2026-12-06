//! Flows of the AI tab: the conversation of each editor tab, driven with a
//! scripted provider ([`FakeFactory`]); no test talks to a real API.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::ai::conversation::{Item, Status};
use databasetui::ai::provider::{Provider, ProviderFactory};
use databasetui::ai::testing::{call, text, FakeFactory, FakeProvider, FakeStep};
use databasetui::ai::types::{Delta, ProviderError, StopReason, Turn};
use databasetui::app::layout::{BottomTab, Focus};
use databasetui::app::App;
use databasetui::config::settings::ProviderSettings;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::secrets::Secret;
use serde_json::json;
use tokio::sync::Notify;

use common::app::{TestApp, TIMEOUT};

/// An app whose AI tab answers with `script`, with an API key, the fixture
/// connection picked and the AI tab focused.
fn ai_app(script: Vec<FakeStep>) -> (TestApp, Arc<FakeProvider>) {
    let mut t = TestApp::new();
    let fake = FakeProvider::new(script);
    t.app
        .set_provider_factory(Arc::new(FakeFactory(fake.clone())));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    alt5(&mut t);
    (t, fake)
}

fn alt5(t: &mut TestApp) {
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
}

fn ask(t: &mut TestApp, question: &str) {
    t.type_str(question);
    t.plain(KeyCode::Enter);
}

/// The conversation's status once its question is over.
fn done(app: &App) -> bool {
    app.ai_conversation()
        .is_some_and(|c| matches!(c.status, Status::Idle | Status::Failed(_)))
}

/// The kinds of the conversation's turns, in order.
fn turn_kinds(app: &App) -> Vec<&'static str> {
    app.ai_conversation()
        .map(|c| {
            c.turns
                .iter()
                .map(|t| match t {
                    Turn::User(_) => "user",
                    Turn::Assistant(_) => "assistant",
                    Turn::ToolResults(_) => "results",
                    Turn::System(_) => "system",
                })
                .collect()
        })
        .unwrap_or_default()
}

fn status_is(app: &App, msg: &str) -> bool {
    app.status_message().is_some_and(|(m, _)| m == msg)
}

#[test]
fn alt5_opens_the_ai_tab_and_asks_for_a_connection() {
    let mut t = TestApp::new();
    alt5(&mut t);
    assert_eq!(t.app.focus(), Focus::Bottom);
    assert_eq!(t.app.visibility().bottom, Some(BottomTab::Ai));
    let screen = t.screen();
    let hint = trf(Msg::AiNoConnection, &[("key", &"F6")]);
    assert!(screen.contains(&hint), "{screen}");
    // Asking without a connection says so and keeps the question.
    t.app.set_ai_env_key(Some("test-key".into()));
    ask(&mut t, "oi");
    assert!(status_is(&t.app, &hint));
    assert!(t.app.ai_conversation().is_none());
    assert!(t.screen().contains("oi"));
    // Alt+5 again with the tab focused hides the dock.
    alt5(&mut t);
    assert_eq!(t.app.visibility().bottom, None);
}

#[test]
fn no_key_and_invalid_config_are_explained() {
    let (mut t, fake) = ai_app(vec![]);
    t.app.set_ai_env_key(None);
    ask(&mut t, "oi");
    assert!(status_is(&t.app, tr(Msg::AiNoKey)));
    assert!(fake.requests().is_empty());

    let mut t = TestApp::with_settings(|s| s.ai.provider = "nada".into());
    let fake = FakeProvider::new(vec![]);
    t.app
        .set_provider_factory(Arc::new(FakeFactory(fake.clone())));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    alt5(&mut t);
    ask(&mut t, "oi");
    assert!(status_is(
        &t.app,
        &trf(Msg::AiConfigInvalid, &[("name", &"nada")])
    ));
    assert!(t.app.ai_conversation().is_none());
    assert!(fake.requests().is_empty());
}

#[test]
fn question_and_streamed_answer() {
    let (mut t, fake) = ai_app(vec![FakeStep::Deltas(
        vec![Delta::Text("Ol".into()), Delta::Text("á".into())],
        text("Olá"),
    )]);
    ask(&mut t, "quantos clientes?");
    t.pump_until("the answer", TIMEOUT, done);
    assert_eq!(turn_kinds(&t.app), ["user", "assistant"]);
    let conv = t.app.ai_conversation().unwrap();
    assert_eq!(conv.status, Status::Idle);
    assert!(conv.items.contains(&Item::Text("Olá".into())));
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].turns, vec![Turn::User("quantos clientes?".into())]);
    assert!(reqs[0].system.contains("SQLite"));
    insta::assert_snapshot!(t.screen());
}

#[test]
fn busy_refuses_a_second_question() {
    let hold = Arc::new(Notify::new());
    let (mut t, fake) = ai_app(vec![FakeStep::Hold(hold.clone(), text("um"))]);
    ask(&mut t, "primeira");
    t.pump_for(Duration::from_millis(50));
    ask(&mut t, "segunda");
    assert!(status_is(&t.app, &trf(Msg::AiBusy, &[("key", &"F9")])));
    assert_eq!(turn_kinds(&t.app), ["user"]);
    // The refused question stays in the input line.
    assert!(t.screen().contains("segunda"));
    hold.notify_one();
    t.pump_until("the answer", TIMEOUT, done);
    assert_eq!(turn_kinds(&t.app), ["user", "assistant"]);
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn failure_keeps_history_clean_and_next_question_works() {
    let (mut t, fake) = ai_app(vec![
        FakeStep::Error(ProviderError::Network("caiu".into())),
        FakeStep::Reply(text("ok")),
    ]);
    ask(&mut t, "primeira");
    t.pump_until("the failure", TIMEOUT, done);
    let conv = t.app.ai_conversation().unwrap();
    let error = ProviderError::Network("caiu".into()).localized();
    assert_eq!(conv.status, Status::Failed(error.clone()));
    assert_eq!(turn_kinds(&t.app), ["user"]);
    assert!(t.screen().contains("caiu"));

    ask(&mut t, "segunda");
    t.pump_until("the answer", TIMEOUT, done);
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[1].turns,
        vec![Turn::User("primeira".into()), Turn::User("segunda".into())]
    );
    assert_eq!(turn_kinds(&t.app), ["user", "user", "assistant"]);
    assert_eq!(t.app.ai_conversation().unwrap().status, Status::Idle);
    assert!(t.screen().contains("ok"));
}

#[test]
fn partial_answer_is_marked_interrupted_and_kept_out_of_history() {
    let hold = Arc::new(Notify::new());
    let (mut t, _fake) = ai_app(vec![FakeStep::Hold(hold, text("tarde"))]);
    ask(&mut t, "pergunta");
    t.pump_for(Duration::from_millis(50));
    // A fragment as the agent would stream it, then the cancel.
    let id = t.app.ai_question_id().unwrap();
    t.send(databasetui::app::event::AppEvent::Agent(
        id,
        databasetui::ai::agent::AgentEvent::Delta(Delta::Text("meia resp".into())),
    ));
    t.plain(KeyCode::F(9));
    let conv = t.app.ai_conversation().unwrap();
    assert_eq!(conv.status, Status::Idle);
    assert_eq!(turn_kinds(&t.app), ["user"]);
    let n = conv.items.len();
    assert_eq!(conv.items[n - 2], Item::Text("meia resp".into()));
    assert_eq!(conv.items[n - 1], Item::Notice(Msg::AiInterrupted));
}

#[test]
fn cancel_closes_pending_calls() {
    let (mut t, fake) = ai_app(vec![FakeStep::Reply(call(
        "c1",
        "run_sql",
        json!({"sql": "select count(*) from customers"}),
    ))]);
    ask(&mut t, "conte");
    t.pump_until("the call", TIMEOUT, |a| {
        a.ai_conversation()
            .is_some_and(|c| matches!(c.turns.last(), Some(Turn::Assistant(_))))
    });
    t.plain(KeyCode::F(9));
    let conv = t.app.ai_conversation().unwrap();
    let Some(Turn::ToolResults(outs)) = conv.turns.last() else {
        panic!("{:?}", conv.turns);
    };
    assert_eq!(outs.len(), 1);
    assert_eq!(outs[0].call_id, "c1");
    assert!(outs[0].is_error);
    assert_eq!(outs[0].content, "cancelled by the user");
    assert_eq!(conv.status, Status::Idle);
    // Late events of the aborted question are ignored.
    t.pump_for(Duration::from_millis(100));
    assert_eq!(turn_kinds(&t.app), ["user", "assistant", "results"]);
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn tools_are_not_available_yet() {
    let (mut t, fake) = ai_app(vec![
        FakeStep::Reply(call("c1", "run_sql", json!({"sql": "select 1"}))),
        FakeStep::Reply(text("sem ferramentas")),
    ]);
    ask(&mut t, "rode");
    t.pump_until("the answer", TIMEOUT, done);
    assert_eq!(
        turn_kinds(&t.app),
        ["user", "assistant", "results", "assistant"]
    );
    let reqs = fake.requests();
    let Turn::ToolResults(outs) = &reqs[1].turns[2] else {
        panic!("{:?}", reqs[1].turns);
    };
    assert!(outs[0].is_error);
    assert_eq!(outs[0].content, "not available");
    let conv = t.app.ai_conversation().unwrap();
    assert!(conv
        .items
        .iter()
        .any(|i| matches!(i, Item::Call(c) if c.sql_or_name == "select 1")));
    assert!(t.screen().contains("▸ select 1"));
}

#[test]
fn closing_the_tab_drops_the_conversation() {
    let hold = Arc::new(Notify::new());
    let (mut t, _fake) = ai_app(vec![FakeStep::Hold(hold.clone(), text("tarde"))]);
    ask(&mut t, "pergunta");
    t.pump_for(Duration::from_millis(50));
    assert!(t.app.ai_conversation().is_some());
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(t.app.ai_conversation().is_none());
    hold.notify_one();
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.ai_conversation().is_none());
    t.screen();
}

#[test]
fn switching_connection_starts_a_new_conversation() {
    let mut t = TestApp::with_connections_toml(
        "[[connection]]\nid = \"c1\"\nname = \"one\"\nkind = \"sqlite\"\npath = \"/nonexistent/one.db\"\n\
         [[connection]]\nid = \"c2\"\nname = \"two\"\nkind = \"sqlite\"\npath = \"/nonexistent/two.db\"\n",
    );
    let fake = FakeProvider::new(vec![FakeStep::Reply(text("um"))]);
    t.app
        .set_provider_factory(Arc::new(FakeFactory(fake.clone())));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    alt5(&mut t);
    ask(&mut t, "pergunta");
    t.pump_until("the answer", TIMEOUT, done);
    // The same connection again keeps it.
    t.pick_connection();
    assert!(t.app.ai_conversation().is_some());
    // Another one starts over.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("c2"));
    assert!(t.app.ai_conversation().is_none());
}

#[test]
fn refusal_is_shown() {
    let mut reply = text("");
    reply.stop = StopReason::Refusal;
    let (mut t, _fake) = ai_app(vec![FakeStep::Reply(reply)]);
    ask(&mut t, "algo proibido");
    t.pump_until("the answer", TIMEOUT, done);
    let conv = t.app.ai_conversation().unwrap();
    assert!(conv.items.contains(&Item::Notice(Msg::AiRefused)));
    assert!(t.screen().contains(tr(Msg::AiRefused)));
}

#[test]
fn new_conversation_and_mode_toggle() {
    let (mut t, fake) = ai_app(vec![
        FakeStep::Reply(text("um")),
        FakeStep::Reply(text("dois")),
    ]);
    ask(&mut t, "primeira");
    t.pump_until("the answer", TIMEOUT, done);
    // Ctrl+L switches to Free; the next question carries the note.
    t.key(KeyCode::Char('l'), KeyModifiers::CONTROL);
    assert!(t.screen().contains(tr(Msg::AiModeFree)));
    ask(&mut t, "segunda");
    t.pump_until("the second answer", TIMEOUT, |a| {
        a.ai_conversation().is_some_and(|c| c.turns.len() == 5)
    });
    assert_eq!(
        turn_kinds(&t.app),
        ["user", "assistant", "user", "system", "assistant"]
    );
    assert_eq!(fake.requests().len(), 2);
    // Ctrl+N starts over, in Read-only mode.
    t.key(KeyCode::Char('n'), KeyModifiers::CONTROL);
    assert!(t.app.ai_conversation().is_none());
    assert!(t.screen().contains(tr(Msg::AiModeReadOnly)));
}

#[test]
fn selection_keys_act_on_calls_and_typing_returns_to_the_input() {
    let (mut t, _fake) = ai_app(vec![
        FakeStep::Reply(call("c1", "run_sql", json!({"sql": "select 1\nfrom x"}))),
        FakeStep::Reply(text("pronto")),
    ]);
    ask(&mut t, "rode");
    t.pump_until("the answer", TIMEOUT, done);
    // `y` and `o` type while the input has focus.
    t.type_str("yo ");
    assert!(t.screen().contains("yo "));
    for _ in 0..3 {
        t.plain(KeyCode::Backspace);
    }
    // ↑ with an empty input selects the call; Space expands it.
    t.plain(KeyCode::Up);
    assert!(t.app.ai_conversation().unwrap().selected.is_some());
    t.plain(KeyCode::Char(' '));
    let expanded = |app: &App| {
        app.ai_conversation()
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(i, Item::Call(c) if c.expanded))
    };
    assert!(expanded(&t.app));
    assert!(t.screen().contains("from x"));
    // `y` copies its SQL.
    t.plain(KeyCode::Char('y'));
    assert!(t.take_osc().contains("]52;"));
    // `o` opens it in a new console of the same connection.
    let tabs = t.app.tabs().len();
    t.plain(KeyCode::Char('o'));
    assert_eq!(t.app.tabs().len(), tabs + 1);
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1\nfrom x");
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("c1"));
    // Back on the first tab: a typed character leaves the selection.
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    alt5(&mut t);
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Up);
    assert!(t.app.ai_conversation().unwrap().selected.is_some());
    t.plain(KeyCode::Char('z'));
    assert!(t.app.ai_conversation().unwrap().selected.is_none());
    assert!(t.screen().contains("> z"));
    // Esc in the selection goes back to the input too.
    t.plain(KeyCode::Backspace);
    t.plain(KeyCode::Up);
    t.plain(KeyCode::Esc);
    assert!(t.app.ai_conversation().unwrap().selected.is_none());
    assert_eq!(t.app.focus(), Focus::Bottom);
}

#[test]
fn bottom_tab_ai_is_restored() {
    let mut t = TestApp::new();
    alt5(&mut t);
    let t = t.restart(|_| {});
    assert_eq!(t.app.visibility().bottom, Some(BottomTab::Ai));
}

/// A factory that counts the providers it makes (and the keys they get).
struct Counting {
    fake: Arc<FakeProvider>,
    made: AtomicUsize,
    keys: std::sync::Mutex<Vec<String>>,
}

impl ProviderFactory for Counting {
    fn make(&self, _name: &str, _cfg: &ProviderSettings, key: Secret) -> Arc<dyn Provider> {
        self.made.fetch_add(1, Ordering::SeqCst);
        self.keys.lock().unwrap().push(key.expose().to_string());
        self.fake.clone()
    }
}

#[test]
fn the_provider_is_reused_until_the_key_changes() {
    let (mut t, _) = ai_app(vec![]);
    let factory = Arc::new(Counting {
        fake: FakeProvider::new(vec![
            FakeStep::Reply(text("um")),
            FakeStep::Reply(text("dois")),
            FakeStep::Reply(text("três")),
        ]),
        made: AtomicUsize::new(0),
        keys: std::sync::Mutex::new(Vec::new()),
    });
    t.app.set_provider_factory(factory.clone());
    ask(&mut t, "primeira");
    t.pump_until("the first answer", TIMEOUT, done);
    ask(&mut t, "segunda");
    t.pump_until("the second answer", TIMEOUT, |a| {
        done(a) && a.ai_conversation().is_some_and(|c| c.turns.len() == 4)
    });
    assert_eq!(factory.made.load(Ordering::SeqCst), 1);
    t.app.set_ai_env_key(Some("other-key".into()));
    ask(&mut t, "terceira");
    t.pump_until("the third answer", TIMEOUT, |a| {
        done(a) && a.ai_conversation().is_some_and(|c| c.turns.len() == 6)
    });
    assert_eq!(factory.made.load(Ordering::SeqCst), 2);
    assert_eq!(*factory.keys.lock().unwrap(), ["test-key", "other-key"]);
}
