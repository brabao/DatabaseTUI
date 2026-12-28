//! End-to-end flows of the `App`, driven headlessly through `AppEvent`s and
//! rendered on a `TestBackend`.

mod common;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use databasetui::app::event::AppEvent;
use databasetui::app::layout::Focus;
use databasetui::app::{App, Control};
use databasetui::clipboard::{ClipboardMode, PasteTarget};
use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, ConnectionStore, PasswordMode, TlsMode, TxDefault,
};
use databasetui::config::settings::Settings;
use databasetui::db::types::StatementKind;
use databasetui::db::types::Value;
use databasetui::db::types::{DriverKind, Product, ServerVersion, TxMode, TxState};
use databasetui::db::worker::SessionEvent;
use databasetui::db::DbError;
use databasetui::editor::RunMark;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::metadata::{LoadState, MetaKey};
use databasetui::output::HistoryStore;
use databasetui::output::{summary_text, HistoryEntry, RunStatus};
use databasetui::paths::AppPaths;
use databasetui::secrets::{Secret, SecretError, SecretStore};
use databasetui::sql::safety::DestructiveReason;
use databasetui::ui::modal::{ConnectionFormState, DockerScan, FormField, Modal, TestState};
use databasetui::ui::statusbar::MessageLevel;
use databasetui::ui::tabs_bar::SPINNER;

use common::app::{keyring_password, test_secrets, tunnels, wait_all, TestApp, CONN_NAME, TIMEOUT};
use databasetui::db::testing::{
    register_fake, register_fake_ssh, FakeBehaviour, FakeExec, FakeServer, FakeSsh, FakeSshServer,
};
use databasetui::ssh::prompt::DenyPrompter;
use databasetui::ssh::{HopLabel, PromptRequest, SshError};

/// Runs for minutes unless interrupted; bounded so a lost interrupt cannot
/// hang the suite forever.
const LONG_QUERY: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
     WHERE x < 1000000000) SELECT count(*) FROM c";

/// Title of a bordered panel as drawn on its top border line.
fn border_title(title: &str) -> String {
    format!("╭ {title} ")
}

#[test]
fn palette_runs_new_console() {
    let mut t = TestApp::new();
    assert_eq!(t.app.tabs().len(), 1);
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.type_str(tr(Msg::KeyNewConsole));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().len(), 2);
    assert!(t.app.modal().is_none());
}

#[test]
fn run_query_end_to_end() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select name from customers order by id;");
    t.plain(KeyCode::F(5));
    assert!(t.app.tabs().active().running.is_some());
    t.pump_until("result complete", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 2
    });
    let rows = trf(Msg::OutputRows, &[("n", &2)]);
    let s = t.screen();
    assert!(s.contains("Ana") && s.contains("Bia"), "{s}");
    // The status bar sums the run up.
    let status = t.status_line();
    let summary = format!("✓ {}", trf(Msg::ResultTitle, &[("n", &2), ("more", &"")]));
    assert!(status.contains(&summary), "{status}");

    t.pump_until("history entry", TIMEOUT, |a| !a.output().entries.is_empty());
    t.plain(KeyCode::F(4));
    // The Output shows the run: its rows and connection.
    let s = t.screen();
    assert!(
        s.lines()
            .any(|l| l.contains(&rows) && l.contains(CONN_NAME)),
        "{s}"
    );
}

#[test]
fn fetch_more_on_scroll() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from n");
    t.plain(KeyCode::F(5));
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    assert_eq!(TestApp::result_rows(&t.app), 500);
    t.key(KeyCode::Down, KeyModifiers::ALT);
    let deadline = Instant::now() + TIMEOUT;
    while TestApp::result_rows(&t.app) < 1200 {
        assert!(Instant::now() < deadline, "rows never reached 1200");
        t.key(KeyCode::End, KeyModifiers::CONTROL);
        t.pump_for(Duration::from_millis(30));
    }
    assert_eq!(TestApp::result_rows(&t.app), 1200);
    assert!(TestApp::result(&t.app).is_some_and(|r| r.complete));
    // Recorded once, when the first page was shown, then updated in place
    // with the final count once the result completed.
    wait_summary(&mut t, &trf(Msg::OutputRows, &[("n", &1200)]));
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 1);
    assert_eq!(
        summary_text(&t.app.output().entries[0]),
        trf(Msg::OutputRows, &[("n", &1200)])
    );
}

#[test]
fn error_goes_to_output_and_status() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("selec 1");
    t.plain(KeyCode::F(5));
    t.pump_until("error entry", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.status == RunStatus::Error)
    });
    let s = t.screen();
    let status_line = s.lines().last().unwrap_or_default().to_string();
    assert!(status_line.contains("syntax error"), "{status_line}");
    let prefix = trf(Msg::OutputError, &[("msg", &"")]);
    assert!(t
        .app
        .output()
        .entries
        .iter()
        .any(|e| summary_text(e).starts_with(&prefix)));
    assert!(TestApp::result(&t.app).is_some_and(|r| r.error.is_some() && r.complete));
    t.plain(KeyCode::Char('x'));
    assert_eq!(t.app.tabs().active().buffer.text(), "selec 1x");
    assert!(t.app.status_message().is_none());
}

#[test]
fn connect_failure_goes_to_output_and_status() {
    let mut t = TestApp::new();
    std::fs::remove_file(t.tmp.path().join("fixture.db")).unwrap();
    t.pick_connection();
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("connect error entry", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.status == RunStatus::Error)
    });
    let errors = |a: &App| {
        a.output()
            .entries
            .iter()
            .filter(|e| e.status == RunStatus::Error)
            .cloned()
            .collect::<Vec<_>>()
    };
    let e = errors(&t.app).remove(0);
    assert_eq!(e.sql, "select 1");
    assert_eq!(e.connection_name, CONN_NAME);
    let msg = e.error.clone().unwrap_or_default();
    let prefix = trf(Msg::ConnectFailed, &[("msg", &"")]);
    assert!(msg.starts_with(&prefix), "{msg}");
    assert_eq!(
        t.app.status_message().map(|(m, _)| m.to_string()),
        Some(msg.clone())
    );
    let tab = t.app.tabs().active();
    assert!(tab.running.is_none() && tab.session.is_none());
    t.pump_for(Duration::from_millis(200));
    assert_eq!(errors(&t.app).len(), 1);
    // The picker's completion load fails too, but the run's own error is the
    // only Output entry for it: no metadata warning.
    assert_eq!(t.app.output().entries.len(), 1);
}

#[test]
fn quit_with_dirty_tab_asks() {
    let mut t = TestApp::new();
    // A dirty console is kept by the session: only the file is listed.
    t.plain(KeyCode::Char('x'));
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Char('x'));
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Continue
    );
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert!(message.contains("a.sql"), "{message}");
            assert!(!message.contains("console-1"), "{message}");
        }
        other => panic!("expected a confirmation, got {other:?}"),
    }
    assert_eq!(t.plain(KeyCode::Esc), Control::Continue);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().active().buffer.text(), "xselect 1;\n");

    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Continue
    );
    assert_eq!(t.plain(KeyCode::Enter), Control::Quit);
}

#[test]
fn quit_with_clean_tabs_quits_at_once() {
    let mut t = TestApp::new();
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Quit
    );
}

#[test]
fn delete_open_file_detaches_tab() {
    let mut t = TestApp::new();
    let file = t.workspace().canonicalize().unwrap().join("a.sql");
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().path.as_deref(), Some(file.as_path()));
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1;\n");
    assert!(!t.screen().contains('●'));

    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Char('d'));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    assert!(!file.exists());
    let tab = t.app.tabs().active();
    assert!(tab.path.is_none());
    assert!(tab.buffer.is_dirty());
    assert!(t.screen().contains('●'));
}

#[test]
fn editorconfig_applies_on_edit_and_save() {
    let mut t = TestApp::new();
    std::fs::write(
        t.workspace().join(".editorconfig"),
        "root = true\n[*.sql]\nindent_style = tab\nindent_size = 2\n\
         insert_final_newline = true\ntrim_trailing_whitespace = true\n",
    )
    .unwrap();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1;\n");
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.plain(KeyCode::Tab);
    t.type_str("x  ");
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1;\n\tx  ");
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    let saved = std::fs::read_to_string(t.workspace().join("a.sql")).unwrap();
    assert_eq!(saved, "select 1;\n\tx\n");
    // The buffer got the same text and the cleanup is one undo step.
    let tab = t.app.tabs().active();
    assert_eq!(tab.buffer.text(), saved);
    assert!(!tab.buffer.is_dirty());
}

#[test]
fn toggle_panels() {
    let mut t = TestApp::new();
    let files = border_title(tr(Msg::FilesTitle));
    let dbs = border_title(tr(Msg::DbTreeTitle));
    // The dock has no left title: its tab names say which panel it is.
    let result = format!(" {} │", tr(Msg::ResultTitleEmpty));
    let s = t.screen();
    assert!(
        s.contains(&files) && s.contains(&dbs) && s.contains(&result),
        "{s}"
    );

    // A visible panel is focused first, then hidden by a second press.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    assert!(t.screen().contains(&files));
    t.plain(KeyCode::F(1));
    assert!(!t.screen().contains(&files));
    assert_eq!(t.app.focus(), Focus::Editor);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::F(2));
    assert!(!t.screen().contains(&dbs));
    t.plain(KeyCode::F(3));
    t.plain(KeyCode::F(3));
    let s = t.screen();
    assert!(!s.contains(&result), "{s}");

    // A hidden panel is shown and focused at once.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Databases);
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
    let s = t.screen();
    assert!(
        s.contains(&files) && s.contains(&dbs) && s.contains(&result),
        "{s}"
    );
    t.key(KeyCode::Char('m'), KeyModifiers::ALT);
    let s = t.screen();
    assert!(
        !s.contains(&files) && !s.contains(&dbs) && !s.contains(&result),
        "{s}"
    );
    t.key(KeyCode::Char('m'), KeyModifiers::ALT);
    let s = t.screen();
    assert!(
        s.contains(&files) && s.contains(&dbs) && s.contains(&result),
        "{s}"
    );
}

#[test]
fn resize_tiny_while_running() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str(LONG_QUERY);
    t.plain(KeyCode::F(5));
    t.pump_until("statement started", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    t.send(AppEvent::Input(Event::Resize(40, 10)));
    let s = t.screen_sized(40, 10);
    assert!(s.contains(tr(Msg::TerminalTooSmall)), "{s}");
    t.plain(KeyCode::F(9));
    t.pump_until("cancelled entry", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.status == RunStatus::Cancelled)
    });
    let cancelled = tr(Msg::OutputCancelled);
    assert!(t
        .app
        .output()
        .entries
        .iter()
        .any(|e| summary_text(e) == cancelled));
    assert!(t.app.tabs().active().running.is_none());
}

#[test]
fn stale_run_events_do_not_overwrite_new_result() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str(LONG_QUERY);
    t.plain(KeyCode::F(5));
    t.pump_until("long statement started", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    let first_run = t.app.tabs().active().running.unwrap();
    // Replace the text and run again while the first run is still going.
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select name from customers order by id");
    t.plain(KeyCode::F(5));
    t.pump_until("second result and first run's outcome", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && TestApp::result_rows(a) == 2
            && a.output()
                .entries
                .iter()
                .any(|e| e.status == RunStatus::Cancelled)
            && a.output().entries.iter().any(|e| e.status == RunStatus::Ok)
    });
    t.pump_for(Duration::from_millis(200));
    let rs = TestApp::result(&t.app).cloned().unwrap();
    assert_eq!(rs.row_count(), 2);
    assert!(rs.error.is_none());

    // A late event of the first run must not touch the grid.
    let session = t.app.tabs().active().session.as_ref().unwrap().id;
    for ev in [
        SessionEvent::Rows {
            run_id: first_run,
            rows: vec![vec![Value::Text("stale".into())]],
            complete: false,
        },
        SessionEvent::Failed {
            run_id: first_run,
            index: 0,
            error: DbError::Cancelled,
            elapsed: Duration::ZERO,
        },
    ] {
        t.send(AppEvent::Session(session, ev));
    }
    assert_eq!(TestApp::result(&t.app), Some(&rs));
    assert!(t.app.tabs().active().running.is_none());
}

#[test]
fn execute_without_statement_warns() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.plain(KeyCode::F(5));
    let msg = t.app.status_message().map(|(m, _)| m.to_string());
    assert_eq!(msg.as_deref(), Some(tr(Msg::NoStatement)));
    assert!(t.app.tabs().active().running.is_none());
}

#[test]
fn execute_without_connection_opens_picker_then_runs() {
    let mut t = TestApp::new();
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
    t.plain(KeyCode::Enter);
    assert!(t.app.tabs().active().running.is_some());
    t.pump_until("run done", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
}

#[test]
fn new_console_and_close_tab() {
    let mut t = TestApp::new();
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active().title, "console-2");
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().title, "console-1");
    t.type_str("x");
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert!(message.contains("console-1")),
        other => panic!("expected a confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.app.tabs().active().title, "console-2");
    // Closing the last tab leaves a fresh console.
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.app.tabs().active().title, "console-3");
}

#[test]
fn save_console_prompts_for_name() {
    let mut t = TestApp::new();
    t.type_str("select 2;");
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Prompt { .. })));
    t.type_str("b");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let path = t.workspace().join("b.sql");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "select 2;");
    let tab = t.app.tabs().active();
    assert!(!tab.buffer.is_dirty());
    assert_eq!(tab.title, "b.sql");
    assert!(tab.path.is_some());
}

/// Waits until the Output holds an entry whose summary is `want`.
fn wait_summary(t: &mut TestApp, want: &str) {
    let want = want.to_string();
    t.pump_until(&format!("output entry {want:?}"), TIMEOUT, move |a| {
        a.output().entries.iter().any(|e| summary_text(e) == want)
    });
}

#[test]
fn big_select_is_recorded_at_first_page() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from n");
    t.plain(KeyCode::F(5));
    let want = trf(Msg::OutputRowsMore, &[("n", &500)]);
    wait_summary(&mut t, &want);
    assert_eq!(TestApp::result_rows(&t.app), 500);
    assert!(t.app.tabs().active().running.is_some(), "still paged");
    t.plain(KeyCode::F(4));
    let s = t.screen();
    assert!(
        s.lines()
            .any(|l| l.contains(&want) && l.contains(CONN_NAME)),
        "{s}"
    );
    assert_eq!(t.app.output().entries.len(), 1);
}

#[test]
fn paged_select_does_not_stall_later_statements() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from n;\ninsert into customers values (3, 'Cris');");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    // Nobody scrolls: the INSERT still runs once the first page is out.
    let partial = trf(Msg::OutputRowsMore, &[("n", &500)]);
    let inserted = trf(Msg::OutputInserted, &[("n", &1)]);
    t.pump_until("both statements in Output", TIMEOUT, |a| {
        let has = |want: &str| a.output().entries.iter().any(|e| summary_text(e) == want);
        has(&partial) && has(&inserted) && a.tabs().active().running.is_none()
    });
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 2);
    t.plain(KeyCode::F(4));
    let s = t.screen();
    assert!(s.contains(&partial) && s.contains(&inserted), "{s}");
}

#[test]
fn closing_a_tab_mid_run_records_cancelled() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str(LONG_QUERY);
    t.plain(KeyCode::F(5));
    t.pump_until("statement started", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().title, "console-2");
    wait_summary(&mut t, tr(Msg::OutputCancelled));
    assert_eq!(t.app.output().entries[0].sql, LONG_QUERY);
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 1);
}

#[test]
fn dml_records_rows_inserted() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("insert into customers values (3, 'Cris')");
    t.plain(KeyCode::F(5));
    wait_summary(&mut t, &trf(Msg::OutputInserted, &[("n", &1)]));
    let rs = TestApp::result(&t.app).cloned().unwrap();
    assert!(rs.complete && rs.columns().is_empty());
}

#[test]
fn stop_on_pending_page_keeps_rows() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from n");
    t.plain(KeyCode::F(5));
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) == 500);
    t.plain(KeyCode::F(9));
    let check = |a: &App| {
        let rs = TestApp::result(a).unwrap();
        assert_eq!(rs.row_count(), 500);
        // Stopped, not complete: the rows are partial.
        assert!(rs.stopped && !rs.complete && rs.error.is_none());
        assert!(a.tabs().active().running.is_none());
    };
    check(&t.app);
    // The worker's Failed{Cancelled} for the stopped run arrives later.
    t.pump_for(Duration::from_millis(300));
    check(&t.app);
    // The status bar's summary: the rows loaded, stopped (once a key
    // clears the "cancelled" message).
    assert!(t.status_line().contains(tr(Msg::RunCancelled)));
    t.plain(KeyCode::Left);
    let status = t.status_line();
    let rows = trf(Msg::ResultTitle, &[("n", &500), ("more", &"+")]);
    let summary = format!("■ {rows} · {}", tr(Msg::ResultStopped));
    assert!(status.contains(&summary), "{status}");
    // Recorded at the first page and updated by the stop, which keeps it
    // `ok` with the loaded rows and a `+`: still a single entry.
    assert_eq!(t.app.output().entries.len(), 1);
    let e = &t.app.output().entries[0];
    assert_eq!(e.status, RunStatus::Ok);
    assert_eq!(summary_text(e), trf(Msg::OutputRowsMore, &[("n", &500)]));
    // A stopped result never asks for more.
    t.key(KeyCode::Down, KeyModifiers::ALT);
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_for(Duration::from_millis(100));
    check(&t.app);
}

#[test]
fn new_connection_from_run_picker_runs_after_save() {
    let mut t = TestApp::new();
    t.type_str("select name from customers order by id");
    t.plain(KeyCode::F(5));
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
    t.plain(KeyCode::Char('a'));
    assert!(matches!(t.app.modal(), Some(Modal::ConnectionForm(_))));
    t.type_str("second");
    t.plain(KeyCode::Tab); // Group
    t.plain(KeyCode::Tab);
    t.plain(KeyCode::Tab);
    let db = t.tmp.path().join("fixture.db");
    t.send(AppEvent::Input(Event::Paste(db.display().to_string())));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    assert!(t.app.tabs().active().running.is_some());
    t.pump_until("run done", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 2
    });
    let saved = std::fs::read_to_string(t.tmp.path().join("config/connections.toml")).unwrap();
    assert!(saved.contains("second"));
}

#[test]
fn quit_mid_run_writes_cancelled_to_history_file() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str(LONG_QUERY);
    t.plain(KeyCode::F(5));
    t.pump_until("statement started", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    let TestApp {
        app,
        rx,
        _rt: rt,
        tmp,
        ..
    } = t;
    let tasks = app.shutdown();
    assert_eq!(tasks.len(), 3, "history, persistence and tunnel tasks");
    rt.block_on(async {
        for task in tasks {
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .expect("history flushed within 1 s")
                .unwrap();
        }
    });
    drop(rx);
    let path = tmp.path().join("data").join("history.sqlite");
    let entries = rt.block_on(async {
        let mut store = HistoryStore::open(&path, 10).await.unwrap();
        store.recent(10).await.unwrap()
    });
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].status, RunStatus::Cancelled);
    assert_eq!(entries[0].sql, LONG_QUERY);
}

#[test]
fn connection_form_keeps_values_when_store_is_read_only() {
    let mut t = TestApp::with_connections_toml("this is [not valid toml");
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('a'));
    t.type_str("x1");
    t.plain(KeyCode::Tab); // Group
    t.plain(KeyCode::Tab);
    t.plain(KeyCode::Tab);
    t.type_str("/tmp/x.db");
    t.plain(KeyCode::Enter);
    match t.app.modal() {
        Some(Modal::ConnectionForm(f)) => {
            assert_eq!(f.name, "x1");
            assert_eq!(f.path, "/tmp/x.db");
        }
        other => panic!("{other:?}"),
    }
    let s = t.screen();
    assert!(s.contains(tr(Msg::ConnectionsReadOnly)), "{s}");
}

#[test]
fn theme_warnings_reach_the_status_bar() {
    let t = TestApp::with_settings(|s| {
        s.theme = Some(
            "keyword = \"azul\"\nfoo = 1"
                .parse::<toml::Table>()
                .unwrap()
                .into(),
        );
    });
    let (msg, level) = t.app.status_message().expect("theme warnings");
    assert!(msg.contains("keyword") && msg.contains("foo"), "{msg:?}");
    assert_eq!(level, databasetui::ui::statusbar::MessageLevel::Warning);
}

#[test]
fn theme_and_keys_warnings_are_kept_in_output() {
    let mut t = TestApp::with_settings(|s| {
        s.theme = Some("keyword = \"azul\"".parse::<toml::Table>().unwrap().into());
        let table: toml::Table = "[keys]\nrun = \"Ctrl+Nope\"".parse().unwrap();
        s.keys = databasetui::config::keys::KeySettings::from_value(&table["keys"]);
    });
    let has = |a: &databasetui::app::App, what: &str| {
        a.output()
            .entries
            .iter()
            .any(|e| e.status == RunStatus::Warning && e.sql.contains(what))
    };
    t.pump_until("both warnings in Output", TIMEOUT, |a| {
        has(a, "keyword") && has(a, "Nope")
    });
}

#[test]
fn startup_problems_are_all_shown() {
    let t = TestApp::with_connections_toml("this is [not valid toml");
    let t = t.restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), "garbage [[[").unwrap();
        std::fs::write(p.data_dir.join("file-connections.toml"), "[[[").unwrap();
    });
    let mut app = t.app;
    // What `main` does with an invalid `config.toml`.
    app.warn(Settings::warning("bad config"));
    let (msg, level) = app.status_message().expect("startup messages");
    let prefix = |m: Msg| tr(m).split('{').next().unwrap().to_string();
    for want in [
        prefix(Msg::ConnectionsLoadFailed),
        prefix(Msg::FileConnectionsInvalid),
        prefix(Msg::SessionInvalid),
        Settings::warning("bad config"),
    ] {
        assert!(msg.contains(&want), "{want:?} missing from {msg:?}");
    }
    // The connections error keeps its severity.
    assert_eq!(level, databasetui::ui::statusbar::MessageLevel::Error);
}

#[test]
fn exactly_500_rows_recorded_without_plus() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from five;");
    t.plain(KeyCode::F(5));
    wait_summary(&mut t, &trf(Msg::OutputRows, &[("n", &500)]));
    t.pump_until("run done", TIMEOUT, |a| a.tabs().active().running.is_none());
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 1);
    assert_eq!(
        summary_text(&t.app.output().entries[0]),
        trf(Msg::OutputRows, &[("n", &500)])
    );
}

#[test]
fn non_last_returning_write_records_rows_affected() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("insert into n select x + 2000 from n returning x;\nselect 1;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    let inserted = trf(Msg::OutputInserted, &[("n", &1200)]);
    let one = trf(Msg::OutputRows, &[("n", &1)]);
    t.pump_until("both statements in Output", TIMEOUT, |a| {
        let has = |want: &str| a.output().entries.iter().any(|e| summary_text(e) == want);
        has(&inserted) && has(&one) && a.tabs().active().running.is_none()
    });
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 2);
    let insert = t
        .app
        .output()
        .entries
        .iter()
        .find(|e| e.sql.starts_with("insert"))
        .unwrap();
    assert_eq!(summary_text(insert), inserted);
}

/// `F9` on the page of a write that returns rows: SQLite had made the
/// change, and the status says so instead of `Run cancelled`.
#[test]
fn stopping_the_page_of_a_returning_write_says_it_completed() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("insert into n select x + 5000 from n returning x;");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    t.plain(KeyCode::F(9));
    let inserted = trf(Msg::OutputInserted, &[("n", &1200)]);
    let said = trf(Msg::StoppedRunDone, &[("summary", &inserted)]);
    t.pump_until("the status of the write", TIMEOUT, |a| status_is(a, &said));
    assert_eq!(TestApp::result_rows(&t.app), 500);
    wait_summary(&mut t, &inserted);
}

#[test]
fn error_after_first_page_updates_entry() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x, case when x = 900 then abs(-9223372036854775807 - 1) else x end from n;");
    t.plain(KeyCode::F(5));
    wait_summary(&mut t, &trf(Msg::OutputRowsMore, &[("n", &500)]));
    let id = t.app.output().entries[0].id;
    t.key(KeyCode::Down, KeyModifiers::ALT);
    let deadline = Instant::now() + TIMEOUT;
    while !TestApp::result(&t.app).is_some_and(|r| r.error.is_some()) {
        assert!(Instant::now() < deadline, "the run never failed");
        t.key(KeyCode::End, KeyModifiers::CONTROL);
        t.pump_for(Duration::from_millis(30));
    }
    t.pump_until("entry updated to error", TIMEOUT, |a| {
        a.output().entries[0].status == RunStatus::Error
    });
    t.pump_for(Duration::from_millis(200));
    let entries = &t.app.output().entries;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].id, id);
    assert_eq!(entries[0].status, RunStatus::Error);
    assert!(entries[0].error.is_some());
}

/// Runs `select x from n` and scrolls once: two pages (1000 rows) loaded,
/// the third waiting for "fetch more".
fn two_pages_loaded(t: &mut TestApp) {
    t.pick_connection();
    t.type_str("select x from n");
    t.plain(KeyCode::F(5));
    wait_summary(t, &trf(Msg::OutputRowsMore, &[("n", &500)]));
    t.key(KeyCode::Down, KeyModifiers::ALT);
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_until("second page", TIMEOUT, |a| {
        TestApp::result_rows(a) == 1000 && !a.tabs().active().fetching
    });
    assert!(t.app.tabs().active().running.is_some(), "still paged");
}

#[test]
fn superseding_a_paged_run_updates_its_count() {
    let mut t = TestApp::new();
    two_pages_loaded(&mut t);
    let id = t.app.output().entries[0].id;
    t.key(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    let more = trf(Msg::OutputRowsMore, &[("n", &1000)]);
    t.pump_until("updated entry and the new run", TIMEOUT, |a| {
        let e = a.output().entries.iter().find(|e| e.id == id);
        e.is_some_and(|e| summary_text(e) == more && e.status == RunStatus::Ok)
            && a.output().entries.iter().any(|e| e.sql == "select 1")
    });
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 2);
}

#[test]
fn closing_a_paged_tab_updates_its_count() {
    let mut t = TestApp::new();
    two_pages_loaded(&mut t);
    let id = t.app.output().entries[0].id;
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().title, "console-2");
    let more = trf(Msg::OutputRowsMore, &[("n", &1000)]);
    t.pump_until("updated entry", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.id == id && summary_text(e) == more)
    });
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.output().entries.len(), 1);
}

#[test]
fn multi_statement_selection_opens_result_tabs() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select name from customers;\nselect count(*) from n;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("both statements done", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    let results = &t.app.tabs().active().results;
    assert_eq!(results.len(), 2);
    assert_eq!(results.active_index(), 1);
    let s = t.screen();
    assert!(
        s.contains("1200") && s.contains("#1") && s.contains("#2"),
        "{s}"
    );
    assert!(!s.contains("Ana"), "{s}");
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Char('['));
    assert_eq!(t.app.tabs().active().results.active_index(), 0);
    let s = t.screen();
    assert!(s.contains("Ana") && s.contains("Bia"), "{s}");
    t.plain(KeyCode::Char(']'));
    assert_eq!(t.app.tabs().active().results.active_index(), 1);
    // A new run replaces every result tab.
    t.key(KeyCode::Up, KeyModifiers::ALT);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select 7");
    t.plain(KeyCode::F(5));
    t.pump_until("new run done", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert_eq!(t.app.tabs().active().results.len(), 1);
    let s = t.screen();
    assert!(!s.contains("#1"), "{s}");
}

/// The run marks the active editor's gutter shows, by line.
fn run_marks(t: &TestApp) -> Vec<(usize, RunMark)> {
    t.app.tabs().active().gutter_marks()
}

fn run_and_wait(t: &mut TestApp) {
    t.plain(KeyCode::F(5));
    t.pump_until("run done", TIMEOUT, |a| a.tabs().active().running.is_none());
}

#[test]
fn every_statement_of_a_run_gets_a_mark_beside_its_line_number() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select 1;\n\n  select 2; select 3;\nselec 4;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    run_and_wait(&mut t);
    // Line 2 holds two statements: one mark. Line 3 failed.
    assert_eq!(
        run_marks(&t),
        vec![(0, RunMark::Ok), (2, RunMark::Ok), (3, RunMark::Error)]
    );
    let s = t.screen();
    assert!(s.contains("1✓ select 1;"), "{s}");
    assert!(s.contains("2  "), "{s}");
    assert!(s.contains("3✓   select 2;"), "{s}");
    assert!(s.contains("4✗ selec 4;"), "{s}");
    // Moving the cursor or selecting keeps them.
    t.plain(KeyCode::Up);
    t.key(KeyCode::Right, KeyModifiers::SHIFT);
    assert_eq!(run_marks(&t).len(), 3);
    // Any change to the text clears them all, an undo too.
    t.plain(KeyCode::End);
    t.plain(KeyCode::Char(' '));
    assert!(run_marks(&t).is_empty());
    assert!(!t.screen().contains('✓'));
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(
        t.app.tabs().active().buffer.text(),
        "select 1;\n\n  select 2; select 3;\nselec 4;"
    );
    assert!(run_marks(&t).is_empty());
    // A new run shows only its own marks.
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    run_and_wait(&mut t);
    assert_eq!(run_marks(&t), vec![(0, RunMark::Ok)]);
}

#[test]
fn a_running_statement_shows_the_spinner_and_a_cancelled_one_its_own_mark() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str(LONG_QUERY);
    t.plain(KeyCode::F(5));
    t.pump_until("running", TIMEOUT, |a| {
        a.tabs().active().gutter_marks() == vec![(0, RunMark::Running)]
    });
    let s = t.screen();
    assert!(SPINNER.iter().any(|f| s.contains(&format!("1{f} "))), "{s}");
    t.plain(KeyCode::F(9));
    t.pump_until("cancelled", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert_eq!(run_marks(&t), vec![(0, RunMark::Cancelled)]);
}

#[test]
fn non_last_paged_statement_never_fetches_more() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select x from n;\nselect name from customers;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("both statements done", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Down, KeyModifiers::ALT);
    t.plain(KeyCode::Char('['));
    let first = TestApp::result(&t.app).cloned().unwrap();
    assert_eq!(first.row_count(), 500);
    assert!(first.stopped && !first.can_fetch_more());
    let status = t.status_line();
    let rows = trf(Msg::ResultTitle, &[("n", &500), ("more", &"+")]);
    assert!(status.contains(&rows), "{status}");
    // Scrolling to the end of the cut-short first result asks for nothing.
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    assert!(!t.app.tabs().active().fetching);
    t.pump_for(Duration::from_millis(100));
    assert_eq!(TestApp::result_rows(&t.app), 500);
}

