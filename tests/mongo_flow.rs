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
use databasetui::db::types::StatementKind;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::output::RunStatus;
use databasetui::result_text::TextView;
use databasetui::ui::button_bar::ButtonId;
use databasetui::ui::modal::Modal;

use common::app::{TestApp, TIMEOUT};
use common::screen::{english_run, rerun_in_english, without_timing};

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
    app_with(TOML, name, docs)
}

/// Like [`app_on`], with the saved connection written as `toml`.
fn app_with(toml: &str, name: &str, docs: Vec<Document>) -> TestApp {
    let host = format!("fake://{name}");
    register_fake_docs(FakeDocs::new(&host).collection("test", "c", docs));
    bound(&toml.replace("fake://mongo-flow", &host))
}

/// An app whose active tab is on the first connection of `toml`, a MongoDB
/// one on a fake server already registered.
fn bound(toml: &str) -> TestApp {
    let mut t = TestApp::with_connections_toml(toml);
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
fn runs_without_parameters_snippets_or_confirmation() {
    let mut t = app();
    t.type_str("db.");
    t.key(KeyCode::Char(' '), KeyModifiers::CONTROL);
    t.pump_until("the list", TIMEOUT, |a| {
        a.tabs().active().completion.is_some()
    });
    t.plain(KeyCode::Esc);
    assert!(t.app.tabs().active().completion.is_none());
    // No snippets: `sel` stays what was typed, and the `Tab` indents.
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    assert_eq!(t.app.tabs().active().buffer.text(), "db.sel  ");
    for _ in 0..5 {
        t.plain(KeyCode::Backspace);
    }
    assert_eq!(t.app.tabs().active().buffer.text(), "db.");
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

/// What the Output says of the one statement run.
fn only_entry(t: &mut TestApp) -> databasetui::output::HistoryEntry {
    t.pump_until("the history entry", TIMEOUT, |a| {
        !a.output().entries.is_empty()
    });
    t.app.output().entries[0].clone()
}

#[test]
fn f5_writes_and_shows_the_reply() {
    let server = register_fake_docs(FakeDocs::new("fake://mongo-flow-write"));
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-write"));
    run(&mut t, "db.c.insertOne({_id: 7, a: 1})");
    // Nothing asked, and the document is there.
    assert!(t.app.modal().is_none());
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 7, "a": 1}]);
    // The reply is text, not a grid of one row.
    let rs = TestApp::result(&t.app).expect("the reply keeps its tab");
    assert!(rs.columns().is_empty(), "{:?}", rs.columns());
    assert_eq!(rs.summary.as_ref().unwrap().rows_affected, Some(1));
    assert!(text_view(&t).is_some());
    let s = t.screen();
    assert!(s.contains("\"insertedId\": 7"), "{s}");
    assert!(
        s.contains(&trf(Msg::ResultAffected, &[("n", &1)])),
        "the summary: {s}"
    );
    let e = only_entry(&mut t);
    assert_eq!(
        (e.status, e.kind, e.rows),
        (RunStatus::Ok, StatementKind::Insert, Some(1))
    );
}

/// The entry of the statement run first, once it has `kind`.
fn first_entry(t: &mut TestApp, kind: StatementKind) -> databasetui::output::HistoryEntry {
    t.pump_until(&format!("the {kind:?} entry"), TIMEOUT, |a| {
        a.output().entries.back().is_some_and(|e| e.kind == kind)
    });
    t.app.output().entries.back().unwrap().clone()
}

/// An app on a server whose `test.c` has 600 documents, running `script` up
/// to its first page.
fn first_page(name: &str, script: &str) -> (TestApp, databasetui::db::testing::FakeDocsServer) {
    let docs = (0..600).map(|i| doc! {"_id": i}).collect();
    let host = format!("fake://{name}");
    let server = register_fake_docs(FakeDocs::new(&host).collection("test", "c", docs));
    let mut t = bound(&TOML.replace("fake://mongo-flow", &host));
    t.type_str(script);
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        TestApp::result_rows(a) == 500
    });
    (t, server)
}

/// Waits for a status other than `RunCancelled` that says a document was
/// written: the statement had ended, or was cancelled after it wrote.
fn write_said(t: &mut TestApp) {
    let texts = [
        trf(
            Msg::StoppedRunDone,
            &[("summary", &trf(Msg::OutputInserted, &[("n", &1)]))],
        ),
        trf(Msg::MongoCancelledAfterWrites, &[("n", &1)]),
    ];
    t.pump_until("the status of the write", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| texts.iter().any(|t| t == m))
    });
}

