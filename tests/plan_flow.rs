//! EXPLAIN in the app (design §6.4): `Ctrl+E` and `Alt+E`, the ANALYZE
//! confirmation, the Plan result tab and the history, on fake servers.

mod common;

use std::collections::VecDeque;
use std::time::Duration;

use common::app::{TestApp, TIMEOUT};
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::layout::Focus;
use databasetui::app::App;
use databasetui::db::testing::{register_fake, FakeBehaviour, FakeExec, FakePlan, FakeServer};
use databasetui::db::types::{DriverKind, StatementKind, TxState};
use databasetui::db::DbError;
use databasetui::editor::Pos;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::output::{summary_text, HistoryEntry, RunStatus};
use databasetui::ui::modal::Modal;
use databasetui::ui::statusbar::MessageLevel;

/// A saved connection `f1` of `kind` on the fake server `host`, database
/// `app`, with password mode `mode`; `extra` lines are added to it.
fn fake_toml(kind: &str, host: &str, mode: &str, extra: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"{kind}\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"{mode}\"\n{extra}"
    )
}

/// An app whose only connection `f1` is a fake `kind` server answering as
/// `behaviour` says, with the `extra` TOML lines; nothing picked yet.
fn fake_app(
    name: &str,
    kind: DriverKind,
    extra: &str,
    behaviour: impl FnOnce(FakeBehaviour) -> FakeBehaviour,
) -> (TestApp, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(kind, behaviour(FakeBehaviour::new(&host)));
    let kind = match kind {
        DriverKind::Mysql => "mysql",
        DriverKind::Mariadb => "mariadb",
        _ => "postgres",
    };
    let t = TestApp::with_connections_toml(&fake_toml(kind, &host, "none", extra));
    (t, server)
}

/// Picks `f1` and its default database for the active tab.
fn pick(t: &mut TestApp) {
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    // The database step: `Enter` before the list loads takes the default.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("f1"));
}

/// A Postgres fake `name`, picked, whose EXPLAINs answer as `behaviour`
/// says.
fn picked(
    name: &str,
    extra: &str,
    behaviour: impl FnOnce(FakeBehaviour) -> FakeBehaviour,
) -> (TestApp, FakeServer) {
    let (mut t, server) = fake_app(name, DriverKind::Postgres, extra, behaviour);
    pick(&mut t);
    (t, server)
}

fn ctrl_e(t: &mut TestApp) {
    t.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
}

fn alt_e(t: &mut TestApp) {
    t.key(KeyCode::Char('e'), KeyModifiers::ALT);
}

fn wait_run(t: &mut TestApp) {
    t.pump_until("the run", TIMEOUT, |a| {
        a.tabs().active().session.is_some() && a.tabs().active().running.is_none()
    });
}

/// Waits until the Output holds `n` entries (the history writer adds them).
fn wait_entries(t: &mut TestApp, n: usize) {
    t.pump_until("the history", TIMEOUT, |a| a.output().entries.len() >= n);
}

/// The items the open [`Modal::ConfirmAnalyze`] lists, with its
/// production and MySQL marks.
fn analyze_dialog(app: &App) -> Option<(&[String], bool, bool)> {
    match app.modal() {
        Some(Modal::ConfirmAnalyze {
            items,
            production,
            mysql,
            ..
        }) => Some((items, *production, *mysql)),
        _ => None,
    }
}

fn entries(app: &App) -> &VecDeque<HistoryEntry> {
    &app.output().entries
}

#[test]
fn ctrl_e_shows_plan_tab() {
    let (mut t, server) = picked("ctrl_e_shows_plan_tab", "", |b| b);
    t.type_str("select 1");
    ctrl_e(&mut t);
    wait_run(&mut t);
    assert_eq!(server.explained(), [("select 1".to_string(), false)]);
    assert!(server.executed().is_empty(), "{:?}", server.executed());
    let results = &t.app.tabs().active().results;
    assert_eq!(results.len(), 1);
    let tab = results.active().expect("a result tab");
    let plan = tab.plan.as_ref().expect("the plan");
    assert_eq!(plan.plan.roots.len(), 1);
    assert_eq!(plan.cursor, 0);
    assert!(!plan.raw);
    assert_eq!(tab.rs.error, None);
    let screen = t.screen();
    assert!(
        screen.contains(&format!("╭ {} ", tr(Msg::PlanTitle))),
        "{screen}"
    );
    // History: kind explain, ok; the Output says "plan".
    wait_entries(&mut t, 1);
    let e = &entries(&t.app)[0];
    assert_eq!(entries(&t.app).len(), 1);
    assert_eq!(
        (e.sql.as_str(), e.kind, e.status),
        ("select 1", StatementKind::Explain, RunStatus::Ok)
    );
    assert_eq!(e.rows, None);
    assert_eq!(summary_text(e), tr(Msg::OutputPlan));
    t.plain(KeyCode::F(4));
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::OutputPlan)), "{screen}");
}

