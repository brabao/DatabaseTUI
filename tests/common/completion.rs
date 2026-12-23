//! Helpers of the completion tests: the open list, the keys that ask for it,
//! and what the metadata cache and the fake servers saw.

use std::time::{Duration, Instant};

use super::app::{TestApp, TIMEOUT};
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::App;
use databasetui::db::testing::FakeServer;
use databasetui::db::worker::MetadataRequest;
use databasetui::editor::completion::CompletionState;
use databasetui::metadata::{LoadState, MetaKey};
use databasetui::output::RunStatus;
use databasetui::ui::modal::Modal;
use tokio::sync::Notify;

pub fn state(app: &App, key: &MetaKey, schema: &str) -> Option<LoadState> {
    app.metadata().schema_state(key, schema).cloned()
}

pub fn loaded(app: &App, key: &MetaKey, schema: &str) -> bool {
    state(app, key, schema) == Some(LoadState::Loaded)
}

pub fn count(server: &FakeServer, request: &MetadataRequest) -> usize {
    server
        .metadata_requests()
        .iter()
        .filter(|r| *r == request)
        .count()
}

pub fn tables(schema: &str) -> MetadataRequest {
    MetadataRequest::Tables {
        schema: schema.into(),
    }
}

/// F6, Enter on the first connection, then (once the list came) Enter on
/// the database highlighted.
pub fn pick_first(t: &mut TestApp) {
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    t.pump_until("the databases", TIMEOUT, |a| {
        matches!(
            a.modal(),
            Some(Modal::DatabasePicker { items: Some(_), .. })
        )
    });
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

pub fn warnings_about(app: &App, text: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.status == RunStatus::Warning && e.sql.contains(text))
        .count()
}

pub fn run_text(t: &mut TestApp, sql: &str) {
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str(sql);
    t.plain(KeyCode::F(5));
}

pub fn ok_entries(app: &App, sql: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.sql == sql && e.status == RunStatus::Ok)
        .count()
}

/// Closes the active tab (`Ctrl+W`).
pub fn close_tab(t: &mut TestApp) {
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    // The restored console has text: discard it.
    if matches!(t.app.modal(), Some(Modal::Confirm { .. })) {
        t.plain(KeyCode::Enter);
    }
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

/// Far enough in the future for any pending auto-open.
pub fn later() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

pub fn text(t: &TestApp) -> String {
    t.app.tabs().active().buffer.text()
}

pub fn list(t: &TestApp) -> Option<&CompletionState> {
    t.app.tabs().active().completion.as_ref()
}

pub fn labels(t: &TestApp) -> Vec<String> {
    labels_of(&t.app)
}

/// The labels of the active tab's open list, from inside `pump_until`.
pub fn labels_of(app: &App) -> Vec<String> {
    app.tabs()
        .active()
        .completion
        .as_ref()
        .map(|l| l.items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

pub fn selected_label(t: &TestApp) -> Option<String> {
    list(t)
        .and_then(|l| l.selected_item())
        .map(|i| i.label.clone())
}

pub fn ctrl(t: &mut TestApp, c: char) {
    t.key(KeyCode::Char(c), KeyModifiers::CONTROL);
}

pub fn ctrl_space(t: &mut TestApp) {
    ctrl(t, ' ');
}

/// Lets held answers through, one per signal, until `pred` holds.
pub fn release_until(t: &mut TestApp, hold: &Notify, pred: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !pred(&t.app) {
        assert!(Instant::now() < deadline, "timed out loading");
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
    }
}

/// A MongoDB connection `f1` with no database of its own.
pub fn mongo_toml(host: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"mongo\"\nkind = \"mongodb\"\nhost = \"{host}\"\n\
         port = 27017\nuser = \"\"\npassword = \"none\"\n"
    )
}

/// An app on [`mongo_toml`] whose session restores one empty console on `f1`, on
/// `database` when given (none: the tab never chose one).
pub fn mongo_tab(host: &str, database: Option<&str>) -> TestApp {
    mongo_tab_on(&mongo_toml(host), database)
}

/// [`mongo_tab`] on the connection of `toml`.
pub fn mongo_tab_on(toml: &str, database: Option<&str>) -> TestApp {
    let database = database
        .map(|d| format!("database = \"{d}\"\n"))
        .unwrap_or_default();
    let session = format!(
        "version = 1\nactive = 0\n\
         [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
         [[tabs]]\nkey = \"s1\"\ntitle = \"console-1\"\nconnection = \"f1\"\n{database}text = \"\"\n"
    );
    let t = TestApp::with_connections_toml(toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("f1"));
    t
}

/// The metadata key of [`mongo_tab`]: the connection itself.
pub fn mongo_key() -> MetaKey {
    MetaKey::new("f1", None)
}

/// Empties the active console and types `text`, the auto-open due after each key.
pub fn retype(t: &mut TestApp, text: &str) {
    ctrl(t, 'a');
    t.plain(KeyCode::Delete);
    type_slowly(t, text);
}

/// Types `text`, the auto-open due after each key.
pub fn type_slowly(t: &mut TestApp, text: &str) {
    for c in text.chars() {
        t.plain(KeyCode::Char(c));
        t.app.poll_timers(later());
    }
}