const WRITE_THEN_FIND: &str = "{ db.c.insertOne({_id: 1000}); db.c.find() }";

/// `F9` on a loaded page keeps the rows, and says what the statement wrote.
#[test]
fn stopping_the_page_of_a_statement_that_wrote_says_so() {
    let (mut t, server) = first_page("mongo-flow-stop-page", WRITE_THEN_FIND);
    t.plain(KeyCode::F(9));
    write_said(&mut t);
    assert_eq!(TestApp::result_rows(&t.app), 500);
    assert_eq!(server.docs("test", "c").len(), 601);
    let e = first_entry(&mut t, StatementKind::Insert);
    assert_eq!(
        (e.status, e.rows, e.partial),
        (RunStatus::Ok, Some(1), false)
    );
}

/// A new run that replaces the page does not hide it either. The session
/// was waiting to send more rows, so its statement ends well.
#[test]
fn replacing_the_page_of_a_statement_that_wrote_says_so() {
    let (mut t, _) = first_page("mongo-flow-replace-page", WRITE_THEN_FIND);
    // Past the batch it may still be reading when the page shows.
    t.pump_for(std::time::Duration::from_millis(100));
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str("db.c.countDocuments()");
    t.plain(KeyCode::F(5));
    t.pump_until("the new run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    let inserted = trf(Msg::OutputInserted, &[("n", &1)]);
    let said = trf(Msg::StoppedRunDone, &[("summary", &inserted)]);
    assert_eq!(status(&t).as_deref(), Some(said.as_str()));
    assert_eq!(TestApp::result_rows(&t.app), 1);
    let e = first_entry(&mut t, StatementKind::Insert);
    assert_eq!(
        (e.status, e.rows, e.partial),
        (RunStatus::Ok, Some(1), false)
    );
}

/// What a replaced statement wrote stays in the status after the new run
/// ends: it must not read as the new run's.
#[test]
fn a_replaced_write_is_named_as_the_previous_statement() {
    let server = register_fake_docs(
        FakeDocs::new("fake://mongo-flow-replace-write").hold_write("test", "c", 2),
    );
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-replace-write"));
    t.type_str("for (let i = 0; i < 3; i++) db.c.insertOne({_id: i})");
    t.plain(KeyCode::F(5));
    t.pump_until("the second write", TIMEOUT, |_| {
        let ops = server.ops();
        ops.iter().filter(|op| *op == "insertOne test.c").count() == 2
    });
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str("db.d.insertMany([{_id: 1}, {_id: 2}])");
    t.plain(KeyCode::F(5));
    t.pump_until("both entries", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.output().entries.len() == 2
    });
    let cancelled = trf(Msg::MongoCancelledInFlight, &[("n", &1)]);
    let said = trf(Msg::ReplacedRunCancelled, &[("msg", &cancelled)]);
    assert_eq!(status(&t).as_deref(), Some(said.as_str()));
    // The new run is what it would be alone.
    let rs = TestApp::result(&t.app).expect("the reply keeps its tab");
    assert_eq!(rs.error, None);
    assert_eq!(rs.summary.as_ref().unwrap().rows_affected, Some(2));
    assert!(t.screen().contains("insertedIds"), "{}", t.screen());
    assert_eq!(server.docs("test", "d").len(), 2);
    let entries = &t.app.output().entries;
    let of = |i: usize| (entries[i].status, entries[i].kind, entries[i].rows);
    assert_eq!(of(0), (RunStatus::Ok, StatementKind::Insert, Some(2)));
    assert_eq!(of(1), (RunStatus::Cancelled, StatementKind::Insert, None));
}

/// Stopping or replacing the page of a statement that only read says what
/// it always did.
#[test]
fn stopping_the_page_of_a_read_keeps_its_rows_in_the_history() {
    let (mut t, _) = first_page("mongo-flow-stop-read", "db.c.find()");
    t.plain(KeyCode::F(9));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::RunCancelled)));
    // The run's own end is in once the next statement has run; the key
    // press cleared the status, and nothing else is said.
    t.plain(KeyCode::F(5));
    t.pump_until("the page again", TIMEOUT, |a| {
        TestApp::result_rows(a) == 500 && a.output().entries.len() == 2
    });
    assert_eq!(status(&t), None);
    // Replaced this time.
    t.plain(KeyCode::F(5));
    t.pump_until("the page a third time", TIMEOUT, |a| {
        a.output().entries.len() == 3
    });
    assert_eq!(status(&t), None);
    for e in &t.app.output().entries {
        assert_eq!(
            (e.kind, e.status, e.rows, e.partial),
            (StatementKind::Select, RunStatus::Ok, Some(500), true)
        );
    }
}