#[test]
fn explain_makes_a_plan_tab_per_statement() {
    let (mut t, server) = picked("explain_makes_a_plan_tab_per_statement", "", |b| b);
    t.type_str("select 1;\nselect 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    ctrl_e(&mut t);
    wait_run(&mut t);
    assert_eq!(
        server.explained(),
        [
            ("select 1".to_string(), false),
            ("select 2".to_string(), false)
        ]
    );
    let results = &t.app.tabs().active().results;
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.plan.is_some()));
    wait_entries(&mut t, 2);
    assert_eq!(entries(&t.app).len(), 2);
}

#[test]
fn analyze_write_asks_then_runs() {
    let (mut t, server) = picked("analyze_write_asks_then_runs", "", |b| b);
    t.type_str("delete from t");
    alt_e(&mut t);
    let (items, production, mysql) = analyze_dialog(&t.app).expect("the confirmation");
    assert_eq!(items, ["delete from t"]);
    assert!(!production && !mysql);
    let screen = t.screen();
    for text in [
        tr(Msg::AnalyzeTitle),
        tr(Msg::AnalyzeConfirm),
        "delete from t",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(!screen.contains(tr(Msg::AnalyzeNonTransactional)));
    assert!(!screen.contains(tr(Msg::ProductionTitle)));
    // Esc: nothing is sent.
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(
        t.app.status_message(),
        Some((tr(Msg::RunCancelledByUser), MessageLevel::Warning))
    );
    assert!(t.app.tabs().active().session.is_none());
    t.pump_for(Duration::from_millis(100));
    assert!(server.explained().is_empty());
    // Again, and Enter: the ANALYZE goes.
    alt_e(&mut t);
    assert!(analyze_dialog(&t.app).is_some());
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.explained(), [("delete from t".to_string(), true)]);
    assert!(server.executed().is_empty(), "{:?}", server.executed());
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .plan
        .is_some());
}

#[test]
fn analyze_dialog_marks_production_and_mysql() {
    let (mut t, server) = fake_app(
        "analyze_dialog_marks_production_and_mysql",
        DriverKind::Mysql,
        "production = true\n",
        |b| b,
    );
    pick(&mut t);
    // A selection: only the statements that write are listed.
    t.type_str("select 1;\nupdate t set x = 1;\ndelete from t where id = 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    alt_e(&mut t);
    let (items, production, mysql) = analyze_dialog(&t.app).expect("the confirmation");
    assert_eq!(items, ["update t set x = 1", "delete from t where id = 2"]);
    assert!(production && mysql);
    let screen = t.screen();
    for text in [
        tr(Msg::ProductionTitle),
        tr(Msg::AnalyzeNonTransactional),
        "update t set x = 1",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // The ANALYZE dialog takes the production one's place.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.explained().len(), 3);
    assert!(server.explained().iter().all(|(_, analyze)| *analyze));
}

#[test]
fn analyze_select_does_not_ask() {
    let (mut t, server) = picked("analyze_select_does_not_ask", "production = true\n", |b| b);
    t.type_str("select 1");
    alt_e(&mut t);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.explained(), [("select 1".to_string(), true)]);
}

#[test]
fn plain_explain_never_asks() {
    let (mut t, server) = picked("plain_explain_never_asks", "production = true\n", |b| b);
    t.type_str("delete from t");
    ctrl_e(&mut t);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.explained(), [("delete from t".to_string(), false)]);
    assert!(server.executed().is_empty());
}

#[test]
fn already_explain_is_refused() {
    let (mut t, server) = picked("already_explain_is_refused", "", |b| b);
    t.type_str("explain select 1");
    for analyze in [false, true] {
        if analyze {
            alt_e(&mut t);
        } else {
            ctrl_e(&mut t);
        }
        assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
        assert_eq!(
            t.app.status_message(),
            Some((tr(Msg::AlreadyExplain), MessageLevel::Warning))
        );
        assert!(t.app.tabs().active().running.is_none());
    }
    t.pump_for(Duration::from_millis(100));
    assert!(server.explained().is_empty());
    assert!(server.executed().is_empty());
    assert!(entries(&t.app).is_empty());
}

