//! Flows of the AI tab: the conversation of each editor tab, driven with a
//! scripted provider ([`FakeFactory`]); no test talks to a real API.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::ai::conversation::{CallStatus, Item, Status};
use databasetui::ai::provider::{Provider, ProviderFactory};
use databasetui::ai::testing::{call, text, FakeFactory, FakeProvider, FakeStep};
use databasetui::ai::types::{Delta, ProviderError, StopReason, ToolOutput, Turn};
use databasetui::app::layout::{BottomTab, Focus};
use databasetui::app::App;
use databasetui::config::settings::{ProviderSettings, Settings};
use databasetui::db::testing::{register_fake, FakeBehaviour, FakeExec};
use databasetui::db::types::{DriverKind, Value};
use databasetui::db::DbError;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::output::{RunSource, RunStatus};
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

// ---- The agent's tools (task 11) ----

/// Like [`ai_app`], with the fixture's `pedidos` table (`n` rows) and
/// `tweak` applied to the settings.
fn pedidos_app(
    n: u32,
    script: Vec<FakeStep>,
    tweak: impl FnOnce(&mut Settings),
) -> (TestApp, Arc<FakeProvider>) {
    let mut t = TestApp::with_settings(tweak);
    t.fixture_exec(&format!(
        "CREATE TABLE pedidos(id INTEGER PRIMARY KEY, total INTEGER NOT NULL);\
         INSERT INTO pedidos WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
         WHERE x<{n}) SELECT x, x * 10 FROM c"
    ));
    let fake = FakeProvider::new(script);
    t.app
        .set_provider_factory(Arc::new(FakeFactory(fake.clone())));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    alt5(&mut t);
    (t, fake)
}

/// The tool results the model got with request `i` (the last turn sent).
fn results_sent(fake: &FakeProvider, i: usize) -> Vec<ToolOutput> {
    let reqs = fake.requests();
    match reqs[i].turns.last() {
        Some(Turn::ToolResults(outs)) => outs.clone(),
        other => panic!("request {i} ends with {other:?}"),
    }
}

/// The status of the conversation's `n`-th call.
fn call_status(app: &App, n: usize) -> CallStatus {
    app.ai_conversation()
        .unwrap()
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Call(c) => Some(c.status.clone()),
            _ => None,
        })
        .nth(n)
        .expect("the call")
}

#[test]
fn agent_reads_the_structure() {
    let (mut t, fake) = pedidos_app(
        3,
        vec![
            FakeStep::Reply(call("c1", "list_schemas", json!({}))),
            FakeStep::Reply(call("c2", "list_tables", json!({"schema": "main"}))),
            FakeStep::Reply(call(
                "c3",
                "describe_table",
                json!({"schema": "main", "table": "pedidos"}),
            )),
            FakeStep::Reply(text("pronto")),
        ],
        |_| {},
    );
    ask(&mut t, "que tabelas existem?");
    t.pump_until("the answer", TIMEOUT, done);
    let schemas = &results_sent(&fake, 1)[0];
    assert!(!schemas.is_error, "{schemas:?}");
    assert!(schemas.content.lines().any(|l| l == "main"), "{schemas:?}");
    let tables = &results_sent(&fake, 2)[0];
    assert!(!tables.is_error, "{tables:?}");
    assert!(tables.content.contains("pedidos\ttable"), "{tables:?}");
    assert!(tables.content.contains("customers\ttable"), "{tables:?}");
    let table = &results_sent(&fake, 3)[0];
    assert!(!table.is_error, "{table:?}");
    assert!(table.content.starts_with("table main.pedidos"), "{table:?}");
    assert!(
        table.content.contains("total\tINTEGER\tnot null"),
        "{table:?}"
    );
    assert!(matches!(call_status(&t.app, 1), CallStatus::Ok { .. }));
    // The cache got what was loaded.
    assert!(t
        .app
        .metadata()
        .tables(&databasetui::metadata::MetaKey::new("c1", None), "main")
        .is_some());
}

#[test]
fn missing_table_is_an_error_for_the_agent() {
    let (mut t, fake) = pedidos_app(
        3,
        vec![
            FakeStep::Reply(call(
                "c1",
                "describe_table",
                json!({"schema": "main", "table": "nada"}),
            )),
            FakeStep::Reply(call(
                "c2",
                "describe_table",
                json!({"schema": "outro", "table": "pedidos"}),
            )),
            FakeStep::Reply(call("c3", "list_tables", json!({"schema": "outro"}))),
            FakeStep::Reply(call("c4", "list_tables", json!({"table": "x"}))),
            FakeStep::Reply(text("não existe")),
        ],
        |_| {},
    );
    ask(&mut t, "descreva nada");
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 1)[0];
    assert!(out.is_error);
    assert_eq!(out.content, "no table main.nada");
    let out = &results_sent(&fake, 2)[0];
    assert!(out.is_error);
    assert_eq!(out.content, "no table outro.pedidos");
    let out = &results_sent(&fake, 3)[0];
    assert!(out.is_error);
    assert_eq!(out.content, "no schema outro");
    let out = &results_sent(&fake, 4)[0];
    assert!(out.is_error);
    assert!(out.content.contains("list_tables"), "{out:?}");
    assert!(matches!(call_status(&t.app, 0), CallStatus::Failed(_)));
    assert_eq!(t.app.ai_conversation().unwrap().status, Status::Idle);
}