/// The entry recorded at the first page, as a query, ends as what the
/// statement was.
#[test]
fn the_history_of_a_paged_statement_ends_with_its_kind() {
    use databasetui::output::summary_text;
    // Read to its end: the documents written, not `1 rows` for 601 read.
    let (mut t, _) = first_page("mongo-flow-history-write", WRITE_THEN_FIND);
    t.plain(KeyCode::F(3));
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_until("the last rows", TIMEOUT, |a| TestApp::result_rows(a) == 601);
    let e = first_entry(&mut t, StatementKind::Insert);
    assert_eq!(summary_text(&e), trf(Msg::OutputInserted, &[("n", &1)]));
    // Cut at its page by the statement after it: no count of documents.
    let ddl = "{ db.createCollection('d'); db.c.find() }
db.c.countDocuments()";
    let docs = (0..600).map(|i| doc! {"_id": i}).collect();
    let mut t = app_on("mongo-flow-history-ddl", docs);
    t.type_str(ddl);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    let e = first_entry(&mut t, StatementKind::Ddl);
    assert_eq!((e.rows, e.partial), (None, false));
    assert_eq!(summary_text(&e), tr(Msg::OutputOk));
    // A read keeps the rows fetched.
    let (mut t, _) = first_page("mongo-flow-history-read", "db.c.find()");
    t.plain(KeyCode::F(3));
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_until("the whole read in the history", TIMEOUT, |a| {
        a.output().entries.back().is_some_and(|e| !e.partial)
    });
    let e = first_entry(&mut t, StatementKind::Select);
    assert_eq!(summary_text(&e), trf(Msg::OutputRows, &[("n", &600)]));
}

/// What a failed statement wrote, and what it printed, is on screen with
/// its error, without a key pressed.
#[test]
fn a_failed_write_shows_what_stays_and_the_error() {
    let mut t = app_on("mongo-flow-kept", vec![]);
    run(&mut t, "{ db.c.insertOne({_id: 1}); throw 1 }");
    let error = TestApp::result(&t.app).unwrap().error.clone().unwrap();
    let kept = trf(Msg::MongoWritesKept, &[("n", &1)]);
    let s = t.screen();
    assert!(s.contains(&kept), "{s}");
    let error = format!("{}{error}", tr(Msg::ResultErrorPrefix));
    assert!(s.contains(error.lines().next().unwrap()), "{s}");
    // However much it printed before: the end of the text is what shows.
    let mut t = app_on("mongo-flow-kept-long", vec![]);
    run(
        &mut t,
        "{ for (let i = 0; i < 99; i++) print('n' + i); db.c.insertOne({}); throw 1 }",
    );
    let s = t.screen();
    assert!(s.contains(&kept) && s.contains("n98"), "{s}");
    assert!(s.contains(error.lines().next().unwrap()), "{s}");
    // A failure with nothing printed is shown as before.
    let mut t = app_on("mongo-flow-kept-nothing", vec![]);
    run(&mut t, "throw 1");
    assert!(text_view(&t).is_none());
}

#[test]
fn a_cancelled_write_is_history_cancelled() {
    use databasetui::editor::RunMark;
    let server = register_fake_docs(
        FakeDocs::new("fake://mongo-flow-write-cancel").hold_write("test", "c", 2),
    );
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-write-cancel"));
    // One statement: a loop, whose second write never answers.
    t.type_str("for (let i = 0; i < 3; i++) db.c.insertOne({_id: i})");
    t.plain(KeyCode::F(5));
    // The tree's and the completion's own reads are there too.
    t.pump_until("the second write", TIMEOUT, |_| {
        let ops = server.ops();
        ops.iter().filter(|op| *op == "insertOne test.c").count() == 2
    });
    t.plain(KeyCode::F(9));
    t.pump_until("the cancelled run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    // The status and the result say what stays.
    let msg = trf(Msg::MongoCancelledInFlight, &[("n", &1)]);
    assert_eq!(status(&t).as_deref(), Some(msg.as_str()));
    let rs = TestApp::result(&t.app).expect("the cancelled statement's tab");
    assert_eq!(rs.error.as_deref(), Some(msg.as_str()));
    assert_eq!(
        t.app.tabs().active().gutter_marks(),
        vec![(0, RunMark::Cancelled)]
    );
    let e = only_entry(&mut t);
    assert_eq!(
        (e.status, e.kind, e.error),
        (RunStatus::Cancelled, StatementKind::Insert, None)
    );
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 0}]);
}

