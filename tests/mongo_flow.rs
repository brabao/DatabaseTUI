//! MongoDB tabs: the SQL-only features answer cleanly, nothing SQL runs on
//! them, and results show as a grid or as text (a fake document server
//! stands in for MongoDB).

mod common;

use bson::spec::BinarySubtype;
use bson::{doc, oid::ObjectId, Binary, DateTime, Document};
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::keys::Action;
use databasetui::app::layout::Focus;
use databasetui::db::testing::{register_fake_docs, FakeDocs};
use databasetui::i18n::{self, tr, trf, Locale, Msg};
use databasetui::result_text::TextView;
use databasetui::ui::button_bar::ButtonId;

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
    app_on("mongo-flow", vec![doc! {"_id": 1, "s": "${x}"}])
}

/// Like [`app`], with `mongo` on the fake server `fake://{name}`, whose
/// collection `test.c` holds `docs`.
fn app_on(name: &str, docs: Vec<Document>) -> TestApp {
    let host = format!("fake://{name}");
    register_fake_docs(FakeDocs::new(&host).collection("test", "c", docs));
    let mut t = TestApp::with_connections_toml(&TOML.replace("fake://mongo-flow", &host));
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

/// The text view of the result tab shown, when it is in text.
fn text_view(t: &TestApp) -> Option<&TextView> {
    t.app
        .tabs()
        .active()
        .results
        .active()
        .and_then(|r| r.text.as_ref())
}

/// Runs `script` and waits for the statement to end.
fn run(t: &mut TestApp, script: &str) {
    t.type_str(script);
    t.plain(KeyCode::F(5));
    t.pump_until("the statement", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
}

#[test]
fn text_view_scroll_fetches_more() {
    let docs = (0..1200).map(|i| doc! {"_id": i, "n": i}).collect();
    let mut t = app_on("mongo-flow-text-scroll", docs);
    t.type_str("db.c.find()");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        TestApp::result_rows(a) == 500
    });
    t.plain(KeyCode::F(3));
    assert_eq!(t.app.focus(), Focus::Bottom);
    t.plain(KeyCode::Char('t'));
    assert!(text_view(&t).is_some());
    // Drawn once, so the view knows its height.
    t.screen();
    // To the end of the text: the next page comes, as in the grid.
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_until("the second page", TIMEOUT, |a| {
        TestApp::result_rows(a) == 1000
    });
    let s = t.screen();
    assert!(
        s.contains("\"_id\": 499,") && !s.contains("\"_id\": 500,"),
        "{s}"
    );
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_until("the last rows", TIMEOUT, |a| {
        TestApp::result(a).is_some_and(|r| r.complete)
    });
    assert_eq!(TestApp::result_rows(&t.app), 1200);
    // Drawing takes the new rows in.
    t.screen();
    let lines = text_view(&t).map(TextView::line_count);
    assert_eq!(lines, Some(1200 * 4));
    // `t` again: the grid.
    t.plain(KeyCode::Char('t'));
    assert!(text_view(&t).is_none());
    assert!(t.screen().contains("_id"));
}

#[test]
fn print_only_statement_opens_in_text() {
    let mut t = app();
    run(&mut t, "print('oi')");
    let rs = TestApp::result(&t.app).expect("the printed text keeps its tab");
    assert!(rs.columns().is_empty());
    assert_eq!(rs.log, ["oi"]);
    assert!(text_view(&t).is_some());
    let s = t.screen();
    assert!(s.lines().any(|l| l.contains("│oi ")), "{s}");
    // `y` copies the text; grid actions say how to get back to the grid.
    t.plain(KeyCode::F(3));
    t.take_osc();
    t.plain(KeyCode::Char('y'));
    let copied = t.take_osc();
    assert!(
        copied.contains(&databasetui::clipboard::osc52_sequence("oi").unwrap()),
        "{copied:?}"
    );
    // Reported as the text it is, not as one value.
    assert_eq!(status(&t), Some(trf(Msg::CopiedText, &[("n", &1)])));
    t.plain(KeyCode::Char('/'));
    assert_eq!(
        status(&t),
        Some(trf(Msg::ResultTextGridOnly, &[("key", &"t")]))
    );
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .unwrap()
        .search
        .is_none());
}