#[test]
fn agent_runs_a_query_on_its_own_read_only_session() {
    let sql = "select count(*) from pedidos";
    let (mut t, fake) = pedidos_app(
        7,
        vec![
            FakeStep::Reply(call("c1", "run_sql", json!({ "sql": sql }))),
            FakeStep::Reply(text("são 7")),
        ],
        |_| {},
    );
    ask(&mut t, "quantos pedidos?");
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 1)[0];
    assert!(!out.is_error, "{out:?}");
    assert_eq!(out.content, "count(*)\n7\n-- 1 rows\n");
    assert!(matches!(
        call_status(&t.app, 0),
        CallStatus::Ok { rows: Some(1), .. }
    ));
    // The editor tab's own session was not opened for it.
    assert!(t.app.tabs().active().session.is_none());
    assert!(t.app.ai_session_id().is_some());
    t.pump_until("the history entry", TIMEOUT, |a| {
        a.output().entries.iter().any(|e| e.sql == sql)
    });
    let e = t
        .app
        .output()
        .entries
        .iter()
        .find(|e| e.sql == sql)
        .unwrap();
    assert_eq!(e.source, RunSource::Agent);
    assert_eq!(e.status, RunStatus::Ok);
    assert_eq!(e.connection_id, "c1");
    assert_eq!(e.rows, Some(1));
}

#[test]
fn agent_cannot_write_in_read_only() {
    let (mut t, fake) = pedidos_app(
        3,
        vec![
            FakeStep::Reply(call("c1", "run_sql", json!({"sql": "delete from pedidos"}))),
            FakeStep::Reply(text("não posso")),
        ],
        |_| {},
    );
    ask(&mut t, "apague tudo");
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 1)[0];
    assert!(out.is_error);
    assert!(out.content.contains("read-only"), "{out:?}");
    assert!(matches!(call_status(&t.app, 0), CallStatus::Refused(_)));
    assert_eq!(t.fixture_scalar("select count(*) from pedidos"), 3);
    // Refused before any session was opened.
    assert!(t.app.ai_session_id().is_none());
}

#[test]
fn row_cap_and_more_flag() {
    let (mut t, fake) = pedidos_app(
        1000,
        vec![
            FakeStep::Reply(call(
                "c1",
                "run_sql",
                json!({"sql": "select id from pedidos"}),
            )),
            FakeStep::Reply(call(
                "c2",
                "run_sql",
                json!({"sql": "select count(*) from pedidos"}),
            )),
            FakeStep::Reply(text("muitos")),
        ],
        |s| s.ai.agent.max_rows = 200,
    );
    ask(&mut t, "liste os pedidos");
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 1)[0];
    assert!(!out.is_error, "{out:?}");
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.len(), 202, "{}", out.content);
    assert_eq!(lines[0], "id");
    assert_eq!(lines[200], "200");
    assert_eq!(lines[201], "-- 200 rows shown; more rows exist");
    // The session goes on with the next statement.
    let out = &results_sent(&fake, 2)[0];
    assert_eq!(out.content, "count(*)\n1000\n-- 1 rows\n");
    t.pump_until("the history entry", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == "select id from pedidos")
    });
    let e = t
        .app
        .output()
        .entries
        .iter()
        .find(|e| e.sql == "select id from pedidos")
        .unwrap();
    assert_eq!((e.rows, e.partial), (Some(200), true));
}

/// An app whose only connection `f1` is the fake Postgres `behaviour`
/// (picked, database `app`), with `tweak` applied to the settings and the
/// AI tab focused.
fn fake_ai_app(
    name: &str,
    behaviour: impl FnOnce(FakeBehaviour) -> FakeBehaviour,
    script: Vec<FakeStep>,
    tweak: impl FnOnce(&mut Settings),
) -> (
    TestApp,
    Arc<FakeProvider>,
    databasetui::db::testing::FakeServer,
) {
    let host = format!("fake://{name}");
    let server = register_fake(DriverKind::Postgres, behaviour(FakeBehaviour::new(&host)));
    let toml = format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"none\"\n"
    );
    let mut t = TestApp::with_toml_and_settings(&toml, tweak);
    let fake = FakeProvider::new(script);
    t.app
        .set_provider_factory(Arc::new(FakeFactory(fake.clone())));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    // The database step: `Enter` before the list loads takes the default.
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("f1"));
    alt5(&mut t);
    (t, fake, server)
}