/// Feeds events until the Databases tree has (`there`) or no longer has a
/// row labelled `label`.
fn tree_until(t: &mut TestApp, label: &str, there: bool) {
    t.pump_until(&format!("{label} in the tree: {there}"), TIMEOUT, |a| {
        a.db_tree_rows().iter().any(|r| r.label == label) == there
    });
}

/// Creating or dropping a collection from the editor updates the tree and
/// the completion, as DDL does in SQL.
#[test]
fn ddl_from_the_editor_refreshes_the_tree_and_the_completion() {
    let server =
        register_fake_docs(FakeDocs::new("fake://mongo-flow-ddl").collection("test", "c", vec![]));
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-ddl"));
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("mongo");
    t.plain(KeyCode::Enter);
    tree_until(&mut t, "test", true);
    t.select_tree_row("test");
    t.plain(KeyCode::Enter);
    tree_until(&mut t, "c", true);
    // Back to the editor.
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor, "{}", t.screen());
    run(&mut t, "db.createCollection('novos')");
    tree_until(&mut t, "novos", true);
    let tables = |t: &TestApp| {
        let (key, _) = t.app.completion_catalog(t.app.tabs().active().id).unwrap();
        let tables = t.app.metadata().tables(&key, "test").unwrap_or_default();
        tables.iter().map(|t| t.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(tables(&t), ["c", "novos"]);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    run(&mut t, "db.novos.drop()");
    tree_until(&mut t, "novos", false);
    assert_eq!(tables(&t), ["c"]);
    // One cancelled after it created the collection left it there.
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str("{ db.createCollection('fica'); while (true) {} }");
    t.plain(KeyCode::F(5));
    t.pump_until("the collection", TIMEOUT, |_| {
        let created = server.commands();
        created
            .iter()
            .any(|(_, c)| c.get_str("create").is_ok_and(|name| name == "fica"))
    });
    t.plain(KeyCode::F(9));
    t.pump_until("the cancelled run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    tree_until(&mut t, "fica", true);
}

#[test]
fn a_production_connection_connects_and_queries() {
    let toml = format!("{TOML}production = true\n");
    let mut t = app_with(&toml, "mongo-flow-production", vec![doc! {"_id": 1}]);
    run(&mut t, "db.c.find()");
    assert_eq!(TestApp::result_rows(&t.app), 1, "{}", t.screen());
    assert!(t.screen().contains("_id"), "{}", t.screen());
}

/// Nobody is asked yet: the operation is declined at once, and the tab goes on.
#[test]
fn a_destructive_operation_on_production_does_not_run() {
    let server = register_fake_docs(FakeDocs::new("fake://mongo-flow-ask").collection(
        "test",
        "c",
        vec![doc! {"_id": 1}],
    ));
    let toml = format!("{TOML}production = true\n").replace("mongo-flow", "mongo-flow-ask");
    let mut t = bound(&toml);
    run(&mut t, "{ db.c.drop(); db.d.insertOne({}) }");
    let e = only_entry(&mut t);
    let declined = trf(Msg::MongoOpDeclined, &[("op", &"db.c.drop")]);
    assert_eq!((e.status, e.error), (RunStatus::Error, Some(declined)));
    assert_eq!(server.docs("test", "c").len(), 1);
    assert!(server.docs("test", "d").is_empty());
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
    // In text by itself, as a statement that printed and ended well.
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

#[test]
fn grid_missing_snapshot() {
    let english = english_run(ENGLISH_RUN);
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
    rerun_in_english(ENGLISH_RUN, "grid_missing_snapshot");
}

#[test]
fn text_view_snapshot() {
    let english = english_run(ENGLISH_RUN);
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
    rerun_in_english(ENGLISH_RUN, "text_view_snapshot");
}

#[test]
fn each_statement_of_a_mongo_run_gets_its_mark_on_its_line() {
    use databasetui::editor::RunMark;
    let mut t = app_on("mongo-flow-run-marks", vec![doc! {"_id": 1}]);
    // Four statements as the shell splits them: a multi-line call, two on
    // one line (one mark, the worst), then one that throws.
    t.type_str("db.c.find({\n  _id: 1\n})\n\n  print(1); db.c.countDocuments()\nthrow 1");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| a.tabs().active().running.is_none());
    assert_eq!(
        t.app.tabs().active().gutter_marks(),
        vec![(0, RunMark::Ok), (4, RunMark::Ok), (5, RunMark::Error)]
    );
    let s = t.screen();
    assert!(s.contains("1✓ db.c.find({"), "{s}");
    assert!(s.contains("5✓   print(1);"), "{s}");
    assert!(s.contains("6✗ throw 1"), "{s}");
    // A cancelled statement: the spinner while it runs, then its own mark,
    // on the line it starts on (the cursor's statement).
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str("db.c.find()\n\nwhile (true) {}");
    t.plain(KeyCode::F(5));
    t.pump_until("running", TIMEOUT, |a| {
        a.tabs().active().gutter_marks() == vec![(2, RunMark::Running)]
    });
    t.plain(KeyCode::F(9));
    t.pump_until("cancelled", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert_eq!(
        t.app.tabs().active().gutter_marks(),
        vec![(2, RunMark::Cancelled)]
    );
    // `do … while` over several lines is one statement: one mark.
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str("do {\n  print(1)\n}\nwhile (false)\ndb.c.countDocuments()");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the do-while run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    assert_eq!(
        t.app.tabs().active().gutter_marks(),
        vec![(0, RunMark::Ok), (4, RunMark::Ok)]
    );
}

/// The agent's Free mode, whose session sets the lock limits, never starts
/// on a MongoDB tab: neither the mode nor a question opens a conversation
/// or an agent session.
#[test]
fn no_agent_session_on_a_mongo_tab() {
    let mut t = app();
    palette(&mut t, tr(Msg::KeyAiToggleMode));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::AiMongoLater)));
    assert!(t.app.ai_conversation().is_none());
    // A question, in a fresh app (the status line holds the last message).
    let mut t = app();
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    t.type_str("count the documents");
    t.plain(KeyCode::Enter);
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::AiMongoLater)));
    assert!(t.app.ai_conversation().is_none());
    assert!(t.app.ai_question_id().is_none());
    assert!(t.app.ai_session_id().is_none());
    assert!(t.app.ai_transaction().is_none());
}

