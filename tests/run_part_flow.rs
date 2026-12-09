//! Running part of a statement: with the cursor inside a subquery or a CTE
//! body, the Run asks which part runs (DataGrip's "execute subquery"), on
//! the SQLite fixture.

mod common;

use crossterm::event::{Event, KeyCode, KeyModifiers};
use databasetui::app::event::AppEvent;
use databasetui::app::App;
use databasetui::config::settings::InsideStatement;
use databasetui::i18n::{tr, Msg};
use databasetui::output::RunStatus;
use databasetui::ui::modal::{Modal, RunPartState};
use databasetui::ui::statusbar::MessageLevel;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use common::app::{TestApp, TIMEOUT};

/// The open part dialog, if any.
fn run_part(app: &App) -> Option<&RunPartState> {
    match app.modal() {
        Some(Modal::RunPart(st)) => Some(st),
        _ => None,
    }
}

/// The texts the open part dialog offers.
fn offered(app: &App) -> Vec<String> {
    run_part(app)
        .expect("the part dialog")
        .items
        .iter()
        .map(|i| i.sql.clone())
        .collect()
}

/// History entries that ran `sql` and succeeded.
fn ok_entries(app: &App, sql: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.sql == sql && e.status == RunStatus::Ok)
        .count()
}

/// Pastes the one-line `sql` and puts the cursor on the first char of
/// `at` (the first place it is in `sql`).
fn paste_at(t: &mut TestApp, sql: &str, at: &str) {
    t.send(AppEvent::Input(Event::Paste(sql.to_string())));
    t.plain(KeyCode::Home);
    let chars = sql[..sql.find(at).expect("`at` is in `sql`")]
        .chars()
        .count();
    for _ in 0..chars {
        t.plain(KeyCode::Right);
    }
}

const SQL: &str = "select count(*) from (select id from customers where id = 1) x";
const INNER: &str = "select id from customers where id = 1";

#[test]
fn asks_and_runs_the_chosen_part() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    assert_eq!(offered(&t.app), [INNER, SQL]);
    assert_eq!(run_part(&t.app).unwrap().selected, 0);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::RunPartTitle)), "{screen}");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the part", TIMEOUT, |a| ok_entries(a, INNER) == 1);
    assert_eq!(TestApp::result_rows(&t.app), 1);
    assert_eq!(t.app.tabs().active().buffer.text(), SQL);
}

#[test]
fn down_then_enter_runs_the_whole_statement() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    t.pump_until("the statement", TIMEOUT, |a| ok_entries(a, SQL) == 1);
    assert_eq!(ok_entries(&t.app, INNER), 0);
}

#[test]
fn esc_runs_nothing() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    assert!(run_part(&t.app).is_some());
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(
        t.app.status_message(),
        Some((tr(Msg::RunCancelledByUser), MessageLevel::Warning))
    );
    assert!(t.app.tabs().active().session.is_none());
}

#[test]
fn largest_and_plain_statement_never_ask() {
    let mut t = TestApp::with_settings(|s| {
        s.execution.inside_statement = InsideStatement::Largest;
    });
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the statement", TIMEOUT, |a| ok_entries(a, SQL) == 1);

    // Asking, with the cursor outside the parentheses: no dialog either.
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "count");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the statement", TIMEOUT, |a| ok_entries(a, SQL) == 1);
}

#[test]
fn smallest_runs_the_innermost() {
    let mut t = TestApp::with_settings(|s| {
        s.execution.inside_statement = InsideStatement::Smallest;
    });
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the part", TIMEOUT, |a| ok_entries(a, INNER) == 1);
}

#[test]
fn selection_wins() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    // Selects `id from customers` inside the subquery.
    for _ in 0.."id from customers".len() {
        t.key(KeyCode::Right, KeyModifiers::SHIFT);
    }
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

#[test]
fn part_with_parameters_asks_only_its_own() {
    let mut t = TestApp::new();
    t.pick_connection();
    let sql = "select :outer, (select count(*) from customers where id = :inner)";
    paste_at(&mut t, sql, "count");
    t.plain(KeyCode::F(5));
    t.plain(KeyCode::Enter);
    let labels: Vec<String> = match t.app.modal() {
        Some(Modal::Params(st)) => st.fields.iter().map(|(l, _)| l.clone()).collect(),
        other => panic!("the parameters dialog, not {other:?}"),
    };
    assert_eq!(labels, [":inner"]);
    t.type_str("1");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    let ran = "select count(*) from customers where id = 1";
    t.pump_until("the part", TIMEOUT, |a| ok_entries(a, ran) == 1);
}