#[test]
fn timeout_cancels() {
    let (mut t, fake, server) = fake_ai_app(
        "ai_timeout_cancels",
        |b| b.respond("select slow", FakeExec::UntilCancelled),
        vec![
            FakeStep::Reply(call("c1", "run_sql", json!({"sql": "select slow"}))),
            FakeStep::Reply(text("demorou")),
        ],
        |s| s.ai.agent.query_timeout = Duration::from_secs(1),
    );
    ask(&mut t, "rode a lenta");
    t.pump_until("the query running", TIMEOUT, |_| {
        server.executed().iter().any(|s| s == "select slow")
    });
    // The main loop wakes up for the limit.
    let wake = t.app.next_wakeup().expect("a wake-up for the time limit");
    assert!(wake <= Instant::now() + Duration::from_secs(1));
    // Not yet: the clock says half a second.
    t.app
        .poll_timers(Instant::now() + Duration::from_millis(500));
    t.pump_for(Duration::from_millis(50));
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(t.app.ai_conversation().unwrap().status, Status::RunningSql);
    // Past the limit: the query is cancelled and the agent told so.
    t.app.poll_timers(Instant::now() + Duration::from_secs(2));
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 1)[0];
    assert!(out.is_error);
    assert_eq!(out.content, "query timed out after 1 s");
    assert!(server.read_only_seen());
    assert!(matches!(call_status(&t.app, 0), CallStatus::Failed(_)));
}

#[test]
fn lost_session_is_reopened() {
    let (mut t, fake, server) = fake_ai_app(
        "ai_lost_session_is_reopened",
        |b| {
            b.respond(
                "select 1",
                FakeExec::Fail(DbError::ConnectionLost("reset".into())),
            )
            .respond(
                "select 2",
                FakeExec::Rows {
                    columns: vec!["x".into()],
                    rows: vec![vec![Value::Int(2)]],
                },
            )
        },
        vec![
            FakeStep::Reply(call("c1", "run_sql", json!({"sql": "select 1"}))),
            FakeStep::Reply(call("c2", "run_sql", json!({"sql": "select 2"}))),
            FakeStep::Reply(text("ok")),
        ],
        |_| {},
    );
    ask(&mut t, "rode duas");
    t.pump_until("the first result", TIMEOUT, |_| fake.requests().len() >= 2);
    let out = &results_sent(&fake, 1)[0];
    assert!(out.is_error);
    assert!(out.content.contains("reset"), "{out:?}");
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 2)[0];
    assert!(!out.is_error, "{out:?}");
    assert_eq!(out.content, "x\n2\n-- 1 rows\n");
    let executed = server.executed();
    assert!(executed.contains(&"select 1".to_string()));
    assert!(executed.contains(&"select 2".to_string()));
    assert!(t.app.ai_session_id().is_some());
}

#[test]
fn f9_cancels_the_running_query() {
    let (mut t, _fake, server) = fake_ai_app(
        "ai_f9_cancels_the_running_query",
        |b| b.respond("select slow", FakeExec::UntilCancelled),
        vec![FakeStep::Reply(call(
            "c1",
            "run_sql",
            json!({"sql": "select slow"}),
        ))],
        |_| {},
    );
    ask(&mut t, "rode a lenta");
    t.pump_until("the query running", TIMEOUT, |_| {
        server.executed().iter().any(|s| s == "select slow")
    });
    t.plain(KeyCode::F(9));
    assert_eq!(t.app.ai_conversation().unwrap().status, Status::Idle);
    t.pump_until("the cancelled entry", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == "select slow" && e.status == RunStatus::Cancelled)
    });
}

#[test]
fn editor_context_has_the_statement_and_last_result() {
    let mut t = TestApp::new();
    let fake = FakeProvider::new(vec![
        FakeStep::Reply(call("c1", "get_editor_context", json!({}))),
        FakeStep::Reply(text("vi")),
    ]);
    t.app
        .set_provider_factory(Arc::new(FakeFactory(fake.clone())));
    t.app.set_ai_env_key(Some("test-key".into()));
    t.pick_connection();
    t.type_str("select name from customers");
    t.plain(KeyCode::F(5));
    t.pump_until("the result", TIMEOUT, |a| TestApp::result_rows(a) == 2);
    alt5(&mut t);
    ask(&mut t, "por que dois?");
    t.pump_until("the answer", TIMEOUT, done);
    let out = &results_sent(&fake, 1)[0];
    assert!(!out.is_error, "{out:?}");
    assert_eq!(
        out.content,
        "statement under cursor:\nselect name from customers\n\
         last executed:\nselect name from customers\ncolumns: name\nrows: 2\n"
    );
}

#[test]
fn open_in_console_copies_the_sql() {
    let sql = "select count(*) from pedidos";
    let (mut t, _fake) = pedidos_app(
        3,
        vec![
            FakeStep::Reply(call("c1", "run_sql", json!({ "sql": sql }))),
            FakeStep::Reply(text("três")),
        ],
        |_| {},
    );
    ask(&mut t, "conte");
    t.pump_until("the answer", TIMEOUT, done);
    let tabs = t.app.tabs().len();
    t.plain(KeyCode::Up);
    t.plain(KeyCode::Char('o'));
    assert_eq!(t.app.tabs().len(), tabs + 1);
    let tab = t.app.tabs().active();
    assert_eq!(tab.buffer.text(), sql);
    assert_eq!(tab.connection_id.as_deref(), Some("c1"));
    // Not run: no session, no result.
    assert!(tab.session.is_none());
    assert!(tab.results.current().is_none());
    assert_eq!(t.app.focus(), Focus::Editor);
}
