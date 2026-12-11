//! EXPLAIN in the app (design §6.4): `Ctrl+E` and `Alt+E`, the ANALYZE
//! confirmation, the Plan result tab and the history, on fake servers.

mod common;

use std::collections::VecDeque;
use std::time::Duration;

use common::app::{TestApp, TIMEOUT};
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::event::AppEvent;
use databasetui::app::layout::Focus;
use databasetui::app::App;
use databasetui::db::testing::{register_fake, FakeBehaviour, FakeExec, FakePlan, FakeServer};
use databasetui::db::types::{DriverKind, StatementKind, TxState};
use databasetui::db::worker::SessionEvent;
use databasetui::db::DbError;
use databasetui::editor::Pos;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::output::{summary_text, HistoryEntry, RunStatus};
use databasetui::plan::{parse, PlanFormat, PlanNote, RawPlan};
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
    // The status bar shows the plan's title.
    let status = t.status_line();
    assert!(
        status.contains(&format!(" {} · ", tr(Msg::PlanTitle))),
        "{status}"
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
        let msg = trf(Msg::AlreadyExplain, &[("key", &"F5")]);
        assert_eq!(
            t.app.status_message(),
            Some((msg.as_str(), MessageLevel::Warning))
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
    // On the server, not just started by the worker: a cancel queued
    // before the server gets it would skip the statement altogether.
    t.pump_until("the statement", TIMEOUT, |_| {
        server.executed().iter().any(|s| s == "select slow")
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

/// A PostgreSQL plan with a root and a child, as the server sends it.
const PG_JSON: &str = r#"[{"Plan":{"Node Type":"Sort","Startup Cost":1.0,"Total Cost":45.2,"Plan Rows":120,"Plan Width":4,"Sort Key":["o.id"],"Plans":[{"Node Type":"Seq Scan","Relation Name":"orders","Alias":"o","Startup Cost":0.0,"Total Cost":20.0,"Plan Rows":1000,"Plan Width":4,"Filter":"(status = 'paid'::text)"}]}}]"#;

fn pg_plan() -> RawPlan {
    RawPlan {
        format: PlanFormat::PostgresJson,
        text: PG_JSON.into(),
        analyzed: false,
        notes: Vec::new(),
    }
}

/// A picked fake whose `select 1` and `select 2` give [`pg_plan`], with
/// the plan of `select 1` shown and the Result panel focused.
fn plan_focused(name: &str) -> TestApp {
    let (mut t, _server) = picked(name, "", |b| {
        b.plan("select 1", FakePlan::Plan(pg_plan()))
            .plan("select 2", FakePlan::Plan(pg_plan()))
    });
    t.type_str("select 1");
    ctrl_e(&mut t);
    wait_run(&mut t);
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t
}

fn plan_tab(t: &TestApp) -> &databasetui::result::PlanTab {
    t.app
        .tabs()
        .active()
        .results
        .active()
        .and_then(|r| r.plan.as_deref())
        .expect("a plan tab")
}

#[test]
fn plan_keys() {
    let mut t = plan_focused("plan_keys");
    // The tree: Sort with its Seq Scan.
    let screen = t.screen();
    let footer = trf(
        Msg::PlanFooter,
        &[("raw", &"[r]"), ("details", &"[v]"), ("copy", &"[y]")],
    );
    for text in ["Sort", "Seq Scan", "orders o", footer.as_str()] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // `v` opens the details of the node under the cursor: every prop.
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Char('v'));
    let Some(Modal::TextView(view)) = t.app.modal() else {
        panic!("details: {:?}", t.app.modal());
    };
    assert!(view.title.contains("Seq Scan"), "{}", view.title);
    assert!(
        view.text.contains("Filter: (status = 'paid'::text)"),
        "{}",
        view.text
    );
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    // `r` shows the raw text, indented, and back.
    t.plain(KeyCode::Char('r'));
    assert!(plan_tab(&t).raw);
    let screen = t.screen();
    assert!(screen.contains("\"Node Type\": \"Sort\""), "{screen}");
    t.plain(KeyCode::Char('r'));
    assert!(!plan_tab(&t).raw);
    assert_eq!(plan_tab(&t).cursor, 1, "the cursor is kept");
    // `y` copies the raw text.
    let raw = plan_tab(&t).raw_text().to_string();
    t.app.take_terminal_output();
    t.plain(KeyCode::Char('y'));
    let out = t.app.take_terminal_output();
    assert!(
        out.contains(&databasetui::clipboard::osc52_sequence(&raw).unwrap()),
        "{out:?}"
    );
    assert_eq!(
        t.app.status_message(),
        Some((tr(Msg::CopiedPlan), MessageLevel::Info))
    );
    // Tree keys: Left on a leaf goes to the parent, Enter collapses it,
    // Right expands again.
    t.plain(KeyCode::Left);
    assert_eq!(plan_tab(&t).cursor, 0);
    t.plain(KeyCode::Enter);
    assert_eq!(plan_tab(&t).rows().len(), 1);
    t.plain(KeyCode::Right);
    assert_eq!(plan_tab(&t).rows().len(), 2);
    t.plain(KeyCode::End);
    assert_eq!(plan_tab(&t).cursor, 1);
    // The grid's keys do nothing: no export dialog, no search.
    t.plain(KeyCode::Char('e'));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.plain(KeyCode::Char('/'));
    assert!(t.app.modal().is_none());
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .search
        .is_none());
    t.type_str("abc");
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .search
        .is_none());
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
fn plan_keys_switch_result_tabs() {
    let (mut t, _server) = picked("plan_keys_switch_result_tabs", "", |b| {
        b.plan("select 1", FakePlan::Plan(pg_plan()))
            .plan("select 2", FakePlan::Plan(pg_plan()))
    });
    t.type_str("select 1;\nselect 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    ctrl_e(&mut t);
    wait_run(&mut t);
    t.plain(KeyCode::F(3));
    let active = |t: &TestApp| t.app.tabs().active().results.active_index();
    assert_eq!(active(&t), 1);
    t.plain(KeyCode::Char('['));
    assert_eq!(active(&t), 0);
    t.plain(KeyCode::Char(']'));
    assert_eq!(active(&t), 1);
    // The palette lists and runs the plan actions.
    assert!(!plan_tab(&t).raw);
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyPlanRaw));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(plan_tab(&t).raw, "the palette ran the plan action");
}

#[test]
fn analyze_on_sqlite_skips_the_confirmation() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("delete from customers");
    alt_e(&mut t);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    let plan = plan_tab(&t);
    assert!(
        plan.plan.notes.contains(&PlanNote::NoAnalyze),
        "{:?}",
        plan.plan.notes
    );
    // Nothing was deleted: SQLite ran no ANALYZE.
    assert!(t.fixture_scalar("select count(*) from customers") > 0);
}