#[test]
fn editor_copy_emits_osc52() {
    let mut t = TestApp::new();
    let ctrl = KeyModifiers::CONTROL;
    t.type_str("abc");
    t.key(KeyCode::Char('a'), ctrl);
    t.key(KeyCode::Char('c'), ctrl);
    let out = t.app.take_terminal_output();
    assert!(out.contains(&databasetui::clipboard::osc52_sequence("abc").unwrap()));
    assert!(t.app.take_terminal_output().is_empty());

    // Clear the selection (cursor to the end), then paste: "abcabc".
    t.plain(KeyCode::End);
    t.key(KeyCode::Char('v'), ctrl);
    assert_eq!(t.app.tabs().active().buffer.text(), "abcabc");
}

#[test]
fn clipboard_text_none_pastes_internal() {
    let mut t = TestApp::new();
    let ctrl = KeyModifiers::CONTROL;
    t.type_str("ab");
    t.key(KeyCode::Char('a'), ctrl);
    t.key(KeyCode::Char('c'), ctrl);
    t.plain(KeyCode::End);
    let id = t.app.tabs().active().id;
    t.send(AppEvent::ClipboardText {
        tab_id: id,
        target: PasteTarget::Editor,
        text: None,
    });
    assert_eq!(t.app.tabs().active().buffer.text(), "abab");
}

#[test]
fn clipboard_text_goes_to_requesting_tab_and_ignores_closed_tabs() {
    let mut t = TestApp::new();
    let first = t.app.tabs().active().id;
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL); // new console, now active
    let second = t.app.tabs().active().id;
    assert_ne!(first, second);
    t.send(AppEvent::ClipboardText {
        tab_id: first,
        target: PasteTarget::Editor,
        text: Some("zz".into()),
    });
    assert_eq!(t.app.tabs().get(first).unwrap().buffer.text(), "zz");
    assert_eq!(t.app.tabs().get(second).unwrap().buffer.text(), "");
    // A tab that no longer exists: nothing happens.
    t.send(AppEvent::ClipboardText {
        tab_id: 9999,
        target: PasteTarget::Editor,
        text: Some("qq".into()),
    });
    assert_eq!(t.app.tabs().active().buffer.text(), "");
}

/// Runs `sql` on the fixture connection and focuses the result grid.
fn run_and_focus_grid(t: &mut TestApp, sql: &str) {
    t.pick_connection();
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("result loaded", TIMEOUT, |a| TestApp::result_rows(a) > 0);
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
}

#[test]
fn copy_cell_and_range() {
    use databasetui::clipboard::osc52_sequence;
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select name from customers order by id;");
    t.plain(KeyCode::Char('y'));
    let out = t.app.take_terminal_output();
    assert!(out.contains(&osc52_sequence("Ana").unwrap()), "{out:?}");
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::CopiedCell));

    t.key(KeyCode::Down, KeyModifiers::SHIFT);
    t.key(KeyCode::Char('Y'), KeyModifiers::SHIFT);
    assert!(matches!(t.app.modal(), Some(Modal::CopyAs(_))));
    // TSV -> CSV, no header.
    t.plain(KeyCode::Left);
    t.plain(KeyCode::Char(' '));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let out = t.app.take_terminal_output();
    assert!(
        out.contains(&osc52_sequence("Ana\nBia\n").unwrap()),
        "{out:?}"
    );
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, trf(Msg::CopiedRows, &[("n", &2), ("format", &"CSV")]));

    // The choice sticks for the next copy.
    t.key(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let out = t.app.take_terminal_output();
    assert!(
        out.contains(&osc52_sequence("Ana\nBia\n").unwrap()),
        "{out:?}"
    );
}

#[test]
fn cell_value_modal() {
    use databasetui::clipboard::osc52_sequence;
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, r#"select '{"a":[1,2]}' as j;"#);
    t.plain(KeyCode::Enter);
    let Some(Modal::TextView(st)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert!(st.text.contains("\"a\": ["), "{}", st.text);
    let pretty = st.text.clone();
    t.plain(KeyCode::Char('y'));
    let out = t.app.take_terminal_output();
    assert!(out.contains(&osc52_sequence(&pretty).unwrap()), "{out:?}");
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::CopiedCell));
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
}

#[test]
fn view_cell_without_result_warns() {
    let mut t = TestApp::new();
    t.key(KeyCode::Down, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::NoCell));
}

#[test]
fn output_view_and_copy_sql() {
    use databasetui::clipboard::osc52_sequence;
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select 1;");
    t.plain(KeyCode::F(5));
    t.pump_until("entry recorded", TIMEOUT, |a| {
        !a.output().entries.is_empty()
    });
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Char('v'));
    let Some(Modal::TextView(st)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert!(st.text.starts_with("select 1"), "{}", st.text);
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    let sql = t.app.output().entries[0].sql.clone();
    t.plain(KeyCode::Char('y'));
    let out = t.app.take_terminal_output();
    assert!(out.contains(&osc52_sequence(&sql).unwrap()), "{out:?}");
}

#[test]
fn output_filter_by_tab() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select 1;");
    t.plain(KeyCode::F(5));
    t.pump_until("first entry", TIMEOUT, |a| a.output().entries.len() == 1);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pick_connection();
    t.type_str("select 2;");
    t.plain(KeyCode::F(5));
    t.pump_until("second entry", TIMEOUT, |a| a.output().entries.len() == 2);
    t.plain(KeyCode::F(4));
    assert_eq!(t.app.output().visible().len(), 2);
    t.plain(KeyCode::Char('f'));
    let v = t.app.output().visible();
    assert_eq!(v.len(), 1);
    assert!(v[0].sql.starts_with("select 2"));
    t.plain(KeyCode::Char('/'));
    // `f`, `v`, `y` edit the search instead of acting.
    t.type_str("zzz");
    assert!(t.app.output().visible().is_empty());
    assert!(t.app.modal().is_none());
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.output().visible().len(), 1);
    assert_eq!(t.app.focus(), Focus::Bottom);
}

#[test]
fn copy_without_result_warns() {
    let mut t = TestApp::new();
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Char('y'));
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::NothingToCopy));
    assert!(t.app.take_terminal_output().is_empty());
}

#[test]
fn copy_huge_range_warns() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select x, printf('%.2000c', 'x') from n;");
    // Ctrl+A only selects what is loaded: wait for the whole first page.
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Char('y'));
    let (msg, level) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::ClipboardTooLarge));
    assert_eq!(level, databasetui::ui::statusbar::MessageLevel::Warning);
    assert!(t.app.take_terminal_output().is_empty());
}

/// The export dialog's state; panics when another modal is open.
fn export_form(app: &App) -> databasetui::ui::modal::ExportFormState {
    match app.modal() {
        Some(Modal::Export(st)) => st.clone(),
        other => panic!("{other:?}"),
    }
}

/// From the focused grid: opens the export dialog, replaces the path with
/// `path`, chooses CSV and, with `all`, every row.
fn fill_export(t: &mut TestApp, path: &std::path::Path, all: bool) {
    use databasetui::export::job::ExportScope;
    use databasetui::export::Format;
    use databasetui::ui::modal::ExportField;
    t.plain(KeyCode::Char('e'));
    let st = export_form(&t.app);
    assert_eq!(st.can_export_all, all);
    while export_form(&t.app).field != ExportField::Path {
        t.plain(KeyCode::Tab);
    }
    for _ in 0..st.path.chars().count() {
        t.plain(KeyCode::Backspace);
    }
    let path = path.to_str().unwrap();
    t.type_str(path);
    while export_form(&t.app).field != ExportField::Format {
        t.plain(KeyCode::BackTab);
    }
    while export_form(&t.app).format != Format::Csv {
        t.plain(KeyCode::Right);
    }
    assert_eq!(export_form(&t.app).path, path);
    if all {
        t.plain(KeyCode::Tab);
        assert_eq!(export_form(&t.app).field, ExportField::Scope);
        t.plain(KeyCode::Right);
        assert_eq!(export_form(&t.app).scope, ExportScope::All);
    }
}

fn status_is(app: &App, msg: &str) -> bool {
    app.status_message().is_some_and(|(m, _)| m == msg)
}

#[test]
fn export_loaded_rows() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select name from customers order by id;");
    t.pump_until("complete result", TIMEOUT, |a| {
        TestApp::result(a).is_some_and(|r| r.complete)
    });
    let out = t.tmp.path().join("c.csv");
    fill_export(&mut t, &out, false);
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let done = trf(Msg::Exported, &[("n", &2), ("path", &out.display())]);
    t.pump_until("export done", TIMEOUT, |a| status_is(a, &done));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "name\nAna\nBia\n");

    // Again: the file exists, so the app asks before replacing it.
    std::fs::write(&out, "old").unwrap();
    fill_export(&mut t, &out, false);
    t.plain(KeyCode::Enter);
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert_eq!(
                *message,
                trf(Msg::OverwriteFile, &[("path", &out.display())])
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "old");
    t.plain(KeyCode::Enter);
    t.pump_until("export replaced", TIMEOUT, |a| status_is(a, &done));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "name\nAna\nBia\n");
    let names: Vec<_> = std::fs::read_dir(t.tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.iter().any(|n| n.ends_with(".part")), "{names:?}");
}

#[test]
fn export_into_missing_folder_reports_error() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select name from customers order by id;");
    let out = t.tmp.path().join("missing").join("c.csv");
    fill_export(&mut t, &out, false);
    t.plain(KeyCode::Enter);
    t.pump_until("export failure", TIMEOUT, |a| {
        a.status_message().is_some_and(|(m, l)| {
            l == databasetui::ui::statusbar::MessageLevel::Error
                && m.starts_with(&trf(Msg::ExportFailed, &[("msg", &"")]))
        })
    });
    assert!(!t.tmp.path().join("missing").exists());
}

#[test]
fn export_all_reruns_query() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select x from n;");
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    let out = t.tmp.path().join("n.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    let done = trf(Msg::Exported, &[("n", &1200), ("path", &out.display())]);
    t.pump_until("export done", TIMEOUT, |a| status_is(a, &done));
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text.lines().count(), 1201);
    // The grid still holds only its first page.
    assert_eq!(TestApp::result_rows(&t.app), 500);
}

/// Columns that appear after the first rows widen the grid, and an export
/// of every row to CSV (its header already written) leaves them out with a
/// warning.
#[test]
fn late_columns_widen_the_grid_and_warn_in_csv_exports() {
    use databasetui::ui::statusbar::MessageLevel;
    let host = "fake://late_columns_widen_the_grid_and_warn_in_csv_exports";
    let sql = "select doc from c";
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).respond(
            sql,
            FakeExec::RowsThenColumns {
                columns: vec!["a".into()],
                rows: vec![vec![Value::Int(1)]],
                more: vec!["b".into()],
                // Past the first page: the grid can export every row.
                later: (2..=600)
                    .map(|i| vec![Value::Int(i), Value::Text("x".into())])
                    .collect(),
            },
        ),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml(host, "none"));
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    let rs = TestApp::result(&t.app).unwrap();
    assert_eq!(rs.columns().len(), 2);
    assert_eq!(rs.rows()[0], [Value::Int(1), Value::Missing]);
    assert_eq!(rs.rows()[1], [Value::Int(2), Value::Text("x".into())]);
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    let out = t.tmp.path().join("late.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    let done = format!(
        "{}. {}",
        trf(Msg::Exported, &[("n", &600), ("path", &out.display())]),
        trf(Msg::ExportColumnsLeftOut, &[("n", &1)])
    );
    t.pump_until("export done", TIMEOUT, |a| status_is(a, &done));
    assert_eq!(t.app.status_message().unwrap().1, MessageLevel::Warning);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.starts_with("a\n1\n2\n"), "{text}");
    assert!(text.ends_with("\n600\n"));
    assert_eq!(text.lines().count(), 601);
}

/// What a statement prints stays in its result when the columns arrive
/// after it, and a statement that only prints keeps its tab.
#[test]
fn log_survives_the_columns_that_follow_it() {
    let host = "fake://log_survives_the_columns_that_follow_it";
    let sql = "find";
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).respond(
            sql,
            FakeExec::LogThen {
                lines: vec!["one".into(), "two".into()],
                then: Box::new(FakeExec::Rows {
                    columns: vec!["x".into()],
                    rows: vec![vec![Value::Int(1)]],
                }),
            },
        ),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml(host, "none"));
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("rows", TIMEOUT, |a| TestApp::result_rows(a) >= 1);
    let rs = TestApp::result(&t.app).unwrap();
    assert_eq!(rs.log, ["one", "two"]);
    assert_eq!(rs.rows()[0], [Value::Int(1)]);
}

#[test]
fn export_all_uses_the_connection_that_produced_the_result() {
    let t = TestApp::new();
    // A second connection, to an empty database without table `n`.
    let mut t = t.restart(|p| {
        let other = p.config_dir.parent().unwrap().join("other.db");
        std::fs::write(&other, "").unwrap();
        let conns = p.config_dir.join("connections.toml");
        let mut toml = std::fs::read_to_string(&conns).unwrap();
        toml.push_str(&format!(
            "\n[[connection]]\nid = \"c2\"\nname = \"other\"\nkind = \"sqlite\"\npath = {:?}\n",
            other.to_str().unwrap()
        ));
        std::fs::write(&conns, toml).unwrap();
    });
    run_and_focus_grid(&mut t, "select x from n;");
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    // The tab moves to c2 without running again.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("c2"));
    let out = t.tmp.path().join("n.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    let done = trf(Msg::Exported, &[("n", &1200), ("path", &out.display())]);
    t.pump_until("export done", TIMEOUT, |a| status_is(a, &done));
    assert_eq!(std::fs::read_to_string(&out).unwrap().lines().count(), 1201);

    // Once c1 is deleted, exporting everything fails instead of using c2.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Databases);
    t.plain(KeyCode::Char('d'));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    t.key(KeyCode::Right, KeyModifiers::ALT);
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    let out2 = t.tmp.path().join("n2.csv");
    fill_export(&mut t, &out2, true);
    t.plain(KeyCode::Enter);
    assert!(status_is(&t.app, tr(Msg::UnknownConnection)));
    t.pump_for(Duration::from_millis(200));
    assert!(!out2.exists());
}

/// Endless rows: an export of everything only ends when cancelled.
const ENDLESS_ROWS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
     WHERE x < 1000000000) SELECT x FROM c";

/// Runs [`ENDLESS_ROWS`], stops it after its first page (F9) and starts
/// exporting every row to `out`.
fn start_endless_export(t: &mut TestApp, out: &std::path::Path) {
    run_and_focus_grid(t, ENDLESS_ROWS);
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    t.plain(KeyCode::F(9));
    assert!(TestApp::result(&t.app).is_some_and(|r| r.stopped));
    fill_export(t, out, true);
    t.plain(KeyCode::Enter);
    t.pump_until("export progress", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| m == trf(Msg::Exporting, &[("n", &5_000)]))
    });
}

#[test]
fn f9_cancels_the_tabs_export() {
    let mut t = TestApp::new();
    let out = t.tmp.path().join("endless.csv");
    start_endless_export(&mut t, &out);
    t.plain(KeyCode::F(9));
    t.pump_until("export cancelled", TIMEOUT, |a| {
        status_is(a, tr(Msg::ExportCancelled))
    });
    assert!(!out.exists());
    assert!(!t.tmp.path().join(".endless.csv.part").exists());
    // Nothing left to cancel.
    t.plain(KeyCode::F(9));
    assert!(status_is(&t.app, tr(Msg::NothingRunning)));
}

#[test]
fn shutdown_cancels_exports() {
    let mut t = TestApp::new();
    let out = t.tmp.path().join("endless.csv");
    start_endless_export(&mut t, &out);
    let TestApp {
        app, rx, _rt, tmp, ..
    } = t;
    drop(app.shutdown());
    // Dropping the runtime waits for the export's blocking writer.
    drop(_rt);
    drop(rx);
    assert!(!out.exists());
    assert!(!tmp.path().join(".endless.csv.part").exists());
}

#[test]
fn incomplete_write_result_never_offers_export_all() {
    use databasetui::ui::modal::ExportField;
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "insert into n select x + 5000 from n returning x;");
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    assert!(TestApp::result(&t.app).is_some_and(|r| !r.complete));
    t.plain(KeyCode::Char('e'));
    let st = export_form(&t.app);
    assert!(!st.can_export_all);
    assert!(!st.fields().contains(&ExportField::Scope));
}

#[test]
fn find_and_replace() {
    let mut t = TestApp::new();
    let ctrl = KeyModifiers::CONTROL;
    let alt = KeyModifiers::ALT;
    let original = "select a from t; select b from t;";
    t.type_str(original);
    t.key(KeyCode::Char('f'), ctrl);
    assert!(t.app.tabs().active().find.is_some());
    t.type_str("from t");
    t.plain(KeyCode::Enter);
    let buf = &t.app.tabs().active().buffer;
    assert_eq!(buf.selected_text().as_deref(), Some("from t"));
    assert_eq!(buf.text(), original, "typing went to the bar");
    assert!(t
        .screen()
        .contains(&format!("{}: from t", tr(Msg::FindLabel))));
    // Keys the bar does not use still reach the table: F5 asks for a connection.
    t.plain(KeyCode::F(5));
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(t.app.tabs().active().find.is_some());
    // Esc closes the bar and keeps the match selected.
    t.plain(KeyCode::Esc);
    assert!(t.app.tabs().active().find.is_none());
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("from t")
    );

    t.key(KeyCode::Char('h'), ctrl);
    let find = t.app.tabs().active().find.as_ref().expect("bar open");
    assert!(find.replace_mode);
    assert_eq!(
        find.query.pattern, "from t",
        "pre-filled with the selection"
    );
    t.plain(KeyCode::Tab);
    t.type_str("from u");
    assert!(t
        .screen()
        .contains(&format!("{}: from u", tr(Msg::ReplaceLabel))));
    t.key(KeyCode::Char('a'), alt);
    assert_eq!(
        t.app.tabs().active().buffer.text(),
        "select a from u; select b from u;"
    );
    assert!(status_is(&t.app, &trf(Msg::ReplacedCount, &[("n", &2)])));
    t.plain(KeyCode::Esc);
    t.key(KeyCode::Char('z'), ctrl);
    assert_eq!(t.app.tabs().active().buffer.text(), original);
}

#[test]
fn find_bar_keeps_delete_and_clipboard_keys_off_the_buffer() {
    let mut t = TestApp::new();
    let ctrl = KeyModifiers::CONTROL;
    let original = "select zz from t;";
    t.type_str(original);
    // Copy "zz" to the clipboard, then search for "t".
    t.key(KeyCode::Char('f'), ctrl);
    t.type_str("zz");
    t.plain(KeyCode::Esc);
    t.key(KeyCode::Char('c'), ctrl);
    t.key(KeyCode::Char('f'), ctrl);
    t.key(KeyCode::Char('x'), ctrl); // cuts the field, not the match
    t.type_str("from");
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("from")
    );
    t.plain(KeyCode::Delete);
    t.key(KeyCode::Char('x'), ctrl); // "from" goes to the clipboard
    t.type_str(" t ");
    t.key(KeyCode::Char('v'), ctrl);
    assert_eq!(t.app.tabs().active().buffer.text(), original);
    let find = t.app.tabs().active().find.as_ref().expect("bar open");
    assert_eq!(
        find.query.pattern, " t from",
        "cut, then pasted into the field"
    );
    // A system clipboard answer for the bar goes to the bar too.
    let id = t.app.tabs().active().id;
    t.send(AppEvent::ClipboardText {
        tab_id: id,
        target: PasteTarget::FindBar,
        text: Some("!".into()),
    });
    let find = t.app.tabs().active().find.as_ref().expect("bar open");
    assert_eq!(find.query.pattern, " t from!");
    assert_eq!(t.app.tabs().active().buffer.text(), original);
    // ...and is dropped once the bar is closed.
    t.plain(KeyCode::Esc);
    t.send(AppEvent::ClipboardText {
        tab_id: id,
        target: PasteTarget::FindBar,
        text: Some("!".into()),
    });
    assert_eq!(t.app.tabs().active().buffer.text(), original);
}

#[test]
fn find_bar_opens_from_any_panel_and_closes_with_the_editor_unfocused() {
    let mut t = TestApp::new();
    t.type_str("select 1;");
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    t.key(KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert!(t.app.tabs().active().find.is_some());
    t.type_str("1");
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1;");
    // With the focus elsewhere, keys go to that panel, not to the bar.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert!(t.app.tabs().active().find.is_some());
    // An invalid regex shows its error in the bar instead of a count.
    t.key(KeyCode::Char('r'), KeyModifiers::ALT);
    t.type_str("(");
    let find = t.app.tabs().active().find.as_ref().unwrap();
    let err = find.error.clone().expect("invalid regex");
    assert!(t
        .screen()
        .contains(&trf(Msg::FindInvalidRegex, &[("msg", &err)])));
    // Ctrl+F with the bar open keeps the options.
    t.key(KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(t.app.tabs().active().find.as_ref().unwrap().query.regex);
}

#[test]
fn file_remembers_connection() {
    let mut t = TestApp::new();
    let file = t.workspace().canonicalize().unwrap().join("a.sql");
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().path.as_deref(), Some(file.as_path()));
    assert!(t.app.tabs().active().connection_id.is_none());
    t.pick_connection();
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().path.as_deref(), Some(file.as_path()));
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("c1"));

    // A fresh app over the same directories remembers it too.
    let mut t = t.restart(|_| {});
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().path.as_deref(), Some(file.as_path()));
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("c1"));
}

#[test]
fn invalid_file_connections_warns_and_is_not_overwritten() {
    let t = TestApp::new();
    let mut t = t.restart(|p| {
        std::fs::write(p.data_dir.join("file-connections.toml"), "files = [oops").unwrap();
    });
    assert_eq!(
        t.app.status_message().map(|(_, l)| l),
        Some(databasetui::ui::statusbar::MessageLevel::Warning)
    );
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.pick_connection();
    let p = t.index_path();
    assert_eq!(std::fs::read_to_string(p).unwrap(), "files = [oops");
}

#[test]
fn rename_moves_file_binding() {
    let mut t = TestApp::new();
    t.open_first_and_pick();
    assert!(t.index_text().contains("\"a.sql\""));
    t.plain(KeyCode::Char('r'));
    for _ in 0..5 {
        t.plain(KeyCode::Backspace);
    }
    t.type_str("z.sql");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    assert!(t.workspace().join("z.sql").exists());
    let idx = t.index_text();
    assert!(
        idx.contains("\"z.sql\"") && !idx.contains("\"a.sql\""),
        "{idx}"
    );
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    let mut t = t.restart(|_| {});
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("c1"));
}

#[test]
fn delete_removes_file_binding() {
    let mut t = TestApp::new();
    t.open_first_and_pick();
    assert!(t.index_text().contains("\"a.sql\""));
    t.plain(KeyCode::Char('d'));
    t.plain(KeyCode::Enter);
    assert!(!t.workspace().join("a.sql").exists());
    assert!(!t.index_text().contains("a.sql"));
}

#[test]
fn save_console_with_connection_binds_new_file() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select 2;");
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    t.type_str("b");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let idx = t.index_text();
    assert!(idx.contains("\"b.sql\"") && idx.contains("\"c1\""), "{idx}");
}

#[test]
fn unknown_connection_binding_is_kept() {
    let t = TestApp::new();
    let mut t = t.restart(|p| {
        std::fs::write(
            p.data_dir.join("file-connections.toml"),
            "[files.\"a.sql\"]\nconnection = \"zz\"\n",
        )
        .unwrap();
    });
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert!(t.app.tabs().active().path.is_some());
    assert!(t.app.tabs().active().connection_id.is_none());
    assert!(t.index_text().contains("\"zz\""));
    // Binding another file rewrites the index; the unknown one survives.
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pick_connection();
    t.type_str("x");
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    t.type_str("b");
    t.plain(KeyCode::Enter);
    let idx = t.index_text();
    assert!(idx.contains("\"zz\"") && idx.contains("\"b.sql\""), "{idx}");
}

fn session_path(t: &TestApp) -> PathBuf {
    AppPaths::under(t.tmp.path())
        .unwrap()
        .data_dir
        .join("session.toml")
}

#[test]
fn quit_with_dirty_console_does_not_ask() {
    let mut t = TestApp::new();
    t.type_str("select 7");
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Quit
    );
    // Written before quitting, not left to the background task.
    let s = databasetui::session::load(&session_path(&t))
        .unwrap()
        .expect("session written on quit");
    assert_eq!(s.tabs[0].text.as_deref(), Some("select 7"));
}

#[test]
fn quit_with_dirty_console_asks_when_session_unwritable() {
    let mut t = TestApp::new();
    // A directory where the session file goes: writing it fails, even as root.
    std::fs::create_dir(session_path(&t)).unwrap();
    t.type_str("select 7");
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Continue
    );
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert!(message.contains("console-1")),
        other => panic!("expected a confirmation, got {other:?}"),
    }
    let prefix = tr(Msg::SessionSaveFailed).split("{msg}").next().unwrap();
    let (msg, level) = t.app.status_message().expect("an error");
    assert!(msg.starts_with(prefix), "{msg}");
    assert_eq!(level, databasetui::ui::statusbar::MessageLevel::Error);
    assert_eq!(t.plain(KeyCode::Enter), Control::Quit);
}

#[test]
fn persist_error_retries_same_snapshot() {
    let mut t = TestApp::new();
    t.type_str("select 9");
    t.app.autosave_now();
    let path = session_path(&t);
    t.pump_until("session written", TIMEOUT, |_| path.exists());
    std::fs::remove_file(&path).unwrap();
    // Unchanged session: nothing new is sent...
    t.app.autosave_now();
    t.pump_for(Duration::from_millis(200));
    assert!(!path.exists());
    // ...unless the last write failed: then the same snapshot goes again.
    t.send(AppEvent::PersistError("disk full".into()));
    t.app.autosave_now();
    t.pump_until("session rewritten", TIMEOUT, |_| path.exists());
}

#[test]
fn quit_with_dirty_console_asks_after_persist_error() {
    let mut t = TestApp::new();
    t.plain(KeyCode::Char('x'));
    t.send(AppEvent::PersistError("disk full".into()));
    assert_eq!(
        t.app.status_message().map(|(_, l)| l),
        Some(databasetui::ui::statusbar::MessageLevel::Error)
    );
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Continue
    );
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert!(message.contains("console-1")),
        other => panic!("expected a confirmation, got {other:?}"),
    }
}

#[test]
fn session_restored_on_reopen() {
    use databasetui::editor::Pos;
    let mut t = TestApp::new();
    let file = t.workspace().canonicalize().unwrap().join("a.sql");
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.pick_connection();
    t.plain(KeyCode::End);
    // Close the empty console-1 so only the two tabs of interest remain.
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().title, "console-1");
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.type_str("select 2");
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::F(1));
    assert!(!t.app.visibility().files);
    let keys: Vec<String> = t.app.tabs().iter().map(|t| t.key.clone()).collect();

    let mut t = t.restart(|_| {});
    let tabs: Vec<_> = t.app.tabs().iter().collect();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0].path.as_deref(), Some(file.as_path()));
    assert_eq!(tabs[0].title, "a.sql");
    assert_eq!(tabs[0].connection_id.as_deref(), Some("c1"));
    assert_eq!(tabs[0].buffer.text(), "select 1;\n");
    assert!(!tabs[0].buffer.is_dirty());
    assert_eq!(tabs[0].buffer.cursor(), Pos { line: 0, col: 9 });
    assert_eq!(tabs[1].path, None);
    assert_eq!(tabs[1].title, "console-2");
    assert_eq!(tabs[1].buffer.text(), "select 2");
    assert!(tabs[1].buffer.is_dirty());
    assert_eq!(tabs[1].buffer.cursor(), Pos { line: 0, col: 8 });
    assert!(tabs[1].connection_id.is_none());
    let restored: Vec<String> = tabs.iter().map(|t| t.key.clone()).collect();
    assert_eq!(restored, keys);
    assert_eq!(t.app.tabs().active_index(), 1);
    assert!(!t.app.visibility().files);
    assert!(t.app.visibility().databases);
    assert_eq!(t.app.focus(), Focus::Editor);
    // Console numbering continues after the restored ones.
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().title, "console-3");
}

#[test]
fn session_skips_missing_file_and_warns() {
    let mut t = TestApp::new();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().len(), 2);
    let t = t.restart(|p| std::fs::remove_file(p.workspace_dir.join("a.sql")).unwrap());
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.app.tabs().active().title, "console-1");
    assert!(status_is(
        &t.app,
        &trf(Msg::SessionMissingFiles, &[("n", &1)])
    ));
}

#[test]
fn invalid_session_is_backed_up() {
    let t = TestApp::new();
    let t = t.restart(|p| std::fs::write(p.data_dir.join("session.toml"), "garbage [[[").unwrap());
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.app.tabs().active().title, "console-1");
    assert_eq!(t.app.tabs().active().buffer.text(), "");
    let bak = session_path(&t).with_extension("toml.bak");
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), "garbage [[[");
    let prefix = tr(Msg::SessionInvalid).split("{msg}").next().unwrap();
    let (msg, level) = t.app.status_message().expect("a warning");
    assert!(msg.starts_with(prefix), "{msg}");
    assert_eq!(level, databasetui::ui::statusbar::MessageLevel::Warning);
    // The next save writes a valid session; the copy stays.
    let t = t.restart(|_| {});
    assert!(t.app.status_message().is_none());
    assert!(databasetui::session::load(&session_path(&t))
        .unwrap()
        .is_some());
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), "garbage [[[");
}

#[test]
fn session_restores_hand_written_file() {
    use databasetui::editor::Pos;
    let t = TestApp::new();
    let mut t = t.restart(|p| {
        std::fs::write(
            p.data_dir.join("file-connections.toml"),
            "[files.\"a.sql\"]\nconnection = \"c1\"\n",
        )
        .unwrap();
        std::fs::write(
            p.data_dir.join("session.toml"),
            "version = 1\nactive = 7\n\
             [panels]\nfiles = true\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
             [[tabs]]\nkey = \"tk1\"\nfile = \"a.sql\"\ntitle = \"a.sql\"\nconnection = \"zz\"\ncursor = [5, 50]\n\
             [[tabs]]\nkey = \"tk2\"\ntitle = \"console-7\"\nconnection = \"zz\"\ntext = \"x\"\n\
             [[tabs]]\nkey = \"tk3\"\nfile = \"../escape.sql\"\ntitle = \"escape.sql\"\n",
        )
        .unwrap();
    });
    let tabs: Vec<_> = t.app.tabs().iter().collect();
    assert_eq!(tabs.len(), 2);
    // Unknown session connection: the file's own binding applies.
    assert_eq!(tabs[0].key, "tk1");
    assert_eq!(tabs[0].connection_id.as_deref(), Some("c1"));
    assert_eq!(tabs[0].buffer.cursor(), Pos { line: 1, col: 0 });
    assert_eq!(tabs[1].key, "tk2");
    assert_eq!(tabs[1].title, "console-7");
    assert!(tabs[1].connection_id.is_none());
    assert_eq!(tabs[1].buffer.text(), "x");
    assert_eq!(t.app.tabs().active_index(), 1);
    assert!(!t.app.visibility().databases);
    assert_eq!(
        t.app.visibility().bottom,
        Some(databasetui::app::layout::BottomTab::Output)
    );
    assert!(status_is(
        &t.app,
        &trf(Msg::SessionMissingFiles, &[("n", &1)])
    ));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().title, "console-8");
}

