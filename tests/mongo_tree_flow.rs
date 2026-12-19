//! The database tree of a MongoDB connection: databases, collections and
//! views, with `system.views` hidden (spec §10).

mod common;

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::layout::Focus;
use databasetui::db::testing::{register_fake_docs, FakeDocs};

use common::app::{TestApp, TIMEOUT};
use common::screen::{english_run, rerun_in_english};

const SAVED: &str = "[[connection]]\nid = \"m1\"\nname = \"mongo\"\nkind = \"mongodb\"\n\
    host = \"fake://mongo_tree_flow\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n";

/// Feeds events until the screen shows `text`.
fn screen_until(t: &mut TestApp, text: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !t.screen().contains(text) {
        assert!(Instant::now() < deadline, "timed out waiting for {text:?}");
        t.pump_for(Duration::from_millis(20));
    }
}

/// The connection expanded, then `loja` expanded: collection `a` and view `v`.
fn expanded() -> TestApp {
    register_fake_docs(
        FakeDocs::new("fake://mongo_tree_flow")
            .collection("loja", "a", vec![bson::doc! {"_id": 1}])
            .view("loja", "v")
            .collection("loja", "system.views", vec![bson::doc! {"_id": "loja.v"}]),
    );
    let mut t = TestApp::with_connections_toml(SAVED);
    t.plain(KeyCode::F(2));
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "loja");
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "▸ a");
    t
}

/// Waits for the collections of `loja` to load.
fn loaded(t: &mut TestApp) {
    let loading = databasetui::i18n::tr(databasetui::i18n::Msg::DbTreeLoading);
    let deadline = Instant::now() + TIMEOUT;
    while t.screen().contains(loading) {
        assert!(Instant::now() < deadline, "the tree is still loading");
        t.pump_for(Duration::from_millis(20));
    }
}

/// The locale is process-wide and fixed by the first app, so the English
/// snapshot is taken by a child run of this same test.
#[test]
fn mongo_tree_snapshot() {
    const CHILD: &str = "MONGO_TREE_FLOW_EN";
    let english = english_run(CHILD);
    let mut t = expanded();
    loaded(&mut t);
    let screen = t.screen_sized(80, 24);
    assert!(
        screen.contains("▸ a") || screen.contains(" a "),
        "the collection is listed:\n{screen}"
    );
    assert!(
        screen.contains(" v") && !screen.contains("system.views"),
        "{screen}"
    );
    if english {
        insta::assert_snapshot!("tree_en_80x24", screen);
        return;
    }
    insta::assert_snapshot!("tree_80x24", screen);
    rerun_in_english(CHILD, "mongo_tree_snapshot");
}

/// Moves the Databases selection to the first row labelled `label`.
fn select_tree_row(t: &mut TestApp, label: &str) {
    let rows = t.app.db_tree_rows();
    let target = rows
        .iter()
        .position(|r| r.label == label)
        .unwrap_or_else(|| panic!("no row {label:?} in {rows:?}"));
    while t.app.tree_selected_index() > target {
        t.plain(KeyCode::Up);
    }
    while t.app.tree_selected_index() < target {
        t.plain(KeyCode::Down);
    }
}

/// Runs `db.getName()` in the active tab: the shell answers with the
/// database its session is on.
fn shell_database(t: &mut TestApp) -> String {
    t.type_str("db.getName()");
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
    let rs = TestApp::result(&t.app).unwrap();
    format!("{:?}", rs.rows()[0][0])
}

/// `n` (the new-console button's action) on a MongoDB row opens a shell
/// console on that connection, in the row's database as the picker would
/// set it.
#[test]
fn n_opens_a_mongo_console_on_the_selected_database() {
    let host = "fake://mongo_tree_flow_n";
    register_fake_docs(FakeDocs::new(host).collection("loja", "a", vec![bson::doc! {"_id": 1}]));
    let toml = format!(
        "{}[[connection]]\nid = \"m2\"\nname = \"mongo2\"\nkind = \"mongodb\"\n\
         host = \"{host}\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n\
         database = \"loja\"\n",
        SAVED.replace("fake://mongo_tree_flow", host)
    );
    let mut t = TestApp::with_connections_toml(&toml);
    // A connection row never connected, without a database: the session's
    // default database (`test`).
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    select_tree_row(&mut t, "mongo");
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-2");
    assert_eq!(tab.connection_id.as_deref(), Some("m1"));
    assert_eq!(tab.database, None);
    assert_eq!(t.app.focus(), Focus::Editor);
    assert!(shell_database(&mut t).contains("\"test\""));
    // With a database saved in the connection: that one.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    select_tree_row(&mut t, "mongo2");
    t.plain(KeyCode::Char('n'));
    assert_eq!(t.app.tabs().active().title, "console-3");
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("loja"));
    assert!(shell_database(&mut t).contains("\"loja\""));
    // A database row: that database.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    select_tree_row(&mut t, "mongo");
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "loja");
    select_tree_row(&mut t, "loja");
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-4");
    assert_eq!(tab.connection_id.as_deref(), Some("m1"));
    assert_eq!(tab.database.as_deref(), Some("loja"));
    assert!(t.screen().contains(" mongo/loja "), "{}", t.screen());
    assert!(shell_database(&mut t).contains("\"loja\""));
    // A collection row: the database it is in.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    select_tree_row(&mut t, "loja");
    t.plain(KeyCode::Enter);
    screen_until(&mut t, "▸ a");
    select_tree_row(&mut t, "a");
    t.plain(KeyCode::Char('n'));
    let tab = t.app.tabs().active();
    assert_eq!(tab.title, "console-5");
    assert_eq!(tab.connection_id.as_deref(), Some("m1"));
    assert_eq!(tab.database.as_deref(), Some("loja"));
}