#[test]
fn production_confirmation_keeps_the_part() {
    let mut t = TestApp::with_extra("production = true\ntransactions = \"auto\"\n");
    t.pick_connection();
    // The whole statement does not run on SQLite; its CTE body does.
    let sql = "with d as (delete from customers) select 1";
    paste_at(&mut t, sql, "from customers");
    t.plain(KeyCode::F(5));
    assert_eq!(offered(&t.app), ["delete from customers", sql]);
    t.plain(KeyCode::Enter);
    assert!(
        matches!(t.app.modal(), Some(Modal::ConfirmDestructive { .. })),
        "{:?}",
        t.app.modal()
    );
    // Accepted: it runs the part, without asking which again.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the delete", TIMEOUT, |a| {
        ok_entries(a, "delete from customers") == 1
    });
    assert_eq!(t.fixture_scalar("select count(*) from customers"), 0);
}

#[test]
fn a_new_text_asks_anew() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    t.plain(KeyCode::Esc);
    // `where id = 1` becomes `where id = 12`.
    t.plain(KeyCode::End);
    for _ in 0.." x".len() + 1 {
        t.plain(KeyCode::Left);
    }
    t.type_str("2");
    t.plain(KeyCode::F(5));
    assert_eq!(
        offered(&t.app),
        [
            "select id from customers where id = 12",
            "select count(*) from (select id from customers where id = 12) x"
        ]
    );
}

#[test]
fn highlights_the_focused_part() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste_at(&mut t, SQL, "id from");
    t.plain(KeyCode::F(5));
    // The editor's line is the first one on screen that holds the text.
    let (x_part, y) = t.find_on_screen(INNER);
    let (x_out, _) = t.find_on_screen("count(*)");
    let bg_at = |t: &mut TestApp, x: u16| {
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| t.app.draw(f)).unwrap();
        term.backend().buffer()[(x, y)].bg
    };
    let highlighted = bg_at(&mut t, x_part);
    assert_ne!(highlighted, bg_at(&mut t, x_out));
    // The whole statement, focused: its start is highlighted too.
    t.plain(KeyCode::Down);
    assert_eq!(bg_at(&mut t, x_out), highlighted);
}

#[test]
fn vim_normal_mode_on_the_last_paren_runs_the_statement() {
    let mut t = TestApp::vim();
    t.pick_connection();
    let sql = "select count(*) from customers where id in (select id from customers)";
    t.keys("i");
    t.type_str(sql);
    // Esc leaves the cursor on the last `)`.
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the statement", TIMEOUT, |a| ok_entries(a, sql) == 1);
}

#[test]
fn an_error_points_into_the_part() {
    let mut t = TestApp::new();
    t.pick_connection();
    let sql = "select count(*) from (select nope from customers) x";
    paste_at(&mut t, sql, "nope");
    t.plain(KeyCode::F(5));
    t.plain(KeyCode::Enter);
    let part = "select nope from customers";
    t.pump_until("the error", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == part && e.status == RunStatus::Error)
    });
    let entry = t
        .app
        .output()
        .entries
        .iter()
        .find(|e| e.sql == part)
        .unwrap();
    assert_eq!(entry.stmt_offset, Some(sql.find(part).unwrap()));
}

#[test]
fn rerun_in_an_open_transaction_keeps_the_part() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("begin;\n");
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == databasetui::db::types::TxState::Open
            && a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Down, KeyModifiers::NONE);
    // A long write keeps running while the part is asked for.
    t.type_str(
        "insert into customers select x + 100, 'n' from (WITH RECURSIVE c(x) AS \
         (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 1000000000) SELECT x FROM c)",
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the write", TIMEOUT, |a| {
        a.tabs().active().running.is_some()
    });
    // On `x + 100`, outside the parentheses: no dialog; then inside.
    t.plain(KeyCode::Home);
    for _ in 0.."insert into customers select x + 100, 'n' from (WITH RECURSIVE c(x) AS (SEL".len()
    {
        t.plain(KeyCode::Right);
    }
    t.plain(KeyCode::F(5));
    assert!(run_part(&t.app).is_some(), "{:?}", t.app.modal());
    t.plain(KeyCode::Enter);
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert_eq!(message, tr(Msg::RerunAbortsTx)),
        other => panic!("expected the transaction question, got {other:?}"),
    }
    // Yes: the chosen part runs, without the part dialog again.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    let part = "SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 1000000000";
    t.pump_until("the part", TIMEOUT, |a| {
        a.tabs().active().running.is_some()
            && a.tabs()
                .active()
                .pending
                .as_ref()
                .is_some_and(|p| p.statements.iter().any(|s| s.sql == part))
    });
    t.plain(KeyCode::F(9));
}