/// Copying a range of a MongoDB result as JSON Lines writes each document in
/// relaxed Extended JSON, not the grid's text.
#[test]
fn mongo_copy_as_json_lines_is_extended_json() {
    use databasetui::clipboard::osc52_sequence;
    let a = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
    let b = ObjectId::parse_str("65a1b2c3d4e5f60718293a4c").unwrap();
    let mut t = app_on(
        "mongo-copy-json",
        vec![doc! {"_id": a, "n": 1}, doc! {"_id": b, "n": 2}],
    );
    run(&mut t, "db.c.find()");
    t.key(KeyCode::Down, KeyModifiers::ALT); // the grid
    t.key(KeyCode::Down, KeyModifiers::SHIFT); // two rows
    t.key(KeyCode::Right, KeyModifiers::SHIFT); // both columns (Shift extends, app/nav.rs)
    t.key(KeyCode::Char('Y'), KeyModifiers::SHIFT);
    assert!(matches!(t.app.modal(), Some(Modal::CopyAs(_))));
    // TSV -> JSON -> JSON Lines (the order of `Format::ALL`).
    t.plain(KeyCode::Right);
    t.plain(KeyCode::Right);
    t.plain(KeyCode::Enter);
    let out = t.app.take_terminal_output();
    let want = "{\"_id\":{\"$oid\":\"65a1b2c3d4e5f60718293a4b\"},\"n\":1}\n\
                {\"_id\":{\"$oid\":\"65a1b2c3d4e5f60718293a4c\"},\"n\":2}\n";
    assert!(out.contains(&osc52_sequence(want).unwrap()), "{out:?}");
}

/// The export dialog of a MongoDB result exports its rows as documents
/// (Extended JSON in JSON and JSON Lines).
#[test]
fn mongo_export_dialog_exports_documents() {
    let mut t = app_on("mongo-export-json", vec![doc! {"_id": 1}]);
    run(&mut t, "db.c.find()");
    t.key(KeyCode::Down, KeyModifiers::ALT); // the grid
    t.plain(KeyCode::Char('e'));
    let Some(Modal::Export(st)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert!(st.documents);
    assert!(st.validate().unwrap().options.documents);
}
