//! The database tree of a MongoDB connection: databases, collections and
//! views, with `system.views` hidden (spec §10).

mod common;

use std::time::{Duration, Instant};

use crossterm::event::KeyCode;
use databasetui::db::testing::{register_fake_docs, FakeDocs};
use databasetui::i18n::{self, Locale};

use common::app::{TestApp, TIMEOUT};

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
    let english = std::env::var_os(CHILD).is_some();
    i18n::init(if english { Locale::En } else { Locale::PtBr });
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
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "mongo_tree_snapshot", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "the English run failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