/// A session with `a.sql` (cursor 0:6) inactive and the active tab
/// `active` (a TOML `[[tabs]]` body).
fn two_tab_session(p: &AppPaths, active: &str) {
    std::fs::write(
        p.data_dir.join("session.toml"),
        format!(
            "version = 1\nactive = 1\n\
             [[tabs]]\nkey = \"tk1\"\nfile = \"a.sql\"\ntitle = \"a.sql\"\ncursor = [0, 6]\n\
             [[tabs]]\n{active}"
        ),
    )
    .unwrap();
}

#[test]
fn startup_reads_inactive_files_after_the_first_frame() {
    use databasetui::editor::Pos;
    let t = TestApp::new();
    let mut t = t.restart_unfinished(|p| {
        std::fs::write(p.workspace_dir.join("b.sql"), "select 2;\nselect 22;\n").unwrap();
        std::fs::write(
            p.workspace_dir.join(".editorconfig"),
            "root = true\n[a.sql]\nindent_size = 2\n",
        )
        .unwrap();
        two_tab_session(
            p,
            "key = \"tk2\"\nfile = \"b.sql\"\ntitle = \"b.sql\"\ncursor = [1, 3]\n",
        );
    });
    // The first frame: every tab listed, the active one read and lexed.
    let screen = t.screen();
    assert!(
        screen.contains("a.sql") && screen.contains("b.sql"),
        "{screen}"
    );
    let active = t.app.tabs().active();
    assert_eq!(active.buffer.text(), "select 2;\nselect 22;\n");
    assert_eq!(active.buffer.cursor(), Pos { line: 1, col: 3 });
    assert!(active.tokens.line_start_state(0).is_some());
    // A session saved before the rest is read keeps the unread tab's cursor.
    assert_eq!(t.app.session_state().tabs[0].cursor, (0, 6));
    // Any event reads the rest first, as if restored with the active one.
    t.send(AppEvent::Tick);
    let a = t.app.tabs().iter().next().unwrap();
    assert_eq!(a.buffer.text(), "select 1;\n");
    assert_eq!(a.buffer.cursor(), Pos { line: 0, col: 6 });
    assert!(!a.buffer.is_dirty());
    assert_eq!(a.settings.indent_size, 2);
    // An inactive tab is never lexed before it is shown.
    assert!(a.tokens.line_start_state(0).is_none());
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().title, "a.sql");
    t.screen();
    assert!(t.app.tabs().active().tokens.line_start_state(0).is_some());
    // The buffer took the `.editorconfig` indentation too.
    t.plain(KeyCode::Home);
    t.plain(KeyCode::Tab);
    assert_eq!(t.app.tabs().active().buffer.text(), "  select 1;\n");
}

#[test]
fn startup_recovers_the_draft_of_an_unread_file_tab() {
    let t = TestApp::new();
    let mut t = t.restart_unfinished(|p| {
        two_tab_session(p, "key = \"tk2\"\ntitle = \"console-1\"\ntext = \"x\"\n");
        std::fs::create_dir_all(p.data_dir.join("drafts")).unwrap();
        std::fs::write(p.data_dir.join("drafts/tk1.sql"), "select 'draft';\n").unwrap();
    });
    assert!(status_is(&t.app, &trf(Msg::DraftsRecovered, &[("n", &1)])));
    // Reading the rest of the session never overwrites the draft.
    t.send(AppEvent::Tick);
    let a = t.app.tabs().iter().next().unwrap();
    assert_eq!(a.buffer.text(), "select 'draft';\n");
    assert!(a.buffer.is_dirty());
    // The draft went over the file's text: undo brings the file back.
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1;\n");
}

#[test]
fn draft_recovery_keeps_the_active_tab_when_an_earlier_one_closes() {
    let t = TestApp::new();
    let t = t.restart_unfinished(|p| {
        // `a.sql` is a file the session can open but not read (not UTF-8):
        // its draft makes recovery read it, which closes its tab.
        std::fs::write(p.workspace_dir.join("a.sql"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(p.workspace_dir.join("b.sql"), "select 2;\n").unwrap();
        std::fs::write(
            p.data_dir.join("session.toml"),
            "version = 1\nactive = 2\n\
             [[tabs]]\nkey = \"tk1\"\nfile = \"a.sql\"\ntitle = \"a.sql\"\ncursor = [0, 0]\n\
             [[tabs]]\nkey = \"tk2\"\nfile = \"b.sql\"\ntitle = \"b.sql\"\ncursor = [0, 0]\n\
             [[tabs]]\nkey = \"tk3\"\ntitle = \"console-1\"\ntext = \"x\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(p.data_dir.join("drafts")).unwrap();
        std::fs::write(p.data_dir.join("drafts/tk1.sql"), "select 'draft';\n").unwrap();
    });
    assert_eq!(t.app.tabs().active().key, "tk3");
    assert_eq!(t.app.tabs().active().title, "console-1");
}

#[test]
fn startup_closes_a_file_tab_gone_before_it_is_read() {
    let t = TestApp::new();
    let mut t = t.restart_unfinished(|p| {
        two_tab_session(p, "key = \"tk2\"\ntitle = \"console-1\"\ntext = \"x\"\n");
    });
    assert_eq!(t.app.tabs().len(), 2);
    std::fs::remove_file(t.workspace().join("a.sql")).unwrap();
    t.send(AppEvent::Tick);
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.app.tabs().active().title, "console-1");
    assert!(status_is(
        &t.app,
        &trf(Msg::SessionMissingFiles, &[("n", &1)])
    ));
}

#[test]
fn autosave_writes_session_file() {
    let mut t = TestApp::new();
    t.type_str("select 9");
    t.app.autosave_now();
    let path = session_path(&t);
    t.pump_until("session written", TIMEOUT, |_| {
        std::fs::read_to_string(&path).is_ok_and(|s| s.contains("select 9"))
    });
    let s = databasetui::session::load(&path).unwrap().unwrap();
    assert_eq!(s.tabs.len(), 1);
    assert_eq!(s.tabs[0].text.as_deref(), Some("select 9"));
    assert_eq!(s.tabs[0].key, t.app.tabs().active().key);
    assert_eq!(t.app.session_state(), s);
}

fn drafts_dir(t: &TestApp) -> PathBuf {
    AppPaths::under(t.tmp.path())
        .unwrap()
        .data_dir
        .join("drafts")
}

/// Names of the `*.sql` files in the drafts folder.
fn draft_files(t: &TestApp) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(drafts_dir(t))
        .map(|d| {
            d.map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| n.ends_with(".sql"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Waits (bounded) until `cond` holds, polling the filesystem.
fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !cond() {
        assert!(start.elapsed() < TIMEOUT, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl TestApp {
    /// Simulates a crash: the app is dropped without `shutdown`, then a new
    /// one starts over the same directories.
    fn crash(self, before: impl FnOnce(&AppPaths)) -> TestApp {
        let TestApp {
            app,
            rx,
            _rt,
            tmp,
            keyring,
            ..
        } = self;
        drop(app);
        drop(rx);
        let paths = AppPaths::under(tmp.path()).unwrap();
        before(&paths);
        let settings = Settings {
            clipboard: ClipboardMode::Osc52,
            ..Settings::default()
        };
        let (tx, new_rx) = mpsc::channel();
        let secrets = test_secrets();
        let app = App::new(
            paths,
            settings,
            secrets.clone(),
            tunnels(tmp.path()),
            Arc::new(DenyPrompter),
            _rt.handle().clone(),
            tx,
        )
        .unwrap();
        TestApp {
            app,
            rx: new_rx,
            _rt,
            tmp,
            keyring,
            secrets,
        }
    }
}

#[test]
fn draft_recovered_after_crash() {
    let mut t = TestApp::new();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().title, "a.sql");
    t.type_str("-- novo");
    t.app.autosave_now();
    let draft = drafts_dir(&t).join(format!("{}.sql", t.app.tabs().active().key));
    let session = session_path(&t);
    wait_until("draft and session files", || {
        draft.exists() && session.exists()
    });

    let mut t = t.crash(|_| {});
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "a.sql");
    assert!(tab.buffer.text().contains("-- novo"));
    assert!(tab.buffer.is_dirty());
    assert!(status_is(&t.app, &trf(Msg::DraftsRecovered, &[("n", &1)])));
    // One undo step back to what is on disk.
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1;\n");
}

#[test]
fn orphan_draft_opens_as_console() {
    let t = TestApp::new();
    let t = t.restart(|p| {
        let d = p.data_dir.join("drafts");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("tx.sql"), "select 9").unwrap();
        // Not a draft: wrong extension and an unsafe name.
        std::fs::write(d.join("tx.txt"), "no").unwrap();
        std::fs::write(d.join("a b.sql"), "no").unwrap();
    });
    let texts: Vec<String> = t.app.tabs().iter().map(|t| t.buffer.text()).collect();
    assert_eq!(texts, ["select 9"]);
    let tab = t.app.tabs().active();
    assert!(tab.path.is_none());
    assert!(tab.buffer.is_dirty());
    assert!(status_is(&t.app, &trf(Msg::DraftsRecovered, &[("n", &1)])));
    // The draft stays (a second crash loses nothing) under the same key.
    assert_eq!(tab.key, "tx");
    assert!(drafts_dir(&t).join("tx.sql").exists());
}

#[test]
fn clean_quit_and_save_remove_drafts() {
    let mut t = TestApp::new();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.type_str("-- x");
    t.app.autosave_now();
    let name = format!("{}.sql", t.app.tabs().active().key);
    let path = drafts_dir(&t).join(&name);
    wait_until("draft", || path.exists());
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    wait_until("draft removal after save", || !path.exists());

    // A console draft, then a normal shutdown.
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.type_str("select 5");
    t.app.autosave_now();
    wait_until("console draft", || !draft_files(&t).is_empty());
    let dir = drafts_dir(&t);
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Quit
    );
    let TestApp { app, _rt, .. } = t;
    wait_all(&_rt, app.shutdown());
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().ends_with(".sql"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn save_removes_the_draft_even_after_a_persist_error() {
    let mut t = TestApp::new();
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.type_str("-- x");
    t.app.autosave_now();
    let path = drafts_dir(&t).join(format!("{}.sql", t.app.tabs().active().key));
    wait_until("draft", || path.exists());
    // Some later write failed: every draft is due to be written again...
    t.send(AppEvent::PersistError("disk full".into()));
    // ...but the one on disk is still known, so saving deletes it.
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(!t.app.tabs().active().buffer.is_dirty());
    wait_until("draft removal after save", || !path.exists());
}

/// Opens `a.sql`, types `-- novo`, and waits for its draft and the session.
fn dirty_a_with_draft(t: &mut TestApp) -> String {
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.type_str("-- novo");
    t.app.autosave_now();
    let draft = drafts_dir(t).join(format!("{}.sql", t.app.tabs().active().key));
    let session = session_path(t);
    wait_until("draft and session", || draft.exists() && session.exists());
    t.app.tabs().active().buffer.text()
}

#[test]
fn draft_beats_file_changed_on_disk() {
    let mut t = TestApp::new();
    let text = dirty_a_with_draft(&mut t);
    let t = t.crash(|p| std::fs::write(p.workspace_dir.join("a.sql"), "select 2;\n").unwrap());
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "a.sql");
    assert_eq!(tab.buffer.text(), text);
    assert!(tab.buffer.is_dirty());
}

#[test]
fn draft_of_deleted_file_opens_as_console() {
    let mut t = TestApp::new();
    let text = dirty_a_with_draft(&mut t);
    let t = t.crash(|p| std::fs::remove_file(p.workspace_dir.join("a.sql")).unwrap());
    let tab = t.app.tabs().active();
    assert!(tab.path.is_none());
    assert_eq!(tab.buffer.text(), text);
    assert!(tab.buffer.is_dirty());
}

#[test]
fn input_closed_keeps_drafts() {
    let mut t = TestApp::new();
    let text = dirty_a_with_draft(&mut t);
    assert_eq!(t.send(AppEvent::InputClosed(None)), Control::Quit);
    let TestApp {
        app,
        rx,
        _rt,
        tmp,
        keyring,
        secrets,
    } = t;
    wait_all(&_rt, app.shutdown());
    let t = TestApp {
        app: App::new(
            AppPaths::under(tmp.path()).unwrap(),
            Settings::default(),
            secrets.clone(),
            tunnels(tmp.path()),
            Arc::new(DenyPrompter),
            _rt.handle().clone(),
            mpsc::channel().0,
        )
        .unwrap(),
        rx,
        _rt,
        tmp,
        keyring,
        secrets,
    };
    let tab = t.app.tabs().active();
    assert_eq!(tab.buffer.text(), text);
    assert!(tab.buffer.is_dirty());
}

#[test]
fn recovery_message_keeps_session_warning() {
    let t = TestApp::new();
    let t = t.restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), "garbage [[[").unwrap();
        let d = p.data_dir.join("drafts");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("tx.sql"), "select 9").unwrap();
    });
    let (msg, level) = t.app.status_message().unwrap();
    let prefix = tr(Msg::SessionInvalid).split("{msg}").next().unwrap();
    assert!(msg.contains(prefix), "{msg}");
    assert!(
        msg.contains(&trf(Msg::DraftsRecovered, &[("n", &1)])),
        "{msg}"
    );
    assert_ne!(level, databasetui::ui::statusbar::MessageLevel::Info);
}

impl TestApp {
    /// A second app over the same directories while this one keeps running.
    fn second_instance(&self) -> (App, Receiver<AppEvent>) {
        let paths = AppPaths::under(self.tmp.path()).unwrap();
        let settings = Settings {
            clipboard: ClipboardMode::Osc52,
            ..Settings::default()
        };
        let (tx, rx) = mpsc::channel();
        let app = App::new(
            paths,
            settings,
            test_secrets(),
            tunnels(self.tmp.path()),
            Arc::new(DenyPrompter),
            self._rt.handle().clone(),
            tx,
        )
        .unwrap();
        (app, rx)
    }
}

#[test]
fn second_instance_never_touches_session_or_drafts() {
    let mut t = TestApp::new();
    t.type_str("select 'first'");
    t.app.autosave_now();
    let draft = drafts_dir(&t).join(format!("{}.sql", t.app.tabs().active().key));
    let session = session_path(&t);
    wait_until("first draft and session", || {
        draft.exists() && session.exists()
    });
    let session_text = std::fs::read_to_string(&session).unwrap();

    let (mut second, _rx) = t.second_instance();
    let (msg, _) = second.status_message().expect("a warning");
    assert!(msg.contains(tr(Msg::InstanceLocked)), "{msg}");
    // The first one's session and draft are not adopted.
    let texts: Vec<String> = second.tabs().iter().map(|t| t.buffer.text()).collect();
    assert_eq!(texts, [""]);
    for c in "select 'second'".chars() {
        second.handle(AppEvent::Input(Event::Key(KeyEvent::new(
            KeyCode::Char(c),
            KeyModifiers::NONE,
        ))));
    }
    second.autosave_now();
    // Quitting lists the dirty console: nothing will keep its text.
    let quit = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert_eq!(
        second.handle(AppEvent::Input(Event::Key(quit))),
        Control::Continue
    );
    match second.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert!(message.contains("console-1"), "{message}")
        }
        other => panic!("expected a confirmation, got {other:?}"),
    }
    let yes = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        second.handle(AppEvent::Input(Event::Key(yes))),
        Control::Quit
    );
    wait_all(&t._rt, second.shutdown());

    assert_eq!(std::fs::read_to_string(&session).unwrap(), session_text);
    assert_eq!(std::fs::read_to_string(&draft).unwrap(), "select 'first'");
    assert_eq!(draft_files(&t).len(), 1, "{:?}", draft_files(&t));

    // Once the first one is gone, a new instance owns the folder again.
    let t = t.restart(|_| {});
    assert!(t
        .app
        .status_message()
        .is_none_or(|(m, _)| !m.contains(tr(Msg::InstanceLocked))));
    assert_eq!(t.app.tabs().active().buffer.text(), "select 'first'");
}

#[test]
fn output_search_stops_when_focus_leaves() {
    let mut t = TestApp::new();
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Char('/'));
    t.type_str("se");
    t.key(KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    let s = t.app.output().search.as_ref().expect("search kept");
    assert_eq!(s.text, "se");
    assert!(!s.editing);
    // Back in the panel, keys are commands again, not search text.
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Char('f'));
    assert_eq!(t.app.output().search.as_ref().unwrap().text, "se");
}

#[test]
fn palette_runs_panel_actions_on_the_panel() {
    let mut t = TestApp::new();
    t.plain(KeyCode::F(1)); // focus Files
    t.plain(KeyCode::F(1)); // hide it
    assert!(!t.app.visibility().files);
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyNewFile));
    t.plain(KeyCode::Enter);
    assert!(matches!(t.app.modal(), Some(Modal::Prompt { .. })));
    assert_eq!(t.app.focus(), Focus::Files);
    assert!(t.app.visibility().files);
}

#[test]
fn esc_keeps_the_panel_focused_with_vim() {
    let mut t = TestApp::vim();
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.focus(), Focus::Files);
    let mut t = TestApp::new();
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn altgr_types_in_the_output_search() {
    let mut t = TestApp::new();
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Char('/'));
    t.key(
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_eq!(t.app.output().search.as_ref().unwrap().text, "@");
}

fn filter_workspace(t: &TestApp) -> PathBuf {
    let ws = t.workspace().canonicalize().unwrap();
    std::fs::create_dir_all(ws.join("d/e")).unwrap();
    std::fs::write(ws.join("d/e/report.sql"), "select 2;\n").unwrap();
    ws
}

#[test]
fn files_filter_open_and_escape() {
    for vim in [false, true] {
        let mut t = if vim { TestApp::vim() } else { TestApp::new() };
        let ws = filter_workspace(&t);
        t.plain(KeyCode::F(1));
        t.plain(KeyCode::Char('/'));
        assert!(t.app.files().filter.as_ref().unwrap().editing);
        t.type_str("rep");
        t.plain(KeyCode::Enter); // ends the editing
        assert!(!t.app.files().filter.as_ref().unwrap().editing);
        t.plain(KeyCode::Enter); // FilesOpen on the match
        assert_eq!(
            t.app.tabs().active().path.as_deref(),
            Some(ws.join("d/e/report.sql").as_path())
        );
        assert_eq!(t.app.focus(), Focus::Editor);
        t.plain(KeyCode::F(1));
        assert_eq!(t.app.focus(), Focus::Files);
        t.plain(KeyCode::Esc);
        assert!(t.app.files().filter.is_none());
        assert_eq!(t.app.focus(), Focus::Files);
        let e = &t.app.files().entries[t.app.files().selected];
        assert_eq!(e.name, "report.sql");
        t.plain(KeyCode::Esc);
        // Standard: the second Esc leaves; vim: Esc never leaves.
        assert_eq!(
            t.app.focus(),
            if vim { Focus::Files } else { Focus::Editor }
        );
    }
}

#[test]
fn files_filter_esc_while_editing_clears() {
    let mut t = TestApp::vim();
    filter_workspace(&t);
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::Char('/'));
    t.type_str("rep");
    t.plain(KeyCode::Esc);
    assert!(t.app.files().filter.is_none());
    assert_eq!(t.app.focus(), Focus::Files);
}

/// The grid cursor of the active result tab.
fn grid_row(t: &TestApp) -> usize {
    t.app.tabs().active().results.active().unwrap().grid.row
}

#[test]
fn grid_search_moves_cursor() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select name from customers order by id;");
    t.plain(KeyCode::Char('/'));
    t.type_str("bia");
    t.plain(KeyCode::Enter);
    assert_eq!(grid_row(&t), 1);
    // The only match: `n` wraps around onto it.
    t.plain(KeyCode::Char('n'));
    assert_eq!(grid_row(&t), 1);
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::VimSearchWrapped));

    // Two matches: `n` and `N` move between rows.
    t.plain(KeyCode::Char('/'));
    t.plain(KeyCode::Backspace);
    t.plain(KeyCode::Backspace);
    t.plain(KeyCode::Backspace);
    t.type_str("a");
    t.plain(KeyCode::Enter);
    assert_eq!(grid_row(&t), 0);
    t.plain(KeyCode::Char('n'));
    assert_eq!(grid_row(&t), 1);
    t.key(KeyCode::Char('N'), KeyModifiers::SHIFT);
    assert_eq!(grid_row(&t), 0);

    t.plain(KeyCode::Char('/'));
    for _ in 0..4 {
        t.plain(KeyCode::Backspace);
    }
    t.type_str("zzz");
    t.plain(KeyCode::Enter);
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::GridNoMatch));
    // Esc while editing drops the search; Esc after Enter drops it too.
    t.plain(KeyCode::Char('/'));
    t.plain(KeyCode::Esc);
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .search
        .is_none());
    t.plain(KeyCode::Char('/'));
    t.type_str("a");
    t.plain(KeyCode::Enter);
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .search
        .is_some());
    t.plain(KeyCode::Esc);
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .search
        .is_none());
    assert_eq!(t.app.focus(), Focus::Bottom);
}

#[test]
fn copy_as_without_result_does_nothing() {
    let mut t = TestApp::new();
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.key(KeyCode::Char('Y'), KeyModifiers::SHIFT);
    assert!(t.app.modal().is_none());
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::NothingToCopy));
}

#[test]
fn new_result_clears_grid_anchor() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select name from customers order by id;");
    t.key(KeyCode::Down, KeyModifiers::SHIFT);
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .grid
        .anchor
        .is_some());
    t.plain(KeyCode::F(5));
    t.pump_until("rerun loaded", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 2
    });
    let g = t.app.tabs().active().results.active().unwrap().grid;
    assert_eq!(g.anchor, None);
    assert_eq!(g.selection().rows, g.row..=g.row);
    assert_eq!(g.selection().cols, g.col..=g.col);
}

#[test]
fn grid_search_pauses_then_ends_without_a_match() {
    let mut t = TestApp::new();
    run_and_focus_grid(&mut t, "select name from customers order by id;");
    // 2 cells, one per press: the first press pauses, the second ends.
    t.app.set_search_budget(1);
    t.plain(KeyCode::Char('/'));
    t.type_str("zzz");
    t.plain(KeyCode::Enter);
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::GridSearchContinues));
    t.plain(KeyCode::Char('n'));
    let (msg, _) = t.app.status_message().unwrap();
    assert_eq!(msg, tr(Msg::GridNoMatch));
}

// --- Network connection form, saved passwords and "Test connection" ---

fn connections_path(t: &TestApp) -> PathBuf {
    t.tmp.path().join("config").join("connections.toml")
}

fn saved_connections(t: &TestApp) -> Vec<ConnectionConfig> {
    ConnectionStore::load(connections_path(t))
        .unwrap()
        .connections
}

fn conn_form(app: &App) -> &ConnectionFormState {
    match app.modal() {
        Some(Modal::ConnectionForm(f)) => f,
        other => panic!("{other:?}"),
    }
}

/// Opens the new-connection form from the Databases panel.
fn open_new_form(t: &mut TestApp) {
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('a'));
    conn_form(&t.app);
}

/// Moves the form's focus to `field`.
fn form_focus(t: &mut TestApp, field: FormField) {
    for _ in 0..20 {
        if conn_form(&t.app).field == field {
            return;
        }
        t.plain(KeyCode::Tab);
    }
    panic!("{field:?} not reachable");
}

/// Fills a new Postgres connection `name` on `host:port` as user `u`.
fn fill_postgres(t: &mut TestApp, name: &str, host: &str, port: Option<u16>) {
    open_new_form(t);
    t.type_str(name);
    form_focus(t, FormField::Kind);
    t.plain(KeyCode::Right);
    form_focus(t, FormField::Host);
    t.type_str(host);
    if let Some(port) = port {
        form_focus(t, FormField::Port);
        for _ in 0..4 {
            t.plain(KeyCode::Backspace);
        }
        t.type_str(&port.to_string());
    }
    form_focus(t, FormField::User);
    t.type_str("u");
}

fn network_toml(id: &str, mode: &str) -> String {
    format!(
        "[[connection]]\nid = \"{id}\"\nname = \"net\"\nkind = \"postgres\"\nhost = \"localhost\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"{mode}\"\n"
    )
}

#[test]
fn save_network_connection_stores_secret() {
    let mut t = TestApp::new();
    fill_postgres(&mut t, "pg", "localhost", None);
    form_focus(&mut t, FormField::Password);
    t.type_str("s3");
    assert!(!t.screen().contains("s3"));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let saved = saved_connections(&t);
    let c = saved.iter().find(|c| c.name == "pg").expect("saved");
    assert_eq!(c.kind, DriverKind::Postgres);
    assert!(matches!(
        &c.params,
        ConnectionParams::Network {
            port: 5432,
            password: PasswordMode::Keyring,
            ..
        }
    ));
    let id = c.id.clone();
    wait_until("keyring write", || {
        keyring_password(&t.keyring, &id).as_deref() == Some("s3")
    });
    let fixture = t.tmp.path().join("fixture.db");
    let text = std::fs::read_to_string(connections_path(&t)).unwrap();
    let text = text.replace(fixture.to_str().unwrap(), "");
    assert!(!text.contains("s3"), "{text}");
}

#[test]
fn ask_password_never_reaches_the_keyring() {
    let mut t = TestApp::new();
    fill_postgres(&mut t, "pg", "localhost", None);
    form_focus(&mut t, FormField::Password);
    t.type_str("s3");
    form_focus(&mut t, FormField::PasswordMode);
    t.plain(KeyCode::Right);
    assert_eq!(conn_form(&t.app).password_mode, PasswordMode::Ask);
    t.plain(KeyCode::Enter);
    let id = saved_connections(&t)
        .into_iter()
        .find(|c| c.name == "pg")
        .unwrap()
        .id;
    t.pump_for(Duration::from_millis(200));
    assert_eq!(keyring_password(&t.keyring, &id), None);
}

/// A keyring that refuses every call.
struct DeadKeyring;

impl SecretStore for DeadKeyring {
    fn get(&self, _: &str) -> Result<Option<Secret>, SecretError> {
        Err(SecretError::Backend("locked".into()))
    }
    fn set(&self, _: &str, _: &Secret) -> Result<(), SecretError> {
        Err(SecretError::Backend("locked".into()))
    }
    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Err(SecretError::Backend("locked".into()))
    }
}

#[test]
fn keyring_failure_warns_and_keeps_the_password_in_memory() {
    let mut t = TestApp::with_keyring("", Arc::new(DeadKeyring));
    fill_postgres(&mut t, "pg", "localhost", None);
    form_focus(&mut t, FormField::Password);
    t.type_str("s3");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    // The first failure says the keyring is off for the process; a
    // later one, that this password stays in memory.
    t.pump_until("keyring warning", TIMEOUT, |a| {
        status_starts(a, tr(Msg::KeyringUnavailable))
            || status_starts(a, tr(Msg::KeyringStoreFailed))
    });
    let saved = saved_connections(&t);
    let c = saved.iter().find(|c| c.name == "pg").expect("saved");
    assert_eq!(
        t.secrets
            .recall(&c.id)
            .map(|s| s.expose().to_owned())
            .as_deref(),
        Some("s3"),
        "the password stays in memory"
    );

    // With the keyring off, the next saved password goes straight to
    // memory: no store is tried, so no second warning.
    t.plain(KeyCode::F(2)); // hide the Databases panel: the next F2 shows it
    fill_postgres(&mut t, "pg2", "localhost", None);
    form_focus(&mut t, FormField::Password);
    t.type_str("s4");
    t.plain(KeyCode::Enter);
    t.pump_for(Duration::from_millis(200));
    assert!(t.app.status_message().is_none_or(|(m, _)| {
        !m.starts_with(tr(Msg::KeyringStoreFailed)) && !m.starts_with(tr(Msg::KeyringUnavailable))
    }));
    let saved = saved_connections(&t);
    let c = saved.iter().find(|c| c.name == "pg2").expect("saved");
    assert_eq!(
        t.secrets
            .recall(&c.id)
            .map(|s| s.expose().to_owned())
            .as_deref(),
        Some("s4")
    );
}

fn status_starts(app: &App, prefix: &str) -> bool {
    app.status_message()
        .is_some_and(|(m, _)| m.starts_with(prefix))
}

#[test]
fn test_connection_reports_failure_without_saving() {
    let mut t = TestApp::new();
    open_new_form(&mut t);
    t.type_str("ghost");
    form_focus(&mut t, FormField::Path);
    let missing = t.tmp.path().join("no-such-dir").join("ghost.db");
    t.type_str(missing.to_str().unwrap());
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(conn_form(&t.app).test, TestState::Running);
    assert!(t.screen().contains(tr(Msg::FormTesting)));
    t.pump_until("test result", Duration::from_secs(2), |a| {
        matches!(&conn_form(a).test, TestState::Failed(_))
    });
    let TestState::Failed(msg) = conn_form(&t.app).test.clone() else {
        unreachable!()
    };
    let head: String = msg.chars().take(20).collect();
    assert!(t.screen().contains(&head), "{msg}");
    assert!(saved_connections(&t).iter().all(|c| c.name != "ghost"));
    // The form stays open with what was typed.
    assert_eq!(conn_form(&t.app).name, "ghost");
}

#[test]
fn test_connection_ok_shows_the_version() {
    let mut t = TestApp::new();
    open_new_form(&mut t);
    t.type_str("again");
    form_focus(&mut t, FormField::Path);
    let db = t.tmp.path().join("fixture.db");
    t.type_str(db.to_str().unwrap());
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("test result", TIMEOUT, |a| {
        matches!(&conn_form(a).test, TestState::Ok(_))
    });
    let TestState::Ok(line) = conn_form(&t.app).test.clone() else {
        unreachable!()
    };
    assert!(line.contains("SQLite"), "{line}");
    assert!(t.screen().contains(&line));
}

#[test]
fn test_connection_esc_aborts_and_keeps_form() {
    // Accepts the TCP connection (in the backlog) and never answers, so
    // connecting hangs until it is cancelled.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut t = TestApp::new();
    fill_postgres(&mut t, "hang", "127.0.0.1", Some(port));
    form_focus(&mut t, FormField::PasswordMode);
    t.plain(KeyCode::Left);
    assert_eq!(conn_form(&t.app).password_mode, PasswordMode::None);

    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_for(Duration::from_millis(300));
    assert_eq!(conn_form(&t.app).test, TestState::Running);
    // An answer for another test run is dropped.
    let version = ServerVersion::new(Product::Postgres, "16.4".into());
    t.send(AppEvent::ConnectTest {
        form_id: 999,
        result: Ok(version.clone()),
        tunnel: None,
        ssh_secrets: Vec::new(),
    });
    assert_eq!(conn_form(&t.app).test, TestState::Running);

    t.plain(KeyCode::Esc);
    assert_eq!(conn_form(&t.app).test, TestState::Idle);
    assert_eq!(conn_form(&t.app).name, "hang");
    // The test task is gone: its socket closes long before the 10 s
    // connect timeout.
    let (mut sock, _) = listener.accept().unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut buf = [0u8; 256];
    loop {
        match std::io::Read::read(&mut sock, &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(e) => panic!("the aborted test still holds its connection: {e}"),
        }
    }
    // Nothing arrives for the cancelled test, not even a late answer.
    for form_id in 0..4 {
        t.send(AppEvent::ConnectTest {
            form_id,
            result: Ok(version.clone()),
            tunnel: None,
            ssh_secrets: Vec::new(),
        });
    }
    t.pump_for(Duration::from_millis(200));
    assert_eq!(conn_form(&t.app).test, TestState::Idle);
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(saved_connections(&t).iter().all(|c| c.name != "hang"));
    drop(listener);
}

