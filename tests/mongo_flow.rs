//! MongoDB tabs: the SQL-only features answer cleanly, and nothing SQL
//! runs on them (a fake document server stands in for MongoDB).

mod common;

use bson::doc;
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::db::testing::{register_fake_docs, FakeDocs};
use databasetui::i18n::{tr, Msg};

use common::app::{TestApp, TIMEOUT};

/// The saved MongoDB connection `mongo`, on the fake server `mongo-flow`.
pub const TOML: &str = r#"
[[connection]]
id = "m"
name = "mongo"
kind = "mongodb"
host = "fake://mongo-flow"
port = 27017
user = ""
password = "none"
"#;

/// An app whose active tab is on `mongo` (database `test`, collection `c`
/// holding one document).
pub fn app() -> TestApp {
    register_fake_docs(FakeDocs::new("fake://mongo-flow").collection(
        "test",
        "c",
        vec![doc! {"_id": 1, "s": "${x}"}],
    ));
    let mut t = TestApp::with_connections_toml(TOML);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    // The database step: `Enter` before the list loads takes the default.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("m"));
    t
}

/// One key press (or palette command) on the app.
type Act = Box<dyn Fn(&mut TestApp)>;

/// The status message, when there is one.
fn status(t: &TestApp) -> Option<String> {
    t.app.status_message().map(|(m, _)| m.to_string())
}

/// Runs palette command `name`.
fn palette(t: &mut TestApp, name: &str) {
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.type_str(name);
    t.plain(KeyCode::Enter);
}

#[test]
fn sql_features_answer_cleanly_on_a_mongo_tab() {
    let script = "db.c.find({s: `${'x'}`})";
    let steps: [(&str, Msg, Act); 6] = [
        (
            "explain",
            Msg::MongoExplainLater,
            Box::new(|t: &mut TestApp| {
                t.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
            }),
        ),
        (
            "explain analyze",
            Msg::MongoExplainLater,
            Box::new(|t: &mut TestApp| {
                t.key(KeyCode::Char('e'), KeyModifiers::ALT);
            }),
        ),
        (
            "format",
            Msg::MongoFormatSqlOnly,
            Box::new(|t: &mut TestApp| {
                t.key(
                    KeyCode::Char('l'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                );
            }),
        ),
        (
            "toggle mode",
            Msg::MongoNoTransactions,
            Box::new(|t: &mut TestApp| palette(t, tr(Msg::KeyToggleTxMode))),
        ),
        (
            "commit",
            Msg::MongoNoTransactions,
            Box::new(|t: &mut TestApp| {
                t.plain(KeyCode::F(7));
            }),
        ),
        (
            "rollback",
            Msg::MongoNoTransactions,
            Box::new(|t: &mut TestApp| {
                t.plain(KeyCode::F(8));
            }),
        ),
    ];
    for (what, msg, act) in steps {
        // A fresh app per step: the status line holds the last message only.
        let mut t = app();
        t.type_str(script);
        act(&mut t);
        assert_eq!(status(&t).as_deref(), Some(tr(msg)), "{what}");
        assert_eq!(t.app.tabs().active().buffer.text(), script, "{what}");
    }
    // The AI tab says why it cannot be used.
    let mut t = app();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    assert!(t.screen().contains(tr(Msg::AiMongoLater)), "{}", t.screen());
}

#[test]
fn runs_without_parameters_completion_or_confirmation() {
    let mut t = app();
    t.type_str("db.");
    t.key(KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert!(t.app.tabs().active().completion.is_none());
    // No snippets either: `sel` stays what was typed.
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    assert!(!t.app.tabs().active().buffer.text().contains("SELECT"));
    for _ in 0..3 {
        t.plain(KeyCode::Backspace);
    }
    t.type_str("c.find({s: `${'x'}`})");
    t.keys("<F5>");
    t.pump_until("rows", TIMEOUT, |a| {
        TestApp::result(a).is_some_and(|r| r.complete)
    });
    // Neither parameters nor a confirmation asked anything, and the
    // template literal ran as written: no document has `s` equal to `x`.
    assert!(t.app.modal().is_none());
    assert_eq!(TestApp::result_rows(&t.app), 0);
}