#[test]
fn stale_plan_event_is_ignored() {
    let mut t = plan_focused("stale_plan_event_is_ignored");
    let before = plan_tab(&t).clone();
    let session = t
        .app
        .tabs()
        .active()
        .session
        .as_ref()
        .expect("a session")
        .id;
    let stale = parse(RawPlan {
        format: PlanFormat::SqliteRows,
        text: "2|0|SCAN stale".into(),
        analyzed: false,
        notes: Vec::new(),
    });
    t.send(AppEvent::Session(
        session,
        SessionEvent::Plan {
            run_id: 9999,
            index: 0,
            plan: Box::new(stale.clone()),
        },
    ));
    assert_eq!(t.app.tabs().active().results.len(), 1);
    assert_eq!(plan_tab(&t), &before);
    // A new index of the same stale run adds no tab either.
    t.send(AppEvent::Session(
        session,
        SessionEvent::Plan {
            run_id: 9999,
            index: 1,
            plan: Box::new(stale),
        },
    ));
    assert_eq!(t.app.tabs().active().results.len(), 1);
}

#[test]
fn explain_without_a_statement_says_so() {
    let (mut t, server) = picked("explain_without_a_statement_says_so", "", |b| b);
    ctrl_e(&mut t);
    assert_eq!(
        t.app.status_message(),
        Some((tr(Msg::NoStatement), MessageLevel::Warning))
    );
    assert!(t.app.modal().is_none());
    assert!(t.app.tabs().active().running.is_none());
    t.pump_for(Duration::from_millis(100));
    assert!(server.explained().is_empty());
    assert!(server.executed().is_empty());
}

#[test]
fn analyze_confirmation_does_not_carry_over_to_f5() {
    let (mut t, server) = picked(
        "analyze_confirmation_does_not_carry_over_to_f5",
        "production = true\n",
        |b| b,
    );
    t.type_str("delete from t");
    alt_e(&mut t);
    assert!(analyze_dialog(&t.app).is_some());
    t.plain(KeyCode::Enter);
    wait_run(&mut t);
    assert_eq!(server.explained(), [("delete from t".to_string(), true)]);
    // F5 on the same statement still asks the production confirmation.
    t.plain(KeyCode::F(5));
    assert!(
        matches!(t.app.modal(), Some(Modal::ConfirmDestructive { .. })),
        "{:?}",
        t.app.modal()
    );
    t.pump_for(Duration::from_millis(100));
    assert!(server.executed().is_empty(), "{:?}", server.executed());
}