#[test]
fn delete_connection_forgets_secret() {
    let mut t = TestApp::with_connections_toml(&network_toml("pg1", "keyring"));
    t.keyring.set("pg1", &Secret::new("pw".into())).unwrap();
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('d'));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    wait_until("keyring delete", || {
        keyring_password(&t.keyring, "pg1").is_none()
    });
    assert!(saved_connections(&t).is_empty());
}

/// `network_toml` with an SSH tunnel through `bastion`.
fn ssh_toml(id: &str, mode: &str) -> String {
    format!(
        "{}\n[connection.ssh]\nhost = \"bastion\"\nsecrets = \"keyring\"\n",
        network_toml(id, mode)
    )
}

/// Fills the keyring with the three secrets of connection `id`.
fn keyring_with_ssh(t: &TestApp, id: &str) {
    t.keyring.set(id, &Secret::new("pw".into())).unwrap();
    for (user, secret) in [
        (
            format!("{id}:ssh-password"),
            "dbtui-ssh-v1\nu@bastion:22\nsp",
        ),
        (format!("{id}:ssh-passphrase"), "dbtui-ssh-v1\n/k/id\npp"),
    ] {
        t.keyring.set(&user, &Secret::new(secret.into())).unwrap();
    }
}

#[test]
fn delete_connection_forgets_ssh_secrets() {
    let mut t = TestApp::with_connections_toml(&ssh_toml("pg1", "ask"));
    keyring_with_ssh(&t, "pg1");
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('d'));
    t.plain(KeyCode::Enter);
    wait_until("keyring delete", || {
        ["pg1", "pg1:ssh-password", "pg1:ssh-passphrase"]
            .iter()
            .all(|u| keyring_password(&t.keyring, u).is_none())
    });
    assert!(saved_connections(&t).is_empty());
}

/// Editing a connection without touching its tunnel keeps the `ssh` block
/// and the SSH secrets.
#[test]
fn rename_keeps_ssh_and_its_secrets() {
    let mut t = TestApp::with_connections_toml(&ssh_toml("pg1", "keyring"));
    let before = saved_connections(&t)[0].ssh().cloned();
    assert!(before.is_some());
    keyring_with_ssh(&t, "pg1");
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.type_str("2");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    t.pump_for(Duration::from_millis(200));
    let saved = saved_connections(&t);
    assert_eq!(saved[0].name, "net2");
    assert_eq!(saved[0].ssh(), before.as_ref());
    for user in ["pg1", "pg1:ssh-password", "pg1:ssh-passphrase"] {
        assert!(keyring_password(&t.keyring, user).is_some(), "{user}");
    }
}

/// Another SSH host through the form forgets the SSH secrets (they belong
/// to the old tunnel) and keeps the database password.
#[test]
fn editing_the_ssh_host_forgets_ssh_secrets() {
    let mut t = TestApp::with_connections_toml(&ssh_toml("pg1", "keyring"));
    keyring_with_ssh(&t, "pg1");
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    assert!(conn_form(&t.app).ssh_on);
    form_focus(&mut t, FormField::SshHost);
    for _ in 0.."bastion".len() {
        t.plain(KeyCode::Backspace);
    }
    t.type_str("other");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    assert_eq!(
        saved_connections(&t)[0].ssh().map(|s| s.host.as_str()),
        Some("other")
    );
    wait_until("keyring delete", || {
        ["pg1:ssh-password", "pg1:ssh-passphrase"]
            .iter()
            .all(|u| keyring_password(&t.keyring, u).is_none())
    });
    assert!(keyring_password(&t.keyring, "pg1").is_some());
}

#[test]
fn forget_password_waits_for_toml_write() {
    let mut t = TestApp::with_connections_toml(&network_toml("pg1", "keyring"));
    t.keyring.set("pg1", &Secret::new("pw".into())).unwrap();
    t.secrets.remember("pg1", Secret::new("pw".into()));
    // The save writes a temp file next to `connections.toml` first: a
    // directory in its place makes the write fail (even as root).
    let mut tmp = connections_path(&t).into_os_string();
    tmp.push(".tmp");
    std::fs::create_dir(&tmp).unwrap();
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    form_focus(&mut t, FormField::PasswordMode);
    t.plain(KeyCode::Right);
    assert_eq!(conn_form(&t.app).password_mode, PasswordMode::Ask);
    t.plain(KeyCode::Enter);
    let failed = tr(Msg::ConnectionsSaveFailed);
    let failed = failed.split('{').next().unwrap();
    assert!(
        status_starts(&t.app, failed),
        "{:?}",
        t.app.status_message()
    );
    t.pump_for(Duration::from_millis(200));
    assert_eq!(keyring_password(&t.keyring, "pg1").as_deref(), Some("pw"));
    assert_eq!(
        t.secrets
            .recall("pg1")
            .map(|s| s.expose().to_owned())
            .as_deref(),
        Some("pw")
    );
    assert!(matches!(
        saved_connections(&t)[0].params,
        ConnectionParams::Network {
            password: PasswordMode::Keyring,
            ..
        }
    ));
}

#[test]
fn changing_the_engine_forgets_the_saved_password() {
    let mut t = TestApp::with_connections_toml(&network_toml("pg1", "keyring"));
    t.keyring.set("pg1", &Secret::new("pw".into())).unwrap();
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    assert!(conn_form(&t.app).keeps_saved_password());
    assert!(t.screen().contains(tr(Msg::FormPasswordKeep)));
    form_focus(&mut t, FormField::Kind);
    t.plain(KeyCode::Right);
    assert_eq!(conn_form(&t.app).kind, DriverKind::Mysql);
    assert_eq!(conn_form(&t.app).port, "3306");
    assert!(!conn_form(&t.app).keeps_saved_password());
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    wait_until("keyring delete", || {
        keyring_password(&t.keyring, "pg1").is_none()
    });
    assert_eq!(saved_connections(&t)[0].kind, DriverKind::Mysql);
}

#[test]
fn editing_only_the_name_keeps_manual_transactions() {
    let mut t = TestApp::with_connections_toml(&format!(
        "{}transactions = \"manual\"\ntls = \"verify-full\"\n",
        network_toml("pg1", "ask")
    ));
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    assert_eq!(conn_form(&t.app).transactions, TxDefault::Manual);
    t.type_str("2");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let saved = saved_connections(&t);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "net2");
    assert_eq!(saved[0].transactions, TxDefault::Manual);
    assert!(matches!(
        &saved[0].params,
        ConnectionParams::Network {
            password: PasswordMode::Ask,
            tls: TlsMode::VerifyFull,
            ..
        }
    ));
}

// --- Password prompt and retry of the action that needed the connection ---

/// A saved Postgres connection `f1` named `fake` on the fake server `host`.
fn fake_toml(host: &str, mode: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"postgres\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"{mode}\"\n"
    )
}

/// The metadata key of `f1`'s database `app`.
fn app_key() -> MetaKey {
    MetaKey::new("f1", Some("app"))
}

/// Waits for completion's metadata of `key` (its search path and every
/// schema in it): its worker connected and answered.
fn completion_loaded(t: &mut TestApp, key: &MetaKey) {
    t.pump_until("completion's metadata", TIMEOUT, |a| {
        let cache = a.metadata();
        a.completion_search_path_state(key) == Some(&LoadState::Loaded)
            && cache.search_path(key).is_some_and(|path| {
                path.iter()
                    .all(|s| cache.schema_state(key, s) == Some(&LoadState::Loaded))
            })
    });
}

/// A fake Postgres server at `fake://{name}` that only accepts `ok`.
fn fake_server(name: &str) -> (String, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host)
            .password("ok")
            .schemas(&["sales_schema"]),
    );
    (host, server)
}

/// An app whose only connection is `f1` on the fake server `name`.
fn fake_app(name: &str, mode: &str) -> (TestApp, FakeServer) {
    let (host, server) = fake_server(name);
    (
        TestApp::with_connections_toml(&fake_toml(&host, mode)),
        server,
    )
}

fn password_modal(app: &App) -> Option<(&str, Option<&str>)> {
    match app.modal() {
        Some(Modal::Password { conn_id, error, .. }) => Some((conn_id, error.as_deref())),
        _ => None,
    }
}

/// Picks `f1` for the active tab, types `sql` and runs it; waits for the
/// password dialog.
fn run_until_prompt(t: &mut TestApp, sql: &str) {
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    // The database step: `Enter` before the list loads takes the default.
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("f1"));
    t.type_str(sql);
    t.plain(KeyCode::F(5));
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
}

fn ok_entries(app: &App, sql: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.sql == sql && e.status == RunStatus::Ok)
        .count()
}

#[test]
fn missing_password_prompts_then_runs() {
    let (mut t, server) = fake_app("missing_password_prompts_then_runs", "keyring");
    run_until_prompt(&mut t, "select 1");
    assert_eq!(password_modal(&t.app), Some(("f1", None)));
    assert_eq!(server.attempts(), 0, "no password: the server is not asked");
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    // Completion's worker loads once the run brought the password.
    completion_loaded(&mut t, &app_key());
    assert_eq!(server.connections(), 2);
    assert_eq!(server.executed(), ["select 1"]);
    // Asking for the password is not an error of the run.
    assert!(t
        .app
        .output()
        .entries
        .iter()
        .all(|e| e.status == RunStatus::Ok));
    // It worked: now it is saved in the keyring too.
    wait_until("keyring write", || {
        keyring_password(&t.keyring, "f1").as_deref() == Some("ok")
    });
}

#[test]
fn prompted_password_waits_for_a_working_connection() {
    let host = "fake://prompted_password_waits_for_a_working_connection";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .password("ok")
            .connect(databasetui::db::testing::FakeConnect::Hang),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml(host, "keyring"));
    run_until_prompt(&mut t, "select 6");
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the attempt", TIMEOUT, |_| server.attempts() >= 1);
    t.pump_for(Duration::from_millis(200));
    // Not connected yet: in memory only.
    assert_eq!(keyring_password(&t.keyring, "f1"), None);
    assert_eq!(
        t.secrets
            .recall("f1")
            .map(|s| s.expose().to_owned())
            .as_deref(),
        Some("ok")
    );
}

#[test]
fn typed_password_not_saved_after_another_failure() {
    let host = "fake://typed_password_not_saved_after_another_failure";
    let failing = FakeBehaviour::new(host).password("ok").connect(
        databasetui::db::testing::FakeConnect::Fail(DbError::Connect("network unreachable".into())),
    );
    register_fake(DriverKind::Postgres, failing);
    let mut t = TestApp::with_connections_toml(&fake_toml(host, "keyring"));
    run_until_prompt(&mut t, "select 9");
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the failed run", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == "select 9" && e.status == RunStatus::Error)
    });
    // The server comes back: the password typed earlier (still in memory)
    // connects, but it was never verified against this server, so it is
    // not saved in the keyring.
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).password("ok"),
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 9") == 1);
    // The run's session, then completion's worker with the same password.
    completion_loaded(&mut t, &app_key());
    assert_eq!(server.connections(), 2);
    t.pump_for(Duration::from_millis(200));
    assert_eq!(keyring_password(&t.keyring, "f1"), None);
}

#[test]
fn replaced_run_says_it_was_dropped() {
    let (mut t, _server) = fake_app("replaced_run_says_it_was_dropped", "ask");
    // Two tabs on the same connection run before either prompt shows.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t.type_str("select 7");
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t.type_str("select 8");
    t.plain(KeyCode::F(5));
    t.pump_until("the second failure replaces the first run", TIMEOUT, |a| {
        status_is(a, tr(Msg::ConnectAborted))
    });
    assert!(password_modal(&t.app).is_some());
    assert!(matches!(
        t.app.pending_connect(),
        Some(databasetui::app::PendingConnect::Execute { .. })
    ));
}

#[test]
fn wrong_password_reprompts() {
    let (mut t, server) = fake_app("wrong_password_reprompts", "keyring");
    run_until_prompt(&mut t, "select 2");
    t.type_str("no");
    t.plain(KeyCode::Enter);
    t.pump_until(
        "the dialog again, with the server's message",
        TIMEOUT,
        |a| password_modal(a).is_some_and(|(_, e)| e.is_some()),
    );
    let (_, error) = password_modal(&t.app).unwrap();
    assert!(error.unwrap().contains("password authentication failed"));
    // The rejected password never reaches the keyring.
    assert_eq!(keyring_password(&t.keyring, "f1"), None);
    assert!(t.screen().contains("password authentication failed"));
    assert_eq!(server.connections(), 0);
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 2") == 1);
    // Only the password that worked is saved.
    wait_until("keyring write", || {
        keyring_password(&t.keyring, "f1").as_deref() == Some("ok")
    });
}

#[test]
fn password_never_rendered() {
    let (mut t, _server) = fake_app("password_never_rendered", "keyring");
    run_until_prompt(&mut t, "select 3");
    assert!(
        !t.screen().contains("ok"),
        "no `ok` on screen before typing"
    );
    t.type_str("ok");
    let screen = t.screen();
    assert!(screen.contains("••"), "{screen}");
    assert!(!screen.contains("ok"), "{screen}");
    assert!(screen.contains(&trf(Msg::PasswordTitle, &[("name", &"fake")])));
    assert!(!format!("{:?}", t.app.modal()).contains("ok"));
}

#[test]
fn escape_password_drops_action() {
    let (mut t, server) = fake_app("escape_password_drops_action", "ask");
    run_until_prompt(&mut t, "select 4");
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    t.pump_for(Duration::from_millis(200));
    assert_eq!(server.attempts(), 0);
    assert_eq!(ok_entries(&t.app, "select 4"), 0);
    assert!(t.app.tabs().active().running.is_none());
    assert!(t.app.pending_connect().is_none());
}

/// Feeds events until the screen shows `text`.
fn screen_until(t: &mut TestApp, text: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !t.screen().contains(text) {
        assert!(Instant::now() < deadline, "timed out waiting for {text:?}");
        t.pump_for(Duration::from_millis(20));
    }
}

/// With the fake connection expanded (its databases loading), waits for
/// the default database `app` and expands it: its schema shows, through
/// the same worker that listed the databases.
fn expand_default_database(t: &mut TestApp) {
    screen_until(t, "app *");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    screen_until(t, "sales_schema");
}

fn count_on_screen(t: &mut TestApp, text: &str) -> usize {
    t.screen().matches(text).count()
}

/// An app whose connection `f1` reaches a fake Postgres with the databases
/// `app` (the default) and `other`; the tree shows the connection
/// expanded and both databases expanded, each with its `public` schema.
fn two_databases_expanded(name: &str) -> (TestApp, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host).databases(&["app", "other"]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml(&host, "none"));
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "other");
    assert!(t.screen().contains("app *"));
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "public");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    let deadline = Instant::now() + TIMEOUT;
    while count_on_screen(&mut t, "public") < 2 {
        assert!(Instant::now() < deadline, "timed out waiting for other");
        t.pump_for(Duration::from_millis(20));
    }
    (t, server)
}

fn meta_session(app: &App, database: &str) -> Option<u64> {
    app.metadata_session(&MetaKey::new("f1", Some(database)))
}

#[test]
fn reload_database_closes_only_its_worker() {
    let (mut t, server) = two_databases_expanded("reload_database_closes_only_its_worker");
    // One worker per database; `app`'s also listed the databases.
    assert_eq!(server.connections(), 2);
    let app_worker = meta_session(&t.app, "app").expect("app worker");
    let other_worker = meta_session(&t.app, "other").expect("other worker");
    assert_ne!(app_worker, other_worker);
    // `R` on `other` (selected) reloads that database only.
    t.key(KeyCode::Char('R'), KeyModifiers::SHIFT);
    t.pump_until("other reconnected", TIMEOUT, |a| {
        meta_session(a, "other").is_some_and(|id| id != other_worker)
    });
    let deadline = Instant::now() + TIMEOUT;
    while count_on_screen(&mut t, "public") < 2 {
        assert!(Instant::now() < deadline, "timed out waiting for other");
        t.pump_for(Duration::from_millis(20));
    }
    assert_eq!(meta_session(&t.app, "app"), Some(app_worker));
    assert_eq!(server.connections(), 3);
}

#[test]
fn reload_connection_closes_all_its_workers() {
    let (mut t, server) = two_databases_expanded("reload_connection_closes_all_its_workers");
    let app_worker = meta_session(&t.app, "app").expect("app worker");
    let other_worker = meta_session(&t.app, "other").expect("other worker");
    for _ in 0..3 {
        t.plain(KeyCode::Up);
    }
    t.key(KeyCode::Char('R'), KeyModifiers::SHIFT);
    // The connection collapses its databases and lists them again from a
    // new worker of the default database.
    assert_eq!(meta_session(&t.app, "other"), None);
    t.pump_until("databases listed again", TIMEOUT, |a| {
        meta_session(a, "app").is_some_and(|id| id != app_worker)
    });
    screen_until(&mut t, "app *");
    assert_eq!(count_on_screen(&mut t, "public"), 0);
    assert_ne!(meta_session(&t.app, "app"), Some(other_worker));
    assert_eq!(server.connections(), 3);
}

#[test]
fn tree_expand_prompts_password() {
    let (mut t, server) = fake_app("tree_expand_prompts_password", "ask");
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    assert!(!t.screen().contains("sales_schema"));
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    expand_default_database(&mut t);
    assert_eq!(server.connections(), 1);
    // `ask` passwords never reach the keyring.
    assert_eq!(keyring_password(&t.keyring, "f1"), None);
}

#[test]
fn tree_password_escape_stops_loading() {
    let (mut t, server) = fake_app("tree_password_escape_stops_loading", "ask");
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.plain(KeyCode::Esc);
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert!(!t.screen().contains(tr(Msg::DbTreeLoading)));
    // Expanding again asks again.
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    expand_default_database(&mut t);
    assert_eq!(server.connections(), 1);
}

#[test]
fn test_connection_prompts_for_password_and_retests() {
    let (host, server) = fake_server("test_connection_prompts_for_password");
    let mut t = TestApp::new();
    fill_postgres(&mut t, "pgfake", &host, None);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    assert!(t
        .screen()
        .contains(&trf(Msg::PasswordTitle, &[("name", &"pgfake")])));
    // Esc goes back to the form, test dropped.
    t.plain(KeyCode::Esc);
    assert_eq!(conn_form(&t.app).test, TestState::Idle);
    assert_eq!(conn_form(&t.app).name, "pgfake");
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    // Again, with the password: back to the form with the test running.
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    assert_eq!(conn_form(&t.app).test, TestState::Running);
    t.pump_until("test result", TIMEOUT, |a| {
        matches!(&conn_form(a).test, TestState::Ok(_))
    });
    assert_eq!(server.connections(), 1);
    // The password went into the form (saved with it, if saved).
    assert_eq!(
        conn_form(&t.app)
            .typed_password()
            .map(|s| s.expose().to_owned())
            .as_deref(),
        Some("ok")
    );
    assert!(saved_connections(&t).iter().all(|c| c.name != "pgfake"));
}

#[test]
fn keyring_unavailable_warns_once() {
    let (host, _server) = fake_server("keyring_unavailable_warns_once");
    let mut t = TestApp::with_keyring(&fake_toml(&host, "keyring"), Arc::new(DeadKeyring));
    run_until_prompt(&mut t, "select 5");
    assert!(
        status_starts(&t.app, tr(Msg::KeyringUnavailable)),
        "{:?}",
        t.app.status_message()
    );
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::F(5));
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.pump_for(Duration::from_millis(100));
    assert!(!status_starts(&t.app, tr(Msg::KeyringUnavailable)));
}

// --- Connection and database per tab, session events ---

/// A saved Postgres connection `f1` (`fake`, no password) on the fake
/// server registered with `behaviour` at `fake://{name}`.
fn fake_pg_app(
    name: &str,
    behaviour: impl FnOnce(FakeBehaviour) -> FakeBehaviour,
) -> (TestApp, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(DriverKind::Postgres, behaviour(FakeBehaviour::new(&host)));
    (
        TestApp::with_connections_toml(&fake_toml(&host, "none")),
        server,
    )
}

fn database_picker(app: &App) -> Option<(&str, Option<&[String]>, usize)> {
    match app.modal() {
        Some(Modal::DatabasePicker {
            conn_id,
            items,
            selected,
        }) => Some((conn_id.as_str(), items.as_deref(), *selected)),
        _ => None,
    }
}

/// F6 on the fake connection `f1`, then its database list (waited for)
/// and `Enter` on the database at `index`.
fn pick_fake_database(t: &mut TestApp, index: usize) {
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("the databases", TIMEOUT, |a| {
        database_picker(a).is_some_and(|(_, items, _)| items.is_some())
    });
    while database_picker(&t.app).is_some_and(|(_, _, s)| s > index) {
        t.plain(KeyCode::Up);
    }
    while database_picker(&t.app).is_some_and(|(_, _, s)| s < index) {
        t.plain(KeyCode::Down);
    }
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

fn tab_session(app: &App) -> Option<u64> {
    app.tabs().active().session.as_ref().map(|s| s.id)
}

#[test]
fn picker_two_steps_for_postgres() {
    let (mut t, _server) = fake_pg_app("picker_two_steps_for_postgres", |b| {
        b.databases(&["app", "other"])
    });
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    // Step 2: the databases load in the background.
    assert_eq!(database_picker(&t.app), Some(("f1", None, 0)));
    assert!(t.screen().contains(tr(Msg::DbTreeLoading)));
    t.pump_until("the databases", TIMEOUT, |a| {
        database_picker(a).is_some_and(|(_, items, _)| items.is_some())
    });
    let (_, items, selected) = database_picker(&t.app).unwrap();
    assert_eq!(items.unwrap(), ["app", "other"]);
    assert_eq!(selected, 0, "the connection's database comes first");
    // Esc goes back to step 1; the list is cached now.
    t.plain(KeyCode::Esc);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
    t.plain(KeyCode::Enter);
    let (_, items, _) = database_picker(&t.app).unwrap();
    assert_eq!(items.unwrap(), ["app", "other"]);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let tab = t.app.tabs().active();
    assert_eq!(tab.connection_id.as_deref(), Some("f1"));
    assert_eq!(tab.database.as_deref(), Some("other"));
    assert!(t.screen().contains(" fake/other "), "{}", t.screen());
    // The restored session remembers the database.
    let mut t = t.restart(|_| {});
    let tab = t.app.tabs().active();
    assert_eq!(tab.connection_id.as_deref(), Some("f1"));
    assert_eq!(tab.database.as_deref(), Some("other"));
    assert!(t.screen().contains(" fake/other "));
}

#[test]
fn picker_database_opens_the_session_there() {
    let (mut t, server) = fake_pg_app("picker_database_opens_the_session_there", |b| {
        b.databases(&["app", "other"])
    });
    pick_fake_database(&mut t, 1);
    completion_loaded(&mut t, &MetaKey::new("f1", Some("other")));
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    let first = tab_session(&t.app).expect("a session");
    // Back to `app`: PostgreSQL closes the session; the next run opens
    // another one there.
    pick_fake_database(&mut t, 0);
    assert!(tab_session(&t.app).is_none());
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("app"));
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 2);
    assert_ne!(tab_session(&t.app), Some(first));
    completion_loaded(&mut t, &app_key());
    // The picker's worker, completion's two (one per database) and the
    // tab's two sessions.
    assert_eq!(server.connections(), 5);
    // Only the workers in use stay open: no tab is on `other` any more,
    // so completion's worker there closed; the tab's session and
    // completion's worker on `app` remain.
    let other = MetaKey::new("f1", Some("other"));
    t.pump_until("the unused worker to close", TIMEOUT, |a| {
        a.metadata_session(&other).is_none() && server.open_sessions() == 2
    });
    assert!(t.app.metadata_session(&app_key()).is_some());
}

#[test]
fn file_remembers_its_database() {
    let (mut t, _server) = fake_pg_app("file_remembers_its_database", |b| {
        b.databases(&["app", "other"])
    });
    t.key(KeyCode::Left, KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().title, "a.sql");
    pick_fake_database(&mut t, 1);
    let index = t.index_text();
    assert!(index.contains("connection = \"f1\""), "{index}");
    assert!(index.contains("database = \"other\""), "{index}");
}

#[test]
fn disconnect_frees_tab() {
    let (mut t, _server) = fake_pg_app("disconnect_frees_tab", |b| {
        b.respond(
            "select lost",
            FakeExec::Fail(DbError::ConnectionLost("server closed".into())),
        )
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open
    });
    let screen = t.screen();
    // The tab's label and the editor's header.
    assert!(screen.contains(" console-1● TX "), "{screen}");
    assert!(screen.contains(" fake/app TX ─"), "{screen}");
    let first = tab_session(&t.app).expect("a session");
    t.type_str(";\nselect lost");
    t.plain(KeyCode::F(5));
    t.pump_until("the session to end", TIMEOUT, |a| {
        a.tabs().active().session.is_none()
    });
    let tab = t.app.tabs().active();
    assert!(tab.running.is_none());
    assert_eq!(tab.tx, TxState::Idle);
    let (status, _) = t.app.status_message().unwrap();
    assert!(status.contains(tr(Msg::TxLost)), "{status}");
    assert!(status.contains("server closed"), "{status}");
    t.pump_until("the failure in the Output", TIMEOUT, |a| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == "select lost" && e.status == RunStatus::Error)
    });
    // The next run reconnects.
    t.plain(KeyCode::F(5));
    t.pump_until("a new session", TIMEOUT, |a| {
        tab_session(a).is_some_and(|id| id != first)
    });
}

#[test]
fn worker_panic_frees_tab() {
    let (mut t, _server) = fake_pg_app("worker_panic_frees_tab", |b| {
        b.respond("select boom", FakeExec::Panic)
    });
    pick_fake_database(&mut t, 0);
    t.type_str("select boom");
    t.plain(KeyCode::F(5));
    t.pump_until("the worker to die", TIMEOUT, |a| {
        a.tabs().active().session.is_none()
    });
    assert!(t.app.tabs().active().running.is_none());
    let prefix = trf(Msg::WorkerDied, &[("message", &"")]);
    assert!(
        status_starts(&t.app, &prefix),
        "{:?}",
        t.app.status_message()
    );
    // The grid shows the error too.
    assert!(t.screen().contains("fake server panicked"));
    t.pump_until("the run in the Output", TIMEOUT, |a| {
        a.output().entries.iter().any(|e| e.sql == "select boom")
    });
    let entry = t
        .app
        .output()
        .entries
        .iter()
        .find(|e| e.sql == "select boom")
        .unwrap();
    assert_eq!(entry.status, RunStatus::Error);
    assert!(entry.error.as_deref().unwrap().contains("panicked"));
}

#[test]
fn old_server_warns_once() {
    let (mut t, server) = fake_pg_app("old_server_warns_once", |b| {
        b.version(Product::Postgres, "12.9")
    });
    let warning = trf(
        Msg::ServerTooOld,
        &[
            ("product", &"PostgreSQL"),
            ("version", &"12.9"),
            ("min", &"13"),
        ],
    );
    let warned = |a: &App| {
        a.status_message()
            .is_some_and(|(m, _)| m.contains(&warning))
    };
    // The first connection (the picker's, listing the databases) warns.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("the warning", TIMEOUT, warned);
    t.pump_until("the databases", TIMEOUT, |a| {
        database_picker(a).is_some_and(|(_, items, _)| items.is_some())
    });
    t.plain(KeyCode::Enter);
    // The tab's own session, then another tab's: no second warning.
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| {
        assert!(!warned(a), "warned again");
        ok_entries(a, "select 1") == 1
    });
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    pick_fake_database(&mut t, 0);
    t.type_str("select 2");
    t.plain(KeyCode::F(5));
    t.pump_until("the second run", TIMEOUT, |a| {
        assert!(!warned(a), "warned again");
        ok_entries(a, "select 2") == 1
    });
    assert_eq!(server.connections(), 3);
}

#[test]
fn kind_mismatch_warns() {
    let host = "fake://kind_mismatch_warns";
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host).version(Product::Mariadb, "11.4.2-MariaDB"),
    );
    let toml = format!(
        "[[connection]]\nid = \"m1\"\nname = \"my\"\nkind = \"mysql\"\nhost = \"{host}\"\n\
         port = 3306\nuser = \"u\"\npassword = \"none\"\n"
    );
    let mut t = TestApp::with_connections_toml(&toml);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    let warning = trf(
        Msg::KindMismatch,
        &[("chosen", &"MySQL"), ("server", &"MariaDB")],
    );
    t.pump_until("the warning", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| m.contains(&warning))
    });
}

#[test]
fn picker_asks_password_then_lists_databases() {
    let (mut t, server) = fake_app("picker_asks_password_then_lists_databases", "ask");
    t.type_str("select 9");
    t.plain(KeyCode::F(5));
    // F5 without a connection: the picker, then its database step.
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { .. })
    ));
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    assert!(matches!(
        t.app.pending_connect(),
        Some(databasetui::app::PendingConnect::Databases { .. })
    ));
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    // The database step comes back and loads.
    assert_eq!(
        database_picker(&t.app).map(|(c, i, _)| (c, i)),
        Some(("f1", None))
    );
    t.pump_until("the databases", TIMEOUT, |a| {
        database_picker(a).is_some_and(|(_, items, _)| items.is_some())
    });
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("app"));
    // ... and the run F5 asked for goes on, with the password typed.
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 9") == 1);
    assert_eq!(server.connections(), 2);
}

#[test]
fn picker_password_escape_gives_up() {
    let (mut t, _server) = fake_app("picker_password_escape_gives_up", "ask");
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert!(t.app.tabs().active().connection_id.is_none());
}

/// A saved MySQL connection `m1` (`my`) on the fake server at `host`.
fn fake_mysql_toml(host: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"my\"\nkind = \"mysql\"\nhost = \"{host}\"\n\
         port = 3306\nuser = \"u\"\ndatabase = \"app\"\npassword = \"none\"\n"
    )
}

#[test]
fn mysql_switches_database_in_the_session() {
    let host = "fake://mysql_switches_database_in_the_session";
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host).databases(&["app", "other"]),
    );
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    pick_fake_database(&mut t, 0);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    let session = tab_session(&t.app).expect("a session");
    // `USE` in the same session; the tab follows the session.
    pick_fake_database(&mut t, 1);
    t.pump_until("the database change", TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some("other")
    });
    assert_eq!(tab_session(&t.app), Some(session));
    assert!(t.screen().contains(" my/other "));
}

// --- Transactions: F7/F8, the mode toggle and transaction-aware closing ---