#[test]
fn no_connection_opens_picker() {
    let (mut t, server) = fake_app(
        "no_connection_opens_picker",
        DriverKind::Postgres,
        "",
        |b| b,
    );
    t.type_str("select 1");
    ctrl_e(&mut t);
    assert!(
        matches!(t.app.modal(), Some(Modal::ConnectionPicker { .. })),
        "{:?}",
        t.app.modal()
    );
    // Picking runs the EXPLAIN, not a query.
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.explained(), [("select 1".to_string(), false)]);
    assert!(server.executed().is_empty());
}

#[test]
fn f9_cancels_explain() {
    let (mut t, server) = picked("f9_cancels_explain", "", |b| {
        b.plan("select slow", FakePlan::UntilCancelled)
    });
    t.type_str("select slow");
    ctrl_e(&mut t);
    assert!(t.app.tabs().active().running.is_some());
    t.pump_until("the explain", TIMEOUT, |_| !server.explained().is_empty());
    t.plain(KeyCode::F(9));
    wait_run(&mut t);
    wait_entries(&mut t, 1);
    let e = &entries(&t.app)[0];
    assert_eq!(
        (e.kind, e.status),
        (StatementKind::Explain, RunStatus::Cancelled)
    );
    let tab = t
        .app
        .tabs()
        .active()
        .results
        .active()
        .expect("a result tab");
    assert!(tab.plan.is_none());
    assert_eq!(tab.rs.error.as_deref(), Some(tr(Msg::RunCancelled)));
}

#[test]
fn error_goes_to_position() {
    let error = DbError::Query {
        message: "column \"nope\" does not exist".into(),
        position: Some(7),
    };
    let (mut t, _server) = picked("error_goes_to_position", "", |b| {
        b.plan("select nope", FakePlan::Fail(error))
    });
    t.type_str("select 1;");
    t.plain(KeyCode::Enter);
    t.type_str("select nope");
    ctrl_e(&mut t);
    wait_run(&mut t);
    wait_entries(&mut t, 1);
    let e = &entries(&t.app)[0];
    assert_eq!(
        (e.sql.as_str(), e.kind, e.status),
        ("select nope", StatementKind::Explain, RunStatus::Error)
    );
    assert_eq!((e.stmt_offset, e.error_pos), (Some(10), Some(7)));
    let (status, level) = t.app.status_message().expect("status");
    assert_eq!(level, MessageLevel::Error);
    let want = trf(
        Msg::ErrorAt,
        &[
            ("line", &2),
            ("col", &8),
            ("msg", &"column \"nope\" does not exist"),
        ],
    );
    assert_eq!(status, want);
    // The tab shows the error, not a plan.
    let tab = t
        .app
        .tabs()
        .active()
        .results
        .active()
        .expect("a result tab");
    assert!(tab.plan.is_none() && tab.rs.error.is_some());
    // Enter in the Output: the cursor goes to `nope`.
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    t.plain(KeyCode::F(4));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(
        t.app.tabs().active().buffer.cursor(),
        Pos { line: 1, col: 7 }
    );
}

#[test]
fn palette_explains() {
    let (mut t, server) = picked("palette_explains", "", |b| b);
    t.type_str("select 1");
    for (title, analyze) in [(Msg::KeyExplain, false), (Msg::KeyExplainAnalyze, true)] {
        t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
        t.type_str(tr(title));
        t.plain(KeyCode::Enter);
        wait_run(&mut t);
        assert_eq!(
            server.explained().last(),
            Some(&("select 1".to_string(), analyze))
        );
    }
}

#[test]
fn password_prompt_redoes_the_explain() {
    let host = "fake://password_prompt_redoes_the_explain";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).password("ok"),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "keyring", ""));
    pick(&mut t);
    t.type_str("delete from t");
    alt_e(&mut t);
    assert!(analyze_dialog(&t.app).is_some());
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Password { .. }))
    });
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    // The confirmed ANALYZE goes on: no second confirmation, no query.
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.explained(), [("delete from t".to_string(), true)]);
    assert!(server.executed().is_empty());
}

#[test]
fn explain_over_a_running_statement_in_a_transaction_asks() {
    let (mut t, server) = picked(
        "explain_over_a_running_statement_in_a_transaction_asks",
        "",
        |b| b.respond("select slow", FakeExec::UntilCancelled),
    );
    t.type_str("begin;");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.type_str("\nselect slow;");
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    t.type_str("\nselect 2");
    ctrl_e(&mut t);
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert_eq!(message, tr(Msg::RerunAbortsTx)),
        other => panic!("expected the transaction confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the explain", TIMEOUT, |_| !server.explained().is_empty());
    assert_eq!(server.explained(), [("select 2".to_string(), false)]);
    assert_eq!(server.executed(), ["begin", "select slow"]);
}