#[test]
fn failed_statement_shows_its_log_and_error_as_text() {
    let mut t = app();
    // One statement (the `;` is inside the block): it prints, then fails.
    run(&mut t, "{ print('a'); throw 1 }");
    let rs = TestApp::result(&t.app).expect("the failed statement's tab");
    let error = rs.error.clone().expect("the statement failed");
    assert_eq!(rs.log, ["a"]);
    let text = t
        .app
        .dock_buttons(databasetui::app::layout::BottomTab::Result)
        .into_iter()
        .find(|b| b.id == ButtonId::Action(Action::ResultText))
        .expect("the text button");
    assert!(text.enabled);
    t.plain(KeyCode::F(3));
    t.plain(KeyCode::Char('t'));
    assert!(text_view(&t).is_some());
    let s = t.screen();
    assert!(s.lines().any(|l| l.contains("│a ")), "{s}");
    let first = error.lines().next().unwrap();
    assert!(
        s.contains(&format!("{}{first}", tr(Msg::ResultErrorPrefix))),
        "{s}"
    );
}

/// Set in the child run that takes a test's English snapshot.
const ENGLISH_RUN: &str = "MONGO_FLOW_EN";

/// Fixes the process-wide locale (by the first app, so this comes first):
/// English in the child run, pt-BR otherwise. Returns whether it is
/// English.
fn snapshot_locale() -> bool {
    let english = std::env::var_os(ENGLISH_RUN).is_some();
    i18n::init(if english { Locale::En } else { Locale::PtBr });
    english
}

/// `screen` with the statement's time in the status bar (`· 6 ms`) as
/// `· N ms`, which varies between runs.
fn without_timing(screen: &str) -> String {
    let ms = regex::Regex::new(r"· \d+ ms").unwrap();
    ms.replace_all(screen, "· N ms").into_owned()
}

/// Runs test `name` again in a child process, in English (spec §10 asks
/// for both languages).
fn rerun_in_english(name: &str) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(ENGLISH_RUN, "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "the English run failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn grid_missing_snapshot() {
    let english = snapshot_locale();
    // `late` first shows up after the first batch (100 documents): it
    // becomes a column then, absent (blank) in the rows before.
    let docs = (0..120)
        .map(|i| match i {
            1 => doc! {"_id": i, "n": i * 10, "x": null},
            110 => doc! {"_id": i, "n": i * 10, "late": "tarde"},
            _ => doc! {"_id": i, "n": i * 10},
        })
        .collect();
    let mut t = app_on("mongo-flow-grid-missing", docs);
    run(&mut t, "db.c.find()");
    let rs = TestApp::result(&t.app).unwrap();
    let names: Vec<&str> = rs.columns().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["_id", "n", "x", "late"]);
    t.plain(KeyCode::F(3));
    let screen = without_timing(&t.screen_sized(80, 24));
    if english {
        insta::assert_snapshot!("grid_missing_en_80x24", screen);
        return;
    }
    insta::assert_snapshot!("grid_missing_80x24", screen);
    rerun_in_english("grid_missing_snapshot");
}

#[test]
fn text_view_snapshot() {
    let english = snapshot_locale();
    let docs = vec![
        doc! {
            "_id": ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap(),
            "nome": "Ana",
            "quando": DateTime::from_millis(1_797_069_600_000),
            "tags": ["a", "b"],
            "u": Binary { subtype: BinarySubtype::Uuid, bytes: vec![0x12; 16] },
        },
        doc! {"_id": 2, "nome": "Bia", "nota": 9.5},
    ];
    let mut t = app_on("mongo-flow-text-view", docs);
    run(&mut t, "print('dois documentos'), db.c.find()");
    t.plain(KeyCode::F(3));
    t.plain(KeyCode::Char('t'));
    // A taller dock shows the first document whole.
    for _ in 0..8 {
        t.key(KeyCode::Up, KeyModifiers::ALT | KeyModifiers::SHIFT);
    }
    let screen = without_timing(&t.screen_sized(80, 24));
    assert!(
        screen.contains(r#""$oid": "65f0a1b2c3d4e5f6a7b8c9d0""#),
        "{screen}"
    );
    if english {
        insta::assert_snapshot!("text_view_en_80x24", screen);
        return;
    }
    insta::assert_snapshot!("text_view_80x24", screen);
    rerun_in_english("text_view_snapshot");
}