/// An app whose fixture SQLite connection `c1` also has the `extra` TOML
/// lines (`transactions = "manual"`, `production = true`).
fn sqlite_app_with(extra: &str) -> TestApp {
    let t = TestApp::new();
    let db = t.tmp.path().join("fixture.db");
    t.restart(|p| {
        let toml = format!(
            "[[connection]]\nid = \"c1\"\nname = \"{CONN_NAME}\"\nkind = \"sqlite\"\npath = {:?}\n{extra}",
            db.to_str().unwrap()
        );
        std::fs::write(p.config_dir.join("connections.toml"), toml).unwrap();
    })
}

/// Runs the whole text of the active tab (Ctrl+A, F5) and waits for the
/// run to end with the transaction `tx` (reported after the statement).
fn run_all(t: &mut TestApp, tx: TxState) {
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().tx == tx
    });
}

fn tx_close(app: &App) -> Option<(u64, &databasetui::app::tx::AfterTx)> {
    match app.modal() {
        Some(Modal::TxClose { tab, then, .. }) => Some((*tab, then)),
        _ => None,
    }
}

/// Runs the palette action titled `title`.
fn palette_action(t: &mut TestApp, title: Msg) {
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.type_str(tr(title));
    t.plain(KeyCode::Enter);
}

#[test]
fn manual_mode_commit_with_f7() {
    let mut t = sqlite_app_with("transactions = \"manual\"\n");
    t.pick_connection();
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    t.type_str("insert into customers values (3, 'Cid')");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open
    });
    t.pump_until("the run", TIMEOUT, |a| a.tabs().active().running.is_none());
    let screen = t.screen();
    assert!(screen.contains("console-1● TX "), "{screen}");
    assert_eq!(t.customers_named("Cid"), 0);
    t.plain(KeyCode::F(7));
    t.pump_until("the commit", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Idle
    });
    assert_eq!(t.customers_named("Cid"), 1);
    let tab = t.app.tabs().active();
    assert_eq!(tab.tx_mode, TxMode::Manual);
    let screen = t.screen();
    assert!(!screen.contains("console-1● TX "), "{screen}");
    assert!(screen.contains("console-1● MANUAL"), "{screen}");
}

#[test]
fn rollback_with_f8() {
    let mut t = sqlite_app_with("transactions = \"manual\"\n");
    t.pick_connection();
    t.type_str("insert into customers values (3, 'Cid')");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open
    });
    t.pump_until("the run", TIMEOUT, |a| a.tabs().active().running.is_none());
    t.plain(KeyCode::F(8));
    t.pump_until("the rollback", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Idle
    });
    t.wait_write_lock_free();
    assert_eq!(t.customers_named("Cid"), 0);
}

#[test]
fn commit_without_transaction_says_so() {
    let mut t = TestApp::new();
    t.plain(KeyCode::F(7));
    assert!(status_is(&t.app, tr(Msg::NoTransaction)));
    t.pick_connection();
    t.type_str("select 1");
    run_all(&mut t, TxState::Idle);
    t.plain(KeyCode::F(8));
    assert!(status_is(&t.app, tr(Msg::NoTransaction)));
}

#[test]
fn close_tab_with_tx_asks() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("begin; insert into customers values (3, 'Cid');");
    run_all(&mut t, TxState::Open);
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(
        matches!(
            tx_close(&t.app),
            Some((tab, databasetui::app::tx::AfterTx::CloseTab)) if tab == id
        ),
        "{:?}",
        t.app.modal()
    );
    // Esc keeps the tab and its transaction.
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().active().id, id);
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Char('R'));
    // Then the unsaved console asks as usual.
    t.pump_until("the discard question", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Confirm { .. }))
    });
    t.plain(KeyCode::Enter);
    assert!(t.app.tabs().iter().all(|x| x.id != id));
    t.wait_write_lock_free();
    assert_eq!(t.customers_named("Cid"), 0);
}

#[test]
fn quit_with_open_transactions() {
    let mut t = TestApp::new();
    // Tab 1 writes in a transaction; tab 2 has none; tab 3 only began one.
    t.pick_connection();
    t.type_str("begin; insert into customers values (3, 'Cid');");
    run_all(&mut t, TxState::Open);
    let first = t.app.tabs().active().id;
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pick_connection();
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pick_connection();
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    let third = t.app.tabs().active().id;
    assert_eq!(t.app.tabs().active().tx, TxState::Open);

    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Continue
    );
    assert!(
        matches!(
            tx_close(&t.app),
            Some((tab, databasetui::app::tx::AfterTx::Quit)) if tab == first
        ),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Char('c'));
    t.pump_until("the third tab's question", TIMEOUT, |a| {
        tx_close(a).is_some_and(|(tab, _)| tab == third)
    });
    assert_eq!(t.plain(KeyCode::Esc), Control::Continue);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().get(third).unwrap().tx, TxState::Open);
    assert_eq!(t.app.tabs().get(first).unwrap().tx, TxState::Idle);
    assert_eq!(t.customers_named("Cid"), 1);
}

#[test]
fn tx_close_commit_fails_keeps_tab() {
    let (mut t, server) = fake_pg_app("tx_close_commit_fails_keeps_tab", |b| {
        b.commit_error(DbError::Query {
            message: "commit refused".into(),
            position: None,
        })
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open
    });
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
    t.plain(KeyCode::Char('C'));
    t.pump_until("the error", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| m.contains("commit refused"))
    });
    assert!(t.app.modal().is_none());
    let tab = t.app.tabs().active();
    assert_eq!(tab.id, id);
    assert_eq!(tab.tx, TxState::Open);
    assert!(tab.session.is_some());
    assert_eq!(server.commits(), 0);
}

/// The transaction ended with its session while the dialog was open: neither
/// answer closes the tab as if its work had been saved (or undone on request).
#[test]
fn the_close_dialog_after_the_connection_is_lost_closes_nothing() {
    for key in ['c', 'r'] {
        let name = format!("close_dialog_after_lost_{key}");
        let (mut t, _server) = fake_pg_app(&name, |b| b);
        pick_fake_database(&mut t, 0);
        t.type_str("begin");
        run_all(&mut t, TxState::Open);
        let id = t.app.tabs().active().id;
        let session = tab_session(&t.app).expect("a session");
        t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
        let lost = SessionEvent::Disconnected {
            error: DbError::ConnectionLost("gone".into()),
            tx_lost: true,
        };
        t.send(AppEvent::Session(session, lost));
        let said = t.app.status_message().map(|(m, _)| m.to_string()).unwrap();
        assert!(said.contains(tr(Msg::TxLost)), "{said}");
        t.plain(KeyCode::Char(key));
        assert!(status_is(&t.app, &said), "{:?}", t.app.status_message());
        assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
        assert_eq!(t.app.tabs().active().id, id);
    }
}

/// The statement running behind the dialog ended with no transaction open.
#[test]
fn the_close_dialog_checks_again_that_there_is_a_transaction() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, server) = fake_pg_app("close_dialog_checks_again", |b| {
        b.respond("select gated", FakeExec::Gated(gate.clone()))
            .respond_tx(
                "insert 2",
                FakeExec::Fail(DbError::Query {
                    message: "deadlock found".into(),
                    position: None,
                }),
                TxState::Idle,
            )
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select gated; insert 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
    gate.notify_one();
    t.pump_until("the end of the transaction", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().tx == TxState::Idle
    });
    assert_eq!(t.plain(KeyCode::Char('c')), Control::Continue);
    // What ended it, again.
    let said = t.app.status_message().map(|(m, _)| m.to_string());
    assert!(said.is_some_and(|m| m.contains("deadlock found")));
    t.pump_for(Duration::from_millis(50));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().active().id, id);
    assert_eq!(server.commits(), 0);
}

/// Feeds what arrives for a while: none of it ends the app.
fn stays_open(t: &mut TestApp) {
    let deadline = Instant::now() + Duration::from_millis(100);
    while let Ok(ev) =
        t.rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        assert_eq!(t.app.handle(ev), Control::Continue);
    }
}

/// The transaction asked about ended, and another one is open by the time
/// the dialog is answered: the answer is not about that one.
#[test]
fn the_close_dialog_answers_only_for_the_transaction_it_asked_about() {
    for key in ['c', 'r'] {
        let gate = Arc::new(tokio::sync::Notify::new());
        let (mut t, server) = fake_pg_app(&format!("close_dialog_other_tx_{key}"), |b| {
            b.respond("select gated", FakeExec::Gated(gate.clone()))
                .respond_tx("insert 2", FakeExec::Affected(1), TxState::Idle)
        });
        pick_fake_database(&mut t, 0);
        t.type_str("begin");
        run_all(&mut t, TxState::Open);
        let id = t.app.tabs().active().id;
        t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
        t.type_str("select gated; insert 2; begin;");
        t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
        t.plain(KeyCode::F(5));
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
        gate.notify_one();
        t.pump_until("the second transaction", TIMEOUT, |a| {
            a.tabs().active().running.is_none() && a.tabs().active().tx == TxState::Open
        });
        assert_eq!(t.plain(KeyCode::Char(key)), Control::Continue);
        // Not "no open transaction": there is one.
        assert!(status_is(&t.app, tr(Msg::TxAskedOver)));
        stays_open(&mut t);
        assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
        assert_eq!(t.app.tabs().active().id, id);
        assert_eq!(t.app.tabs().active().tx, TxState::Open);
        assert_eq!((server.commits(), server.rollbacks()), (0, 0));
    }
}

/// The same answer with a rollback: that the transaction is gone is all it
/// asked for, so the action goes on.
#[test]
fn a_rollback_answered_before_the_transaction_ended_goes_on() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, _server) = fake_pg_app("close_dialog_rollback_first", |b| {
        b.respond("select gated", FakeExec::Gated(gate.clone()))
            .respond_tx("insert 2", FakeExec::Affected(1), TxState::Idle)
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select gated; insert 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Char('r'));
    gate.notify_one();
    // Then the unsaved console asks as usual.
    t.pump_until("the discard question", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Confirm { .. }))
    });
}

/// The answer came first, the transaction asked about ended, and the commit
/// found another one open: that one was committed, and the status bar says
/// so before anything else.
#[test]
fn a_commit_of_a_later_transaction_is_still_said() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, server) = fake_pg_app("close_dialog_later_commit", |b| {
        b.respond("select gated", FakeExec::Gated(gate.clone()))
            .respond_tx("insert 2", FakeExec::Affected(1), TxState::Idle)
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select gated; insert 2; begin;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Char('c'));
    gate.notify_one();
    t.pump_until("the commit", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && !status_is(a, tr(Msg::TxBusy))
    });
    stays_open(&mut t);
    let said = t.app.status_message().map(|(m, _)| m.to_string()).unwrap();
    let want = format!("{} · {}", tr(Msg::TxCommitted), tr(Msg::NoTransaction));
    assert_eq!(said, want);
    assert_eq!(server.commits(), 1);
    assert_eq!(t.app.tabs().active().id, id);
    assert_eq!(t.app.tabs().active().tx, TxState::Idle);
}

/// The same of a transaction that waited for its turn: its tab has another
/// one open.
#[test]
fn a_waiting_tab_with_another_transaction_is_not_said_to_have_none() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, server) = fake_pg_app("close_dialog_waiting_other_tx", |b| {
        b.respond("select gated", FakeExec::Gated(gate.clone()))
            .respond_tx("insert 2", FakeExec::Affected(1), TxState::Idle)
    });
    for _ in 0..2 {
        t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
        pick_fake_database(&mut t, 0);
        t.type_str("begin");
        run_all(&mut t, TxState::Open);
    }
    let title = t.app.tabs().active().title.clone();
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select gated; insert 2; begin;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    let asked = tx_close(&t.app).map(|(tab, _)| tab).expect("the question");
    assert_ne!(asked, t.app.tabs().active().id);
    gate.notify_one();
    t.pump_until("the second transaction", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().tx == TxState::Open
    });
    t.plain(KeyCode::Char('c'));
    t.pump_until("the first tab's commit", TIMEOUT, |a| {
        a.tabs().get(asked).unwrap().tx == TxState::Idle
    });
    stays_open(&mut t);
    let said = t.app.status_message().map(|(m, _)| m.to_string()).unwrap();
    let want = format!("{title}: {}", tr(Msg::TxAskedOver));
    assert!(said.starts_with(&want), "{said}");
    assert_eq!(server.commits(), 1);
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
}

/// A `COMMIT` typed in the run behind the dialog lost nothing: the answer
/// is about the transaction open after it.
#[test]
fn the_close_dialog_goes_on_after_a_typed_commit() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, server) = fake_pg_app("close_dialog_typed_commit", |b| {
        b.respond("select gated", FakeExec::Gated(gate.clone()))
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select gated; commit; begin;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
    gate.notify_one();
    t.pump_until("the second transaction", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().tx == TxState::Open
    });
    t.plain(KeyCode::Char('c'));
    // Then the unsaved console asks as usual.
    t.pump_until("the discard question", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Confirm { .. }))
    });
    assert_eq!(server.commits(), 1);
}

/// The answer came first, and waits for a statement that ends the
/// transaction: the commit after it has nothing to commit.
#[test]
fn a_commit_answered_before_the_transaction_ended_closes_nothing() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, _server) = fake_pg_app("close_dialog_answered_first", |b| {
        b.respond("select gated", FakeExec::Gated(gate.clone()))
            .respond_tx(
                "insert 2",
                FakeExec::Fail(DbError::Query {
                    message: "deadlock found".into(),
                    position: None,
                }),
                TxState::Idle,
            )
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str("select gated; insert 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Char('c'));
    assert!(status_is(&t.app, tr(Msg::TxBusy)));
    gate.notify_one();
    t.pump_until("the end of the run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    stays_open(&mut t);
    let said = t.app.status_message().map(|(m, _)| m.to_string());
    assert!(
        said.as_ref().is_some_and(|m| m.contains("deadlock found")),
        "{said:?}"
    );
    assert_eq!(t.app.tabs().active().id, id);
}

/// Two tabs in a transaction on the same connection; the first is asked
/// about, the second loses its session meanwhile: the action stops there.
#[test]
fn a_session_lost_while_its_transaction_waits_stops_the_action() {
    for delete in [true, false] {
        let name = format!("tx_waiting_lost_{delete}");
        let (mut t, server) = fake_pg_app(&name, |b| b);
        for _ in 0..2 {
            t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
            pick_fake_database(&mut t, 0);
            t.type_str("begin");
            run_all(&mut t, TxState::Open);
        }
        let title = t.app.tabs().active().title.clone();
        let session = tab_session(&t.app).expect("a session");
        if delete {
            t.key(KeyCode::Char('2'), KeyModifiers::ALT);
            t.select_tree_row("fake");
            t.plain(KeyCode::Char('d'));
            t.plain(KeyCode::Enter);
        } else {
            t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
        }
        let asked = tx_close(&t.app).map(|(tab, _)| tab).expect("the question");
        assert_ne!(asked, t.app.tabs().active().id);
        let lost = SessionEvent::Disconnected {
            error: DbError::ConnectionLost("gone".into()),
            tx_lost: true,
        };
        t.send(AppEvent::Session(session, lost));
        t.plain(KeyCode::Char('c'));
        t.pump_until("the first transaction's end", TIMEOUT, |a| {
            a.tabs().get(asked).unwrap().tx == TxState::Idle
        });
        stays_open(&mut t);
        let said = t.app.status_message().map(|(m, _)| m.to_string()).unwrap();
        assert!(said.starts_with(&format!("{title}: ")), "{said}");
        assert!(said.contains(tr(Msg::TxLost)), "{said}");
        assert_eq!(server.commits(), 1);
        assert_eq!(t.app.tabs().len(), 3);
        let conn = t.app.tabs().active().connection_id.as_deref();
        assert_eq!(conn, Some("f1"), "deleted");
    }
}

/// A statement running in manual mode may hold a transaction, so it waits
/// for its turn too; when it held none, nothing was lost and the app quits.
#[test]
fn a_read_that_ends_while_it_waits_its_turn_stops_nothing() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (mut t, _server) = fake_pg_app("tx_waiting_read", |b| {
        b.respond_tx("select gated", FakeExec::Gated(gate.clone()), TxState::Idle)
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    pick_fake_database(&mut t, 0);
    palette_action(&mut t, Msg::KeyToggleTxMode);
    t.type_str("select gated");
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| !a.tabs().active().connecting);
    t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
    gate.notify_one();
    t.pump_until("the end of the read", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    t.plain(KeyCode::Char('c'));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ev = t.rx.recv_timeout(left).expect("the app quits");
        if t.app.handle(ev) == Control::Quit {
            break;
        }
    }
}

#[test]
fn production_opens_manual() {
    let mut t = sqlite_app_with("production = true\n");
    t.pick_connection();
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    let screen = t.screen();
    assert!(screen.contains(" console-1 MANUAL "), "{screen}");
    assert!(screen.contains(" fixture MANUAL ─"), "{screen}");
    // The session starts in manual mode too: a write opens a transaction.
    t.type_str("insert into customers values (3, 'Cid')");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open
    });
}

#[test]
fn f9_while_draining_asks() {
    let host = "fake://f9_while_draining_asks";
    let rows: Vec<Vec<Value>> = (0..1200).map(|i| vec![Value::Int(i)]).collect();
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .release(databasetui::db::Release::DrainOnly)
            .respond(
                "select big",
                FakeExec::Rows {
                    columns: vec!["x".into()],
                    rows,
                },
            ),
    );
    let toml = format!("{}transactions = \"manual\"\n", fake_toml(host, "none"));
    let mut t = TestApp::with_connections_toml(&toml);
    pick_fake_database(&mut t, 0);
    // The first statement opens the transaction (reported once it ends).
    t.type_str("select 1;\n");
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Down, KeyModifiers::NONE);
    t.type_str("select big");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    t.plain(KeyCode::F(7));
    t.pump_until("the drain", TIMEOUT, |a| a.tabs().active().is_draining());
    t.plain(KeyCode::F(9));
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert_eq!(message, tr(Msg::AbortTxConfirm));
        }
        other => panic!("expected a confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
}

#[test]
fn rerun_inside_postgres_transaction_asks() {
    let (mut t, _server) = fake_pg_app("rerun_inside_postgres_transaction_asks", |b| {
        b.respond("select slow", FakeExec::UntilCancelled)
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin;");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.type_str("\nselect slow");
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    let run = t.app.tabs().active().running;
    assert!(run.is_some());
    t.plain(KeyCode::F(5));
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert_eq!(message, tr(Msg::RerunAbortsTx));
        }
        other => panic!("expected a confirmation, got {other:?}"),
    }
    // Esc keeps the running statement.
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().active().running, run);
    t.pump_for(Duration::from_millis(100));
    assert_eq!(t.app.tabs().active().running, run);
    // Enter runs again (cancelling the old statement).
    t.plain(KeyCode::F(5));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    assert_ne!(t.app.tabs().active().running, run);
}

#[test]
fn switching_database_with_transaction_asks() {
    let (mut t, _server) = fake_pg_app("switching_database_with_transaction_asks", |b| {
        b.databases(&["app", "other"])
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open
    });
    let session = tab_session(&t.app);
    // The database step asks instead of switching.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    assert!(
        matches!(
            tx_close(&t.app),
            Some((_, databasetui::app::tx::AfterTx::SwitchDatabase(Some(db)))) if db == "other"
        ),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Esc);
    let tab = t.app.tabs().active();
    assert_eq!(tab.database.as_deref(), Some("app"));
    assert_eq!(tab_session(&t.app), session);
    assert_eq!(tab.tx, TxState::Open);
    // Rolling back goes on with the switch.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Char('r'));
    t.pump_until("the switch", TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some("other")
    });
    assert!(tab_session(&t.app).is_none());
}

#[test]
fn picking_the_current_database_keeps_the_session() {
    let (mut t, server) = fake_pg_app("picking_the_current_database_keeps_the_session", |b| {
        b.databases(&["app", "other"])
    });
    // `Enter` before the list loads: the connection's default database.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().database, None);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    let session = tab_session(&t.app).expect("a session");
    // The session is already on `app`: nothing to change.
    pick_fake_database(&mut t, 0);
    assert_eq!(tab_session(&t.app), Some(session));
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("app"));
    assert!(t.screen().contains(" fake/app "));
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 2);
    // The picker's worker and the tab's one session.
    assert_eq!(server.connections(), 2);
}

#[test]
fn mysql_picking_the_current_database_shows_it() {
    let host = "fake://mysql_picking_the_current_database_shows_it";
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host).databases(&["app", "other"]),
    );
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().database, None);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    let session = tab_session(&t.app).expect("a session");
    pick_fake_database(&mut t, 0);
    t.pump_for(Duration::from_millis(100));
    assert_eq!(tab_session(&t.app), Some(session));
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("app"));
    assert!(t.screen().contains(" my/app "), "{}", t.screen());
}

#[test]
fn palette_toggles_transaction_mode() {
    let mut t = TestApp::new();
    t.pick_connection();
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Auto);
    // Before any session: the next one starts in manual mode.
    palette_action(&mut t, Msg::KeyToggleTxMode);
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    t.type_str("insert into customers values (3, 'Cid')");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    // Back to autocommit with a transaction open asks first.
    palette_action(&mut t, Msg::KeyToggleTxMode);
    assert!(
        matches!(
            tx_close(&t.app),
            Some((_, databasetui::app::tx::AfterTx::ToggleMode))
        ),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Char('c'));
    t.pump_until("autocommit", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.tx == TxState::Idle && tab.tx_mode == TxMode::Auto
    });
    assert_eq!(t.customers_named("Cid"), 1);
}

#[test]
fn deleting_a_connection_in_use_asks() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("begin; insert into customers values (3, 'Cid');");
    run_all(&mut t, TxState::Open);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('d'));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    assert!(
        matches!(
            tx_close(&t.app),
            Some((_, databasetui::app::tx::AfterTx::DeleteConnection(id))) if id == "c1"
        ),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Char('r'));
    t.pump_until("the deletion", TIMEOUT, |a| {
        a.tabs().active().connection_id.is_none()
    });
    assert!(saved_connections(&t).is_empty());
    t.wait_write_lock_free();
    assert_eq!(t.customers_named("Cid"), 0);
}

#[test]
fn editing_a_connection_in_use_asks_and_esc_keeps_the_form() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("begin");
    run_all(&mut t, TxState::Open);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.type_str("2");
    t.plain(KeyCode::Enter);
    assert!(
        matches!(
            tx_close(&t.app),
            Some((_, databasetui::app::tx::AfterTx::EditConnection(c))) if c.name == "fixture2"
        ),
        "{:?}",
        t.app.modal()
    );
    // Esc brings the form back, as it was typed.
    t.plain(KeyCode::Esc);
    assert_eq!(conn_form(&t.app).name, "fixture2");
    assert_eq!(saved_connections(&t)[0].name, CONN_NAME);
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Char('c'));
    t.pump_until("the save", TIMEOUT, |a| {
        a.modal().is_none() && a.tabs().active().tx == TxState::Idle
    });
    assert_eq!(saved_connections(&t)[0].name, "fixture2");
}

#[test]
fn manual_pending_write_asks_and_commits() {
    let mut t = sqlite_app_with("transactions = \"manual\"\n");
    t.pick_connection();
    t.type_str("update n set x = x + 10000 returning x");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    // The worker has not reported the transaction yet: it may be open.
    let screen = t.screen();
    assert!(screen.contains("console-1● TX? "), "{screen}");
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(
        matches!(
            tx_close(&t.app),
            Some((_, databasetui::app::tx::AfterTx::CloseTab))
        ),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Esc);
    // F7 releases the page and commits.
    t.plain(KeyCode::F(7));
    t.pump_until("the commit", TIMEOUT, |a| {
        let tab = a.tabs().active();
        status_is(a, tr(Msg::TxCommitted)) && tab.running.is_none() && tab.tx == TxState::Idle
    });
    assert_eq!(
        t.fixture_scalar("select count(*) from n where x > 10000"),
        1200
    );
}

#[test]
fn manual_pending_select_asks() {
    let mut t = sqlite_app_with("transactions = \"manual\"\n");
    t.pick_connection();
    t.type_str("select x from n");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(tx_close(&t.app).is_some(), "{:?}", t.app.modal());
}

#[test]
fn commit_waits_for_the_running_statement() {
    let (mut t, server) = fake_pg_app("commit_waits_for_the_running_statement", |b| {
        b.respond("select slow", FakeExec::UntilCancelled)
    });
    pick_fake_database(&mut t, 0);
    t.type_str("begin;");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.type_str("\nselect slow");
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    let id = t.app.tabs().active().id;
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Char('c'));
    assert!(status_is(&t.app, tr(Msg::TxBusy)));
    // The commit waits behind the statement: no new run meanwhile.
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(status_is(&t.app, tr(Msg::TxBusyRefused)));
    // Cancelling lets the commit through; a modal opened meanwhile stays.
    t.plain(KeyCode::F(9));
    t.plain(KeyCode::F(12));
    t.pump_until("the commit", TIMEOUT, |_| server.commits() == 1);
    t.pump_for(Duration::from_millis(200));
    assert!(matches!(t.app.modal(), Some(Modal::Help { .. })));
    assert_eq!(t.app.tabs().active().id, id);
    // Once it closes, the close goes on (asking about the unsaved console).
    t.plain(KeyCode::Esc);
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert!(message.contains("console-1")),
        other => panic!("expected the discard question, got {other:?}"),
    }
}

// --- Production connections: confirming destructive statements ---

/// The destructive statements the open [`Modal::ConfirmDestructive`] lists.
fn destructive_items(app: &App) -> Option<&[(String, DestructiveReason)]> {
    match app.modal() {
        Some(Modal::ConfirmDestructive { items, .. }) => Some(items),
        _ => None,
    }
}

fn customer_count(t: &TestApp) -> i64 {
    t.fixture_scalar("select count(*) from customers")
}

#[test]
fn production_delete_without_where_asks() {
    let mut t = sqlite_app_with("production = true\ntransactions = \"auto\"\n");
    t.pick_connection();
    t.type_str("delete from customers;");
    t.plain(KeyCode::F(5));
    let items = destructive_items(&t.app).expect("the confirmation");
    assert_eq!(
        items,
        [(
            "delete from customers".to_string(),
            DestructiveReason::DeleteWithoutWhere
        )]
    );
    assert_eq!(items[0].1.msg(), Msg::DestructiveDeleteNoWhere);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::ProductionTitle)), "{screen}");
    assert!(
        screen.contains(tr(Msg::DestructiveDeleteNoWhere)),
        "{screen}"
    );
    assert!(screen.contains("delete from customers"), "{screen}");
    // Esc: nothing runs.
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert_eq!(
        t.app.status_message(),
        Some((tr(Msg::RunCancelledByUser), MessageLevel::Warning))
    );
    let tab = t.app.tabs().active();
    assert!(tab.running.is_none());
    assert!(tab.session.is_none());
    t.pump_for(Duration::from_millis(100));
    assert_eq!(customer_count(&t), 2);
    assert!(t.app.output().entries.is_empty());
    // Again, and Enter: the run goes as it was.
    t.plain(KeyCode::F(5));
    assert!(destructive_items(&t.app).is_some());
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    t.pump_until("the delete", TIMEOUT, |a| {
        ok_entries(a, "delete from customers") == 1
    });
    assert_eq!(customer_count(&t), 0);
}

#[test]
fn production_safe_statement_runs() {
    let mut t = sqlite_app_with("production = true\ntransactions = \"auto\"\n");
    t.pick_connection();
    t.type_str("delete from customers where id = 1");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the delete", TIMEOUT, |a| {
        ok_entries(a, "delete from customers where id = 1") == 1
    });
    assert_eq!(customer_count(&t), 1);
}

#[test]
fn non_production_never_asks() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("drop table five");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the drop", TIMEOUT, |a| {
        ok_entries(a, "drop table five") == 1
    });
    assert_eq!(
        t.fixture_scalar("select count(*) from sqlite_master where name = 'five'"),
        0
    );
}

#[test]
fn production_selection_lists_every_destructive_statement() {
    let mut t = sqlite_app_with("production = true\n");
    t.pick_connection();
    let mut sql = String::from("select 1;\n");
    for i in 0..12 {
        sql.push_str(&format!("drop table t{i};\n"));
    }
    sql.push_str("update customers\n    set name = 'x';\n");
    t.send(AppEvent::Input(Event::Paste(sql)));
    // Ctrl+A, Ctrl+Enter: the whole selection.
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.key(KeyCode::Enter, KeyModifiers::CONTROL);
    let items = destructive_items(&t.app).expect("the confirmation");
    assert_eq!(items.len(), 13);
    assert_eq!(
        items[0],
        ("drop table t0".to_string(), DestructiveReason::Drop)
    );
    // One line, whitespace collapsed.
    assert_eq!(
        items[12],
        (
            "update customers set name = 'x'".to_string(),
            DestructiveReason::UpdateWithoutWhere
        )
    );
    // Ten items, then how many more.
    let screen = t.screen();
    assert!(screen.contains("drop table t9 "), "{screen}");
    assert!(!screen.contains("drop table t10 "), "{screen}");
    assert!(
        screen.contains(&trf(Msg::DestructiveMore, &[("n", &3)])),
        "{screen}"
    );
    t.plain(KeyCode::Esc);
    assert!(t.app.tabs().active().session.is_none());
}

#[test]
fn production_confirmed_run_survives_password() {
    let (host, server) = fake_server("production_confirmed_run_survives_password");
    let toml = format!("{}production = true\n", fake_toml(&host, "keyring"));
    let mut t = TestApp::with_connections_toml(&toml);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t.type_str("drop table x");
    t.plain(KeyCode::F(5));
    assert!(destructive_items(&t.app).is_some(), "{:?}", t.app.modal());
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    // The confirmed run goes on: no second confirmation.
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "drop table x") == 1);
    assert_eq!(server.executed(), ["drop table x"]);
}

#[test]
fn production_confirmation_then_rerun_confirmation() {
    let host = "fake://production_confirmation_then_rerun_confirmation";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).respond("select slow", FakeExec::UntilCancelled),
    );
    let toml = format!("{}production = true\n", fake_toml(host, "none"));
    let mut t = TestApp::with_connections_toml(&toml);
    pick_fake_database(&mut t, 0);
    t.type_str("begin;");
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.type_str("\nselect slow");
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    let run = t.app.tabs().active().running;
    assert!(run.is_some());
    t.type_str(";\ndrop table x");
    t.plain(KeyCode::F(5));
    // First the production confirmation, then the one about the
    // transaction; each asked once.
    assert!(destructive_items(&t.app).is_some(), "{:?}", t.app.modal());
    t.plain(KeyCode::Enter);
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert_eq!(message, tr(Msg::RerunAbortsTx)),
        other => panic!("expected the transaction confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_ne!(t.app.tabs().active().running, run);
    t.pump_until("the drop", TIMEOUT, |_| {
        server.executed().iter().any(|s| s == "drop table x")
    });
}

