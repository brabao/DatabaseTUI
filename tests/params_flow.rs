//! Query parameters in the app: the dialog that asks for their values
//! before a run, on the SQLite fixture.

mod common;

use crossterm::event::{Event, KeyCode, KeyModifiers};
use databasetui::app::event::AppEvent;
use databasetui::app::App;
use databasetui::i18n::{tr, Msg};
use databasetui::output::RunStatus;
use databasetui::ui::modal::{Modal, ParamsState};
use databasetui::ui::statusbar::MessageLevel;

use common::app::{TestApp, TIMEOUT};

/// The open parameters dialog, if any.
fn params(app: &App) -> Option<&ParamsState> {
    match app.modal() {
        Some(Modal::Params(st)) => Some(st),
        _ => None,
    }
}

/// The labels and values of the open parameters dialog.
fn fields(app: &App) -> Vec<(String, String)> {
    params(app).expect("the parameters dialog").fields.clone()
}

/// History entries that ran `sql` and succeeded.
fn ok_entries(app: &App, sql: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.sql == sql && e.status == RunStatus::Ok)
        .count()
}

/// Pastes `sql` (no auto-closed brackets) into the active tab.
fn paste(t: &mut TestApp, sql: &str) {
    t.send(AppEvent::Input(Event::Paste(sql.to_string())));
}

#[test]
fn asks_fills_in_and_keeps_the_editor_text() {
    let mut t = TestApp::new();
    t.pick_connection();
    let sql = "select name from customers where id = :id and name = ${user.name}";
    paste(&mut t, sql);
    t.plain(KeyCode::F(5));
    assert_eq!(
        fields(&t.app),
        [
            (":id".to_string(), String::new()),
            ("${user.name}".to_string(), String::new())
        ]
    );
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::ParamsTitle)), "{screen}");
    assert!(screen.contains("${user.name}"), "{screen}");
    t.type_str("1");
    t.plain(KeyCode::Tab);
    t.type_str("'Ana'");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    let ran = "select name from customers where id = 1 and name = 'Ana'";
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, ran) == 1);
    assert_eq!(TestApp::result_rows(&t.app), 1);
    assert_eq!(t.app.tabs().active().buffer.text(), sql);

    // The next run offers the values typed last.
    t.plain(KeyCode::F(5));
    assert_eq!(
        fields(&t.app),
        [
            (":id".to_string(), "1".to_string()),
            ("${user.name}".to_string(), "'Ana'".to_string())
        ]
    );
    // Ctrl+U clears the field; Shift+Tab goes back.
    t.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    t.type_str("2");
    t.plain(KeyCode::BackTab);
    assert_eq!(params(&t.app).unwrap().focus, 1);
    t.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    t.type_str("'Bia'");
    t.plain(KeyCode::Enter);
    let ran = "select name from customers where id = 2 and name = 'Bia'";
    t.pump_until("the second run", TIMEOUT, |a| ok_entries(a, ran) == 1);
}

#[test]
fn esc_runs_nothing() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste(&mut t, "delete from customers where id = $1");
    t.plain(KeyCode::F(5));
    assert!(params(&t.app).is_some());
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(
        t.app.status_message(),
        Some((tr(Msg::RunCancelledByUser), MessageLevel::Warning))
    );
    assert!(t.app.tabs().active().session.is_none());
    assert_eq!(t.fixture_scalar("select count(*) from customers"), 2);
}

#[test]
fn production_confirmation_keeps_the_values() {
    let mut t = TestApp::with_extra("production = true\ntransactions = \"auto\"\n");
    t.pick_connection();
    paste(&mut t, "delete from customers ${filter}");
    t.plain(KeyCode::F(5));
    assert_eq!(fields(&t.app), [("${filter}".to_string(), String::new())]);
    // Empty: the delete has no WHERE and asks.
    t.plain(KeyCode::Enter);
    assert!(
        matches!(t.app.modal(), Some(Modal::ConfirmDestructive { .. })),
        "{:?}",
        t.app.modal()
    );
    // Accepted: it runs, without asking for the values again.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the delete", TIMEOUT, |a| {
        ok_entries(a, "delete from customers ") == 1
    });
    assert_eq!(t.fixture_scalar("select count(*) from customers"), 0);
}

#[test]
fn bare_question_marks_each_ask_and_strings_hold_templates() {
    let mut t = TestApp::new();
    t.pick_connection();
    paste(
        &mut t,
        "select count(*) from customers where id in (?, ?) and name like '%${q}%'",
    );
    t.plain(KeyCode::F(5));
    let labels: Vec<String> = fields(&t.app).into_iter().map(|(l, _)| l).collect();
    assert_eq!(labels, ["? #1", "? #2", "${q}"]);
    t.type_str("1");
    t.plain(KeyCode::Tab);
    t.type_str("2");
    t.plain(KeyCode::Tab);
    t.type_str("a");
    t.plain(KeyCode::Enter);
    let ran = "select count(*) from customers where id in (1, 2) and name like '%a%'";
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, ran) == 1);
}

#[test]
fn formats_turned_off_run_as_written() {
    let mut t = TestApp::with_settings(|s| s.parameters.sqlite = Some(Vec::new()));
    t.pick_connection();
    // SQLite binds an unbound `:id` to NULL.
    paste(&mut t, "select count(*) from customers where id = :id");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "select count(*) from customers where id = :id") == 1
    });
}

#[test]
fn many_parameters_scroll() {
    let mut t = TestApp::new();
    t.pick_connection();
    let sql = format!(
        "select {}",
        (1..=12)
            .map(|i| format!(":p{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    paste(&mut t, &sql);
    t.plain(KeyCode::F(5));
    // The dialog's labels are padded (the editor's have commas).
    let screen = t.screen();
    assert!(screen.contains(":p10 "), "{screen}");
    assert!(!screen.contains(":p11 "), "{screen}");
    assert!(screen.contains("1–10"), "{screen}");
    // Up from the first field: the last, on screen.
    t.plain(KeyCode::Up);
    let screen = t.screen();
    assert!(screen.contains(":p12 "), "{screen}");
    assert!(!screen.contains(":p2 "), "{screen}");
    assert!(screen.contains("3–12"), "{screen}");
}