#[test]
fn rerun_during_explain_in_open_tx_skips_warning() {
    let (mut t, server) = picked("rerun_during_explain_in_open_tx_skips_warning", "", |b| {
        b.plan("select slow", FakePlan::UntilCancelled)
            .respond("select busy", FakeExec::UntilCancelled)
    });
    t.type_str("begin;");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    // An EXPLAIN runs: cancelling it only goes back to its savepoint, so a
    // new run supersedes it without asking.
    t.type_str("\nselect slow;");
    alt_e(&mut t);
    t.pump_until("the explain", TIMEOUT, |_| !server.explained().is_empty());
    t.type_str("\nselect 2;");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_run(&mut t);
    assert_eq!(server.executed(), ["begin", "select 2"]);
    assert_eq!(server.explained(), [("select slow".to_string(), true)]);
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    // A query runs: cancelling it aborts the transaction, so it still asks.
    t.type_str("\nselect busy;");
    t.plain(KeyCode::F(5));
    t.pump_until("the query", TIMEOUT, |_| server.executed().len() == 3);
    t.type_str("\nselect 3");
    t.plain(KeyCode::F(5));
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert_eq!(message, tr(Msg::RerunAbortsTx)),
        other => panic!("expected the transaction confirmation, got {other:?}"),
    }
}

#[test]
fn analyze_title_follows_the_statement() {
    let analyzed = RawPlan {
        analyzed: true,
        ..pg_plan()
    };
    let (mut t, _server) = picked("analyze_title_follows_the_statement", "", |b| {
        b.plan("select 1", FakePlan::Plan(analyzed.clone()))
            .plan("update t set x = 1", FakePlan::Plan(analyzed.clone()))
            .plan(
                "with d as (delete from t returning *) select * from d",
                FakePlan::Plan(analyzed),
            )
    });
    let title = |t: &mut TestApp, sql: &str| {
        t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
        t.plain(KeyCode::Delete);
        t.type_str(sql);
        alt_e(t);
        if t.app.modal().is_some() {
            t.plain(KeyCode::Enter);
        }
        wait_run(t);
        let tab = t
            .app
            .tabs()
            .active()
            .results
            .active()
            .expect("a result tab");
        databasetui::ui::plan_view::title(tab.plan.as_deref().expect("a plan"))
    };
    let read = format!("{} · {}", tr(Msg::PlanTitle), tr(Msg::PlanAnalyzedRead));
    let undone = format!("{} · {}", tr(Msg::PlanTitle), tr(Msg::PlanAnalyzed));
    assert_eq!(title(&mut t, "select 1"), read);
    assert_eq!(title(&mut t, "update t set x = 1"), undone);
    assert_eq!(
        title(
            &mut t,
            "with d as (delete from t returning *) select * from d"
        ),
        undone
    );
    // The status bar's summary follows it.
    let status = t.status_line();
    assert!(status.contains(&undone), "{status}");
}

#[test]
fn raw_h_and_l() {
    // A long sort key: the root's attributes are near the top.
    let long = format!("o.{}END", "z".repeat(300));
    let json = PG_JSON.replace("o.id", &long);
    let (mut t, _server) = picked("raw_h_and_l", "", |b| {
        b.plan(
            "select 1",
            FakePlan::Plan(RawPlan {
                text: json,
                ..pg_plan()
            }),
        )
    });
    t.app.set_keymap(databasetui::config::settings::Keymap::Vim);
    t.keys("iselect 1<Esc>");
    ctrl_e(&mut t);
    wait_run(&mut t);
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.keys("r");
    assert!(plan_tab(&t).raw);
    let screen = t.screen();
    assert!(!screen.contains("END"), "{screen}");
    // `l` to the end of the longest line, with no frame in between: where
    // it stops is where the end meets the panel's edge (a frame keeps it).
    for _ in 0..100 {
        t.keys("l");
    }
    let end = plan_tab(&t).raw_hscroll;
    assert!(end > 0);
    let screen = t.screen();
    assert!(screen.contains("END\""), "{screen}");
    assert_eq!(plan_tab(&t).raw_hscroll, end, "the frame clamped it again");
    // One `h` is a visible step back.
    t.keys("h");
    assert!(plan_tab(&t).raw_hscroll < end);
    // `h` back to the start.
    for _ in 0..100 {
        t.keys("h");
    }
    assert_eq!(plan_tab(&t).raw_hscroll, 0);
    let screen = t.screen();
    assert!(screen.contains("\"Node Type\": \"Sort\""), "{screen}");
}