/// Types `select 1;` / `select nope from customers;` on two lines, runs
/// both (`Ctrl+A`, `F5`) and waits for the failure in the Output. Returns
/// the status message.
fn run_two_with_error(t: &mut TestApp) -> String {
    t.pick_connection();
    t.type_str("select 1;");
    t.plain(KeyCode::Enter);
    t.type_str("select nope from customers;");
    assert_eq!(
        t.app.tabs().active().buffer.text(),
        "select 1;\nselect nope from customers;"
    );
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the failure in the Output", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && a.output()
                .entries
                .iter()
                .any(|e| e.status == RunStatus::Error)
    });
    let e = &t.app.output().entries[0];
    assert_eq!(e.status, RunStatus::Error);
    assert_eq!(e.sql, "select nope from customers");
    assert_eq!(e.stmt_offset, Some(10));
    t.app.status_message().expect("status").0.to_string()
}

/// The cursor "go to error" must reach on `line` (0-based): on `nope`
/// when SQLite gave the position, else the start of the statement.
fn assert_on_error(t: &TestApp, line: usize) {
    let tab = t.app.tabs().active();
    let at = tab.buffer.cursor();
    assert_eq!(at.line, line, "{at:?}");
    assert!(at.col == 7 || at.col == 0, "{at:?}");
    assert_eq!(t.app.focus(), Focus::Editor);
}

#[test]
fn go_to_error_moves_cursor() {
    let mut t = TestApp::new();
    let status = run_two_with_error(&mut t);
    let e = &t.app.output().entries[0];
    let col = e.error_pos.map_or(1, |p| p + 1);
    let head = trf(Msg::ErrorAt, &[("line", &2), ("col", &col), ("msg", &"")]);
    assert!(status.starts_with(&head), "{status}");
    // Failing does not move the cursor by itself (`Ctrl+A` left it at the
    // end).
    assert_eq!(t.app.tabs().active().buffer.cursor().col, 27);
    let key = t.app.tabs().active().key.clone();
    // Another tab is active: going to the error comes back to this one.
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_ne!(t.app.tabs().active().key, key);
    t.plain(KeyCode::F(4));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().key, key);
    assert_eq!(t.app.tabs().len(), 2, "no new console");
    assert_on_error(&t, 1);
    if t.app.output().entries[0].error_pos.is_some() {
        assert_eq!(t.app.tabs().active().buffer.cursor().col, 7);
    }
}

#[test]
fn go_to_error_after_edit_searches() {
    let mut t = TestApp::new();
    run_two_with_error(&mut t);
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    t.type_str("-- top");
    t.plain(KeyCode::Enter);
    assert_eq!(
        t.app.tabs().active().buffer.text(),
        "-- top\nselect 1;\nselect nope from customers;"
    );
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Enter);
    assert_on_error(&t, 2);
}

#[test]
fn go_to_error_statement_gone() {
    let mut t = TestApp::new();
    run_two_with_error(&mut t);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Backspace);
    assert_eq!(t.app.tabs().active().buffer.text(), "");
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Enter);
    let (msg, _) = t.app.status_message().expect("status");
    assert_eq!(msg, tr(Msg::ErrorStatementGone));
    assert_eq!(t.app.tabs().len(), 1, "no new console");
}

#[test]
fn go_to_error_tab_gone() {
    let mut t = TestApp::new();
    run_two_with_error(&mut t);
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    if matches!(t.app.modal(), Some(Modal::Confirm { .. })) {
        t.plain(KeyCode::Enter);
    }
    assert!(t.app.modal().is_none());
    assert_eq!(t.app.tabs().active().buffer.text(), "");
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Enter);
    let (msg, _) = t.app.status_message().expect("status");
    assert_eq!(msg, tr(Msg::ErrorTabGone));
}

#[test]
fn output_o_reopens_and_enter_reopens_non_errors() {
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("select 1;");
    t.plain(KeyCode::F(5));
    t.pump_until("entry recorded", TIMEOUT, |a| {
        !a.output().entries.is_empty()
    });
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1");
    assert_eq!(t.app.focus(), Focus::Editor);
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Char('o'));
    assert_eq!(t.app.tabs().len(), 3);
    assert_eq!(t.app.tabs().active().buffer.text(), "select 1");
}

/// Rows of the fake "big" query: more than a page, so "all rows" is
/// offered.
const BIG_SQL: &str = "select x from big";

/// A fake Postgres server at `fake://{name}` that only accepts `ok` and
/// answers [`BIG_SQL`] with 1200 rows; `extra` adds to it.
fn big_behaviour(host: &str) -> FakeBehaviour {
    FakeBehaviour::new(host).password("ok").respond(
        BIG_SQL,
        FakeExec::Rows {
            columns: vec!["x".into()],
            rows: (1..=1200).map(|i| vec![Value::Int(i)]).collect(),
        },
    )
}

/// An app on the fake server `name` (`ask` mode) whose grid shows the
/// first page of [`BIG_SQL`], focused; the password `ok` is in memory.
fn fake_big_result(name: &str) -> (TestApp, String, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(DriverKind::Postgres, big_behaviour(&host));
    let mut t = TestApp::with_connections_toml(&fake_toml(&host, "ask"));
    run_until_prompt(&mut t, BIG_SQL);
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("first page", TIMEOUT, |a| TestApp::result_rows(a) >= 500);
    // Completion's worker connects once the run brought the password.
    completion_loaded(&mut t, &app_key());
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    (t, host, server)
}

/// `F9` cancels the tab's exports before anything else: once the paged
/// result is stopped too, a second `F9` finds nothing running only when no
/// export is left.
fn assert_no_export_left(t: &mut TestApp) {
    t.plain(KeyCode::F(9));
    assert!(TestApp::result(&t.app).is_some_and(|r| r.stopped));
    t.plain(KeyCode::F(9));
    assert!(status_is(&t.app, tr(Msg::NothingRunning)));
}

fn no_files_but(dir: &std::path::Path, keep: &[&str]) -> bool {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .all(|n| keep.contains(&n.as_str()) || !(n.ends_with(".csv") || n.ends_with(".part")))
}

#[test]
fn export_all_prompts_password() {
    let (mut t, _host, server) = fake_big_result("export_all_prompts_password");
    // The password is gone (another process would not have it either).
    t.secrets.forget_in_memory("f1");
    let out = t.tmp.path().join("big.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    assert!(matches!(
        t.app.pending_connect(),
        Some(databasetui::app::PendingConnect::Export(_))
    ));
    // Nothing written while waiting for the password.
    assert!(no_files_but(t.tmp.path(), &[]));
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    let done = trf(Msg::Exported, &[("n", &1200), ("path", &out.display())]);
    t.pump_until("export done", TIMEOUT, |a| status_is(a, &done));
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text.lines().count(), 1201);
    assert!(text.starts_with("x\n1\n2\n"));
    // The tab's session, completion's worker, then the export's (in the
    // result's database).
    assert_eq!(server.connections(), 3);
    let database = t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .database
        .clone();
    assert_eq!(server.connected_to().last(), Some(&database));
    assert!(no_files_but(t.tmp.path(), &["big.csv"]));
}

#[test]
fn export_all_password_escape_gives_up() {
    let (mut t, _host, _server) = fake_big_result("export_all_password_escape_gives_up");
    t.secrets.forget_in_memory("f1");
    let out = t.tmp.path().join("big.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(t.app.pending_connect().is_none());
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    t.pump_for(Duration::from_millis(100));
    assert!(no_files_but(t.tmp.path(), &[]));
    // Nothing left running.
    assert_no_export_left(&mut t);
}

#[test]
fn export_all_connecting_escape_cancels() {
    use databasetui::db::testing::FakeConnect;
    let (mut t, host, _) = fake_big_result("export_all_connecting_escape_cancels");
    // From now on the server never answers a new connection.
    let server = register_fake(
        DriverKind::Postgres,
        big_behaviour(&host).connect(FakeConnect::Hang),
    );
    let out = t.tmp.path().join("big.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    // The dialog stays, connecting.
    let st = export_form(&t.app);
    assert!(st.connecting.is_some());
    t.pump_until("the attempt", TIMEOUT, |_| server.attempts() == 1);
    assert!(t.screen().contains(tr(Msg::ExportConnecting)));
    // Other keys do nothing there.
    t.plain(KeyCode::Tab);
    t.type_str("zz");
    assert_eq!(export_form(&t.app).path, st.path);
    let asked = Instant::now();
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    t.pump_until("export cancelled", TIMEOUT, |a| {
        status_is(a, tr(Msg::ExportCancelled))
    });
    // A loose bound: the app loop adds scheduling noise under load; the
    // strict 500 ms bound lives in the job-level test.
    assert!(asked.elapsed() < Duration::from_secs(2));
    assert!(no_files_but(t.tmp.path(), &[]));
    assert_no_export_left(&mut t);
}

#[test]
fn export_panic_reports_error() {
    use databasetui::db::testing::FakeConnect;
    let (mut t, host, _) = fake_big_result("export_panic_reports_error");
    register_fake(
        DriverKind::Postgres,
        big_behaviour(&host).connect(FakeConnect::Panic),
    );
    let out = t.tmp.path().join("big.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    let died = trf(
        Msg::WorkerDied,
        &[("message", &"fake server panicked while connecting")],
    );
    let failed = trf(Msg::ExportFailed, &[("msg", &died)]);
    t.pump_until("export failure", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, l)| m == failed && l == MessageLevel::Error)
    });
    assert!(t.app.modal().is_none());
    assert!(no_files_but(t.tmp.path(), &[]));
    // Not stuck: nothing left to cancel.
    assert_no_export_left(&mut t);
}

#[test]
fn f9_on_a_connecting_tab_gives_up() {
    use databasetui::db::testing::FakeConnect;
    let name = "f9_on_a_connecting_tab_gives_up";
    let (mut t, _server) = fake_pg_app(name, |b| b);
    pick_fake_database(&mut t, 0);
    // From now on the server never answers a new connection.
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host).connect(FakeConnect::Hang),
    );
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the attempt", TIMEOUT, |_| server.attempts() == 1);
    // The running tab shows the spinner.
    let screen = t.screen();
    assert!(SPINNER.iter().any(|s| screen.contains(s)), "{screen}");
    let asked = Instant::now();
    t.plain(KeyCode::F(9));
    t.pump_until("the tab to be free", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    // A loose bound (scheduling noise); the connect timeout is 10 s.
    assert!(asked.elapsed() < Duration::from_secs(2));
    assert!(!t.screen().contains("▶"), "{}", t.screen());
    assert!(t.app.tabs().active().session.is_none());
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    t.pump_until("the entry", TIMEOUT, |a| !a.output().entries.is_empty());
    let e = &t.app.output().entries[0];
    assert_eq!(e.status, RunStatus::Cancelled);
    assert_eq!(e.error, None);
}

#[test]
fn f9_after_a_drain_ended_cancels_the_next_run() {
    let host = "fake://f9_after_a_drain_ended_cancels_the_next_run";
    let rows: Vec<Vec<Value>> = (0..1200).map(|i| vec![Value::Int(i)]).collect();
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .release(databasetui::db::Release::DrainOnly)
            .respond(
                "select big",
                FakeExec::Rows {
                    columns: vec!["x".into()],
                    rows,
                },
            )
            .respond("select slow", FakeExec::UntilCancelled),
    );
    let toml = format!("{}transactions = \"manual\"\n", fake_toml(host, "none"));
    let mut t = TestApp::with_connections_toml(&toml);
    pick_fake_database(&mut t, 0);
    t.type_str("select 1;\n");
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Down, KeyModifiers::NONE);
    t.type_str("select big");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    // F9 on the pending page stops it; the session drains it (the
    // transaction stays open) and the run ends cancelled.
    t.plain(KeyCode::F(9));
    assert!(t.app.modal().is_none());
    t.pump_until("the drain", TIMEOUT, |a| status_is(a, tr(Msg::Draining)));
    t.pump_until("the end of the drained run", TIMEOUT, |a| {
        a.tabs().active().stale.is_empty()
    });
    t.pump_for(Duration::from_millis(50));
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    assert_eq!(t.app.tabs().active().draining, None);
    // A new run: F9 cancels it, without asking about a drain long over.
    t.type_str(";\nselect slow");
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |_| {
        server.executed().iter().any(|s| s == "select slow")
    });
    t.plain(KeyCode::F(9));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the cancel", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
}

#[test]
fn rerun_inside_sqlite_transaction_asks() {
    // Interrupting a write inside a transaction rolls the whole
    // transaction back on SQLite.
    let mut t = TestApp::new();
    t.pick_connection();
    t.type_str("begin;\n");
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Down, KeyModifiers::NONE);
    t.type_str(
        "insert into customers select x + 100, 'n' from (WITH RECURSIVE c(x) AS \
         (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 1000000000) SELECT x FROM c)",
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| {
        !a.tabs().active().results.is_empty()
    });
    let run = t.app.tabs().active().running;
    assert!(run.is_some());
    t.plain(KeyCode::F(5));
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert_eq!(message, tr(Msg::RerunAbortsTx));
        }
        other => panic!("expected a confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.tabs().active().running, run);
    t.plain(KeyCode::F(9));
    t.pump_until("the cancel", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
}

// --- Connecting: replaced runs, drains, picker workers, sessions, exports ---

/// The text of the connecting tab's status hint.
fn connecting_hint() -> String {
    trf(Msg::ConnectingHint, &[("key", &"F9")])
}

#[test]
fn runs_replaced_while_connecting_are_recorded() {
    let name = "runs_replaced_while_connecting_are_recorded";
    let (mut t, _) = fake_pg_app(name, |b| b);
    pick_fake_database(&mut t, 0);
    // From now on a connection waits for the test.
    let hold = Arc::new(tokio::sync::Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&format!("fake://{name}")).hold(hold.clone()),
    );
    t.type_str("select 1");
    for _ in 0..3 {
        t.plain(KeyCode::F(5));
    }
    t.pump_until("the attempt", TIMEOUT, |_| server.attempts() == 1);
    assert_eq!(t.app.tabs().active().stale.len(), 2);
    hold.notify_one();
    let cancelled = |a: &App| {
        a.output()
            .entries
            .iter()
            .filter(|e| e.sql == "select 1" && e.status == RunStatus::Cancelled)
            .count()
    };
    t.pump_until("one line per run", TIMEOUT, |a| {
        ok_entries(a, "select 1") == 1 && cancelled(a) == 2
    });
    assert!(t.app.tabs().active().stale.is_empty());
    assert_eq!(server.executed(), ["select 1"]);
    t.pump_for(Duration::from_millis(50));
    assert_eq!(t.app.output().entries.len(), 3);
}

#[test]
fn esc_on_a_connecting_tab_keeps_editing() {
    use databasetui::db::testing::FakeConnect;
    let name = "esc_on_a_connecting_tab_keeps_editing";
    let (mut t, _) = fake_pg_app(name, |b| b);
    pick_fake_database(&mut t, 0);
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&format!("fake://{name}")).connect(FakeConnect::Hang),
    );
    assert!(!t.screen().contains(&connecting_hint()));
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the attempt", TIMEOUT, |_| server.attempts() == 1);
    // The status hint says how to give up.
    assert!(t.screen().contains(&connecting_hint()), "{}", t.screen());
    // `Esc` keeps its editing meaning: the attempt goes on.
    t.plain(KeyCode::Esc);
    t.pump_for(Duration::from_millis(50));
    assert!(t.app.tabs().active().running.is_some());
    assert!(t.app.tabs().active().session.is_some());
    assert!(!status_is(&t.app, tr(Msg::ConnectAborted)));
    // `F9` gives up.
    t.plain(KeyCode::F(9));
    t.pump_until("the tab to be free", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert!(!t.screen().contains(&connecting_hint()));
}

#[test]
fn f9_during_drain_cancels_queued_run_once() {
    let host = "fake://f9_during_drain_cancels_queued_run_once";
    let rows: Vec<Vec<Value>> = (0..600).map(|i| vec![Value::Int(i)]).collect();
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .release(databasetui::db::Release::DrainOnly)
            .respond(
                "select big",
                FakeExec::RowsUntilCancelled {
                    columns: vec!["x".into()],
                    rows,
                },
            ),
    );
    let toml = format!("{}transactions = \"manual\"\n", fake_toml(host, "none"));
    let mut t = TestApp::with_connections_toml(&toml);
    pick_fake_database(&mut t, 0);
    t.type_str("select 1;\n");
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::F(5));
    t.pump_until("the transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Open && a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Down, KeyModifiers::NONE);
    t.type_str("select big");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    // Another query: it waits behind the drain of the pending page, which
    // never ends by itself.
    t.type_str(";\nselect 2");
    t.plain(KeyCode::F(5));
    t.pump_until("the drain", TIMEOUT, |a| a.tabs().active().is_draining());
    // One F9: the queued run is cancelled, and the drain's cancel asked.
    t.plain(KeyCode::F(9));
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => {
            assert_eq!(message, tr(Msg::AbortTxConfirm));
        }
        other => panic!("expected a confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    let cancelled = |a: &App| {
        a.output()
            .entries
            .iter()
            .any(|e| e.sql == "select 2" && e.status == RunStatus::Cancelled)
    };
    t.pump_until("both runs over", TIMEOUT, |a| {
        let tab = a.tabs().active();
        cancelled(a) && tab.running.is_none() && tab.stale.is_empty()
    });
    t.pump_for(Duration::from_millis(100));
    assert_eq!(t.app.tabs().active().draining, None);
    assert!(
        !server.executed().iter().any(|s| s == "select 2"),
        "{:?}",
        server.executed()
    );
    // Nothing left to cancel.
    t.plain(KeyCode::F(9));
    assert!(t.app.modal().is_none());
    assert!(status_is(&t.app, tr(Msg::NothingRunning)));

    // The drain started by F9 on the pending page: a run sent after it
    // waits too, and one F9 cancels it and asks about the drain.
    t.key(KeyCode::Up, KeyModifiers::NONE);
    t.plain(KeyCode::F(5));
    t.pump_until("the first page again", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    t.plain(KeyCode::F(9));
    t.pump_until("the drain again", TIMEOUT, |a| {
        a.tabs().active().is_draining()
    });
    t.key(KeyCode::Down, KeyModifiers::NONE);
    t.plain(KeyCode::End);
    t.type_str(";\nselect 3");
    t.plain(KeyCode::F(5));
    assert!(t.app.tabs().active().is_draining());
    t.plain(KeyCode::F(9));
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    t.pump_until("both runs over again", TIMEOUT, |a| {
        let tab = a.tabs().active();
        let dropped = a
            .output()
            .entries
            .iter()
            .any(|e| e.sql == "select 3" && e.status == RunStatus::Cancelled);
        dropped && tab.running.is_none() && tab.stale.is_empty()
    });
    t.pump_for(Duration::from_millis(100));
    assert!(!server.executed().iter().any(|s| s == "select 3"));
}

#[test]
fn connect_failure_resets_use_pending() {
    use databasetui::db::testing::FakeConnect;
    let host = "fake://connect_failure_resets_use_pending";
    let dbs = ["app", "other"];
    register_fake(DriverKind::Mysql, FakeBehaviour::new(host).databases(&dbs));
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    pick_fake_database(&mut t, 0);
    // The next connection waits for the test, then fails.
    let hold = Arc::new(tokio::sync::Notify::new());
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&dbs)
            .hold(hold.clone())
            .connect(FakeConnect::Fail(DbError::Connect("refused".into()))),
    );
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the attempt", TIMEOUT, |_| server.attempts() == 1);
    // `other` while connecting: a `USE` waits for the session.
    pick_fake_database(&mut t, 1);
    assert_eq!(
        t.app.tabs().active().use_pending().map(String::as_str),
        Some("other")
    );
    hold.notify_one();
    t.pump_until("the failure", TIMEOUT, |a| {
        a.tabs().active().session.is_none()
    });
    let tab = t.app.tabs().active();
    assert_eq!(tab.use_pending(), None);
    // The database picked is not lost: the next session opens there.
    assert_eq!(tab.database.as_deref(), Some("other"));
    let server = register_fake(DriverKind::Mysql, FakeBehaviour::new(host).databases(&dbs));
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    assert_eq!(server.connected_to(), [Some("other".to_string())]);
    assert!(t.screen().contains(" my/other "));
}

/// A database picked while a statement runs is not lost with the session either.
#[test]
fn a_lost_session_keeps_the_database_just_picked() {
    let lost = SessionEvent::Disconnected {
        error: DbError::ConnectionLost("gone".into()),
        tx_lost: false,
    };
    let died = SessionEvent::WorkerDied {
        message: "boom".into(),
    };
    for (i, end) in [lost, died].into_iter().enumerate() {
        let host = format!("fake://lost_session_keeps_picked_{i}");
        let gate = Arc::new(tokio::sync::Notify::new());
        let behaviour = FakeBehaviour::new(&host).databases(&["app", "other"]);
        let gated = FakeExec::Gated(gate.clone());
        let behaviour = behaviour.respond("select gated", gated);
        let server = register_fake(DriverKind::Mysql, behaviour);
        let mut t = TestApp::with_connections_toml(&fake_mysql_toml(&host));
        pick_fake_database(&mut t, 0);
        t.type_str("select gated");
        t.plain(KeyCode::F(5));
        t.pump_until("the statement", TIMEOUT, |_| {
            server.executed().iter().any(|s| s == "select gated")
        });
        pick_fake_database(&mut t, 1);
        assert_eq!(
            t.app.tabs().active().use_pending().map(String::as_str),
            Some("other")
        );
        // Closed now, it opens there next time.
        let saved = t.app.session_state();
        assert_eq!(saved.tabs[0].database.as_deref(), Some("other"));
        let session = tab_session(&t.app).expect("a session");
        t.send(AppEvent::Session(session, end));
        let tab = t.app.tabs().active();
        assert!(tab.session.is_none() && tab.use_pending().is_none());
        assert_eq!(tab.database.as_deref(), Some("other"));
        t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
        t.type_str("select 1");
        t.plain(KeyCode::F(5));
        t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
        assert_eq!(server.connected_to().last(), Some(&Some("other".into())));
    }
}

/// The `USE` may be what finds that the server closed the connection: the database is as much
/// the one chosen as when the session ends without an answer to it.
#[test]
fn a_connection_lost_at_the_use_keeps_the_database() {
    let refused = DbError::Query {
        message: "no right".into(),
        position: None,
    };
    let lost = DbError::ConnectionLost("gone".into());
    // Any other error is an answer: the tab stays where it is.
    for (i, (error, stays_in)) in [(refused, "app"), (lost, "other")].into_iter().enumerate() {
        let host = format!("fake://lost_at_the_use_{i}");
        let gate = Arc::new(tokio::sync::Notify::new());
        let behaviour = FakeBehaviour::new(&host)
            .databases(&["app", "other"])
            .respond("select gated", FakeExec::Gated(gate.clone()))
            .use_error(error);
        let server = register_fake(DriverKind::Mysql, behaviour);
        let mut t = TestApp::with_connections_toml(&fake_mysql_toml(&host));
        pick_fake_database(&mut t, 0);
        t.type_str("select gated");
        t.plain(KeyCode::F(5));
        t.pump_until("the statement", TIMEOUT, |_| {
            server.executed().iter().any(|s| s == "select gated")
        });
        pick_fake_database(&mut t, 1);
        let tab = t.app.tabs().active();
        assert_eq!(tab.use_pending().map(String::as_str), Some("other"));
        gate.notify_one();
        t.pump_until("the answers", TIMEOUT, |a| {
            a.tabs().active().use_pending().is_none()
        });
        let tab = t.app.tabs().active();
        assert_eq!(tab.database.as_deref(), Some(stays_in));
        assert!(t.screen().contains(&format!(" my/{stays_in} ")));
        // What the header shows is where the next statement runs.
        t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
        t.type_str("select 1");
        t.plain(KeyCode::F(5));
        t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
        let ran = server.executed_in().pop().expect("a statement");
        assert_eq!(ran, (Some(stays_in.to_owned()), "select 1".to_owned()));
    }
}

#[test]
fn picker_closes_unused_home_metadata_worker() {
    let (mut t, server) = fake_pg_app("picker_closes_unused_home_metadata_worker", |b| {
        b.databases(&["app", "other"])
    });
    // The picker's database step starts the home worker to list them.
    pick_fake_database(&mut t, 1);
    assert_eq!(meta_session(&t.app, "app"), None);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    completion_loaded(&mut t, &MetaKey::new("f1", Some("other")));
    // Only the tab's session and completion's worker on `other` stay
    // open.
    t.pump_until("the home worker to close", TIMEOUT, |_| {
        server.open_sessions() == 2
    });
    assert_eq!(server.connections(), 3);
    // A worker the picker did not start stays.
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    expand_default_database_public(&mut t);
    let tree_worker = meta_session(&t.app, "app").expect("the tree's worker");
    pick_fake_database(&mut t, 0);
    assert_eq!(meta_session(&t.app, "app"), Some(tree_worker));
}

/// With the fake connection expanded, expands its default database `app`
/// and waits for its `public` schema.
fn expand_default_database_public(t: &mut TestApp) {
    screen_until(t, "app *");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    screen_until(t, "public");
}

#[test]
fn old_session_keeps_file_binding_database() {
    let name = "old_session_keeps_file_binding_database";
    let host = format!("fake://{name}");
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host).databases(&["app", "other"]),
    );
    let t = TestApp::with_connections_toml(&fake_toml(&host, "none"));
    // A session written before tabs kept their database: the file's
    // binding has it.
    let t = t.restart(|p| {
        std::fs::write(
            p.data_dir.join("file-connections.toml"),
            "[files.\"a.sql\"]\nconnection = \"f1\"\ndatabase = \"other\"\n",
        )
        .unwrap();
        std::fs::write(
            p.data_dir.join("session.toml"),
            "version = 1\nactive = 0\n\
             [[tabs]]\nkey = \"tk1\"\nfile = \"a.sql\"\ntitle = \"a.sql\"\nconnection = \"f1\"\n",
        )
        .unwrap();
    });
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "a.sql");
    assert_eq!(tab.connection_id.as_deref(), Some("f1"));
    assert_eq!(tab.database.as_deref(), Some("other"));
}

#[test]
fn export_after_password_uses_captured_result() {
    let name = "export_after_password_uses_captured_result";
    let host = format!("fake://{name}");
    let gate = Arc::new(tokio::sync::Notify::new());
    register_fake(
        DriverKind::Postgres,
        big_behaviour(&host).respond("select gate", FakeExec::Gated(gate.clone())),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml(&host, "ask"));
    // Result A (a cut first page), then a statement that waits, then B.
    run_until_prompt(&mut t, &format!("{BIG_SQL};\nselect gate;\nselect b;"));
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    // `run_until_prompt` ran the statement under the cursor; run all three.
    t.pump_until("the first run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the gate", TIMEOUT, |a| {
        a.tabs().active().results.len() == 2
    });
    t.key(KeyCode::Down, KeyModifiers::ALT);
    t.plain(KeyCode::Char('['));
    assert_eq!(TestApp::result(&t.app).map(|r| r.row_count()), Some(500));
    t.secrets.forget_in_memory("f1");
    let out = t.tmp.path().join("a.csv");
    fill_export(&mut t, &out, true);
    t.plain(KeyCode::Enter);
    t.pump_until("password dialog", TIMEOUT, |a| password_modal(a).is_some());
    // Meanwhile the run goes on: B is shown now.
    gate.notify_one();
    t.pump_until("result B", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.results.active_index() == 2
    });
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    let done = trf(Msg::Exported, &[("n", &1200), ("path", &out.display())]);
    t.pump_until("export done", TIMEOUT, |a| status_is(a, &done));
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text.lines().count(), 1201);
    assert!(text.starts_with("x\n1\n2\n"), "{text}");
}

// --- SSH tunnel: questions, progress and errors ---

/// The fake SSH server of test `name`.
fn ssh_host(name: &str) -> String {
    format!("{}{name}", databasetui::db::testing::FAKE_SSH_PREFIX)
}

/// The hop the fake SSH server `ssh` reports (the isolated environment's
/// local user, port 22).
fn fake_hop(ssh: &str) -> HopLabel {
    HopLabel {
        user: "dbtui".into(),
        host: ssh.into(),
        port: 22,
        via: None,
    }
}

/// An unknown host key question about the fake SSH server `ssh`.
fn host_key_request(ssh: &str) -> PromptRequest {
    PromptRequest::HostKey {
        hop: fake_hop(ssh),
        host_key_name: "[10.0.0.1]:2222".into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint_sha256: "SHA256:Qm9ndXNmaW5nZXJwcmludA".into(),
        save_to: PathBuf::from("/h/.ssh/known_hosts"),
    }
}

/// An app whose connection `f1` reaches the fake Postgres server
/// `fake://{name}` through the fake SSH server `fake-ssh://{name}`
/// (registered as `fake`), with `tabs` restored consoles on `f1` (tab `i`
/// holds `select {i}`, the first one active).
fn ssh_app(name: &str, fake: FakeSsh, tabs: usize) -> (TestApp, FakeServer, FakeSshServer) {
    ssh_app_with(name, fake, tabs, "ask")
}

/// Like [`ssh_app`], with the tunnel's secrets mode `mode`.
fn ssh_app_with(
    name: &str,
    fake: FakeSsh,
    tabs: usize,
    mode: &str,
) -> (TestApp, FakeServer, FakeSshServer) {
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host).schemas(&["sales_schema"]),
    );
    let ssh = ssh_host(name);
    let tunnel = register_fake_ssh(&ssh, fake);
    let toml = format!(
        "{}\n[connection.ssh]\nhost = \"{ssh}\"\nsecrets = \"{mode}\"\n",
        fake_toml(&host, "none")
    );
    let mut session = String::from(
        "version = 1\nactive = 0\n\
         [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n",
    );
    for i in 1..=tabs {
        session.push_str(&format!(
            "[[tabs]]\nkey = \"s{i}\"\ntitle = \"console-{i}\"\nconnection = \"f1\"\n\
             database = \"app\"\ntext = \"select {i}\"\n"
        ));
    }
    let t = TestApp::with_connections_toml(&toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    assert_eq!(t.app.tabs().len(), tabs);
    (t, server, tunnel)
}

fn host_key_modal(app: &App) -> bool {
    matches!(app.modal(), Some(Modal::SshHostKey { .. }))
}

fn ssh_prompt_modal(app: &App) -> Option<&str> {
    match app.modal() {
        Some(Modal::SshPrompt { title, .. }) => Some(title),
        _ => None,
    }
}

/// Sends `Tick`s (the main loop's idle wake-up) and whatever arrives until
/// `pred` holds.
fn tick_until(t: &mut TestApp, what: &str, pred: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !pred(&t.app) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        t.pump_for(Duration::from_millis(20));
        t.send(AppEvent::Tick);
    }
}

fn error_entries(app: &App) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.status == RunStatus::Error)
        .count()
}

#[test]
fn ssh_host_key_modal_trust() {
    let name = "ssh_host_key_modal_trust";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, server, tunnel) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::SshHostKeyTitle)), "{screen}");
    assert!(screen.contains("SHA256:Qm9ndXNmaW5nZXJwcmludA"), "{screen}");
    assert!(screen.contains("[10.0.0.1]:2222"), "{screen}");
    assert!(screen.contains("/h/.ssh/known_hosts"), "{screen}");
    // A reflex `Enter` never trusts a host.
    t.plain(KeyCode::Enter);
    t.pump_for(Duration::from_millis(100));
    assert!(host_key_modal(&t.app));
    assert_eq!(server.attempts(), 0);
    t.plain(KeyCode::Char('y'));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    // Completion's worker goes through the tunnel the run opened.
    completion_loaded(&mut t, &app_key());
    assert_eq!(tunnel.establishments(), 1);
    assert_eq!(server.connections(), 2);
}

#[test]
fn ssh_dialog_ignores_input_right_after_it_shows() {
    let name = "ssh_dialog_ignores_input_right_after_it_shows";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, server, _) = ssh_app(name, fake, 1);
    // A long guard, so the first `y` is surely inside it.
    t.app.set_ssh_input_guard(Duration::from_secs(3600));
    t.plain(KeyCode::F(5));
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Char('y'));
    t.send(AppEvent::Input(Event::Paste("y".into())));
    t.pump_for(Duration::from_millis(100));
    assert!(host_key_modal(&t.app), "a typed y trusted the host");
    assert_eq!(server.attempts(), 0);
    // After the window the same key answers.
    t.app.expire_ssh_input_guard();
    t.plain(KeyCode::Char('y'));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
}

fn status_has(app: &App, needle: &str) -> bool {
    app.status_message()
        .is_some_and(|(m, _)| m.contains(needle))
}

#[test]
fn tunnel_warnings_show_once_per_new_tunnel() {
    let name = "tunnel_warnings_show_once_per_new_tunnel";
    let fake = FakeSsh {
        warnings: vec!["known_hosts is read-only; trusted for this run only".into()],
        ..FakeSsh::default()
    };
    let (mut t, _, tunnel) = ssh_app(name, fake, 2);
    let warning = "known_hosts is read-only";
    t.plain(KeyCode::F(5));
    t.pump_until("the first run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    assert!(status_has(&t.app, warning), "{:?}", t.app.status_message());
    assert!(
        status_has(&t.app, &ssh_host(name)),
        "prefixed with the host"
    );
    // A second tab on the same tunnel does not repeat it.
    t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the second run", TIMEOUT, |a| {
        ok_entries(a, "select 2") == 1
    });
    t.pump_for(Duration::from_millis(100));
    assert!(!status_has(&t.app, warning), "{:?}", t.app.status_message());
    assert_eq!(tunnel.establishments(), 1);
}

fn warning_entries(app: &App) -> Vec<HistoryEntry> {
    app.output()
        .entries
        .iter()
        .filter(|e| e.status == RunStatus::Warning)
        .cloned()
        .collect()
}

#[test]
fn tunnel_warnings_persist_in_output() {
    let name = "tunnel_warnings_persist_in_output";
    let fake = FakeSsh {
        warnings: vec!["known_hosts is read-only".into(), "key file ignored".into()],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    t.pump_until("the notices", TIMEOUT, |a| warning_entries(a).len() == 2);
    // Any key clears the status bar; the Output keeps the notices.
    t.plain(KeyCode::Char('x'));
    assert!(
        !status_has(&t.app, "known_hosts"),
        "{:?}",
        t.app.status_message()
    );
    let notices = warning_entries(&t.app);
    assert_eq!(notices.len(), 2, "{notices:?}");
    for (e, text) in notices.iter().rev().zip(["known_hosts", "key file"]) {
        assert!(e.sql.contains(text), "{e:?}");
        assert!(e.sql.starts_with(&format!("ssh {}: ", ssh_host(name))));
        assert_eq!(e.kind, StatementKind::Other);
        assert!(e.tab_key.is_none() && e.rows.is_none() && e.error.is_none());
        assert_eq!(e.duration_ms, 0);
        assert_eq!(e.connection_name, "fake");
    }
}

#[test]
fn old_server_warning_in_output() {
    let (mut t, _server) = fake_pg_app("old_server_warning_in_output", |b| {
        b.version(Product::Postgres, "12.0")
    });
    let warning = trf(
        Msg::ServerTooOld,
        &[
            ("product", &"PostgreSQL"),
            ("version", &"12.0"),
            ("min", &"13"),
        ],
    );
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("the notice", TIMEOUT, |a| {
        warning_entries(a).iter().any(|e| e.sql == warning)
    });
    assert!(status_has(&t.app, &warning), "{:?}", t.app.status_message());
    t.plain(KeyCode::Char('x'));
    assert_eq!(warning_entries(&t.app).len(), 1);
}

#[test]
fn warning_entry_does_not_reopen_or_go_to_error() {
    let (mut t, _server) = fake_pg_app("warning_entry_does_not_reopen_or_go_to_error", |b| {
        b.version(Product::Postgres, "12.0")
    });
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("the notice", TIMEOUT, |a| !warning_entries(a).is_empty());
    while t.app.modal().is_some() {
        t.plain(KeyCode::Esc);
    }
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.plain(KeyCode::F(4));
    t.key(KeyCode::Down, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Bottom);
    let tabs = t.app.tabs().len();
    let buffer = t.app.tabs().active().buffer.text();
    let sql = warning_entries(&t.app)[0].sql.clone();
    assert!(t
        .app
        .output()
        .visible()
        .get(t.app.output().selected)
        .is_some_and(|e| e.sql == sql));
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Char('o'));
    assert_eq!(t.app.tabs().len(), tabs);
    assert_eq!(t.app.tabs().active().buffer.text(), buffer);
}

#[test]
fn ssh_host_key_modal_decline_aborts() {
    let name = "ssh_host_key_modal_decline_aborts";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, server, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the tab to be free", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    let tab = t.app.tabs().active();
    assert!(!tab.connecting);
    assert!(tab.session.is_none());
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    t.pump_for(Duration::from_millis(100));
    assert_eq!(error_entries(&t.app), 0, "{:?}", t.app.output().entries);
    assert_eq!(server.attempts(), 0);
}

#[test]
fn ssh_prompt_preempts_and_restores_modal() {
    let name = "ssh_prompt_preempts_and_restores_modal";
    let hold = Arc::new(tokio::sync::Notify::new());
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        hold: Some(hold.clone()),
        ..FakeSsh::default()
    };
    let (mut t, _, tunnel) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    t.pump_until("the tunnel", TIMEOUT, |_| tunnel.establishments() == 1);
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str("abc");
    assert!(matches!(t.app.modal(), Some(Modal::Palette(p)) if p.query == "abc"));
    hold.notify_one();
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    // The keys go to the question, not to the palette put aside.
    t.plain(KeyCode::Char('x'));
    assert!(host_key_modal(&t.app));
    t.plain(KeyCode::Char('y'));
    assert!(
        matches!(t.app.modal(), Some(Modal::Palette(p)) if p.query == "abc"),
        "{:?}",
        t.app.modal()
    );
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(p)) if p.query == "abc"));
}

#[test]
fn ssh_prompt_closes_when_connect_abandoned() {
    let name = "ssh_prompt_closes_when_connect_abandoned";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, server, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    // The question and the tab's stage come by different ways.
    t.pump_until("the host key question of this tab", TIMEOUT, |a| {
        host_key_modal(a) && a.tabs().active().connecting_hop.is_some()
    });
    t.plain(KeyCode::F(9));
    tick_until(
        &mut t,
        "the question to close and the tab to be free",
        |a| a.modal().is_none() && a.tabs().active().running.is_none(),
    );
    assert!(t.app.tabs().active().session.is_none());
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert!(!t.screen().contains(tr(Msg::SshHostKeyTitle)));
    assert_eq!(server.attempts(), 0);
    assert_eq!(error_entries(&t.app), 0);
}

#[test]
fn restored_tabs_share_one_host_key_prompt() {
    let name = "restored_tabs_share_one_host_key_prompt";
    let hold = Arc::new(tokio::sync::Notify::new());
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        hold: Some(hold.clone()),
        ..FakeSsh::default()
    };
    let (mut t, server, tunnel) = ssh_app(name, fake, 3);
    for _ in 0..3 {
        t.plain(KeyCode::F(5));
        t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    }
    assert!(t.app.tabs().iter().all(|tab| tab.connecting));
    t.pump_until("the tunnel", TIMEOUT, |_| tunnel.establishments() == 1);
    t.pump_for(Duration::from_millis(100));
    hold.notify_one();
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Char('y'));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("the three runs", TIMEOUT, |a| {
        (1..=3).all(|i| ok_entries(a, &format!("select {i}")) == 1)
    });
    completion_loaded(&mut t, &app_key());
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "one question only");
    assert_eq!(tunnel.establishments(), 1);
    // The three tabs' sessions and completion's worker.
    assert_eq!(server.connections(), 4);
}

#[test]
fn kbd_interactive_two_fields() {
    use databasetui::app::ssh::PromptReply;
    use databasetui::ssh::PromptAnswer;
    let mut t = TestApp::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let hop = fake_hop("bastion");
    t.send(AppEvent::SshPrompt {
        id: 7,
        request: PromptRequest::KeyboardInteractive {
            hop: hop.clone(),
            name: String::new(),
            instruction: "Two factors".into(),
            prompts: vec![("Login:".into(), true), ("Code:".into(), false)],
        },
        reply: PromptReply::new(tx),
    });
    assert_eq!(
        ssh_prompt_modal(&t.app),
        Some(trf(Msg::SshLoginTitle, &[("hop", &hop)]).as_str())
    );
    t.type_str("ana");
    t.plain(KeyCode::Tab);
    t.type_str("424242");
    let screen = t.screen();
    assert!(screen.contains("Two factors"), "{screen}");
    assert!(screen.contains("Login: ana"), "{screen}");
    assert!(screen.contains("Code:  ••••••"), "{screen}");
    assert!(!screen.contains("424242"), "{screen}");
    assert!(screen.contains(tr(Msg::SshPromptFieldsHint)), "{screen}");
    // Back to the first field, and on.
    t.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    t.type_str("!");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none());
    match rx.try_recv() {
        Ok(PromptAnswer::Answers(a)) => {
            let a: Vec<&str> = a.iter().map(|s| s.expose()).collect();
            assert_eq!(a, ["ana!", "424242"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ssh_error_in_output_with_prefix() {
    let name = "ssh_error_in_output_with_prefix";
    let ssh = ssh_host(name);
    let fake = FakeSsh {
        outcome: Err(SshError::AuthFailed {
            hop: fake_hop(&ssh),
            tried: vec![databasetui::ssh::Method::Password],
            too_many: false,
            non_interactive: false,
        }),
        ..FakeSsh::default()
    };
    let (mut t, server, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    t.pump_until("the failed run", TIMEOUT, |a| error_entries(a) == 1);
    let e = &t.app.output().entries[0];
    let error = e.error.as_deref().unwrap();
    assert!(error.starts_with("SSH dbtui@"), "{error}");
    assert!(
        error.contains(&trf(
            Msg::SshAuthFailed,
            &[("tried", &tr(Msg::SshMethodPassword))]
        )),
        "{error}"
    );
    assert!(t.app.status_message().unwrap().0.starts_with("SSH dbtui@"));
    // SSH errors never open the database's password dialog.
    assert!(t.app.modal().is_none());
    assert_eq!(server.attempts(), 0);
}

#[test]
fn ssh_secrets_never_rendered() {
    const SECRET: &str = "segredo-ssh";
    let name = "ssh_secrets_never_rendered";
    let ssh = ssh_host(name);
    let fake = FakeSsh {
        prompts: vec![
            PromptRequest::Passphrase {
                hop: fake_hop(&ssh),
                key_path: PathBuf::from("/k/id_ed25519"),
                retry: true,
            },
            PromptRequest::KeyboardInteractive {
                hop: fake_hop(&ssh),
                name: "2FA".into(),
                instruction: String::new(),
                prompts: vec![("Verification code:".into(), false)],
            },
        ],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    let mut frames = Vec::new();
    t.plain(KeyCode::F(5));
    t.pump_until("the passphrase question", TIMEOUT, |a| {
        ssh_prompt_modal(a).is_some()
    });
    assert_eq!(
        ssh_prompt_modal(&t.app),
        Some(trf(Msg::SshPassphraseTitle, &[("path", &"/k/id_ed25519")]).as_str())
    );
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::SshAnswerRefused)), "{screen}");
    for c in SECRET.chars() {
        t.plain(KeyCode::Char(c));
        frames.push(t.screen());
        frames.push(format!("{:?}", t.app.modal()));
    }
    t.plain(KeyCode::Enter);
    t.pump_until("the 2FA question", TIMEOUT, |a| {
        ssh_prompt_modal(a) == Some("2FA")
    });
    for c in SECRET.chars() {
        t.plain(KeyCode::Char(c));
        frames.push(t.screen());
        frames.push(format!("{:?}", t.app.modal()));
    }
    t.plain(KeyCode::Enter);
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    frames.push(t.screen());
    assert!(frames.iter().all(|f| !f.contains("segredo")));
    assert!(!format!("{:?}", t.app.output().entries).contains("segredo"));
    // Nor in the history file.
    let TestApp {
        app,
        rx,
        _rt: rt,
        tmp,
        ..
    } = t;
    wait_all(&rt, app.shutdown());
    drop(rx);
    let path = tmp.path().join("data").join("history.sqlite");
    let entries = rt.block_on(async {
        let mut store = HistoryStore::open(&path, 10).await.unwrap();
        store.recent(10).await.unwrap()
    });
    assert_eq!(entries.len(), 1);
    assert!(!format!("{entries:?}").contains("segredo"));
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.windows(7).any(|w| w == b"segredo"));
}

#[test]
fn connecting_via_alias_status() {
    let name = "connecting_via_alias_status";
    let hold = Arc::new(tokio::sync::Notify::new());
    let fake = FakeSsh {
        hold: Some(hold.clone()),
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    let via = trf(
        Msg::ConnectingViaHint,
        &[("alias", &ssh_host(name)), ("key", &"F9")],
    );
    screen_until(&mut t, &via);
    hold.notify_one();
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    let screen = t.screen();
    assert!(!screen.contains(&via), "{screen}");
    assert!(!screen.contains(&connecting_hint()), "{screen}");
}

#[test]
fn ssh_prompt_keeps_the_tested_form() {
    let name = "ssh_prompt_keeps_the_tested_form";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.type_str("2");
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    // The test goes on behind the question.
    t.pump_for(Duration::from_millis(100));
    assert!(host_key_modal(&t.app));
    t.plain(KeyCode::Char('y'));
    assert_eq!(conn_form(&t.app).name, "fake2");
    t.pump_until("the test result", TIMEOUT, |a| {
        matches!(&conn_form(a).test, TestState::Ok(_))
    });
}

#[test]
fn ssh_decline_in_the_tree_stops_loading() {
    let name = "ssh_decline_in_the_tree_stops_loading";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, server, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Char('n'));
    t.pump_until("the cancelled connection", TIMEOUT, |a| {
        status_is(a, tr(Msg::ConnectAborted))
    });
    assert_eq!(
        t.app.status_message().map(|(_, l)| l),
        Some(MessageLevel::Warning)
    );
    assert!(!t.screen().contains(tr(Msg::DbTreeLoading)));
    assert!(!t.screen().contains(tr(Msg::RunCancelled)));
    // Expanding again asks again.
    t.plain(KeyCode::Enter);
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Char('y'));
    expand_default_database(&mut t);
    assert_eq!(server.connections(), 1);
}

#[test]
fn dialogs_opened_behind_an_ssh_question_wait_for_it() {
    let name = "dialogs_opened_behind_an_ssh_question_wait_for_it";
    let ssh = ssh_host(name);
    register_fake_ssh(
        &ssh,
        FakeSsh {
            prompts: vec![host_key_request(&ssh)],
            ..FakeSsh::default()
        },
    );
    let host = format!("fake://{name}");
    register_fake(DriverKind::Postgres, FakeBehaviour::new(&host));
    // `f2`, without a tunnel, waits for the test and refuses its password.
    let plain = format!("fake://{name}-plain");
    let gate = Arc::new(tokio::sync::Notify::new());
    let plain_server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&plain).hold(gate.clone()).connect(
            databasetui::db::testing::FakeConnect::Fail(DbError::AuthFailed("refused".into())),
        ),
    );
    let toml = format!(
        "{}\n[connection.ssh]\nhost = \"{ssh}\"\nsecrets = \"ask\"\n\n{}",
        fake_toml(&host, "none"),
        fake_toml(&plain, "keyring")
            .replace("id = \"f1\"", "id = \"f2\"")
            .replace("name = \"fake\"", "name = \"plain\""),
    );
    let session = "version = 1\nactive = 0\n\
         [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
         [[tabs]]\nkey = \"s1\"\ntitle = \"console-1\"\nconnection = \"f1\"\ntext = \"select 1\"\n\
         [[tabs]]\nkey = \"s2\"\ntitle = \"console-2\"\nconnection = \"f2\"\ntext = \"select 2\"\n";
    let mut t = TestApp::with_connections_toml(&toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    t.keyring.set("f2", &Secret::new("bad".into())).unwrap();
    // `f2` connects (held), then `f1` asks about its host key. Activating
    // `f2` also starts completion's quiet worker there (held too).
    t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the attempts", TIMEOUT, |_| plain_server.attempts() == 2);
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    // `f2`'s password is refused meanwhile: its dialog waits behind the
    // question (completion's quiet worker gives up silently). One permit
    // per waiter: `notify_one` keeps it for a waiter not there yet.
    gate.notify_one();
    t.pump_for(Duration::from_millis(100));
    gate.notify_one();
    t.pump_for(Duration::from_millis(200));
    assert!(host_key_modal(&t.app), "{:?}", t.app.modal());
    t.plain(KeyCode::Char('y'));
    assert_eq!(password_modal(&t.app).map(|(id, _)| id), Some("f2"));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&plain).password("ok"),
    );
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the other run", TIMEOUT, |a| ok_entries(a, "select 2") == 1);
}

#[test]
fn restored_tabs_declining_the_host_key_cancels_all() {
    let name = "restored_tabs_declining_the_host_key_cancels_all";
    let hold = Arc::new(tokio::sync::Notify::new());
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        hold: Some(hold.clone()),
        ..FakeSsh::default()
    };
    let (mut t, server, tunnel) = ssh_app(name, fake, 3);
    for _ in 0..3 {
        t.plain(KeyCode::F(5));
        t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    }
    t.pump_until("the tunnel", TIMEOUT, |_| tunnel.establishments() == 1);
    t.pump_for(Duration::from_millis(100));
    hold.notify_one();
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Esc);
    t.pump_until("every tab free", TIMEOUT, |a| {
        a.tabs()
            .iter()
            .all(|tab| tab.running.is_none() && !tab.connecting)
    });
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "no other question");
    assert_eq!(error_entries(&t.app), 0, "{:?}", t.app.output().entries);
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert_eq!(tunnel.establishments(), 1);
    assert_eq!(server.attempts(), 0);
}

/// Sends an SSH question about `hop` straight to the app, as the
/// `UiPrompter` would; returns where its answer arrives.
fn inject_question(
    t: &mut TestApp,
    id: u64,
    request: PromptRequest,
) -> tokio::sync::oneshot::Receiver<databasetui::ssh::PromptAnswer> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    t.send(AppEvent::SshPrompt {
        id,
        request,
        reply: databasetui::app::ssh::PromptReply::new(tx),
    });
    rx
}

fn palette_with(app: &App, query: &str) -> bool {
    matches!(app.modal(), Some(Modal::Palette(p)) if p.query == query)
}

#[test]
fn a_declined_login_never_hides_a_later_real_failure() {
    let name = "a_declined_login_never_hides_a_later_real_failure";
    let ssh = ssh_host(name);
    let fake = FakeSsh {
        prompts: vec![PromptRequest::Password {
            hop: fake_hop(&ssh),
            retry: false,
        }],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(5));
    t.pump_until("the password question", TIMEOUT, |a| {
        ssh_prompt_modal(a).is_some()
    });
    t.plain(KeyCode::Esc);
    t.pump_until("the cancelled run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert_eq!(error_entries(&t.app), 0);
    // The same hop now fails for real, asking nothing.
    register_fake_ssh(
        &ssh,
        FakeSsh {
            outcome: Err(SshError::AuthFailed {
                hop: fake_hop(&ssh),
                tried: Vec::new(),
                too_many: false,
                non_interactive: true,
            }),
            ..FakeSsh::default()
        },
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the failed run", TIMEOUT, |a| error_entries(a) == 1);
    let error = t.app.output().entries[0].error.clone().unwrap();
    assert!(error.starts_with("SSH dbtui@"), "{error}");
    assert!(error.contains(tr(Msg::SshAuthNonInteractive)), "{error}");
}

#[test]
fn declining_during_test_connection_puts_the_form_back() {
    let name = "declining_during_test_connection_puts_the_form_back";
    let fake = FakeSsh {
        prompts: vec![host_key_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("the host key question", TIMEOUT, host_key_modal);
    t.plain(KeyCode::Esc);
    assert_eq!(conn_form(&t.app).test, TestState::Running);
    t.pump_until(
        "the form without a result",
        TIMEOUT,
        |a| matches!(a.modal(), Some(Modal::ConnectionForm(f)) if f.test == TestState::Idle),
    );
    assert!(status_is(&t.app, tr(Msg::ConnectAborted)));
    assert!(!t.screen().contains(tr(Msg::RunCancelled)));
}

#[test]
fn f9_ignores_a_question_of_another_connection() {
    let name = "f9_ignores_a_question_of_another_connection";
    let hold = Arc::new(tokio::sync::Notify::new());
    let fake = FakeSsh {
        hold: Some(hold.clone()),
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    // The active tab logs in to its own tunnel (held)...
    t.plain(KeyCode::F(5));
    t.pump_until("the tab's tunnel stage", TIMEOUT, |a| {
        a.tabs().active().connecting_hop.is_some()
    });
    // ...while another tunnel asks.
    let mut rx = inject_question(&mut t, 1, host_key_request("elsewhere"));
    assert!(host_key_modal(&t.app));
    t.plain(KeyCode::F(9));
    t.pump_for(Duration::from_millis(100));
    t.send(AppEvent::Tick);
    assert!(host_key_modal(&t.app));
    assert!(rx.try_recv().is_err(), "not answered");
    let tab = t.app.tabs().active();
    assert!(tab.connecting && tab.running.is_some(), "the tab goes on");
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(matches!(
        rx.try_recv(),
        Ok(databasetui::ssh::PromptAnswer::Declined)
    ));
    hold.notify_one();
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
}

#[test]
fn questions_queue_in_order_and_the_put_aside_dialog_survives_both() {
    use databasetui::ssh::PromptAnswer;
    let mut t = TestApp::new();
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str("abc");
    let mut first = inject_question(&mut t, 1, host_key_request("tunnel-a"));
    let mut second = inject_question(
        &mut t,
        2,
        PromptRequest::Password {
            hop: fake_hop("tunnel-b"),
            retry: false,
        },
    );
    assert!(host_key_modal(&t.app), "the first one first");
    t.plain(KeyCode::Char('y'));
    assert!(matches!(first.try_recv(), Ok(PromptAnswer::Trust)));
    assert_eq!(
        ssh_prompt_modal(&t.app),
        Some(trf(Msg::SshPasswordTitle, &[("hop", &fake_hop("tunnel-b"))]).as_str())
    );
    t.type_str("pw");
    t.plain(KeyCode::Enter);
    assert!(matches!(second.try_recv(), Ok(PromptAnswer::Secret(s)) if s.expose() == "pw"));
    assert!(palette_with(&t.app, "abc"), "{:?}", t.app.modal());
}

#[test]
fn a_question_given_up_brings_back_the_put_aside_dialog() {
    let mut t = TestApp::new();
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str("abc");
    let first = inject_question(&mut t, 1, host_key_request("tunnel-a"));
    let second = inject_question(&mut t, 2, host_key_request("tunnel-b"));
    assert!(matches!(
        t.app.modal(),
        Some(Modal::SshHostKey { prompt_id: 1, .. })
    ));
    // The first asker gives up: the next question shows.
    drop(first);
    t.send(AppEvent::Tick);
    assert!(matches!(
        t.app.modal(),
        Some(Modal::SshHostKey { prompt_id: 2, .. })
    ));
    // The second one too, noticed before drawing: the palette is back.
    drop(second);
    let screen = t.screen();
    assert!(!screen.contains(tr(Msg::SshHostKeyTitle)), "{screen}");
    assert!(palette_with(&t.app, "abc"), "{:?}", t.app.modal());
}

// --- The connection form's SSH section ---

/// The `ssh_config` block of the design's example alias.
const DESIGN_ALIAS: &str = "Host tunel-7lagoas-db
  HostName 177.128.224.191
  Port 22222
  User srvmgf
  LocalForward 33306 db:3306
";

/// Writes `config` as the user's `ssh_config` of the app's SSH environment.
fn write_ssh_config(t: &TestApp, config: &str) {
    let dir = t.tmp.path().join("ssh-home").join(".ssh");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config"), config).unwrap();
}

/// A new Postgres connection form named `name`, with `host` typed in the
/// database's Host (unless empty), the tunnel on and `alias` typed in the
/// SSH host.
fn form_with_alias(t: &mut TestApp, name: &str, host: &str, alias: &str) {
    if !matches!(t.app.modal(), Some(Modal::ConnectionForm(_))) {
        open_new_form(t);
    }
    t.type_str(name);
    form_focus(t, FormField::Kind);
    t.plain(KeyCode::Right);
    form_focus(t, FormField::Host);
    t.type_str(host);
    form_focus(t, FormField::Ssh);
    t.plain(KeyCode::Right);
    assert!(conn_form(&t.app).ssh_on);
    form_focus(t, FormField::SshHost);
    t.type_str(alias);
}

/// Waits until the form shows the resolution of what its SSH fields hold.
fn wait_preview(t: &mut TestApp) {
    t.pump_until("the SSH resolution", TIMEOUT, |a| {
        let f = conn_form(a);
        f.ssh_preview.is_some() && f.ssh_preview_text().as_deref() == Some(&f.ssh_preview_for)
    });
}

#[test]
fn ssh_preview_shows_resolution() {
    let mut t = TestApp::new();
    write_ssh_config(&t, DESIGN_ALIAS);
    form_with_alias(&mut t, "lagoas", "db", "tunel-7lagoas-db");
    // Nothing is resolved while typing (300 ms after the last key).
    assert!(conn_form(&t.app).ssh_preview.is_none());
    wait_preview(&mut t);
    let preview = conn_form(&t.app).ssh_preview.clone().unwrap().unwrap();
    assert!(
        preview.line.contains("srvmgf@177.128.224.191:22222"),
        "{}",
        preview.line
    );
    let screen = t.screen();
    assert!(screen.contains("srvmgf@177.128.224.191:22222"), "{screen}");
    // The empty SSH user shows the config's.
    let from_config = trf(Msg::FormSshFromConfig, &[("value", &"srvmgf")]);
    assert!(screen.contains(&from_config), "{screen}");
    // A config error shows instead of the line.
    write_ssh_config(&t, "Host *\n  Port nope\n");
    form_focus(&mut t, FormField::SshUser);
    t.type_str("x");
    wait_preview(&mut t);
    assert!(matches!(conn_form(&t.app).ssh_preview, Some(Err(_))));
    // Turning the tunnel off drops it.
    form_focus(&mut t, FormField::Ssh);
    t.plain(KeyCode::Left);
    assert!(conn_form(&t.app).ssh_preview.is_none());
}

#[test]
fn local_forward_fills_db_host() {
    let mut t = TestApp::new();
    let filled = trf(
        Msg::FormFilledFromLocalForward,
        &[("host", &"db"), ("port", &3306)],
    );
    write_ssh_config(&t, DESIGN_ALIAS);
    form_with_alias(&mut t, "lagoas", "", "tunel-7lagoas-db");
    wait_preview(&mut t);
    let f = conn_form(&t.app);
    assert_eq!((f.host.as_str(), f.port.as_str()), ("db", "3306"));
    assert!(status_is(&t.app, &filled), "{:?}", t.app.status_message());
    // `localhost` is no choice either.
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::Char('a'));
    form_with_alias(&mut t, "lagoas", "localhost", "tunel-7lagoas-db");
    wait_preview(&mut t);
    assert_eq!(conn_form(&t.app).host, "db");
    // A host the user typed stays.
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::Char('a'));
    form_with_alias(&mut t, "lagoas", "meu-db", "tunel-7lagoas-db");
    wait_preview(&mut t);
    let f = conn_form(&t.app);
    assert_eq!((f.host.as_str(), f.port.as_str()), ("meu-db", "5432"));
    assert!(!status_is(&t.app, &filled));
}

/// A passphrase question about the fake SSH server `ssh`'s key.
fn passphrase_request(ssh: &str) -> PromptRequest {
    PromptRequest::Passphrase {
        hop: fake_hop(ssh),
        key_path: PathBuf::from("/k/id_ed25519"),
        retry: false,
    }
}

/// Opens the form of the fake connection, tests it (`Ctrl+T`) and types
/// `passphrase` in the question; returns the test's result line.
fn test_with_passphrase(t: &mut TestApp, passphrase: &str) -> String {
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("the passphrase question", TIMEOUT, |a| {
        ssh_prompt_modal(a).is_some()
    });
    t.type_str(passphrase);
    t.plain(KeyCode::Enter);
    // The form is back, still testing.
    assert_eq!(conn_form(&t.app).test, TestState::Running);
    t.pump_until("the test result", TIMEOUT, |a| {
        conn_form(a).test != TestState::Running
    });
    match &conn_form(&t.app).test {
        TestState::Ok(text) => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_connection_with_ssh() {
    use databasetui::secrets::SshSecretKind::Passphrase;
    let name = "test_connection_with_ssh";
    let ssh = ssh_host(name);
    let fake = FakeSsh {
        prompts: vec![passphrase_request(&ssh)],
        ..FakeSsh::default()
    };
    let (mut t, _, tunnel) = ssh_app(name, fake, 1);
    let text = test_with_passphrase(&mut t, "segredo-ssh");
    let ok = tr(Msg::FormTestSshOk);
    assert!(text.starts_with(ok.split('{').next().unwrap()), "{text}");
    assert!(text.contains(&fake_hop(&ssh).to_string()), "{text}");
    assert!(text.contains("ssh-ed25519"), "{text}");
    assert_eq!(tunnel.establishments(), 1);
    // The passphrase waits in the form, not in the app's secrets.
    let f = conn_form(&t.app);
    let kept = f.ssh_passphrase.as_ref().expect("kept in the form");
    assert_eq!(kept.secret.expose(), "segredo-ssh");
    assert_eq!(kept.owner, "/k/id_ed25519");
    assert!(t
        .secrets
        .ssh_recall("f1", Passphrase, "/k/id_ed25519")
        .is_none());
    assert!(!t.screen().contains("segredo-ssh"));
    // Saving hands it over (memory only: the tunnel's secrets are `ask`).
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(
        t.secrets
            .ssh_recall("f1", Passphrase, "/k/id_ed25519")
            .as_ref()
            .map(Secret::expose),
        Some("segredo-ssh")
    );
    t.pump_for(Duration::from_millis(100));
    assert!(keyring_password(&t.keyring, "f1:ssh-passphrase").is_none());
}

#[test]
fn test_connection_drops_ssh_secrets_when_fields_changed_meanwhile() {
    let name = "test_connection_drops_ssh_secrets_when_fields_changed_meanwhile";
    let hold = Arc::new(tokio::sync::Notify::new());
    let fake = FakeSsh {
        prompts: vec![passphrase_request(&ssh_host(name))],
        hold: Some(hold.clone()),
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(conn_form(&t.app).test, TestState::Running);
    // The SSH user changes while the test waits.
    form_focus(&mut t, FormField::SshUser);
    t.type_str("outro");
    hold.notify_one();
    t.pump_until("the passphrase question", TIMEOUT, |a| {
        ssh_prompt_modal(a).is_some()
    });
    t.type_str("segredo-ssh");
    t.plain(KeyCode::Enter);
    t.pump_until("the test result", TIMEOUT, |a| {
        conn_form(a).test != TestState::Running
    });
    let f = conn_form(&t.app);
    assert!(f.ssh_passphrase.is_none(), "{:?}", f.ssh_passphrase);
    assert!(f.ssh_password.is_none());
}

#[test]
fn local_forward_on_an_edited_connection_waits_for_an_ssh_edit() {
    let toml = "[[connection]]\nid = \"f1\"\nname = \"saved\"\nkind = \"postgres\"\n\
                host = \"localhost\"\nport = 5432\nuser = \"u\"\ndatabase = \"app\"\n\
                password = \"none\"\n[connection.ssh]\nhost = \"tunel-7lagoas-db\"\n";
    let mut t = TestApp::with_connections_toml(toml);
    let other = "Host outro\n  HostName 10.0.0.9\n  LocalForward 33306 db:3306\n";
    write_ssh_config(&t, &format!("{DESIGN_ALIAS}{other}"));
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    wait_preview(&mut t);
    // Opening resolves the line but does not rewrite the saved host.
    let f = conn_form(&t.app);
    assert!(f.ssh_preview.as_ref().is_some_and(|p| p.is_ok()));
    assert_eq!((f.host.as_str(), f.port.as_str()), ("localhost", "5432"));
    // Editing the SSH host does.
    form_focus(&mut t, FormField::SshHost);
    for _ in 0.."tunel-7lagoas-db".len() {
        t.plain(KeyCode::Backspace);
    }
    t.type_str("outro");
    wait_preview(&mut t);
    let f = conn_form(&t.app);
    assert_eq!((f.host.as_str(), f.port.as_str()), ("db", "3306"));
}

#[test]
fn test_connection_ssh_secret_reaches_the_keyring_on_save() {
    let name = "test_connection_ssh_secret_reaches_the_keyring_on_save";
    let fake = FakeSsh {
        prompts: vec![passphrase_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app_with(name, fake, 1, "keyring");
    test_with_passphrase(&mut t, "pp");
    t.pump_for(Duration::from_millis(100));
    assert!(keyring_password(&t.keyring, "f1:ssh-passphrase").is_none());
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    wait_until("keyring write", || {
        keyring_password(&t.keyring, "f1:ssh-passphrase").as_deref()
            == Some("dbtui-ssh-v1\n/k/id_ed25519\npp")
    });
}

#[test]
fn ssh_secret_typed_after_a_forget_is_not_kept() {
    let name = "ssh_secret_typed_after_a_forget_is_not_kept";
    let fake = FakeSsh {
        prompts: vec![passphrase_request(&ssh_host(name))],
        ..FakeSsh::default()
    };
    let (mut t, _, _) = ssh_app_with(name, fake, 1, "keyring");
    t.plain(KeyCode::F(5));
    t.pump_until("the passphrase question", TIMEOUT, |a| {
        ssh_prompt_modal(a).is_some()
    });
    // The connection's secrets are forgotten while the login waits (the
    // form saved `secrets = none`, say).
    t.secrets.forget_ssh_in_memory("f1");
    t.type_str("pp");
    t.plain(KeyCode::Enter);
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    t.pump_for(Duration::from_millis(200));
    assert!(keyring_password(&t.keyring, "f1:ssh-passphrase").is_none());
    assert!(t
        .secrets
        .ssh_recall(
            "f1",
            databasetui::secrets::SshSecretKind::Passphrase,
            "/k/id_ed25519"
        )
        .is_none());
}

#[test]
fn test_connection_ssh_error_names_stage() {
    let name = "test_connection_ssh_error_names_stage";
    let refused = SshError::ForwardRefused {
        db_host: "db".into(),
        db_port: 5432,
        reason: "connect failed".into(),
    };
    let fake = FakeSsh {
        outcome: Err(refused.clone()),
        ..FakeSsh::default()
    };
    let (mut t, server, _) = ssh_app(name, fake, 1);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Char('e'));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("the test result", TIMEOUT, |a| {
        conn_form(a).test != TestState::Running
    });
    assert_eq!(
        conn_form(&t.app).test,
        TestState::Failed(DbError::Ssh(Box::new(refused)).localized())
    );
    assert_eq!(server.attempts(), 0);
}

#[test]
fn format_is_one_undo_step() {
    let mut t = TestApp::new();
    let src = "select a,b from t where x = 1";
    t.type_str(src);
    t.key(KeyCode::Home, KeyModifiers::NONE);
    for _ in 0..10 {
        t.plain(KeyCode::Right);
    }
    let before = t.app.tabs().active().buffer.cursor();
    t.key(
        KeyCode::Char('l'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_ne!(t.app.tabs().active().buffer.text(), src);
    t.key(KeyCode::Char('z'), KeyModifiers::CONTROL);
    let tab = t.app.tabs().active();
    assert_eq!(tab.buffer.text(), src);
    assert_eq!(tab.buffer.cursor(), before);
}

#[test]
fn save_as_resolves_editorconfig_again() {
    let mut t = TestApp::new();
    std::fs::write(
        t.workspace().join(".editorconfig"),
        "root = true\n[*.sql]\nindent_style = tab\nmax_line_length = 60\n",
    )
    .unwrap();
    // A console starts with the `[editor]` defaults ...
    let s = &t.app.tabs().active().settings;
    assert!(
        !s.indent_tabs && s.max_line_length == databasetui::editor::editorconfig::LineLimit::Unset
    );
    t.type_str("select 1");
    t.key(KeyCode::Char('s'), KeyModifiers::CONTROL);
    t.type_str("b.sql");
    t.plain(KeyCode::Enter);
    // ... and the new name brings the workspace's rules.
    let s = &t.app.tabs().active().settings;
    assert!(s.indent_tabs);
    assert_eq!(s.line_limit(120), Some(60));
}

// --- Remappable keys (`[keys]`) ---

/// Settings tweak that sets the `[keys]` section to `toml` (written as the
/// section's body, with its sub-tables as `[keys.x]`).
fn with_keys(toml: &str) -> impl FnOnce(&mut Settings) + '_ {
    move |s: &mut Settings| {
        let table: toml::Table = toml.parse().unwrap();
        s.keys = databasetui::config::keys::KeySettings::from_value(&table["keys"]);
    }
}

#[test]
fn remapped_key_runs() {
    let mut t = TestApp::with_settings(with_keys("[keys]\nrun = \"Ctrl+R\""));
    // Before anything runs, the result panel names the new key.
    let s = t.screen();
    let hint = trf(Msg::ResultHint, &[("key", &"Ctrl+R")]);
    assert!(s.contains(&hint), "{s}");
    // So does the status bar.
    assert!(s.contains(&format!("Ctrl+R {}", tr(Msg::KeyRun))), "{s}");
    assert_eq!(
        t.app
            .bindings()
            .keys_label(databasetui::app::keys::Action::Run),
        Some("Ctrl+R".into())
    );
    t.pick_connection();
    t.type_str("select name from customers;");
    // F5 no longer runs.
    t.plain(KeyCode::F(5));
    assert!(t.app.tabs().active().running.is_none());
    t.key(KeyCode::Char('r'), KeyModifiers::CONTROL);
    t.pump_until("the statement ran", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.results.len() == 1
    });
    assert_eq!(TestApp::result_rows(&t.app), 2);
    // The help shows the new key in the Run row.
    t.plain(KeyCode::F(12));
    let s = t.screen_sized(120, 90);
    let row = s
        .lines()
        .find(|l| l.contains(tr(Msg::KeyRun)))
        .unwrap_or_else(|| panic!("{s}"));
    assert!(row.contains("Ctrl+R") && !row.contains("F5"), "{row}");
    t.plain(KeyCode::Esc);
    // And so does the palette.
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(tr(Msg::KeyRun));
    let s = t.screen();
    let row = s
        .lines()
        .find(|l| l.contains(tr(Msg::KeyRun)) && !l.contains('>'))
        .unwrap_or_else(|| panic!("{s}"));
    assert!(row.contains("Ctrl+R"), "{row}");
}

#[test]
fn remapped_explain_message_names_the_run_key() {
    let mut t = TestApp::with_settings(with_keys("[keys]\nrun = \"Ctrl+R\""));
    t.pick_connection();
    t.type_str("explain select 1;");
    t.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
    let (msg, _) = t.app.status_message().expect("a warning");
    assert_eq!(msg, trf(Msg::AlreadyExplain, &[("key", &"Ctrl+R")]));
}

#[test]
fn key_warnings_at_startup() {
    let t = TestApp::with_settings(with_keys("[keys]\nfoo = \"F1\"\nformat = \"Ctrl+F\""));
    let (msg, level) = t.app.status_message().expect("key warnings");
    let unknown = trf(
        Msg::KeysUnknownAction,
        &[("name", &"foo"), ("table", &"keys")],
    );
    let conflict = trf(
        Msg::KeysConflict,
        &[
            ("key", &"Ctrl+F"),
            ("other", &"keys.find"),
            ("table", &"keys"),
            ("name", &"format"),
        ],
    );
    assert!(msg.contains(&unknown), "{msg}");
    assert!(msg.contains(&conflict), "{msg}");
    assert_eq!(level, MessageLevel::Warning);
}

#[test]
fn text_key_types_in_the_editor_and_runs_outside() {
    let mut t = TestApp::with_settings(with_keys(
        "[keys]\nrun = \"r\"\n[keys.files]\nrename = \"m\"\n[keys.plan]\nraw = \"t\"",
    ));
    assert_eq!(t.app.status_message(), None);
    t.pick_connection();
    t.type_str("select 1 from customers;");
    assert_eq!(
        t.app.tabs().active().buffer.text(),
        "select 1 from customers;"
    );
    assert!(t.app.tabs().active().running.is_none());
    // In the Files panel, `r` runs the active tab.
    t.plain(KeyCode::F(1));
    assert_eq!(t.app.focus(), Focus::Files);
    t.plain(KeyCode::Char('r'));
    t.pump_until("the statement ran", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.results.len() == 1
    });
    // The help says such keys work outside the editor only.
    t.plain(KeyCode::F(12));
    let s = t.screen_sized(120, 90);
    assert!(s.contains(tr(Msg::HelpTextKeysNote)), "{s}");
}

#[test]
fn help_closes_on_the_remapped_help_key() {
    let mut t = TestApp::with_settings(with_keys("[keys]\nhelp = \"F10\""));
    t.plain(KeyCode::F(10));
    assert!(t.screen().contains(tr(Msg::HelpGlobal)));
    // The defaults are gone: `F12` and `?` leave it open.
    t.plain(KeyCode::F(12));
    assert!(t.screen().contains(tr(Msg::HelpGlobal)));
    t.plain(KeyCode::Char('?'));
    assert!(t.screen().contains(tr(Msg::HelpGlobal)));
    t.plain(KeyCode::F(10));
    assert!(!t.screen().contains(tr(Msg::HelpGlobal)));
    // `Esc` closes it as always.
    t.plain(KeyCode::F(10));
    t.plain(KeyCode::Esc);
    assert!(!t.screen().contains(tr(Msg::HelpGlobal)));
    // A text key from `[keys]` closes it too (outside the editor).
    let mut t = TestApp::with_settings(with_keys("[keys]\nhelp = \"~\""));
    t.plain(KeyCode::F(1));
    t.plain(KeyCode::Char('~'));
    assert!(t.screen().contains(tr(Msg::HelpGlobal)));
    t.plain(KeyCode::Char('~'));
    assert!(!t.screen().contains(tr(Msg::HelpGlobal)));
}

#[test]
fn picker_follows_the_display_order_and_opens_the_group() {
    // File order: b (Vebi), a (gestcom); display order: gestcom first.
    let mut t = TestApp::with_connections_toml(
        "[[connection]]\nid = \"b\"\nname = \"b\"\ngroup = \"Vebi\"\nkind = \"sqlite\"\npath = \"/nonexistent/b.db\"\n\n\
         [[connection]]\nid = \"a\"\nname = \"a\"\ngroup = \"gestcom\"\nkind = \"sqlite\"\npath = \"/nonexistent/a.db\"\n",
    );
    let labels = |t: &TestApp| -> Vec<String> {
        t.app.db_tree_rows().into_iter().map(|r| r.label).collect()
    };
    assert_eq!(labels(&t), ["gestcom", "Vebi"]);
    t.plain(KeyCode::F(6));
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { selected: 0 })
    ));
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("a"));
    assert_eq!(labels(&t), ["gestcom", "a", "Vebi"]);
    // Opening it again highlights the tab's connection.
    t.plain(KeyCode::F(6));
    assert!(matches!(
        t.app.modal(),
        Some(Modal::ConnectionPicker { selected: 0 })
    ));
}

#[test]
fn restored_tab_opens_its_group() {
    let mut t = TestApp::with_connections_toml(
        "[[connection]]\nid = \"a\"\nname = \"a\"\ngroup = \"gestcom\"\nkind = \"sqlite\"\npath = \"/nonexistent/a.db\"\n",
    );
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    let t = t.restart(|_| {});
    let labels: Vec<String> = t.app.db_tree_rows().into_iter().map(|r| r.label).collect();
    assert_eq!(labels, ["gestcom", "a"]);
}

#[test]
fn new_connection_from_a_group_fills_the_group() {
    let mut t = TestApp::with_connections_toml(
        "[[connection]]\nid = \"a\"\nname = \"a\"\ngroup = \"gestcom\"\nkind = \"sqlite\"\npath = \"/nonexistent/a.db\"\n\n\
         [[connection]]\nid = \"b\"\nname = \"b\"\ngroup = \"Vebi\"\nkind = \"sqlite\"\npath = \"/nonexistent/b.db\"\n",
    );
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Databases);
    t.plain(KeyCode::Char('a'));
    let Some(Modal::ConnectionForm(f)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert_eq!(f.group, "gestcom");
    assert_eq!(f.groups, ["gestcom", "Vebi"]);
}

#[test]
fn saving_into_a_closed_group_opens_it_and_selects_the_connection() {
    let mut t = TestApp::with_connections_toml(
        "[[connection]]\nid = \"a\"\nname = \"a\"\ngroup = \"Acme\"\nkind = \"sqlite\"\npath = \"/nonexistent/a.db\"\n\n\
         [[connection]]\nid = \"b\"\nname = \"b\"\ngroup = \"Globex\"\nkind = \"sqlite\"\npath = \"/nonexistent/b.db\"\n",
    );
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    let labels = |t: &TestApp| -> Vec<String> {
        t.app.db_tree_rows().into_iter().map(|r| r.label).collect()
    };
    assert_eq!(labels(&t), ["Acme", "Globex"]);
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Char('a'));
    t.type_str("c");
    t.plain(KeyCode::Tab); // Group: Globex, filled in
    t.plain(KeyCode::Tab);
    t.plain(KeyCode::Tab);
    t.type_str("/tmp/c.db");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(labels(&t), ["Acme", "Globex", "b", "c"]);
    let rows = t.app.db_tree_rows();
    assert_eq!(rows[t.app.tree_selected_index()].label, "c");
}

#[test]
fn update_notice_stays_on_the_right_until_restart() {
    use databasetui::update::{Outcome, Reason};
    let mut t = TestApp::new();
    let v = semver::Version::new(9, 1, 0);
    t.send(AppEvent::Update(Outcome::Installed {
        version: v.clone(),
        path: PathBuf::from("/home/u/.local/bin/databasetui"),
    }));
    let msg = trf(Msg::UpdateInstalled, &[("v", &v)]);
    assert_eq!(
        t.app.status_message(),
        Some((msg.as_str(), MessageLevel::Info))
    );
    let tail = trf(Msg::UpdateTailInstalled, &[("v", &v)]);
    let s = t.screen();
    let status_line = s.lines().last().unwrap_or_default();
    assert!(status_line.contains(&msg), "{status_line}");
    assert!(status_line.contains(&tail), "{status_line}");
    // A key clears the message; the mark stays.
    t.plain(KeyCode::Char('x'));
    assert!(t.app.status_message().is_none());
    let s = t.screen();
    assert!(s.lines().last().unwrap_or_default().contains(&tail));

    let mut t = TestApp::new();
    t.send(AppEvent::Update(Outcome::Available {
        version: v.clone(),
        reason: Reason::Cargo,
    }));
    let (m, _) = t.app.status_message().unwrap();
    assert!(m.contains("cargo install --locked --git"), "{m}");
    let s = t.screen();
    let tail = trf(Msg::UpdateTailAvailable, &[("v", &v)]);
    assert!(s.lines().last().unwrap_or_default().contains(&tail));
}

// --- Docker containers in the connection form (design 2026-12-11) ---

const DOCKER_INSPECT: &str = include_str!("fixtures/docker/inspect_all.json");

/// An app whose Docker lists the containers of the fixture.
fn with_docker() -> (TestApp, Arc<common::app::FakeDocker>) {
    let mut t = TestApp::new();
    let docker = Arc::new(common::app::FakeDocker::with("a\nb\n", DOCKER_INSPECT));
    t.app.set_docker(docker.clone());
    (t, docker)
}

fn wait_scan(t: &mut TestApp) {
    t.pump_until("the Docker scan", TIMEOUT, |a| {
        !matches!(conn_form(a).docker, DockerScan::Pending) && !a.docker_scanning()
    });
}

#[test]
fn no_docker_no_origin_row() {
    let mut t = TestApp::new();
    open_new_form(&mut t);
    wait_scan(&mut t);
    assert_eq!(conn_form(&t.app).docker, DockerScan::Unavailable);
    assert!(!conn_form(&t.app).fields().contains(&FormField::Origin));
}

#[test]
fn scan_fills_the_form_and_origin_shows() {
    let (mut t, docker) = with_docker();
    open_new_form(&mut t);
    wait_scan(&mut t);
    assert_eq!(conn_form(&t.app).docker.list().len(), 4);
    assert_eq!(conn_form(&t.app).fields()[0], FormField::Origin);
    assert_eq!(docker.calls(), 2);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::FormOrigin)), "{screen}");
}

#[test]
fn scan_stops_when_the_form_closes() {
    let (mut t, _) = with_docker();
    open_new_form(&mut t);
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    assert!(!t.app.docker_scanning());
}

#[test]
fn rescan_on_list_open_and_save_a_linked_connection() {
    let (mut t, docker) = with_docker();
    open_new_form(&mut t);
    wait_scan(&mut t);
    form_focus(&mut t, FormField::Origin);
    t.plain(KeyCode::Right);
    assert!(conn_form(&t.app).docker_picker.is_some());
    t.pump_until("a second scan", TIMEOUT, |_| docker.calls() >= 4);
    wait_scan(&mut t);
    let screen = t.screen();
    assert!(screen.contains("meuprojeto · db"), "{screen}");
    // The first row is the running container that publishes no port:
    // move to the Compose Postgres and pick it.
    let at = conn_form(&t.app)
        .docker
        .list()
        .iter()
        .position(|c| c.label == "meuprojeto · db")
        .unwrap();
    for _ in 0..at {
        t.plain(KeyCode::Down);
    }
    t.plain(KeyCode::Enter);
    let f = conn_form(&t.app);
    assert_eq!(f.docker_picker, None);
    assert_eq!(f.port, "32768");
    assert_eq!(f.name, "meuprojeto-db");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    let path = t.tmp.path().join("config/connections.toml");
    let store = databasetui::config::connections::ConnectionStore::load(&path).unwrap();
    let saved = store
        .connections
        .iter()
        .find(|c| c.name == "meuprojeto-db")
        .unwrap();
    assert_eq!(
        saved.docker().map(|l| l.cli_text()),
        Some("meuprojeto/db".to_string())
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[connection.docker]"), "{text}");
}

/// A saved MongoDB connection `f1` (`mongo`) on the fake document server at
/// `host`, without a user (no authentication) and without a database.
fn fake_mongo_toml(host: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"mongo\"\nkind = \"mongodb\"\nhost = \"{host}\"\n\
         port = 27017\nuser = \"\"\npassword = \"none\"\n"
    )
}

#[test]
fn choosing_a_mongo_database_in_the_tree_uses_it() {
    use databasetui::db::testing::{register_fake_docs, FakeDocs};
    let host = "fake://choosing_a_mongo_database_in_the_tree_uses_it";
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "z", vec![bson::doc! {"_id": 1}])
            .collection("loja", "a", vec![bson::doc! {"_id": 1}]),
    );
    let mut t = TestApp::with_connections_toml(&fake_mongo_toml(host));
    // A first run on the default database opens the session.
    pick_fake_database(&mut t, 0);
    t.type_str("db.getName()");
    t.plain(KeyCode::F(5));
    t.pump_until("the first run", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
    let session = tab_session(&t.app).expect("a session");
    // The picker (connection, then database) lists `loja`; choosing it is a
    // `UseDatabase` in the same session, and the tab follows once it is done.
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("the databases", TIMEOUT, |a| {
        database_picker(a).is_some_and(|(_, items, _)| items.is_some())
    });
    let (_, items, _) = database_picker(&t.app).unwrap();
    let loja = items
        .unwrap()
        .iter()
        .position(|d| d == "loja")
        .expect("loja listed");
    while database_picker(&t.app).is_some_and(|(_, _, s)| s < loja) {
        t.plain(KeyCode::Down);
    }
    while database_picker(&t.app).is_some_and(|(_, _, s)| s > loja) {
        t.plain(KeyCode::Up);
    }
    t.plain(KeyCode::Enter);
    t.pump_until("the tab uses loja", TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some("loja")
    });
    assert_eq!(tab_session(&t.app), Some(session));
    t.plain(KeyCode::Esc);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str("db.getName()");
    t.plain(KeyCode::F(5));
    t.pump_until("the second run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && TestApp::result(a).is_some_and(|r| format!("{:?}", r.rows()).contains("loja"))
    });
    let s = t.screen();
    assert!(s.contains(" mongo/loja "), "{s}");
    // Completion's catalog is the tab's database (the key has no database,
    // the path is the one the tab names), as on MySQL.
    let tab = t.app.tabs().active().id;
    let (key, path) = t.app.completion_catalog(tab).unwrap();
    assert_eq!(key, MetaKey::new("f1", None));
    assert_eq!(path, Some(vec!["loja".to_string()]));
    // Its load takes that path from the tab: no search path is asked of the
    // session.
    t.app
        .ensure_completion_metadata(tab, databasetui::app::completion::Trigger::Explicit);
    t.pump_until("the path", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::Loaded)
    });
    // The collections of the tab's database load, as on MySQL.
    t.pump_until("the collections", TIMEOUT, |_| {
        server.ops().contains(&"listCollections loja".to_string())
    });
}

// --- New console on the Databases selection (`n`) ---

#[test]
fn n_on_a_connection_opens_a_console_there() {
    let mut t = TestApp::new();
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Databases);
    t.plain(KeyCode::Char('n'));
    assert_eq!(t.app.tabs().len(), 2);
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-2");
    assert_eq!(tab.connection_id.as_deref(), Some("c1"));
    assert_eq!(tab.database, None);
    assert_eq!(t.app.focus(), Focus::Editor);
    // The tab it was on is left as it was.
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().connection_id, None);
    // The new console runs on the connection without asking.
    t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.pump_until("run done", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
}

#[test]
fn n_on_a_postgres_database_opens_it_there() {
    let (mut t, _server) = two_databases_expanded("n_on_a_postgres_database_opens_it_there");
    // A row inside `other` (its schema) uses `other`.
    t.select_tree_row("other");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-2");
    assert_eq!(tab.connection_id.as_deref(), Some("f1"));
    assert_eq!(tab.database.as_deref(), Some("other"));
    // The connection's own row: the database F6 would offer first.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("fake");
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-3");
    assert_eq!(tab.database.as_deref(), Some("app"));
    assert!(t.screen().contains(" fake/app "), "{}", t.screen());
}

/// A choice waits for the statement that runs. A second one goes after it, also when it is of
/// the database the tab still shows; with nothing waiting, that one sends nothing.
#[test]
fn the_last_mysql_database_chosen_while_a_statement_runs_wins() {
    let host = "fake://the_last_mysql_database_chosen";
    let gate = Arc::new(tokio::sync::Notify::new());
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["app", "crm"])
            .respond("select 1", FakeExec::Gated(gate.clone())),
    );
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    pick_fake_database(&mut t, 0);
    t.type_str("select 1");
    t.plain(KeyCode::F(5));
    t.pump_until("the session", TIMEOUT, |a| {
        a.tabs().active().session_database.as_deref() == Some("app")
    });
    pick_fake_database(&mut t, 0);
    assert_eq!(t.app.tabs().active().use_pending(), None);
    pick_fake_database(&mut t, 1);
    pick_fake_database(&mut t, 0);
    assert_eq!(
        t.app.tabs().active().use_pending().map(String::as_str),
        Some("app")
    );
    gate.notify_one();
    t.pump_until("the end", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.tabs().active().use_pending().is_none()
    });
    t.pump_for(Duration::from_millis(100));
    let tab = t.app.tabs().active();
    assert_eq!(tab.session_database.as_deref(), Some("app"));
    assert_eq!(tab.database.as_deref(), Some("app"));
}

/// `F5` right behind `F6`: the history names the database chosen, which the session was told of
/// first; the one it stayed in, when it could not go there.
#[test]
fn the_history_names_the_mysql_database_the_run_went_to() {
    let host = "fake://the_history_names_the_mysql_database";
    let with = |databases: &[&str]| {
        register_fake(
            DriverKind::Mysql,
            FakeBehaviour::new(host).databases(databases),
        )
    };
    with(&["app", "crm", "gone"]);
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    pick_fake_database(&mut t, 0);
    // The list stays; the server of the tab's session has lost a database.
    with(&["app", "crm"]);
    let mut names = Vec::new();
    for (i, choice) in [None, Some(1), Some(2)].into_iter().enumerate() {
        if let Some(index) = choice {
            pick_fake_database(&mut t, index);
            assert!(t.app.tabs().active().use_pending().is_some());
        } else {
            t.type_str("select 1");
        }
        t.plain(KeyCode::F(5));
        t.pump_until("the entry", TIMEOUT, |a| {
            a.tabs().active().running.is_none() && a.output().entries.len() == i + 1
        });
        let mut entries: Vec<_> = t.app.output().entries.iter().cloned().collect();
        entries.sort_by_key(|e| e.at);
        names.push(entries[i].database.clone().unwrap());
    }
    assert_eq!(names, ["app", "crm", "crm"]);
}

#[test]
fn n_on_a_mysql_schema_uses_it_as_database() {
    let host = "fake://n_on_a_mysql_schema_uses_it_as_database";
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["app", "crm"])
            .schemas(&["app", "crm"])
            .tables("crm", &["leads"])
            .columns("crm", "leads", &[("id", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "crm");
    t.select_tree_row("crm");
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.connection_id.as_deref(), Some("f1"));
    assert_eq!(tab.database.as_deref(), Some("crm"));
    // A table row: the schema it is in.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("crm");
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "leads");
    t.select_tree_row("leads");
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-3");
    assert_eq!(tab.database.as_deref(), Some("crm"));
    // A column row (a leaf): the schema of the folder it is in.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("leads");
    t.plain(KeyCode::Enter);
    screen_until(&mut t, tr(Msg::FolderColumns));
    t.select_tree_row(tr(Msg::FolderColumns));
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "id");
    let leaf = t
        .app
        .db_tree_rows()
        .iter()
        .position(|r| r.key.is_none() && r.label.starts_with("id"))
        .expect("the column row");
    while t.app.tree_selected_index() < leaf {
        t.plain(KeyCode::Down);
    }
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-4");
    assert_eq!(tab.database.as_deref(), Some("crm"));
}

#[test]
fn n_on_a_group_does_nothing() {
    let mut t = TestApp::with_connections_toml(
        "[[connection]]\nid = \"a\"\nname = \"a\"\ngroup = \"gestcom\"\nkind = \"sqlite\"\npath = \"/nonexistent/a.db\"\n",
    );
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("gestcom");
    t.plain(KeyCode::Char('n'));
    assert_eq!(t.app.tabs().len(), 1);
    assert_eq!(t.app.focus(), Focus::Databases);
}

/// Each choice of database has an answer of its own, in the order they were made.
#[test]
fn two_choices_of_database_get_an_answer_each() {
    let host = "fake://two_choices_of_database";
    let with = |databases: &[&str]| {
        register_fake(
            DriverKind::Mysql,
            FakeBehaviour::new(host).databases(databases),
        )
    };
    for (choices, ran) in [([2, 0], "app"), ([1, 2], "crm"), ([2, 1], "crm")] {
        with(&["app", "crm", "gone"]);
        let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
        pick_fake_database(&mut t, 0);
        let server = with(&["app", "crm"]);
        t.type_str("select 1");
        let run = |t: &mut TestApp, n: usize| {
            t.plain(KeyCode::F(5));
            t.pump_until("the entry", TIMEOUT, |a| {
                let tab = a.tabs().active();
                let answered = tab.running.is_none() && tab.use_pending().is_none();
                answered && a.output().entries.len() == n
            });
        };
        run(&mut t, 1);
        for index in choices {
            pick_fake_database(&mut t, index);
        }
        run(&mut t, 2);
        let entries = &t.app.output().entries;
        let last = entries.iter().max_by_key(|e| e.at).unwrap();
        assert_eq!(last.database.as_deref(), Some(ran), "{choices:?}");
        assert_eq!(
            server.executed_in().last().unwrap().0.as_deref(),
            Some(ran),
            "{choices:?}"
        );
        let shown = t.app.tabs().active().database.clone();
        assert_eq!(shown.as_deref(), Some(ran), "{choices:?}");
    }
}

/// The history has the database where each statement of a run started.
#[test]
fn each_statement_of_a_run_has_its_own_database() {
    let host = "fake://each_statement_of_a_run_has_its_own_database";
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host).databases(&["app", "crm"]),
    );
    let mut t = TestApp::with_connections_toml(&fake_mysql_toml(host));
    pick_fake_database(&mut t, 0);
    t.type_str("select 1;\nuse crm;\nselect 2;");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the entries", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.output().entries.len() == 3
    });
    let mut entries: Vec<_> = t.app.output().entries.iter().cloned().collect();
    entries.sort_by_key(|e| e.at);
    let said: Vec<_> = entries
        .iter()
        .map(|e| (e.database.clone(), e.sql.clone()))
        .collect();
    assert_eq!(said, server.executed_in());
    let names: Vec<_> = said.iter().map(|(db, _)| db.as_deref()).collect();
    assert_eq!(names, [Some("app"), Some("app"), Some("crm")]);
}
