//! MongoDB tabs: the SQL-only features answer cleanly, nothing SQL runs on
//! them, and results show as a grid or as text (a fake document server
//! stands in for MongoDB).

mod common;

use std::time::{Duration, Instant};

use bson::spec::BinarySubtype;
use bson::{doc, oid::ObjectId, Binary, DateTime, Document};
use crossterm::event::{Event, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use databasetui::app::event::AppEvent;
use databasetui::app::keys::Action;
use databasetui::app::layout::Focus;
use databasetui::app::ssh::PromptReply;
use databasetui::app::tx::AfterTx;
use databasetui::app::{App, Control};
use databasetui::config::settings::{Keymap, Settings};
use databasetui::db::mongo::backend::CursorRequest;
use databasetui::db::testing::{register_fake_docs, FakeDocs, FakeDocsServer};
use databasetui::db::types::{Product, ServerVersion, StatementKind, TxMode, TxState};
use databasetui::db::worker::{SessionEvent, PAGE_SIZE};
use databasetui::db::DbError;
use databasetui::i18n::{self, tr, trf, Locale, Msg};
use databasetui::output::RunStatus;
use databasetui::plan::PlanNote;
use databasetui::result::PlanTab;
use databasetui::result_text::TextView;
use databasetui::ssh::{HopLabel, PromptAnswer, PromptRequest};
use databasetui::ui::button_bar::ButtonId;
use databasetui::ui::modal::Modal;
use databasetui::ui::plan_view;

use common::app::{wait_all, TestApp, TIMEOUT};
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
    bind(&mut t);
    t
}

/// The language of [`TestApp`], for a test that reads a text before its first
/// app: another test of this process may not have run yet.
fn app_language() {
    i18n::init(Locale::PtBr);
}

/// Puts the active tab on the first connection.
fn bind(t: &mut TestApp) {
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Enter);
    // The database step: `Enter` before the list loads takes the default.
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("m"));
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
    let mut t = app();
    t.type_str(script);
    t.key(
        KeyCode::Char('l'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::MongoFormatSqlOnly)));
    assert_eq!(t.app.tabs().active().buffer.text(), script);
    // The AI tab takes questions: nothing says that it cannot be used, but
    // for the key that this test has not.
    let mut t = app();
    t.app.set_ai_env_key(Some("test-key".into()));
    t.key(KeyCode::Char('5'), KeyModifiers::ALT);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::AiModeReadOnly)), "{screen}");
    assert!(!screen.contains(tr(Msg::AiNoKey)), "{screen}");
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

/// The same for a write to many documents that failed, with nothing else
/// written before it.
#[test]
fn a_failed_write_to_many_documents_shows_that_some_may_have_changed() {
    let boom = databasetui::db::DbError::Query {
        message: "boom".into(),
        position: None,
    };
    register_fake_docs(FakeDocs::new("fake://mongo-flow-partial").fail_write("test", "c", 1, boom));
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-partial"));
    run(&mut t, "db.c.updateMany({}, {$set: {a: 1}})");
    let s = t.screen();
    assert!(s.contains(tr(Msg::MongoMayBePartial)), "{s}");
    assert!(s.contains("boom"), "{s}");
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
    let stored = format!("{msg}{}", tr(Msg::HistoryMayHaveStayed));
    assert_eq!(
        (e.status, e.kind, e.error),
        (RunStatus::Cancelled, StatementKind::Insert, Some(stored))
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

/// The TOML of [`TOML`]'s connection, on the fake server `fake://{name}`,
/// marked as production.
fn production_toml(name: &str) -> String {
    format!("{TOML}production = true\n").replace("mongo-flow", name)
}

/// The fake server `fake://{name}`, whose collections `a`, `b` and `c` of
/// `test` hold a document each.
fn abc(name: &str) -> FakeDocsServer {
    let one = || vec![doc! {"_id": 1}];
    register_fake_docs(
        FakeDocs::new(&format!("fake://{name}"))
            .collection("test", "a", one())
            .collection("test", "b", one())
            .collection("test", "c", one()),
    )
}

/// An app whose active tab is on a production connection to [`abc`].
fn production(name: &str) -> (TestApp, FakeDocsServer) {
    let server = abc(name);
    let mut t = bound(&production_toml(name));
    wait(&mut t, 0);
    (t, server)
}

/// Lets `ms` milliseconds pass for the confirmation's silence, whose clock
/// stands still from the first call on.
fn wait(t: &mut TestApp, ms: u64) {
    let now = t.app.op_now();
    t.app.set_op_clock(Some(now + Duration::from_millis(ms)));
}

/// Whether the confirmation shown takes no answer yet.
fn silent(t: &TestApp) -> bool {
    assert!(asked(&t.app).is_some(), "{:?}", t.app.modal());
    t.app.modal().is_some_and(|m| m.is_silent(t.app.op_now()))
}

/// Which of [`abc`]'s collections still hold their document.
fn left(server: &FakeDocsServer) -> String {
    ["a", "b", "c"]
        .into_iter()
        .filter(|c| !server.docs("test", c).is_empty())
        .collect()
}

/// What the confirmation shown is about, when it is the dialog open.
fn asked(app: &App) -> Option<&str> {
    match app.modal() {
        Some(Modal::ConfirmOp { detail, .. }) => Some(detail),
        _ => None,
    }
}

/// Runs `script` until it asks about `detail`.
fn run_until_asked(t: &mut TestApp, script: &str, detail: &str) {
    t.type_str(script);
    t.plain(KeyCode::F(5));
    until_asked(t, detail);
}

fn until_asked(t: &mut TestApp, detail: &str) {
    t.pump_until(detail, TIMEOUT, |a| asked(a) == Some(detail));
}

/// A real pause: the confirmation shown takes an answer after it.
fn pause(t: &mut TestApp) {
    wait(t, 1000);
    assert!(!silent(t));
}

/// Time that does not end the silence of a dialog nobody can see.
fn pause_unseen(t: &mut TestApp) {
    wait(t, 5000);
    assert!(silent(t));
}

/// Answers the confirmation shown with the letter `c`, after a pause.
fn answer(t: &mut TestApp, c: char) {
    pause(t);
    t.plain(KeyCode::Char(c));
}

/// Waits until the first tab's run ends.
fn until_idle(t: &mut TestApp) {
    t.pump_until("the end of the run", TIMEOUT, |a| {
        a.tabs().iter().next().is_some_and(|t| t.running.is_none())
    });
    assert!(asked(&t.app).is_none(), "{:?}", t.app.modal());
}

/// How the last run ended in the history: its status and its error.
fn outcome(t: &mut TestApp) -> (RunStatus, Option<String>) {
    let e = only_entry(t);
    (e.status, e.error)
}

/// The end of a script whose operation `op` was not confirmed.
fn declined(op: &str) -> (RunStatus, Option<String>) {
    let msg = trf(Msg::MongoOpDeclined, &[("op", &op)]);
    (RunStatus::Error, Some(msg))
}

#[test]
fn production_drop_asks_and_y_runs_it() {
    let (mut t, server) = production("mongo-flow-ask-yes");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    // Waiting is still running.
    assert!(t.app.tabs().active().is_busy());
    let screen = t.screen_sized(80, 24);
    for text in [
        tr(Msg::ProductionTitle),
        "test.c.drop()",
        tr(Msg::MongoClassDestructive),
        tr(Msg::MongoConfirmOp),
        tr(Msg::MongoConfirmOpHint),
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert_eq!(left(&server), "abc");
    answer(&mut t, 'y');
    assert!(t.app.modal().is_none());
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
    assert_eq!(outcome(&mut t), (RunStatus::Ok, None));
}

#[test]
fn enter_does_not_confirm() {
    let (mut t, server) = production("mongo-flow-ask-enter");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    pause(&mut t);
    t.plain(KeyCode::Enter);
    pause(&mut t);
    t.key(KeyCode::Char('y'), KeyModifiers::CONTROL);
    pause(&mut t);
    // Neither does a text that starts with the right letter.
    t.send(AppEvent::Input(Event::Paste("yes".into())));
    assert!(silent(&t));
    t.pump_for(Duration::from_millis(50));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    assert_eq!(left(&server), "abc");
    assert_eq!(t.app.tabs().active().buffer.text(), "db.c.drop()");
    answer(&mut t, 'n');
    until_idle(&mut t);
    assert_eq!(outcome(&mut t), declined("db.c.drop"));
    assert_eq!(left(&server), "abc");
}

#[test]
fn a_key_already_being_typed_does_not_confirm() {
    let (mut t, server) = production("mongo-flow-ask-typing");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    // Part of a word meant for the editor: neither an answer nor text.
    t.type_str("yny");
    t.send(AppEvent::Input(Event::Paste("y".into())));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    assert_eq!(t.app.tabs().active().buffer.text(), "db.c.drop()");
    t.pump_for(Duration::from_millis(50));
    assert_eq!(left(&server), "abc");
    answer(&mut t, 'y');
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
}

/// Typing that goes on under the dialog is never an answer, however long it
/// takes and whenever it starts.
#[test]
fn typing_on_past_the_wait_does_not_confirm() {
    let (mut t, server) = production("mongo-flow-ask-typing-on");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    for start in [0, 5000] {
        wait(&mut t, start);
        for c in "select by".chars() {
            wait(&mut t, 100);
            t.plain(KeyCode::Char(c));
        }
        assert_eq!(asked(&t.app), Some("test.c.drop()"), "{start}");
        assert!(silent(&t));
    }
    t.pump_for(Duration::from_millis(50));
    assert_eq!(left(&server), "abc");
    assert_eq!(t.app.tabs().active().buffer.text(), "db.c.drop()");
    wait(&mut t, 399);
    t.plain(KeyCode::Char('y'));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    // A real pause, a second after that `y`.
    wait(&mut t, 1000);
    t.plain(KeyCode::Char('y'));
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
}

/// A held key arrives as one press, a gap and then presses in a row (the app
/// does not ask the terminal to tell a repeat from a press).
#[test]
fn a_held_y_answers_one_question_only() {
    for gap in [500, 900] {
        let (mut t, server) = production(&format!("mongo-flow-ask-held-{gap}"));
        let script = "for (const c of ['a', 'b', 'c']) db.getCollection(c).drop()";
        run_until_asked(&mut t, script, "test.a.drop()");
        answer(&mut t, 'y');
        until_asked(&mut t, "test.b.drop()");
        wait(&mut t, gap);
        for _ in 0..100 {
            t.plain(KeyCode::Char('y'));
            wait(&mut t, 30);
        }
        t.pump_for(Duration::from_millis(50));
        assert_eq!(asked(&t.app), Some("test.b.drop()"), "{gap}");
        assert_eq!(left(&server), "bc");
        // Released, and pressed again a second after its last repeat.
        wait(&mut t, 970);
        t.plain(KeyCode::Char('y'));
        until_asked(&mut t, "test.c.drop()");
        assert_eq!(left(&server), "c");
    }
}

/// Nor does one pressed in the editor just before the dialog opened, though
/// no key comes for longer than the silence before its first repeat.
#[test]
fn a_y_held_since_before_the_dialog_confirms_nothing() {
    for gap in [500, 900] {
        let (mut t, server) = production(&format!("mongo-flow-ask-held-before-{gap}"));
        t.type_str("db.c.drop()");
        t.plain(KeyCode::F(5));
        t.plain(KeyCode::Char('y'));
        until_asked(&mut t, "test.c.drop()");
        wait(&mut t, gap);
        for _ in 0..100 {
            t.plain(KeyCode::Char('y'));
            wait(&mut t, 30);
        }
        t.pump_for(Duration::from_millis(50));
        assert_eq!(asked(&t.app), Some("test.c.drop()"), "{gap}");
        assert_eq!(left(&server), "abc");
        assert_eq!(t.app.tabs().active().buffer.text(), "db.c.drop()y");
        // Released, and pressed again a second after its last repeat.
        wait(&mut t, 970);
        t.plain(KeyCode::Char('y'));
        until_idle(&mut t);
        assert_eq!(left(&server), "ab");
    }
}

/// Only a `y` makes the next `y` wait a second: a no needs just the silence.
#[test]
fn a_no_soon_after_a_y_counts() {
    let (mut t, server) = production("mongo-flow-ask-no-after-y");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    t.plain(KeyCode::Char('y'));
    wait(&mut t, 400);
    t.plain(KeyCode::Char('n'));
    until_idle(&mut t);
    assert_eq!(outcome(&mut t), declined("db.c.drop"));
    assert_eq!(left(&server), "abc");
}

#[test]
fn a_click_on_run_obeys_the_same_wait() {
    let server = abc("mongo-flow-ask-click");
    let mut t = TestApp::with_toml_and_settings(&production_toml("mongo-flow-ask-click"), |s| {
        s.buttons = true;
    });
    bind(&mut t);
    wait(&mut t, 0);
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    let (x, y) = t.find_on_screen(tr(Msg::BtnRunAnyway));
    t.click(x, y);
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    // Pressed too early, released in time: still no click.
    let mouse = |kind| {
        AppEvent::Input(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }))
    };
    t.mouse_wait(1000);
    t.send(mouse(MouseEventKind::Down(MouseButton::Left)));
    pause(&mut t);
    t.send(mouse(MouseEventKind::Up(MouseButton::Left)));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    assert_eq!(left(&server), "abc");
    t.click(x, y);
    assert!(t.app.modal().is_none());
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
}

#[test]
fn a_click_outside_is_a_no_after_the_silence() {
    let (mut t, server) = production("mongo-flow-ask-outside");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    let (x, y) = t.find_on_screen("db.c.drop()");
    // It was on its way to the editor when the dialog came up.
    t.click(x, y);
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    pause(&mut t);
    // Inside, off the buttons, it is nothing.
    let (qx, qy) = t.find_on_screen(tr(Msg::MongoConfirmOp));
    t.click(qx, qy);
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    t.click(x, y);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    until_idle(&mut t);
    assert_eq!(outcome(&mut t), declined("db.c.drop"));
    assert_eq!(left(&server), "abc");
}

#[test]
fn esc_stops_the_script_there() {
    let (mut t, server) = production("mongo-flow-ask-esc");
    let script = "{ db.a.drop(); db.b.drop(); db.d.insertOne({}) }";
    run_until_asked(&mut t, script, "test.a.drop()");
    answer(&mut t, 'y');
    until_asked(&mut t, "test.b.drop()");
    // At once: `Esc` needs no pause.
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none());
    until_idle(&mut t);
    // The first one stays.
    let (status, error) = declined("db.b.drop");
    let error = error.map(|e| format!("{e}{}", tr(Msg::HistoryMayHaveStayed)));
    assert_eq!(outcome(&mut t), (status, error));
    assert_eq!(left(&server), "bc");
    assert!(server.docs("test", "d").is_empty());
    // What had run is said.
    let kept = trf(Msg::MongoWritesKept, &[("n", &1)]);
    let rs = TestApp::result(&t.app).expect("the declined statement's tab");
    assert_eq!(rs.log, [kept]);
}

#[test]
fn a_loop_of_drops_asks_each_time() {
    let (mut t, server) = production("mongo-flow-ask-loop");
    let script = "for (const c of ['a', 'b', 'c']) db.getCollection(c).drop()";
    run_until_asked(&mut t, script, "test.a.drop()");
    for (next, rest) in [("test.b.drop()", "bc"), ("test.c.drop()", "c")] {
        answer(&mut t, 'y');
        until_asked(&mut t, next);
        assert_eq!(left(&server), rest);
        // Each question waits by itself: a second `y` in a row, less than
        // a second after the first, does not answer it.
        wait(&mut t, 999);
        t.plain(KeyCode::Char('y'));
        assert_eq!(asked(&t.app), Some(next));
    }
    answer(&mut t, 'y');
    until_idle(&mut t);
    assert_eq!(left(&server), "");
    assert_eq!(outcome(&mut t), (RunStatus::Ok, None));
}

/// Whether the first tab has a question waiting.
fn first_tab_asks(app: &App) -> bool {
    app.tabs()
        .iter()
        .next()
        .is_some_and(|t| t.question.is_some())
}

/// Runs `script` in the first tab and leaves for a new console before it
/// asks; ends with its question waiting there.
fn ask_in_background(t: &mut TestApp, script: &str) {
    t.type_str(script);
    t.plain(KeyCode::F(5));
    palette(t, tr(Msg::KeyNewConsole));
    assert_eq!(t.app.tabs().active_index(), 1);
    t.pump_until("the question", TIMEOUT, first_tab_asks);
}

#[test]
fn a_question_waits_for_its_tab() {
    let (mut t, server) = production("mongo-flow-ask-tab");
    ask_in_background(&mut t, "db.c.drop()");
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    let title = t.app.tabs().iter().next().unwrap().title.clone();
    let waiting = trf(Msg::MongoQuestionWaiting, &[("title", &title)]);
    assert!(t.status_line().contains(&waiting), "{}", t.status_line());
    // What is typed here stays here, and the text goes on saying so.
    t.type_str("yes");
    assert_eq!(t.app.tabs().active().buffer.text(), "yes");
    assert!(t.status_line().contains(&waiting), "{}", t.status_line());
    palette(&mut t, tr(Msg::KeyPrevTab));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    // It opened now, whenever the script asked.
    assert!(silent(&t));
    assert!(!t.status_line().contains(&waiting), "{}", t.status_line());
    answer(&mut t, 'y');
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
}

#[test]
fn another_modal_first() {
    let (mut t, server) = production("mongo-flow-ask-palette");
    t.type_str("db.c.drop()");
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.pump_until("the question", TIMEOUT, first_tab_asks);
    t.type_str("y");
    assert!(
        matches!(t.app.modal(), Some(Modal::Palette(p)) if p.query == "y"),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Esc);
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    assert!(silent(&t));
    answer(&mut t, 'y');
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
}

#[test]
fn an_ssh_question_in_front_starts_the_wait_again() {
    let (mut t, server) = production("mongo-flow-ask-ssh");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    pause(&mut t);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    t.send(AppEvent::SshPrompt {
        id: 1,
        request: PromptRequest::HostKey {
            hop: HopLabel {
                user: "u".into(),
                host: "h".into(),
                port: 22,
                via: None,
            },
            host_key_name: "h".into(),
            algorithm: "ssh-ed25519".into(),
            fingerprint_sha256: "SHA256:x".into(),
            save_to: "/k".into(),
        },
        reply: PromptReply::new(tx),
    });
    assert!(matches!(t.app.modal(), Some(Modal::SshHostKey { .. })));
    // Two in a row: the second one lands on the dialog that comes back.
    t.type_str("yy");
    assert!(matches!(rx.try_recv(), Ok(PromptAnswer::Trust)));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    answer(&mut t, 'n');
    until_idle(&mut t);
    assert_eq!(left(&server), "abc");
}

#[test]
fn f9_cancels_the_script_that_asks() {
    let (mut t, server) = production("mongo-flow-ask-f9");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    t.plain(KeyCode::F(9));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    until_idle(&mut t);
    assert_eq!(outcome(&mut t), (RunStatus::Cancelled, None));
    assert_eq!(left(&server), "abc");
}

#[test]
fn a_new_run_takes_the_question_of_the_old_one_away() {
    let question = |a: &App| a.tabs().active().question.as_ref().map(|q| q.question);
    let (mut t, server) = production("mongo-flow-ask-replaced");
    t.type_str("db.c.drop()");
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.pump_until("the question", TIMEOUT, first_tab_asks);
    let old = question(&t.app);
    // The palette runs the statement again.
    t.type_str(tr(Msg::KeyRun));
    t.plain(KeyCode::Enter);
    assert_eq!(question(&t.app), None);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    until_asked(&mut t, "test.c.drop()");
    assert_ne!(question(&t.app), old);
    assert_eq!(left(&server), "abc");
    answer(&mut t, 'y');
    until_idle(&mut t);
    assert_eq!(left(&server), "ab");
}

#[test]
fn closing_the_tab_confirms_nothing() {
    let (mut t, server) = production("mongo-flow-ask-close");
    ask_in_background(&mut t, "db.c.drop()");
    palette(&mut t, tr(Msg::KeyPrevTab));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    t.plain(KeyCode::Esc);
    until_idle(&mut t);
    // Asked again, with the palette in front.
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.pump_until("the question", TIMEOUT, first_tab_asks);
    t.type_str(tr(Msg::KeyCloseTab));
    t.plain(KeyCode::Enter);
    // Its text is not saved: that is asked first.
    assert!(matches!(t.app.modal(), Some(Modal::Confirm { .. })));
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().iter().count(), 1);
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(left(&server), "abc");
}

#[test]
fn deleting_the_connection_confirms_nothing() {
    let (mut t, server) = production("mongo-flow-ask-delete");
    ask_in_background(&mut t, "db.c.drop()");
    palette(&mut t, tr(Msg::KeyDeleteConnection));
    assert!(
        matches!(t.app.modal(), Some(Modal::Confirm { .. })),
        "{:?}",
        t.app.modal()
    );
    t.plain(KeyCode::Enter);
    assert!(!first_tab_asks(&t.app));
    palette(&mut t, tr(Msg::KeyPrevTab));
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(left(&server), "abc");
}

#[test]
fn editing_the_connection_confirms_nothing() {
    let (mut t, server) = production("mongo-flow-ask-edit");
    ask_in_background(&mut t, "db.c.drop()");
    palette(&mut t, tr(Msg::KeyEditConnection));
    assert!(
        matches!(t.app.modal(), Some(Modal::ConnectionForm(_))),
        "{:?}",
        t.app.modal()
    );
    t.type_str("2");
    t.plain(KeyCode::Enter);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(!first_tab_asks(&t.app));
    palette(&mut t, tr(Msg::KeyPrevTab));
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(t.app.tabs().active().running.is_none());
    assert_eq!(left(&server), "abc");
}

#[test]
fn quitting_with_a_question_does_not_hang() {
    let (mut t, server) = production("mongo-flow-ask-quit");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    assert_eq!(t.send(AppEvent::InputClosed(None)), Control::Quit);
    let TestApp { app, _rt, .. } = t;
    wait_all(&_rt, app.shutdown());
    drop(_rt);
    assert_eq!(left(&server), "abc");
}

/// Below the minimum size only a warning is drawn: the dialog stays open, so
/// that its keys are not typed into the script, and takes no yes.
#[test]
fn a_terminal_too_small_to_show_the_question_takes_no_yes() {
    let (mut t, server) = production("mongo-flow-ask-small");
    run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
    pause(&mut t);
    let resize = |t: &mut TestApp, w, h| {
        t.send(AppEvent::Input(Event::Resize(w, h)));
    };
    resize(&mut t, 79, 24);
    for c in ['y', 'n', 'x'] {
        pause_unseen(&mut t);
        t.plain(KeyCode::Char(c));
    }
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Backspace);
    pause_unseen(&mut t);
    t.click(5, 5);
    t.pump_for(Duration::from_millis(50));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    assert_eq!(t.app.tabs().active().buffer.text(), "db.c.drop()");
    assert_eq!(left(&server), "abc");
    // In view again, the silence starts there.
    resize(&mut t, 80, 24);
    wait(&mut t, 399);
    assert!(silent(&t));
    wait(&mut t, 1);
    assert!(!silent(&t));
    // A frame drawn too small counts before its resize event comes.
    t.screen_sized(80, 23);
    t.plain(KeyCode::Char('y'));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    t.plain(KeyCode::Esc);
    until_idle(&mut t);
    assert_eq!(outcome(&mut t), declined("db.c.drop"));
    // One that comes up there is open too, and `F9` still cancels.
    t.plain(KeyCode::F(5));
    until_asked(&mut t, "test.c.drop()");
    pause_unseen(&mut t);
    t.plain(KeyCode::Char('y'));
    assert_eq!(asked(&t.app), Some("test.c.drop()"));
    t.plain(KeyCode::F(9));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    until_idle(&mut t);
    assert_eq!(t.app.tabs().active().buffer.text(), "db.c.drop()");
    assert_eq!(left(&server), "abc");
}

#[test]
fn a_common_connection_never_asks() {
    let server = abc("mongo-flow-ask-common");
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-ask-common"));
    t.type_str("db.c.drop()");
    t.plain(KeyCode::F(5));
    while t.app.tabs().active().running.is_some() {
        t.pump_for(Duration::from_millis(5));
        assert!(!first_tab_asks(&t.app) && t.app.modal().is_none());
    }
    assert_eq!(left(&server), "ab");
    assert_eq!(outcome(&mut t), (RunStatus::Ok, None));
}

/// Where a long pipeline writes is on the screen with the question, and its end is not lost.
#[test]
fn a_long_confirmation_shows_where_it_writes() {
    let (mut t, _server) = production("mongo-flow-ask-long");
    let name = "n".repeat(200);
    t.type_str(&format!(
        "db.c.aggregate([{{$match: {{a: 'x'.repeat(400)}}}}, \
         {{$merge: {{into: {{db: 'admin', coll: '{name}'}}, whenMatched: 'replace'}}}}])"
    ));
    t.plain(KeyCode::F(5));
    t.pump_until("the question", TIMEOUT, |a| asked(a).is_some());
    let detail = asked(&t.app).unwrap().to_string();
    let start = format!("$merge → admin.{name}: test.c.aggregate([");
    assert!(detail.starts_with(&start), "{detail}");
    let screen = t.screen_sized(80, 24);
    assert!(screen.contains("$merge → admin.nnn"), "{screen}");
    assert!(screen.contains(tr(Msg::MongoConfirmOp)), "{screen}");
    assert!(!screen.contains('▼'), "all of it fits: {screen}");
    answer(&mut t, 'n');
    until_idle(&mut t);
    assert_eq!(outcome(&mut t), declined("db.c.aggregate"));
}

/// What does not fit in a question at all is said to be a part, before any scrolling, and the
/// person may still say yes.
#[test]
fn a_confirmation_of_a_part_says_so() {
    let (mut t, server) = production("mongo-flow-ask-part");
    t.type_str(
        "db.runCommand({fakeAdmin: 1, ids: Array.from({length: 2000}, (_, i) => i), end: 1})",
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the question", TIMEOUT, |a| asked(a).is_some());
    let screen = t.screen_sized(80, 24);
    for text in [
        tr(Msg::MongoQuestionPart),
        "test.runCommand({\"fakeAdmin\":1,\"ids\":[0,1,",
        tr(Msg::MongoConfirmOp),
        "▼",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(server.commands().is_empty());
    answer(&mut t, 'y');
    until_idle(&mut t);
    assert_eq!(server.commands().len(), 1);
}

#[test]
fn confirm_op_snapshot() {
    let english = english_run(ENGLISH_RUN);
    let (mut t, _server) = production("mongo-flow-ask-snapshot");
    run_until_asked(&mut t, "db.c.deleteMany({})", "test.c.deleteMany({})");
    let screen = t.screen_sized(80, 24);
    if english {
        insta::assert_snapshot!("confirm_op_en_80x24", screen);
        return;
    }
    insta::assert_snapshot!("confirm_op_80x24", screen);
    rerun_in_english(ENGLISH_RUN, "confirm_op_snapshot");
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

/// Changing the mode of a MongoDB tab's agent opens no session: that waits
/// for the first call that needs one, as on SQL.
#[test]
fn no_agent_session_on_a_mongo_tab() {
    use databasetui::ai::guard::AgentMode;
    let mut t = app();
    palette(&mut t, tr(Msg::KeyAiToggleMode));
    let mode = t.app.ai_conversation().map(|c| c.mode);
    assert_eq!(mode, Some(AgentMode::Free));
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

/// Two connections may have a database of the same name, and the dialog opens by itself.
#[test]
fn the_question_names_its_connection() {
    app_language();
    let words = tr(Msg::ProductionTitle);
    for (name, shown) in [
        ("loja \\u001b[1m", "loja  [1m ─".to_owned()),
        // Cut at the dialog's width: the name, never the words.
        (
            &"x".repeat(100),
            format!("{}… ╮", "x".repeat(72 - words.chars().count())),
        ),
    ] {
        let _server = abc("mongo-flow-ask-named");
        let toml = production_toml("mongo-flow-ask-named");
        let toml = toml.replace("name = \"mongo\"", &format!("name = \"{name}\""));
        let mut t = bound(&toml);
        run_until_asked(&mut t, "db.c.drop()", "test.c.drop()");
        let screen = t.screen_sized(80, 24);
        let title = format!("╭ {words} · {shown}");
        assert!(screen.contains(&title), "{title}\n{screen}");
        t.plain(KeyCode::Esc);
        until_idle(&mut t);
    }
}

/// The dialog on screen is the active tab's: the status says nothing of another one's
/// question meanwhile.
#[test]
fn the_question_shown_hides_that_of_another_tab() {
    let (mut t, _server) = production("mongo-flow-ask-two");
    ask_in_background(&mut t, "db.a.drop()");
    let title = t.app.tabs().iter().next().unwrap().title.clone();
    let waiting = trf(Msg::MongoQuestionWaiting, &[("title", &title)]);
    assert!(t.status_line().contains(&waiting), "{}", t.status_line());
    if t.app.tabs().active().connection_id.is_none() {
        bind(&mut t);
    }
    run_until_asked(&mut t, "db.b.drop()", "test.b.drop()");
    assert!(!t.status_line().contains(&title), "{}", t.status_line());
    t.plain(KeyCode::Esc);
    t.pump_until("the end of the run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    // The end of the run is what it says first.
    t.plain(KeyCode::Right);
    assert!(t.status_line().contains(&waiting), "{}", t.status_line());
}

/// JavaScript's own `Error: ` is not repeated after the app's.
#[test]
fn the_error_prefix_is_not_repeated() {
    use databasetui::output::summary_text;
    let docs = vec![doc! {"_id": 1}];
    let mut t = app_on("mongo-flow-error-twice", docs.clone());
    run(&mut t, "db.c.insertOne({_id: 1})");
    let e = only_entry(&mut t);
    let stored = e.error.clone().unwrap();
    assert!(stored.starts_with("Error: E11000"), "{stored}");
    let one = trf(Msg::OutputError, &[("msg", &"E11000")]);
    assert!(summary_text(&e).starts_with(&one), "{}", summary_text(&e));
    let want = format!("│{}E11000", tr(Msg::ResultErrorPrefix));
    let s = t.screen();
    assert!(s.contains(&want), "{s}");
    // In the text view as well.
    let mut t = app_on("mongo-flow-error-twice-text", docs);
    run(&mut t, "{ print('a'); db.c.insertOne({_id: 1}) }");
    let s = t.screen();
    assert!(text_view(&t).is_some() && s.contains(&want), "{s}");
}

/// A script that waits for an answer is not running, whatever is in front of its question.
#[test]
fn the_status_says_that_the_script_waits() {
    let (mut t, _server) = production("mongo-flow-ask-status");
    t.type_str("db.c.drop()");
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    t.pump_until("the question", TIMEOUT, first_tab_asks);
    for front in ["palette", "question"] {
        let line = t.status_line();
        assert!(line.contains(tr(Msg::MongoWaiting)), "{front}: {line}");
        assert!(!line.contains(tr(Msg::ResultRunning)), "{front}: {line}");
        if front == "palette" {
            t.plain(KeyCode::Esc);
            assert_eq!(asked(&t.app), Some("test.c.drop()"));
        }
    }
    answer(&mut t, 'y');
    until_idle(&mut t);
}

/// The history and the Output panel say that a script left writes behind, with the kind of
/// what it wrote.
#[test]
fn the_history_says_what_a_failed_script_left() {
    app_language();
    use databasetui::output::summary_text;
    let note = tr(Msg::HistoryMayHaveStayed);
    let boom = databasetui::db::DbError::Query {
        message: "boom".into(),
        position: None,
    };
    let lost = databasetui::db::DbError::ConnectionLost("gone".into());
    let many = "db.c.updateMany({}, {$set: {a: 1}})";
    for (i, (script, fault, kind)) in [
        // It wrote, and failed after.
        (
            "{ db.d.insertOne({}); db.c.find({$bad: 1}).toArray() }",
            None,
            StatementKind::Insert,
        ),
        (
            "{ db.createCollection('d'); throw 1 }",
            None,
            StatementKind::Ddl,
        ),
        // It may have written.
        (many, Some(boom), StatementKind::Update),
        ("db.c.insertOne({})", Some(lost), StatementKind::Insert),
    ]
    .into_iter()
    .enumerate()
    {
        let host = format!("mongo-flow-left-{i}");
        let mut fake = FakeDocs::new(&format!("fake://{host}"));
        if let Some(error) = fault {
            fake = fake.fail_write("test", "c", 1, error);
        }
        register_fake_docs(fake);
        let mut t = bound(&TOML.replace("mongo-flow", &host));
        run(&mut t, script);
        let e = only_entry(&mut t);
        assert_eq!((e.status, e.kind), (RunStatus::Error, kind), "{script}");
        let stored = e.error.clone().unwrap();
        assert!(
            stored.lines().next().unwrap().ends_with(note),
            "{script}: {stored}"
        );
        // The panel says it before the error, which may be cut.
        let summary = summary_text(&e);
        let marker = tr(Msg::OutputPartial);
        assert!(summary.starts_with(marker), "{script}: {summary}");
        t.plain(KeyCode::F(4));
        // Next to the other panels, in 55 of the 80 columns.
        let screen = t.screen_sized(80, 24);
        let word = marker.trim_end().trim_end_matches(':');
        assert!(
            screen.contains(&format!("ms  {word}")),
            "{script}\n{screen}"
        );
    }
    // Nothing was written, or the script says so itself.
    let kept = trf(Msg::MongoWritesKept, &[("n", &1)]);
    let said = format!("{{ print({kept:?}); throw 1 }}");
    for (i, script) in ["throw 1", &said].into_iter().enumerate() {
        let mut t = app_on(&format!("mongo-flow-left-nothing-{i}"), vec![]);
        run(&mut t, script);
        let e = only_entry(&mut t);
        assert_eq!(e.kind, StatementKind::Select, "{script}");
        assert!(!e.error.unwrap().contains(note), "{script}");
    }
}

/// One that failed while its rows were being read is recorded by then: its entry says it too.
#[test]
fn the_history_of_a_shown_result_says_what_it_left() {
    let gone = databasetui::db::DbError::Query {
        message: "CursorNotFound".into(),
        position: None,
    };
    let docs = (0..1200).map(|i| doc! {"_id": i}).collect();
    register_fake_docs(
        FakeDocs::new("fake://mongo-flow-left-page")
            .collection("test", "c", docs)
            .fail_batch("test", "c", 6, gone),
    );
    let mut t = bound(&TOML.replace("mongo-flow", "mongo-flow-left-page"));
    t.type_str("{ db.d.insertOne({}); db.c.find() }");
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        TestApp::result_rows(a) == 500
    });
    t.plain(KeyCode::F(3));
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.pump_until("the failure in the history", TIMEOUT, |a| {
        let last = a.output().entries.back();
        last.is_some_and(|e| e.status == RunStatus::Error)
    });
    let e = only_entry(&mut t);
    assert_eq!(e.kind, StatementKind::Insert);
    let want = format!("CursorNotFound{}", tr(Msg::HistoryMayHaveStayed));
    assert_eq!(e.error.unwrap().lines().next(), Some(want.as_str()));
}

/// What `F9` left behind does not fit in 80 columns: it opens as text, which moves sideways.
#[test]
fn a_cancel_that_left_writes_can_be_read_whole() {
    let name = "mongo-flow-cancel-text";
    let server =
        register_fake_docs(FakeDocs::new(&format!("fake://{name}")).hold_write("test", "c", 1));
    let mut t = bound(&TOML.replace("mongo-flow", name));
    t.type_str("db.c.insertOne({})");
    t.plain(KeyCode::F(5));
    t.pump_until("the write", TIMEOUT, |_| {
        server.ops().contains(&"insertOne test.c".to_owned())
    });
    t.plain(KeyCode::F(9));
    t.pump_until("the cancelled run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
    let msg = trf(Msg::MongoCancelledInFlight, &[("n", &0)]);
    let end: String = msg.chars().skip(msg.chars().count() - 20).collect();
    let panel = |t: &mut TestApp| {
        let s = t.screen_sized(80, 24);
        // The status line has it too.
        s.lines().take(23).collect::<Vec<_>>().join("\n")
    };
    let s = panel(&mut t);
    assert!(s.contains(&msg[..20]) && !s.contains(&end), "{s}");
    t.plain(KeyCode::F(3));
    for _ in 0..30 {
        t.plain(KeyCode::Right);
    }
    let s = panel(&mut t);
    assert!(s.contains(&end), "{s}");
}

// --- Transactions: F7/F8, the mode and the dialogs ---

const MANUAL: &str = "transactions = \"manual\"\n";

/// An app whose active tab is on the server of `docs`, with the `extra` TOML
/// lines on its connection.
fn tx_app(docs: FakeDocs, extra: &str) -> (TestApp, FakeDocsServer) {
    let toml = format!("{TOML}{extra}").replace("fake://mongo-flow", docs.host());
    let server = register_fake_docs(docs);
    (bound(&toml), server)
}

/// Like [`tx_app`], on a replica set in manual mode, with a transaction that
/// `db.c.insertOne({_id: 1})` opened.
fn open_tx(docs: FakeDocs) -> (TestApp, FakeDocsServer) {
    let (mut t, server) = tx_app(docs.replica_set(), MANUAL);
    t.type_str("db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    (t, server)
}

/// Replaces the text of the tab with `script`.
fn retype(t: &mut TestApp, script: &str) {
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::Delete);
    t.type_str(script);
}

/// `F5`, then waits for the end of the run and for the transaction `tx`.
fn run_to(t: &mut TestApp, tx: TxState) {
    t.plain(KeyCode::F(5));
    until_tx(t, tx);
}

fn until_tx(t: &mut TestApp, tx: TxState) {
    t.pump_until(&format!("{tx:?}"), TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.tx == tx
    });
}

fn until_status(t: &mut TestApp, text: &str) {
    t.pump_until(text, TIMEOUT, |a| {
        a.status_message().is_some_and(|(m, _)| m == text)
    });
}

fn tx_close(app: &App) -> Option<&AfterTx> {
    match app.modal() {
        Some(Modal::TxClose { then, .. }) => Some(then),
        _ => None,
    }
}

fn close_tab(t: &mut TestApp) {
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(tx_close(&t.app), Some(&AfterTx::CloseTab));
}

fn quit(t: &mut TestApp) {
    let control = t.key(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert_eq!(control, Control::Continue);
    assert_eq!(tx_close(&t.app), Some(&AfterTx::Quit));
}

/// What the status says when a transaction opens that the server keeps for
/// `secs` seconds.
fn opened(secs: u64) -> String {
    trf(
        Msg::MongoTxOpened,
        &[("commit", &"F7"), ("rollback", &"F8"), ("secs", &secs)],
    )
}

#[test]
fn mongo_manual_mode_commits_with_f7() {
    let (mut t, server) = open_tx(FakeDocs::new("fake://mongo-flow-tx-commit"));
    let screen = t.screen();
    assert!(screen.contains("console-1● TX "), "{screen}");
    assert!(server.docs("test", "c").is_empty());
    t.plain(KeyCode::F(7));
    until_status(&mut t, tr(Msg::TxCommitted));
    until_tx(&mut t, TxState::Idle);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    let screen = t.screen();
    assert!(screen.contains("console-1● MANUAL"), "{screen}");
}

#[test]
fn mongo_manual_mode_rolls_back_with_f8() {
    let (mut t, server) = open_tx(FakeDocs::new("fake://mongo-flow-tx-rollback"));
    t.plain(KeyCode::F(8));
    until_status(&mut t, tr(Msg::TxRolledBack));
    until_tx(&mut t, TxState::Idle);
    assert!(server.docs("test", "c").is_empty());
    let screen = t.screen();
    assert!(screen.contains("console-1● MANUAL"), "{screen}");
}

#[test]
fn production_starts_in_manual_on_a_replica_set() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-production").replica_set();
    let (mut t, server) = tx_app(docs, "production = true\n");
    let screen = t.screen();
    assert!(screen.contains(" console-1 MANUAL "), "{screen}");
    // A read opens nothing.
    t.type_str("db.c.find()");
    run_to(&mut t, TxState::Idle);
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    assert_eq!(status(&t), None);
    retype(&mut t, "db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    assert!(server.docs("test", "c").is_empty());
}

// --- Explain: the plan in the result panel ---

/// The reply to an explained `find`, measured.
fn plan_reply() -> Document {
    doc! {
        "queryPlanner": {
            "namespace": "test.c",
            "winningPlan": {"stage": "COLLSCAN", "filter": {"a": 1}},
            "rejectedPlans": [],
        },
        "executionStats": {
            "executionSuccess": true,
            "nReturned": 3,
            "executionTimeMillis": 7,
            "totalKeysExamined": 0,
            "totalDocsExamined": 9,
            "executionStages": {
                "stage": "COLLSCAN", "filter": {"a": 1}, "nReturned": 3,
                "executionTimeMillisEstimate": 7, "docsExamined": 9,
            },
        },
        "ok": 1.0,
    }
}

/// `Ctrl+E`, or `Alt+E` when `analyze`, then waits for the end of the run.
fn explain(t: &mut TestApp, analyze: bool) {
    let mods = if analyze {
        KeyModifiers::ALT
    } else {
        KeyModifiers::CONTROL
    };
    t.key(KeyCode::Char('e'), mods);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(t.app.tabs().active().runs_explain(), "{:?}", status(t));
    until_idle(t);
}

/// The plan shown.
fn shown_plan(t: &TestApp) -> &PlanTab {
    let shown = t.app.tabs().active().results.active();
    let plan = shown.and_then(|r| r.plan.as_deref());
    plan.unwrap_or_else(|| panic!("no plan: {:?}", status(t)))
}

#[test]
fn ctrl_e_shows_the_plan() {
    let host = "fake://mongo-flow-explain";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 1}]);
    let (mut t, server) = tx_app(docs.explained(plan_reply()), "");
    t.type_str("db.c.find({a: 1})");
    explain(&mut t, false);
    let plan = shown_plan(&t);
    assert_eq!(plan.plan.roots[0].operation, "COLLSCAN");
    assert!(plan.plan.notes.is_empty(), "{:?}", plan.plan.notes);
    let screen = t.screen();
    assert!(screen.contains("COLLSCAN"), "{screen}");
    let ran = server.commands();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].1.get_str("verbosity").unwrap(), "queryPlanner");
    let entry = only_entry(&mut t);
    assert_eq!(
        (entry.kind, entry.status),
        (StatementKind::Explain, RunStatus::Ok)
    );
    // The whole reply is there to read.
    t.key(KeyCode::Char('3'), KeyModifiers::ALT);
    t.plain(KeyCode::Char('r'));
    assert!(t.screen().contains("queryPlanner"), "{}", t.screen());

    // What cannot be explained says why.
    let (mut t, _) = tx_app(FakeDocs::new("fake://mongo-flow-explain-no"), "");
    t.type_str("db.c.countDocuments()");
    explain(&mut t, false);
    let said = status(&t).unwrap_or_default();
    assert!(said.contains(tr(Msg::MongoExplainNeedsCursor)), "{said}");
}

/// The query really runs, as `F5` runs it: nobody is asked, and nothing was
/// undone.
#[test]
fn explain_analyze_in_production_asks_nothing() {
    let docs = FakeDocs::new("fake://mongo-flow-explain-production");
    let docs = docs.collection("test", "c", vec![doc! {"_id": 1}]);
    let (mut t, server) = tx_app(docs.explained(plan_reply()), "production = true\n");
    t.type_str("if (true) db.c.find({a: 1})");
    explain(&mut t, true);
    let plan = shown_plan(&t);
    assert!(plan.plan.analyzed);
    let title = plan_view::title(plan);
    assert!(title.contains(tr(Msg::PlanAnalyzedRead)), "{title}");
    assert!(!title.contains(tr(Msg::PlanAnalyzed)), "{title}");
    let ran = server.commands();
    assert_eq!(ran[0].1.get_str("verbosity").unwrap(), "executionStats");

    // It writes nothing: neither asked nor done.
    retype(&mut t, "db.c.aggregate([{$out: 'x'}])");
    explain(&mut t, true);
    let refused = trf(Msg::MongoExplainRefused, &[("op", &"db.c.aggregate")]);
    let said = status(&t).unwrap_or_default();
    assert!(said.contains(&refused), "{said}");
    assert!(server.docs("test", "x").is_empty());
}

/// The plan is made outside the transaction, which stays, and says so.
#[test]
fn explain_leaves_the_transaction_open() {
    for (i, analyze) in [false, true].into_iter().enumerate() {
        let docs = FakeDocs::new(&format!("fake://mongo-flow-explain-tx-{i}"));
        let (mut t, server) = open_tx(docs.explained(plan_reply()));
        retype(&mut t, "db.c.find()");
        explain(&mut t, analyze);
        until_tx(&mut t, TxState::Open);
        assert_eq!(shown_plan(&t).plan.notes, [PlanNote::OutsideTx]);
        let screen = t.screen();
        assert!(screen.contains(tr(Msg::MongoExplainOutsideTx)), "{screen}");
        assert!(screen.contains("console-1● TX "), "{screen}");
        assert_ne!(status(&t).as_deref(), Some(tr(Msg::NoTransaction)));
        // One that fails changes nothing either.
        retype(&mut t, "db.c.drop()");
        explain(&mut t, analyze);
        until_tx(&mut t, TxState::Open);
        t.plain(KeyCode::F(7));
        until_status(&mut t, tr(Msg::TxCommitted));
        until_tx(&mut t, TxState::Idle);
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
        // With none open there is nothing to say.
        retype(&mut t, "db.c.find()");
        explain(&mut t, analyze);
        assert!(shown_plan(&t).plan.notes.is_empty());
    }
}

/// The tooltip of the transaction indicator of the editor's header.
fn indicator_tip(t: &mut TestApp, name: &str) -> String {
    let screen = t.screen();
    let hit = (0..120).find_map(|x| {
        let (_, tip) = t.app.hits().tip_at(x, 1)?;
        (tip.name == name).then(|| tip.description.clone())
    });
    hit.unwrap_or_else(|| panic!("no {name}: {screen}"))
}

#[test]
fn a_standalone_stays_in_autocommit_and_says_why() {
    app_language();
    let why = tr(Msg::MongoStandaloneNoTx);
    let host = "fake://mongo-flow-tx-standalone";
    let server = register_fake_docs(FakeDocs::new(host));
    let toml = format!("{TOML}{MANUAL}").replace("fake://mongo-flow", host);
    let mut t = TestApp::with_toml_and_settings(&toml, |s| s.buttons = true);
    bind(&mut t);
    t.type_str("db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Idle);
    // Said when it connects: what was written is saved.
    assert_eq!(status(&t).as_deref(), Some(why));
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Auto);
    assert_eq!(indicator_tip(&mut t, "AUTO"), why);
    t.plain(KeyCode::F(7));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::NoTransaction)));
    palette(&mut t, tr(Msg::KeyToggleTxMode));
    assert_eq!(status(&t).as_deref(), Some(why));
    t.pump_for(Duration::from_millis(50));
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Auto);
    // Nor does a tab whose session was lost promise what it cannot do.
    let id = t.app.tabs().active().session.as_ref().unwrap().id;
    let lost = SessionEvent::Disconnected {
        error: DbError::ConnectionLost("gone".into()),
        tx_lost: false,
    };
    t.send(AppEvent::Session(id, lost));
    assert!(t.app.tabs().active().session.is_none());
    assert_eq!(indicator_tip(&mut t, "AUTO"), why);
    assert!(!t.screen().contains("MANUAL"), "{}", t.screen());
}

#[test]
fn a_standalone_that_nobody_asked_for_manual_says_it_only_when_asked() {
    app_language();
    let why = tr(Msg::MongoStandaloneNoTx);
    let host = "mongo-flow-tx-standalone-auto";
    let mut t = app_on(host, vec![]);
    run(&mut t, "db.c.find()");
    assert_eq!(status(&t), None);
    assert!(!t.screen().contains("AUTO"), "{}", t.screen());
    palette(&mut t, tr(Msg::KeyToggleTxMode));
    assert_eq!(status(&t).as_deref(), Some(why));
    // Asked before anything connected: said once the server is known.
    let mut t = app_on(host, vec![]);
    palette(&mut t, tr(Msg::KeyToggleTxMode));
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    run(&mut t, "db.c.find()");
    assert_eq!(status(&t).as_deref(), Some(why));
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Auto);
}

/// A server that did not say whether it has transactions is not one that
/// said no: the toggle asks it again, and claims nothing before the answer.
#[test]
fn a_server_that_did_not_say_is_asked_again() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-unknown").replica_set();
    let (mut t, _) = tx_app(docs, "");
    run(&mut t, "db.c.find()");
    let id = t.app.tabs().active().session.as_ref().unwrap().id;
    let unknown = |t: &mut TestApp| {
        let ev = SessionEvent::Connected {
            version: ServerVersion::new(Product::Mongodb, "8.0.4".into()),
            has_database_level: false,
            database: Some("test".into()),
            manual_tx: None,
            tx_limit: None,
        };
        t.send(AppEvent::Session(id, ev));
    };
    unknown(&mut t);
    palette(&mut t, tr(Msg::KeyToggleTxMode));
    assert_eq!(status(&t), None);
    let manual = trf(Msg::TxModeNow, &[("name", &tr(Msg::TxModeManualName))]);
    until_status(&mut t, &manual);
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
    // It did not say how long a transaction lasts either: the default.
    retype(&mut t, "db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    assert_eq!(status(&t), Some(opened(60)));

    // One that fails to answer again: its error, and nothing about it being
    // standalone.
    let failed = DbError::Query {
        message: "hello refused".into(),
        position: None,
    };
    let docs = FakeDocs::new("fake://mongo-flow-tx-hello").fail_tx_support(failed);
    let (mut t, _) = tx_app(docs, "");
    run(&mut t, "db.c.find()");
    palette(&mut t, tr(Msg::KeyToggleTxMode));
    until_status(&mut t, "hello refused");
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Auto);
}

#[test]
fn opening_a_transaction_says_its_limit() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-limit").tx_lifetime(Duration::from_secs(90));
    let (mut t, _) = open_tx(docs);
    assert_eq!(status(&t), Some(opened(90)));
    // Once per transaction.
    retype(&mut t, "db.c.insertOne({_id: 2})");
    run_to(&mut t, TxState::Open);
    assert_eq!(status(&t), None);
    // Not on another tab, where the keys are that tab's.
    t.plain(KeyCode::F(7));
    until_tx(&mut t, TxState::Idle);
    retype(&mut t, "db.c.insertOne({_id: 3})");
    t.plain(KeyCode::F(5));
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.pump_until("the transaction behind", TIMEOUT, |a| {
        a.tabs().iter().any(|t| t.tx == TxState::Open)
    });
    assert_eq!(status(&t), None);
}

#[test]
fn closing_the_tab_asks_about_the_transaction() {
    let (mut t, server) = open_tx(FakeDocs::new("fake://mongo-flow-tx-close"));
    let id = t.app.tabs().active().id;
    close_tab(&mut t);
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    close_tab(&mut t);
    t.plain(KeyCode::Char('c'));
    // Then the unsaved console asks as usual.
    t.pump_until("the discard question", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Confirm { .. }))
    });
    t.plain(KeyCode::Enter);
    assert!(t.app.tabs().iter().all(|x| x.id != id));
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
}

#[test]
fn the_close_dialog_after_expiry_does_not_say_saved() {
    app_language();
    let expired = tr(Msg::MongoTxExpired);
    let ask: [(&str, Act); 2] = [("close", Box::new(close_tab)), ("quit", Box::new(quit))];
    for (what, ask) in ask {
        for key in ['c', 'r'] {
            let host = format!("fake://mongo-flow-tx-expired-{what}-{key}");
            let docs = FakeDocs::new(&host).tx_lifetime(Duration::from_millis(50));
            let (mut t, server) = open_tx(docs);
            let id = t.app.tabs().active().id;
            ask(&mut t);
            server.expire_tx();
            until_status(&mut t, expired);
            until_tx(&mut t, TxState::Idle);
            assert!(tx_close(&t.app).is_some());
            assert_eq!(t.plain(KeyCode::Char(key)), Control::Continue);
            assert_eq!(status(&t).as_deref(), Some(expired), "{what} {key}");
            t.pump_for(Duration::from_millis(50));
            assert_eq!(status(&t).as_deref(), Some(expired), "{what} {key}");
            assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
            assert_eq!(t.app.tabs().active().id, id);
            assert!(server.docs("test", "c").is_empty());
        }
    }
    // Nobody noticed yet: the commit finds out.
    let (mut t, server) = open_tx(FakeDocs::new("fake://mongo-flow-tx-expired-unnoticed"));
    let id = t.app.tabs().active().id;
    close_tab(&mut t);
    server.expire_tx();
    t.plain(KeyCode::Char('c'));
    until_status(&mut t, expired);
    until_tx(&mut t, TxState::Idle);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().active().id, id);
}

/// A commit that fails and leaves the transaction open leaves the tab too:
/// there is still something to decide.
#[test]
fn a_commit_that_was_not_sent_closes_nothing() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-not-sent")
        .tx_lifetime(Duration::from_millis(50))
        .hold_tx_checks();
    let (mut t, server) = open_tx(docs);
    let id = t.app.tabs().active().id;
    t.pump_until("the check", TIMEOUT, |_| {
        server.ops().contains(&"check test.c".into())
    });
    let ask: [Act; 2] = [Box::new(close_tab), Box::new(quit)];
    for ask in ask {
        ask(&mut t);
        t.plain(KeyCode::Char('c'));
        until_status(&mut t, tr(Msg::MongoTxCommitNotSent));
        t.pump_for(Duration::from_millis(50));
        assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
        assert_eq!(t.app.tabs().active().id, id);
        assert_eq!(t.app.tabs().active().tx, TxState::Open);
    }
    server.answer_tx_checks();
    t.plain(KeyCode::F(7));
    until_status(&mut t, tr(Msg::TxCommitted));
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
}

#[test]
fn a_commit_that_fails_closes_nothing() {
    let refused = DbError::Query {
        message: "commit refused".into(),
        position: None,
    };
    let docs = FakeDocs::new("fake://mongo-flow-tx-refused").fail_commit(1, refused);
    let (mut t, server) = open_tx(docs);
    let id = t.app.tabs().active().id;
    close_tab(&mut t);
    t.plain(KeyCode::Char('c'));
    t.pump_until("the error", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| m.contains("commit refused"))
    });
    t.pump_for(Duration::from_millis(50));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().active().id, id);
    assert!(server.docs("test", "c").is_empty());
}

#[test]
fn running_again_while_a_statement_runs_asks_first() {
    let (mut t, _) = open_tx(FakeDocs::new("fake://mongo-flow-tx-rerun"));
    retype(&mut t, "while (true) {}");
    t.plain(KeyCode::F(5));
    let run = t.app.tabs().active().running;
    t.plain(KeyCode::F(5));
    match t.app.modal() {
        Some(Modal::Confirm { message, .. }) => assert_eq!(message, tr(Msg::RerunAbortsTx)),
        other => panic!("expected a confirmation, got {other:?}"),
    }
    t.plain(KeyCode::Esc);
    assert_eq!(t.app.tabs().active().running, run);
    t.plain(KeyCode::F(9));
    t.pump_until("the cancel", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
}

/// Like [`first_page`], on a replica set in manual mode.
fn first_tx_page(name: &str, script: &str) -> (TestApp, FakeDocsServer) {
    let docs = (0..600).map(|i| doc! {"_id": i}).collect();
    let docs = FakeDocs::new(&format!("fake://{name}")).collection("test", "c", docs);
    let (mut t, server) = tx_app(docs.replica_set(), MANUAL);
    t.type_str(script);
    t.plain(KeyCode::F(5));
    t.pump_until("the first page", TIMEOUT, |a| {
        a.tabs().active().page_pending()
    });
    (t, server)
}

/// The session has not said yet that the script opened a transaction.
#[test]
fn a_page_of_a_script_that_wrote_may_hold_a_transaction() {
    let (mut t, server) = first_tx_page("mongo-flow-tx-page", WRITE_THEN_FIND);
    assert_eq!(t.app.tabs().active().tx, TxState::Idle);
    let screen = t.screen();
    assert!(screen.contains("console-1● TX? "), "{screen}");
    close_tab(&mut t);
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::F(7));
    until_status(&mut t, tr(Msg::TxCommitted));
    until_tx(&mut t, TxState::Idle);
    assert_eq!(server.docs("test", "c").len(), 601);
}

/// Nor has it right after `F9` let go of the page.
#[test]
fn a_page_just_stopped_may_hold_a_transaction() {
    let (mut t, server) = first_tx_page("mongo-flow-tx-page-stopped", WRITE_THEN_FIND);
    t.plain(KeyCode::F(9));
    assert_eq!(t.app.tabs().active().tx, TxState::Idle);
    let screen = t.screen();
    assert!(screen.contains("console-1● TX? "), "{screen}");
    close_tab(&mut t);
    t.plain(KeyCode::Esc);
    until_tx(&mut t, TxState::Open);
    t.plain(KeyCode::F(7));
    until_status(&mut t, tr(Msg::TxCommitted));
    until_tx(&mut t, TxState::Idle);
    assert_eq!(server.docs("test", "c").len(), 601);
    let screen = t.screen();
    assert!(screen.contains("console-1● MANUAL"), "{screen}");
}

/// A commit with nothing open saved nothing, and does not say it did.
#[test]
fn a_commit_behind_the_page_of_a_read_says_nothing_was_open() {
    let (mut t, _) = first_tx_page("mongo-flow-tx-page-read", "db.c.find()");
    t.plain(KeyCode::F(7));
    until_status(&mut t, tr(Msg::NoTransaction));
    until_tx(&mut t, TxState::Idle);
    // `F7` twice in a row says what the first one did.
    retype(&mut t, "db.c.insertOne({_id: 1000})");
    run_to(&mut t, TxState::Open);
    t.plain(KeyCode::F(7));
    t.plain(KeyCode::F(7));
    until_tx(&mut t, TxState::Idle);
    t.pump_for(Duration::from_millis(100));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::TxCommitted)));
}

/// No transaction takes DDL, so the tree does not wait for a commit.
#[test]
fn ddl_in_manual_mode_refreshes_the_tree() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-ddl").collection("test", "c", vec![]);
    let (mut t, _) = tx_app(docs.replica_set(), MANUAL);
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("mongo");
    t.plain(KeyCode::Enter);
    tree_until(&mut t, "test", true);
    t.select_tree_row("test");
    t.plain(KeyCode::Enter);
    tree_until(&mut t, "c", true);
    t.key(KeyCode::Right, KeyModifiers::ALT);
    run(&mut t, "db.createCollection('novos')");
    tree_until(&mut t, "novos", true);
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

/// [`TOML`] in manual mode, with a second connection on `fake://{name}-b`.
fn two_servers(name: &str) -> String {
    let one = |id: &str, host: &str| {
        format!("{TOML}{MANUAL}")
            .replace("id = \"m\"", &format!("id = \"{id}\""))
            .replace("fake://mongo-flow", host)
    };
    let (a, b) = (format!("fake://{name}-a"), format!("fake://{name}-b"));
    one("m", &a) + &one("n", &b).replace("\"mongo\"", "\"other\"")
}

/// An app with a transaction open on each of its two tabs, `console-1` on
/// server `a` and `console-2`, the active one, on server `b`, which finds
/// its transactions too old at once.
fn two_open_txs(name: &str) -> (TestApp, FakeDocsServer, FakeDocsServer) {
    let fake = |s| FakeDocs::new(&format!("fake://{name}-{s}")).replica_set();
    let a = register_fake_docs(fake("a"));
    let b = register_fake_docs(fake("b").tx_lifetime(Duration::from_millis(50)));
    let mut t = bound(&two_servers(name));
    t.type_str("db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    assert_eq!(t.app.tabs().active().connection_id.as_deref(), Some("n"));
    t.type_str("db.c.insertOne({_id: 2})");
    run_to(&mut t, TxState::Open);
    (t, a, b)
}

/// `text`, about the tab titled `title`.
fn about(title: &str, text: Msg) -> String {
    format!("{title}: {}", tr(text))
}

/// Quitting asks about one transaction at a time. One that ends by itself
/// while it waits for its turn stops the quit, and the status bar says whose
/// it was; the one answered is committed all the same.
#[test]
fn a_transaction_that_ends_while_it_waits_its_turn_stops_the_quit() {
    let (mut t, a, b) = two_open_txs("mongo-flow-tx-turn");
    quit(&mut t);
    let asked = t.app.tabs().iter().next().unwrap().id;
    assert!(matches!(t.app.modal(), Some(Modal::TxClose { tab, .. }) if *tab == asked));
    b.expire_tx();
    t.pump_until("the end of the second transaction", TIMEOUT, |a| {
        a.tabs().active().tx == TxState::Idle
    });
    t.plain(KeyCode::Char('c'));
    let want = about("console-2", Msg::MongoTxExpired);
    t.pump_until(&want, TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(m, _)| m.starts_with(&want))
    });
    stays_open(&mut t);
    let said = status(&t).unwrap();
    assert!(said.starts_with(&want), "{said}");
    assert!(said.contains(tr(Msg::TxCommitted)), "{said}");
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(a.docs("test", "c"), [doc! {"_id": 1}]);
    assert!(b.docs("test", "c").is_empty());
}

/// Two answers, two commits: a transaction already answered stops nothing.
#[test]
fn a_quit_that_asked_about_two_transactions_quits() {
    let toml = two_servers("mongo-flow-tx-two");
    let fake = |s| FakeDocs::new(&format!("fake://mongo-flow-tx-two-{s}")).replica_set();
    let servers = ["a", "b"].map(|s| register_fake_docs(fake(s)));
    let mut t = bound(&toml);
    t.type_str("db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(6));
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    t.plain(KeyCode::Enter);
    t.type_str("db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    let second = t.app.tabs().active().id;
    quit(&mut t);
    t.plain(KeyCode::Char('c'));
    t.pump_until(
        "the second question",
        TIMEOUT,
        |a| matches!(a.modal(), Some(Modal::TxClose { tab, .. }) if *tab == second),
    );
    t.plain(KeyCode::Char('c'));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ev = t.rx.recv_timeout(left).expect("the app quits");
        if t.app.handle(ev) == Control::Quit {
            break;
        }
    }
    for s in servers {
        assert_eq!(s.docs("test", "c"), [doc! {"_id": 1}]);
    }
}

/// The notice about a tab that is not the active one says which it is.
#[test]
fn a_notice_about_a_background_tab_names_it() {
    let (mut t, _a, b) = two_open_txs("mongo-flow-tx-notice");
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().title, "console-1");
    b.expire_tx();
    until_status(&mut t, &about("console-2", Msg::MongoTxExpired));

    let failed = DbError::Query {
        message: "not authorized".into(),
        position: None,
    };
    let docs = FakeDocs::new("fake://mongo-flow-tx-notice-check")
        .tx_lifetime(Duration::from_millis(50))
        .fail_tx_checks(failed);
    let (mut t, _) = open_tx(docs);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    until_status(&mut t, &about("console-1", Msg::MongoTxCheckFailed));
}

/// A production connection on a standalone server is in autocommit where
/// manual was expected: the question about a delete says so, and so does the
/// status bar once it was answered.
#[test]
fn the_question_on_a_standalone_says_that_writes_are_saved_at_once() {
    app_language();
    let why = tr(Msg::MongoStandaloneNoTx);
    let (mut t, _) = production("mongo-flow-ask-standalone");
    run_until_asked(&mut t, "db.c.deleteMany({})", "test.c.deleteMany({})");
    assert_eq!(status(&t), None);
    let screen = t.screen_sized(80, 24);
    let (note, question) = (screen.find(why), screen.find(tr(Msg::MongoConfirmOp)));
    assert!(note.is_some() && note < question, "{screen}");
    answer(&mut t, 'y');
    assert_eq!(status(&t).as_deref(), Some(why));
    until_idle(&mut t);
    assert_eq!(status(&t).as_deref(), Some(why));

    // Not after another message.
    let (mut t, _) = production("mongo-flow-ask-standalone-other");
    run_until_asked(&mut t, "db.c.deleteMany({})", "test.c.deleteMany({})");
    t.send(AppEvent::HistoryError("disk full".into()));
    answer(&mut t, 'y');
    assert_eq!(status(&t), None);

    // Nor where nobody expected a transaction, or where there are.
    let auto = format!(
        "{}transactions = \"auto\"\n",
        production_toml("mongo-flow-ask-auto")
    );
    abc("mongo-flow-ask-auto");
    let docs = FakeDocs::new("fake://mongo-flow-ask-replica")
        .collection("test", "c", vec![doc! {"_id": 1}])
        .replica_set();
    register_fake_docs(docs);
    for toml in [auto, production_toml("mongo-flow-ask-replica")] {
        let mut t = bound(&toml);
        wait(&mut t, 0);
        run_until_asked(&mut t, "db.c.deleteMany({})", "test.c.deleteMany({})");
        let screen = t.screen_sized(80, 24);
        assert!(!screen.contains(why), "{screen}");
        answer(&mut t, 'y');
        until_idle(&mut t);
        assert!(!status(&t).unwrap_or_default().contains(why));
    }
}

/// A statement that saves the transaction takes back what the status bar
/// said when it opened: `F8` undoes nothing any more.
#[test]
fn the_status_forgets_a_transaction_that_a_later_statement_ended() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-forgotten").replica_set();
    let (mut t, server) = tx_app(docs, MANUAL);
    t.type_str("db.c.insertOne({_id: 1})\ndb.c.createIndex({a: 1})");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    until_tx(&mut t, TxState::Idle);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    assert_eq!(status(&t), None);

    // Nor does the dialog open meanwhile say it again.
    retype(&mut t, "db.c.insertOne({_id: 2})\ndb.c.createIndex({b: 1})");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    close_tab(&mut t);
    until_tx(&mut t, TxState::Idle);
    t.plain(KeyCode::Char('c'));
    // Nothing was lost: it says what saved it.
    assert_eq!(status(&t), Some(saved_by("db.c.createIndex")));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

/// What matters most goes first: the bar cuts what does not fit.
#[test]
fn what_the_status_says_of_transactions_goes_first() {
    let old = |name: &str| FakeDocs::new(&format!("fake://{name}")).version("4.4.0");
    let (mut t, _) = tx_app(old("mongo-flow-tx-first-standalone"), MANUAL);
    run(&mut t, "db.c.find()");
    let said = status(&t).unwrap();
    let start = format!("{} · ", tr(Msg::MongoStandaloneNoTx));
    assert!(said.starts_with(&start) && said.contains("4.4.0"), "{said}");

    let docs = old("mongo-flow-tx-first-opened").replica_set();
    let (mut t, _) = tx_app(docs, MANUAL);
    t.type_str("db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    let said = status(&t).unwrap();
    let start = format!("{} · ", opened(60));
    assert!(said.starts_with(&start) && said.contains("4.4.0"), "{said}");

    // The end of the transaction takes back only what is about it.
    let docs = old("mongo-flow-tx-first-ended").replica_set();
    let (mut t, _) = tx_app(docs, MANUAL);
    t.type_str("db.c.insertOne({_id: 1})\ndb.c.createIndex({a: 1})");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the end of the run", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.tx == TxState::Idle
    });
    let said = status(&t).unwrap();
    assert!(said.contains("4.4.0") && !said.contains("F8"), "{said}");
}

/// The second `F7` of two in a row finds nothing open: the reason the first
/// one gave stays.
#[test]
fn a_second_f7_or_f8_keeps_why_the_transaction_is_over() {
    for (i, second) in [KeyCode::F(7), KeyCode::F(8)].into_iter().enumerate() {
        let docs = FakeDocs::new(&format!("fake://mongo-flow-tx-second-{i}"));
        let (mut t, server) = open_tx(docs);
        server.expire_tx();
        t.plain(KeyCode::F(7));
        t.plain(second);
        until_status(&mut t, tr(Msg::MongoTxExpired));
        until_tx(&mut t, TxState::Idle);
        t.pump_for(Duration::from_millis(100));
        assert_eq!(status(&t).as_deref(), Some(tr(Msg::MongoTxExpired)));
    }
}

/// Manual asked for while the session is still connecting: said once the
/// server turns out to have it.
#[test]
fn the_mode_asked_while_connecting_is_said_once_known() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-connecting").replica_set();
    let (mut t, _) = tx_app(docs, "");
    t.type_str("db.c.find()");
    t.plain(KeyCode::F(5));
    assert!(t.app.tabs().active().connecting);
    palette(&mut t, tr(Msg::KeyToggleTxMode));
    assert_eq!(status(&t), None);
    let manual = trf(Msg::TxModeNow, &[("name", &tr(Msg::TxModeManualName))]);
    until_status(&mut t, &manual);
    assert_eq!(t.app.tabs().active().tx_mode, TxMode::Manual);
}

/// `F7` and `F8` pressed while the statement that wrote still runs wait for
/// it, and end the transaction it opened.
#[test]
fn f7_and_f8_wait_for_the_statement_that_runs() {
    let script =
        "{ db.c.insertOne({_id: 1}); const t = Date.now(); while (Date.now() - t < 400) {} }";
    for (key, said, saved) in [(7, Msg::TxCommitted, 1), (8, Msg::TxRolledBack, 0)] {
        let docs = FakeDocs::new(&format!("fake://mongo-flow-tx-busy-{key}")).replica_set();
        let (mut t, server) = tx_app(docs, MANUAL);
        t.type_str(script);
        t.plain(KeyCode::F(5));
        t.pump_until("the write", TIMEOUT, |_| {
            server.ops().iter().any(|op| op.contains("insert"))
        });
        t.plain(KeyCode::F(key));
        let tab = t.app.tabs().active();
        assert!(tab.running.is_some() && !tab.page_pending());
        assert_eq!(tab.tx, TxState::Idle);
        until_status(&mut t, tr(said));
        until_tx(&mut t, TxState::Idle);
        assert_eq!(status(&t).as_deref(), Some(tr(said)));
        assert_eq!(server.docs("test", "c").len(), saved);
    }
}

/// The warnings in the Output, the oldest first.
fn warnings(t: &TestApp) -> Vec<String> {
    let entries = t.app.output().entries.iter().rev();
    let warnings = entries.filter(|e| e.status == RunStatus::Warning);
    warnings.map(|e| e.sql.clone()).collect()
}

/// Waits for the writer to show the warnings, which are then `want`.
fn until_warnings(t: &mut TestApp, want: &[String]) {
    t.pump_until("the warnings", TIMEOUT, |a| {
        let entries = a.output().entries.iter();
        entries.filter(|e| e.status == RunStatus::Warning).count() >= want.len()
    });
    assert_eq!(warnings(t), want);
}

/// What the Output says when `op` commits the open transaction.
fn saved_by(op: &str) -> String {
    trf(Msg::MongoTxSavedBy, &[("op", &op)])
}

/// An operation that no transaction takes commits the earlier work: the Output says so and
/// which one did it, and `F8` does not say that it undid anything.
#[test]
fn the_output_says_which_operation_saved_the_transaction() {
    for (i, (js, op)) in [
        ("db.c.createIndex({a: 1})", "db.c.createIndex"),
        ("db.old.drop()", "db.old.drop"),
        ("db.log.insertOne({_id: 1})", "db.log.insertOne"),
        (
            "db.log.bulkWrite([{insertOne: {document: {_id: 1}}}])",
            "db.log.bulkWrite",
        ),
        ("db.c.aggregate([{$out: 'copy'}])", "db.c.aggregate"),
        // One line for a statement, with the last of them: all is saved until there.
        (
            "{ db.c.createIndex({a: 1}); db.c.insertOne({_id: 2}); db.old.drop() }",
            "db.old.drop",
        ),
        // It says so also when the statement fails.
        ("db.c.dropIndex('none')", "db.c.dropIndex"),
    ]
    .into_iter()
    .enumerate()
    {
        let docs = FakeDocs::new(&format!("fake://mongo-flow-tx-saved-{i}"));
        let docs = docs.capped("test", "log").collection("test", "old", vec![]);
        let (mut t, server) = open_tx(docs);
        assert_eq!(warnings(&t), [""; 0], "{js}");
        retype(&mut t, js);
        run_to(&mut t, TxState::Idle);
        until_warnings(&mut t, &[saved_by(op)]);
        t.plain(KeyCode::F(8));
        assert_eq!(status(&t).as_deref(), Some(tr(Msg::NoTransaction)), "{js}");
        assert!(server.docs("test", "c").contains(&doc! {"_id": 1}), "{js}");
        // With nothing before it, it saves nothing. The one that writes too fails this time:
        // its document is there already.
        run_to(&mut t, TxState::Idle);
        t.pump_for(Duration::from_millis(100));
        assert_eq!(warnings(&t).len(), 1, "{js}");
    }
}

/// `F8` pressed while the operation that saves everything still runs: what it finds is that
/// nothing is open, whatever an earlier `F8` left in the status bar.
#[test]
fn a_rollback_behind_an_operation_that_saved_says_nothing_was_open() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-saved-busy");
    let (mut t, server) = open_tx(docs);
    t.plain(KeyCode::F(8));
    until_status(&mut t, tr(Msg::TxRolledBack));
    until_tx(&mut t, TxState::Idle);
    run_to(&mut t, TxState::Open);
    retype(
        &mut t,
        "{ db.c.createIndex({a: 1}); const t = Date.now(); while (Date.now() - t < 400) {} }",
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the index", TIMEOUT, |_| {
        server.ops().iter().any(|op| op.contains("commit"))
    });
    t.plain(KeyCode::F(8));
    until_tx(&mut t, TxState::Idle);
    t.pump_for(Duration::from_millis(200));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::NoTransaction)));
    assert_eq!(warnings(&t), [saved_by("db.c.createIndex")]);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
}

/// A statement that is cancelled after it saved the transaction says so too.
#[test]
fn a_cancelled_statement_says_that_it_saved_the_transaction() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-saved-cancelled");
    let (mut t, server) = open_tx(docs);
    retype(&mut t, "{ db.c.createIndex({a: 1}); while (true) {} }");
    t.plain(KeyCode::F(5));
    t.pump_until("the commit", TIMEOUT, |_| {
        server.ops().iter().any(|op| op.contains("commit"))
    });
    wait(&mut t, 100);
    t.plain(KeyCode::F(9));
    until_warnings(&mut t, &[saved_by("db.c.createIndex")]);
}

/// So does one that loses the connection after it.
#[test]
fn a_lost_connection_does_not_hide_that_the_transaction_was_saved() {
    let docs = FakeDocs::new("fake://mongo-flow-tx-saved-lost");
    let lost = DbError::ConnectionLost("gone".into());
    let (mut t, server) = open_tx(docs.fail_write("test", "x", 1, lost));
    retype(&mut t, "{ db.c.createIndex({a: 1}); db.x.drop() }");
    t.plain(KeyCode::F(5));
    until_idle(&mut t);
    t.pump_until("the end of the session", TIMEOUT, |a| {
        a.tabs().active().session.is_none()
    });
    t.pump_for(Duration::from_millis(100));
    assert_eq!(warnings(&t), [saved_by("db.c.createIndex")]);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    let said = status(&t).unwrap_or_default();
    assert!(!said.contains(tr(Msg::TxLost)), "{said}");
}

/// A script that goes on for a while before `then`.
fn slow_then(then: &str) -> String {
    format!("{{ const t = Date.now(); while (Date.now() - t < 400) {{}} {then} }}")
}

/// With the first page of a statement that saved the transaction, the tab no longer shows one
/// and the Output says why: no question offers to undo what is saved.
#[test]
fn a_page_after_an_operation_that_saved_shows_no_transaction() {
    let big = || (0..600).map(|i| doc! {"_id": i}).collect::<Vec<_>>();
    let docs = |name: &str| {
        FakeDocs::new(&format!("fake://mongo-flow-tx-saved-page-{name}")).collection(
            "test",
            "big",
            big(),
        )
    };
    let page = |t: &mut TestApp, js: &str| {
        retype(t, js);
        t.plain(KeyCode::F(5));
        t.pump_until("the first page", TIMEOUT, |a| {
            a.tabs().active().page_pending()
        });
    };
    let (mut t, server) = open_tx(docs("alone"));
    page(&mut t, "{ db.c.createIndex({a: 1}); db.big.find() }");
    until_warnings(&mut t, &[saved_by("db.c.createIndex")]);
    let tab = t.app.tabs().active();
    assert_eq!((tab.tx, tab.has_open_tx()), (TxState::Idle, false));
    let screen = t.screen();
    assert!(screen.contains("console-1● MANUAL"), "{screen}");
    t.plain(KeyCode::F(8));
    assert_eq!(status(&t).as_deref(), Some(tr(Msg::NoTransaction)));
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    // Said once, also when the page is let go.
    t.plain(KeyCode::F(9));
    t.pump_for(Duration::from_millis(100));
    assert_eq!(warnings(&t).len(), 1);
    assert_eq!(
        t.key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        Control::Quit
    );

    // What it wrote after that waits for the person.
    let (mut t, server) = open_tx(docs("more"));
    page(
        &mut t,
        "{ db.c.createIndex({a: 1}); db.c.insertOne({_id: 2}); db.big.find() }",
    );
    until_warnings(&mut t, &[saved_by("db.c.createIndex")]);
    assert_eq!(t.app.tabs().active().tx, TxState::Open);
    t.plain(KeyCode::F(8));
    until_status(&mut t, tr(Msg::TxRolledBack));
    until_tx(&mut t, TxState::Idle);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);

    // A page of a statement that is not the last says nothing of the next ones.
    let (mut t, _server) = open_tx(docs("next"));
    let script = format!(
        "{{ db.c.createIndex({{a: 1}}); db.big.find() }}\n{}",
        slow_then("db.c.insertOne({_id: 2})")
    );
    retype(&mut t, &script);
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    until_warnings(&mut t, &[saved_by("db.c.createIndex")]);
    assert!(t.app.tabs().active().has_open_tx());
}

/// The dialog's answer comes while the script runs, and the script then saves the work: the
/// action that waited is given up, and the bar says what saved it. "Rollback" never quits or
/// closes as if it had undone it.
#[test]
fn a_dialog_answered_before_the_work_is_saved_says_that_it_was() {
    app_language();
    let asks: [(&str, Act); 3] = [
        ("close", Box::new(close_tab)),
        ("quit", Box::new(quit)),
        (
            "mouse",
            Box::new(|t| {
                let (x, y) = t.find_on_screen("console-1");
                t.middle_click(x, y);
                assert_eq!(tx_close(&t.app), Some(&AfterTx::CloseTab));
            }),
        ),
    ];
    let index = "db.c.createIndex({a: 1})";
    let want = saved_by("db.c.createIndex");
    for (what, ask) in asks {
        for (key, more) in [('r', false), ('c', false), ('r', true), ('c', true)] {
            let name = format!("mongo-flow-tx-saved-asked-{what}-{key}-{more}");
            let (mut t, server) = open_tx(FakeDocs::new(&format!("fake://{name}")));
            let then = if more {
                format!("{index}; db.c.insertOne({{_id: 2}})")
            } else {
                index.to_owned()
            };
            retype(&mut t, &slow_then(&then));
            t.plain(KeyCode::F(5));
            ask(&mut t);
            assert!(server.docs("test", "c").is_empty(), "{name}");
            assert_eq!(t.plain(KeyCode::Char(key)), Control::Continue);
            t.pump_until(&want, TIMEOUT, |a| {
                a.status_message().is_some_and(|(m, _)| m.contains(&want))
            });
            stays_open(&mut t);
            until_tx(&mut t, TxState::Idle);
            let said = status(&t).unwrap();
            let kept = if (key, more) == ('c', true) {
                // Both are saved.
                let both = format!("{} · {want}", tr(Msg::TxCommitted));
                assert_eq!(said, both, "{name}");
                2
            } else {
                assert_eq!(said, want, "{name}");
                1
            };
            assert_eq!(server.docs("test", "c").len(), kept, "{name}");
            assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
            assert_eq!(t.app.tabs().active().title, "console-1");
            until_warnings(&mut t, std::slice::from_ref(&want));
        }
    }
}

/// An app with the vim keymap and a transaction open, as [`open_tx`], and a second tab.
fn vim_tx(name: &str) -> (TestApp, FakeDocsServer) {
    let docs = FakeDocs::new(&format!("fake://{name}")).replica_set();
    let toml = format!("{TOML}{MANUAL}").replace("fake://mongo-flow", docs.host());
    let server = register_fake_docs(docs);
    let mut t = TestApp::with_toml_and_settings(&toml, |s| s.keymap = Keymap::Vim);
    bind(&mut t);
    t.type_str("idb.c.insertOne({_id: 1})");
    t.plain(KeyCode::Esc);
    run_to(&mut t, TxState::Open);
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    (t, server)
}

/// Replaces the text of a vim tab with `script` and runs it.
fn vim_rerun(t: &mut TestApp, script: &str) {
    t.type_str("ggdGi");
    t.type_str(script);
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::F(5));
}

/// `:q` asks as `Ctrl+W` does. `:q!` asks nothing: when the script had saved the work already,
/// the Output says so although the tab is gone.
#[test]
fn closing_a_vim_tab_does_not_hide_that_the_work_was_saved() {
    app_language();
    let want = saved_by("db.c.createIndex");
    let (mut t, _) = vim_tx("mongo-flow-tx-saved-q");
    vim_rerun(&mut t, &slow_then("db.c.createIndex({a: 1})"));
    t.type_str(":q");
    t.plain(KeyCode::Enter);
    assert_eq!(tx_close(&t.app), Some(&AfterTx::CloseTab));
    t.plain(KeyCode::Char('r'));
    until_status(&mut t, &want);
    assert_eq!(t.app.tabs().len(), 2);

    let (mut t, server) = vim_tx("mongo-flow-tx-saved-q-force");
    let key = t.app.tabs().active().key.clone();
    vim_rerun(&mut t, "{ db.c.createIndex({a: 1}); while (true) {} }");
    t.pump_until("the index", TIMEOUT, |_| {
        server.ops().iter().any(|op| op.contains("command"))
    });
    wait(&mut t, 50);
    assert_eq!(warnings(&t), [""; 0]);
    t.type_str(":q!");
    assert_eq!(t.plain(KeyCode::Enter), Control::Continue);
    assert_eq!(t.app.tabs().len(), 1);
    until_warnings(&mut t, &[want]);
    // With the other lines of that tab.
    let of_tab = |e: &&databasetui::output::HistoryEntry| e.tab_key.as_deref() == Some(&key);
    let entries = t.app.output().entries.iter().filter(of_tab);
    assert_eq!(
        entries.filter(|e| e.status == RunStatus::Warning).count(),
        1
    );
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
}

/// In a production tab nothing saves the work that waits for `F7` without a yes: the dialog
/// says that the operation does, whatever its class. A no leaves the work where it was.
#[test]
fn a_production_tab_asks_before_an_operation_that_saves_the_work() {
    let docs = FakeDocs::new("fake://mongo-flow-ask-saves")
        .collection("test", "old", vec![doc! {"_id": 1}])
        .replica_set();
    let (mut t, server) = tx_app(docs, "production = true\n");
    wait(&mut t, 0);
    let says = |t: &mut TestApp, msg| t.screen_sized(80, 24).contains(tr(msg));
    let leaves = Msg::MongoConfirmLeavesTx;
    let saves = Msg::MongoConfirmSavesEarlier;
    let index = "db.c.createIndex({a: 1})";
    let detail = r#"test.c.createIndex({"a":1})"#;

    // With nothing to save it only asks what it always did.
    t.type_str(index);
    t.plain(KeyCode::F(5));
    until_idle(&mut t);
    retype(&mut t, "");
    run_until_asked(&mut t, "db.old.drop()", "test.old.drop()");
    assert!(says(&mut t, leaves) && !says(&mut t, saves));
    answer(&mut t, 'n');
    until_idle(&mut t);

    for (js, detail) in [(index, detail), ("db.old.drop()", "test.old.drop()")] {
        retype(&mut t, "db.c.insertOne({_id: 1})");
        run_to(&mut t, TxState::Open);
        retype(&mut t, "");
        run_until_asked(&mut t, js, detail);
        assert!(says(&mut t, leaves) && says(&mut t, saves), "{js}");
        assert!(!says(&mut t, Msg::AiConfirmSavesEarlier));
        answer(&mut t, 'n');
        until_idle(&mut t);
        assert_eq!(t.app.tabs().active().tx, TxState::Open);
        assert!(server.docs("test", "c").is_empty(), "{js}");
        t.plain(KeyCode::F(8));
        until_status(&mut t, tr(Msg::TxRolledBack));
        until_tx(&mut t, TxState::Idle);
    }
    until_warnings(&mut t, &[]);

    // Inside the transaction there is nothing to add.
    retype(&mut t, "db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    retype(&mut t, "");
    run_until_asked(&mut t, "db.old.deleteMany({})", "test.old.deleteMany({})");
    assert!(!says(&mut t, leaves) && !says(&mut t, saves));
    answer(&mut t, 'n');
    until_idle(&mut t);

    retype(&mut t, "");
    run_until_asked(&mut t, index, detail);
    answer(&mut t, 'y');
    until_tx(&mut t, TxState::Idle);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    until_warnings(&mut t, &[saved_by("db.c.createIndex")]);
}

/// The bar's notice of a transaction that the server ended goes with the next key, and the
/// statement that wrote in it is an Ok of the Output: a line there says that nothing was saved.
#[test]
fn the_output_says_that_a_transaction_was_lost() {
    app_language();
    let short = |docs: FakeDocs| docs.tx_lifetime(Duration::from_millis(50));
    let expired = tr(Msg::MongoTxExpired);

    let (mut t, server) = open_tx(short(FakeDocs::new("fake://mongo-flow-lost-expired")));
    server.expire_tx();
    until_status(&mut t, expired);
    until_warnings(&mut t, &[expired.to_owned()]);
    let line = t.app.output().entries.iter().find(|e| e.sql == expired);
    let key = Some(t.app.tabs().active().key.clone());
    assert_eq!(line.unwrap().tab_key, key);
    // What comes next is saved alone, and the line is still there.
    retype(&mut t, "db.c.insertOne({_id: 2})");
    run_to(&mut t, TxState::Open);
    t.plain(KeyCode::F(7));
    until_status(&mut t, tr(Msg::TxCommitted));
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 2}]);
    assert_eq!(warnings(&t), [expired]);

    // Whatever the check found, and while another tab is the active one.
    let refused = DbError::Query {
        message: "not authorized".into(),
        position: None,
    };
    let docs = FakeDocs::new("fake://mongo-flow-lost-check").fail_tx_checks(refused);
    let (mut t, _server) = open_tx(short(docs));
    let key = Some(t.app.tabs().active().key.clone());
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    let failed = tr(Msg::MongoTxCheckFailed);
    until_warnings(&mut t, &[failed.to_owned()]);
    let line = t.app.output().entries.iter().find(|e| e.sql == failed);
    assert_eq!(line.unwrap().tab_key, key);
}

/// The keys that end a transaction are those of its tab: another tab does not offer them,
/// however it became the active one.
#[test]
fn a_click_on_another_tab_offers_no_keys_of_the_first_one() {
    let (mut t, server) = open_tx(FakeDocs::new("fake://mongo-flow-tx-click"));
    let first = t.app.tabs().active().id;
    let slow = slow_then("db.c.createIndex({a: 1})");
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    let click = |t: &mut TestApp, title: &str| {
        t.screen();
        let (x, y) = t.find_on_screen(title);
        t.click(x, y);
    };
    click(&mut t, "console-1");
    t.plain(KeyCode::F(8));
    until_tx(&mut t, TxState::Idle);
    retype(&mut t, "db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    let says = opened(60);
    until_status(&mut t, &says);
    // A click on the tab that is there already changes nothing.
    click(&mut t, "console-1");
    assert_eq!(status(&t), Some(says.clone()));
    click(&mut t, "console-2");
    assert_ne!(t.app.tabs().active().id, first);
    assert_eq!(status(&t), None);

    // Nor when the transaction ends meanwhile.
    click(&mut t, "console-1");
    retype(&mut t, &slow);
    t.plain(KeyCode::F(5));
    click(&mut t, "console-2");
    until_warnings(&mut t, &[saved_by("db.c.createIndex")]);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    let offers = |m: String| m.contains("F7");
    assert!(!status(&t).is_some_and(offers), "{:?}", status(&t));
}

/// The commit before an operation that leaves the transaction may be refused, or get no answer:
/// then nothing says that it saved anything, and the operation does not run.
#[test]
fn a_commit_that_did_not_work_is_no_saved_work() {
    let refused = DbError::Query {
        message: "no commit".into(),
        position: None,
    };
    let docs = |name: &str| FakeDocs::new(&format!("fake://mongo-flow-unsaved-{name}"));
    for (name, docs, state) in [
        (
            "refused",
            docs("refused").fail_commit(1, refused),
            TxState::Failed,
        ),
        ("lost", docs("lost").lose_commit(1), TxState::Unknown),
    ] {
        let (mut t, server) = open_tx(docs);
        retype(&mut t, "db.c.createIndex({a: 1})");
        t.plain(KeyCode::F(5));
        until_idle(&mut t);
        until_tx(&mut t, state);
        t.pump_for(Duration::from_millis(50));
        let last = t
            .app
            .output()
            .entries
            .iter()
            .find(|e| e.sql.contains("createIndex"));
        assert_eq!(last.map(|e| e.status), Some(RunStatus::Error), "{name}");
        assert_eq!(warnings(&t), [""; 0], "{name}");
        assert!(server.commands().is_empty(), "{name}");
    }
}

/// An app on a server whose `test.c` answers every `aggregate` with `docs`.
fn app_answering(name: &str, docs: Vec<Document>) -> (TestApp, FakeDocsServer) {
    let host = format!("fake://{name}");
    let server = register_fake_docs(FakeDocs::new(&host).answer_aggregate("test", "c", docs));
    (bound(&TOML.replace("fake://mongo-flow", &host)), server)
}

/// `F5` runs the `SELECT` under the cursor alone, and the history has the SQL.
#[test]
fn f5_runs_the_select_under_the_cursor() {
    let found = vec![doc! {"b": 1}, doc! {"b": 2, "a": "x"}];
    let (mut t, server) = app_answering("mongo-flow-select", found);
    t.type_str("db.c.drop()\nSELECT a, b\nFROM c\nWHERE b > 0;\ndb.c.drop()");
    t.plain(KeyCode::Up);
    t.plain(KeyCode::F(5));
    until_idle(&mut t);
    let rs = TestApp::result(&t.app).unwrap();
    let names: Vec<&str> = rs.columns().iter().map(|c| c.name.as_str()).collect();
    assert_eq!((names, rs.row_count()), (vec!["a", "b"], 2));
    let ops = server.ops();
    assert!(!ops.iter().any(|op| op.starts_with("drop")), "{ops:?}");
    let e = only_entry(&mut t);
    assert_eq!(e.sql, "SELECT a, b\nFROM c\nWHERE b > 0");
    assert_eq!(
        (e.kind, e.status, e.rows),
        (StatementKind::Select, RunStatus::Ok, Some(2))
    );
    // The grid copies what it shows.
    t.key(KeyCode::Down, KeyModifiers::ALT);
    t.key(KeyCode::Down, KeyModifiers::SHIFT);
    t.key(KeyCode::Right, KeyModifiers::SHIFT);
    t.take_osc();
    t.key(KeyCode::Char('Y'), KeyModifiers::SHIFT);
    assert!(matches!(t.app.modal(), Some(Modal::CopyAs(_))));
    t.plain(KeyCode::Right);
    t.plain(KeyCode::Right);
    t.plain(KeyCode::Enter);
    let out = t.app.take_terminal_output();
    let want =
        databasetui::clipboard::osc52_sequence("{\"a\":null,\"b\":1}\n{\"a\":\"x\",\"b\":2}\n")
            .unwrap();
    assert!(out.contains(&want), "{out:?}");
    // And exports it, but for the whole result, which would run the statement again.
    t.plain(KeyCode::Char('e'));
    let Some(Modal::Export(st)) = t.app.modal() else {
        panic!("{:?}", t.app.modal());
    };
    assert!(st.documents && st.validate().is_ok());
}

/// The cursor goes to what a translation refuses, wherever the statement is in the text.
#[test]
fn an_error_in_a_select_takes_the_cursor_there() {
    let (mut t, server) = app_answering("mongo-flow-select-error", vec![]);
    t.type_str("print('ação')\n\nSELECT 'é', a\nFROM c WHERE COUNT(*) > 1");
    let line = "FROM c WHERE COUNT(*) > 1";
    let want = |t: &TestApp| {
        let at = t.app.tabs().active().buffer.cursor();
        assert_eq!((at.line, at.col), (3, line.find("COUNT").unwrap()));
    };
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    until_idle(&mut t);
    let said = status(&t).expect("the error");
    assert!(said.contains("COUNT(*)"), "{said}");
    let place = trf(Msg::ErrorAt, &[("line", &4), ("col", &14), ("msg", &"")]);
    assert!(said.starts_with(&place), "{said}");
    // `Enter` on the entry of the Output goes there.
    t.pump_until("the entries", TIMEOUT, |a| a.output().entries.len() == 2);
    let e = t.app.output().entries[0].clone();
    assert_eq!(
        (e.status, e.kind),
        (RunStatus::Error, StatementKind::Select)
    );
    assert_eq!(e.error_pos, e.sql.find("COUNT"));
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    t.plain(KeyCode::F(4));
    t.plain(KeyCode::Enter);
    want(&t);
    let ops = server.ops();
    assert!(!ops.iter().any(|op| op.contains("test.c")), "{ops:?}");
}

/// The plan of a `SELECT` is the one of its `aggregate`; the history has the SQL.
#[test]
fn ctrl_e_and_alt_e_explain_a_select() {
    let host = "fake://mongo-flow-select-explain";
    let server = register_fake_docs(FakeDocs::new(host).explained(doc! {
        "queryPlanner": {"winningPlan": {"stage": "COLLSCAN"}},
        "ok": 1.0,
    }));
    let mut t = bound(&TOML.replace("fake://mongo-flow", host));
    let sql = "SELECT a FROM c WHERE a = 1";
    t.type_str(sql);
    for (i, key) in [KeyModifiers::CONTROL, KeyModifiers::ALT]
        .into_iter()
        .enumerate()
    {
        t.key(KeyCode::Char('e'), key);
        t.pump_until("the plan", TIMEOUT, |a| {
            a.tabs().active().running.is_none() && a.output().entries.len() > i
        });
        assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
        let e = t.app.output().entries[0].clone();
        assert_eq!((e.sql.as_str(), e.status), (sql, RunStatus::Ok));
        let (_, command) = server.commands().remove(i);
        let explained = command.get_document("explain").unwrap();
        assert_eq!(explained.get_str("aggregate").unwrap(), "c");
    }
    retype(&mut t, "INSERT INTO c (a) VALUES (1)");
    t.key(KeyCode::Char('e'), KeyModifiers::CONTROL);
    t.pump_until("the error", TIMEOUT, |a| a.output().entries.len() == 3);
    let said = status(&t).unwrap();
    assert!(said.contains("`insertOne`"), "{said}");
}

/// The notes that do not fit below the grid leave a sign, and the key that shows them all.
#[test]
fn the_notes_that_do_not_fit_are_a_key_away() {
    app_language();
    let (mut t, _) = app_answering("mongo-flow-select-five-notes", vec![]);
    let day = |c| format!("{c} = '2026-01-01'");
    let filter = ["a", "b", "d", "e", "f"].map(day).join(" OR ");
    run(&mut t, &format!("SELECT a FROM c WHERE {filter}"));
    let log = TestApp::result(&t.app).unwrap().log.clone();
    assert_eq!(log.len(), 5, "{log:?}");
    t.plain(KeyCode::F(3));
    let key = trf(Msg::ResultNotesMore, &[("key", &"t")]);
    let flat = |s: &str| s.replace(|c: char| c == '│' || c.is_whitespace(), "");
    // All of them have room.
    let screen = t.screen_sized(160, 50);
    assert!(flat(&screen).contains(&flat(&log[4])), "{screen}");
    assert!(!screen.contains(&key), "{screen}");
    let screen = without_timing(&t.screen_sized(80, 24));
    assert!(!flat(&screen).contains(&flat(&log[4])), "{screen}");
    insta::assert_snapshot!("select_five_notes_80x24", screen);
    // The key does what it says.
    t.plain(KeyCode::Char('t'));
    assert!(text_view(&t).is_some());
    let screen = t.screen_sized(160, 50);
    assert!(flat(&screen).contains(&flat(&log[4])), "{screen}");
}

/// A grid without rows has room to say why.
#[test]
fn the_notes_of_a_select_show_below_its_grid() {
    app_language();
    let (mut t, _) = app_answering("mongo-flow-select-notes", vec![]);
    let sql = "SELECT a FROM c WHERE a = '2026-01-01'";
    run(&mut t, sql);
    let notes = databasetui::mongo::sql::translate(sql).unwrap().notes;
    let note = notes[0].message();
    let rs = TestApp::result(&t.app).unwrap();
    assert_eq!(
        (rs.log.as_slice(), rs.row_count()),
        (&[note.clone()][..], 0)
    );
    // The columns still show: it is the grid, not the text.
    assert!(text_view(&t).is_none());
    let flat = |s: &str| s.replace(|c: char| c == '│' || c.is_whitespace(), "");
    for (w, h) in [(120, 30), (80, 24)] {
        let screen = t.screen_sized(w, h);
        assert!(flat(&screen).contains(&flat(&note)), "{note}\n{screen}");
    }
    t.plain(KeyCode::F(3));
    let screen = without_timing(&t.screen_sized(80, 24));
    insta::assert_snapshot!("select_note_80x24", screen);
    // What a script prints is in the text view, as always.
    retype(&mut t, "print('oi'), db.c.aggregate([])");
    t.plain(KeyCode::F(5));
    until_idle(&mut t);
    let screen = t.screen();
    assert!(!screen.lines().any(|l| l.contains("│oi ")), "{screen}");
}

/// Shows the generated JavaScript, from the palette.
fn show_javascript(t: &mut TestApp) {
    palette(t, tr(Msg::KeyShowJavaScript));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

/// Puts `text` in the active tab at once, as it is: nothing is typed for the person.
fn paste(t: &mut TestApp, text: &str) {
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.send(AppEvent::Input(Event::Paste(text.into())));
}

/// `F5` on the active tab, whichever it is, until the run ends.
fn run_shown(t: &mut TestApp) {
    t.plain(KeyCode::F(5));
    t.pump_until("the end of the run", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
    });
}

/// Whether `server` was asked only for the names of what it has, as every tab does.
fn only_listed(server: &FakeDocsServer) -> bool {
    server.ops().iter().all(|op| op.starts_with("list"))
}

/// Nothing opened, ran or changed: only the status bar said `said`.
fn only_said(t: &TestApp, said: &str) {
    assert_eq!(status(t).as_deref(), Some(said));
    assert_eq!(t.app.tabs().len(), 1, "{said}");
    assert_eq!(t.app.tabs().active().running, None, "{said}");
}

/// The palette has the command on a MongoDB tab only; a key for it says so on another one.
#[test]
fn only_a_mongo_tab_shows_generated_javascript() {
    let listed = |t: &mut TestApp| {
        t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
        t.type_str(tr(Msg::KeyShowJavaScript));
        let Some(Modal::Palette(p)) = t.app.modal() else {
            panic!("{:?}", t.app.modal());
        };
        let listed = p.matches.first() == Some(&Action::ShowJavaScript);
        t.plain(KeyCode::Esc);
        listed
    };
    assert!(listed(&mut app()));
    let keys = |s: &mut Settings| {
        let table: toml::Table = "[keys]\nshow_javascript = \"Ctrl+J\"".parse().unwrap();
        s.keys = databasetui::config::keys::KeySettings::from_value(&table["keys"]);
    };
    // With no connection, and on SQLite.
    let mut t = TestApp::with_settings(keys);
    assert!(!listed(&mut t));
    t.type_str("SELECT 1");
    for connected in [false, true] {
        if connected {
            t.pick_connection();
            assert!(!listed(&mut t));
        }
        t.key(KeyCode::Char('j'), KeyModifiers::CONTROL);
        only_said(&t, tr(Msg::JavaScriptMongoOnly));
    }
    let (_, server) = app_answering("mongo-flow-js-key", vec![]);
    let toml = TOML.replace("mongo-flow", "mongo-flow-js-key");
    let mut t = TestApp::with_toml_and_settings(&toml, keys);
    bind(&mut t);
    t.type_str("SELECT a FROM c");
    t.key(KeyCode::Char('j'), KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().len(), 2);
    assert!(server.cursor_requests().is_empty());
}

/// The JavaScript opens in a tab of its own, below the SQL in comments, on the connection and
/// the database of the `SELECT`. Nothing runs, and running it asks the server for the same.
#[test]
fn the_generated_javascript_opens_in_a_new_tab() {
    let found = || vec![doc! {"a": "x", "b": 2}, doc! {"a": "y", "b": 3}];
    let host = "fake://mongo-flow-js";
    let server = register_fake_docs(FakeDocs::new(host).answer_aggregate("loja", "c", found()));
    let mut t = bound(&TOML.replace("fake://mongo-flow", host));
    run(&mut t, "use loja");
    t.pump_until("the database", TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some("loja") && a.output().entries.len() == 1
    });
    let sql = "SELECT a, b -- the total\nFROM c\nWHERE b > 1 AND a LIKE '%x%'";
    paste(&mut t, &format!("db.c.drop();\n{sql};\ndb.c.drop()"));
    t.plain(KeyCode::Up);
    let before = t.app.tabs().active().buffer.text();
    show_javascript(&mut t);
    t.pump_for(Duration::from_millis(50));
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().iter().next().unwrap().buffer.text(), before);
    let js = databasetui::mongo::sql::translate(sql).unwrap().js;
    let want =
        format!("// SELECT a, b -- the total\n// FROM c\n// WHERE b > 1 AND a LIKE '%x%'\n{js}\n");
    let tab = t.app.tabs().active();
    assert_eq!(tab.buffer.text(), want);
    assert_eq!(
        (tab.connection_id.as_deref(), tab.database.as_deref()),
        (Some("m"), Some("loja"))
    );
    assert!(tab.session.is_none() && tab.running.is_none());
    assert!(tab.run_marks.is_none() && tab.results.is_empty());
    assert_eq!(t.app.focus(), Focus::Editor);
    assert_eq!(t.app.output().entries.len(), 1);
    assert!(server.cursor_requests().is_empty());
    // It is there in the next session, as any console.
    let mut t = t.restart(|_| {});
    let tab = t.app.tabs().active();
    assert_eq!(tab.buffer.text(), want);
    assert_eq!(tab.database.as_deref(), Some("loja"));
    // The two texts, each from its tab.
    let mut rows = Vec::new();
    for _ in 0..2 {
        run_shown(&mut t);
        let rs = TestApp::result(&t.app).unwrap();
        rows.push(rs.rows().to_vec());
        t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    }
    assert_eq!((rows[0].len(), &rows[0]), (2, &rows[1]));
    let asked = server.cursor_requests();
    assert_eq!((asked.len(), &asked[0]), (2, &asked[1]));
    assert!(!server.ops().iter().any(|op| op.starts_with("drop")));
}

/// A script that points `db` elsewhere moves its tab, as `use` does: the header, the tab of the
/// generated JavaScript and what each of the two reads agree.
#[test]
fn the_tab_follows_the_db_of_its_scripts() {
    let host = "fake://mongo-flow-js-db";
    let found = |of: &str| vec![doc! {"a": of}];
    let docs = FakeDocs::new(host).answer_aggregate("loja", "c", found("loja"));
    let server = register_fake_docs(docs.answer_aggregate("test", "c", found("test")));
    let mut t = bound(&TOML.replace("fake://mongo-flow", host));
    let at = |t: &mut TestApp, place: &str| t.screen().lines().any(|line| line.contains(place));
    run(&mut t, "db = db.getSiblingDB('loja')");
    t.pump_until("the database", TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some("loja")
    });
    assert!(at(&mut t, "/loja"), "{}", t.screen());
    // One that fails after it, or puts something else there, leaves the tab where `db` was.
    retype(&mut t, "db = db.getSiblingDB('test'), nothing.here");
    run_shown(&mut t);
    t.pump_until("the database after the error", TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some("test")
    });
    assert!(!at(&mut t, "/loja"), "{}", t.screen());
    retype(&mut t, "db = db.getSiblingDB('loja')");
    run_shown(&mut t);
    retype(&mut t, "db = 5");
    run_shown(&mut t);
    t.pump_for(Duration::from_millis(50));
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("loja"));
    retype(&mut t, "use loja");
    run_shown(&mut t);
    // The `SELECT` in its tab, then its JavaScript in the new one.
    retype(&mut t, "SELECT a FROM c");
    run_shown(&mut t);
    show_javascript(&mut t);
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("loja"));
    run_shown(&mut t);
    let asked = server.cursor_requests();
    assert_eq!((asked.len(), &asked[0]), (2, &asked[1]));
    assert!(matches!(&asked[0], CursorRequest::Aggregate { db, .. } if db == "loja"));
}

/// A tab on `test`, whose `c` has a document, and `docs` in `c` of `loja`.
fn two_databases(name: &str, docs: usize) -> (TestApp, FakeDocsServer) {
    let host = format!("fake://{name}");
    let docs = (0..docs as i32).map(|i| doc! {"_id": i}).collect();
    let server = register_fake_docs(
        FakeDocs::new(&host)
            .collection("test", "c", vec![doc! {"_id": 1}])
            .collection("loja", "c", docs)
            .hold_batch("loja", "held", 1),
    );
    (bound(&TOML.replace("fake://mongo-flow", &host)), server)
}

fn until_tab_on(t: &mut TestApp, name: &str) {
    t.pump_until(&format!("the tab on {name}"), TIMEOUT, |a| {
        a.tabs().active().database.as_deref() == Some(name)
    });
}

/// The script has ended when its first page shows: the tab is already where it left `db`, and
/// whoever chooses another database there writes to that one.
#[test]
fn a_database_chosen_with_pages_unread_is_the_one_written() {
    for (i, script) in [
        "(db = db.getSiblingDB('loja')).c.find()",
        "{ db = db.getSiblingDB('loja'); db.c.find() }",
    ]
    .into_iter()
    .enumerate()
    {
        let (mut t, server) = two_databases(&format!("mongo-flow-unread-{i}"), 1500);
        t.choose_database("test");
        t.type_str(script);
        t.plain(KeyCode::F(5));
        until_tab_on(&mut t, "loja");
        t.pump_until("the first page", TIMEOUT, |a| {
            TestApp::result_rows(a) == PAGE_SIZE
        });
        assert!(t.app.tabs().active().running.is_some(), "{script}");
        assert!(t.screen().contains("/loja"), "{}", t.screen());
        t.choose_database("test");
        retype(&mut t, "db.c.deleteMany({})");
        run_shown(&mut t);
        until_tab_on(&mut t, "test");
        let left = |db: &str| server.docs(db, "c").len();
        assert_eq!((left("test"), left("loja")), (0, 1500), "{script}");
    }
}

/// While a script runs nobody knows where it leaves `db`: a choice made meanwhile counts, even
/// of the database that the tab still shows.
#[test]
fn a_database_chosen_while_a_script_runs_is_the_one_written() {
    let (mut t, server) = two_databases("mongo-flow-choose-running", 3);
    t.choose_database("test");
    retype(
        &mut t,
        "(db = db.getSiblingDB('loja')).held.find().toArray()",
    );
    t.plain(KeyCode::F(5));
    let asked = server.clone();
    t.pump_until("the read that waits", TIMEOUT, |_| {
        asked.batches_asked("loja.held") > 0
    });
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("test"));
    t.choose_database("test");
    server.answer_batches();
    t.pump_until("the choice", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.running.is_none() && tab.use_pending().is_none()
    });
    until_tab_on(&mut t, "test");
    retype(&mut t, "db.c.deleteMany({})");
    run_shown(&mut t);
    let left = |db: &str| server.docs(db, "c").len();
    assert_eq!((left("test"), left("loja")), (0, 3));
}

/// The new console is on the database just chosen, where the tab is about to be.
#[test]
fn the_generated_javascript_goes_to_the_database_just_chosen() {
    let (mut t, server) = two_databases("mongo-flow-js-chosen", 3);
    t.choose_database("test");
    retype(&mut t, "db.getSiblingDB('loja').held.find().toArray()");
    t.plain(KeyCode::F(5));
    let asked = server.clone();
    t.pump_until("the read that waits", TIMEOUT, |_| {
        asked.batches_asked("loja.held") > 0
    });
    t.choose_database("loja");
    retype(&mut t, "SELECT a FROM c");
    show_javascript(&mut t);
    assert_eq!(t.app.tabs().len(), 2);
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("loja"));
    server.answer_batches();
}

/// `F5` right behind `F6`: the history names the database that the run went to, not the one the
/// session had yet to leave.
#[test]
fn the_history_names_the_database_just_chosen() {
    let (mut t, server) = two_databases("mongo-flow-choose-history", 1);
    t.choose_database("test");
    retype(&mut t, "db.c.countDocuments()");
    run_shown(&mut t);
    t.choose_database("loja");
    retype(&mut t, "db.c.deleteMany({})");
    assert_eq!(
        t.app.tabs().active().use_pending().map(String::as_str),
        Some("loja")
    );
    run_shown(&mut t);
    assert_eq!(server.docs("loja", "c").len(), 0);
    t.pump_until("both entries", TIMEOUT, |a| a.output().entries.len() == 2);
    let entries = &t.app.output().entries;
    let named = |sql: &str| {
        let e = entries.iter().find(|e| e.sql.contains(sql)).unwrap();
        e.database.clone().unwrap()
    };
    assert_eq!(
        (named("count"), named("delete")),
        ("test".into(), "loja".into())
    );
}

/// A script that moves: each statement has the database where it started.
#[test]
fn the_history_names_the_database_of_each_statement() {
    let (mut t, server) = two_databases("mongo-flow-history-each", 1);
    t.choose_database("test");
    retype(
        &mut t,
        "db.c.countDocuments();\nuse loja\ndb.c.insertOne({_id: 77})",
    );
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.plain(KeyCode::F(5));
    t.pump_until("the entries", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && a.output().entries.len() == 3
    });
    let has = |db: &str| {
        server
            .docs(db, "c")
            .iter()
            .any(|d| d.get_i32("_id").ok() == Some(77))
    };
    assert_eq!((has("test"), has("loja")), (false, true));
    let entries = &t.app.output().entries;
    let named = |sql: &str| {
        let e = entries.iter().find(|e| e.sql.contains(sql)).unwrap();
        e.database.clone().unwrap()
    };
    assert_eq!(
        [named("count"), named("use"), named("insert")],
        ["test", "test", "loja"]
    );
}

/// Choosing the database that the session is on says, asks and undoes nothing.
#[test]
fn a_database_chosen_again_changes_nothing() {
    let docs = FakeDocs::new("fake://mongo-flow-choose-again").replica_set();
    let (mut t, server) = tx_app(docs.collection("test", "c", vec![]), "production = true\n");
    t.choose_database("test");
    retype(&mut t, "db.c.insertOne({_id: 1})");
    run_to(&mut t, TxState::Open);
    let session = t.app.tabs().active().session.as_ref().map(|s| s.id);
    t.choose_database("test");
    assert!(t.app.tabs().active().use_pending().is_some());
    t.pump_until("the answer", TIMEOUT, |a| {
        a.tabs().active().use_pending().is_none()
    });
    let tab = t.app.tabs().active();
    assert_eq!(tab.session.as_ref().map(|s| s.id), session);
    assert_eq!(
        (tab.tx, tab.database.as_deref()),
        (TxState::Open, Some("test"))
    );
    assert_eq!(status(&t), None);
    let ends = |op: &String| op.starts_with("commit") || op.starts_with("abort");
    assert!(!server.ops().iter().any(ends), "{:?}", server.ops());
}

/// A question stops the script with `db` where it is then.
#[test]
fn a_question_finds_the_tab_on_the_db_of_the_script() {
    let (mut t, server) = production("mongo-flow-ask-db");
    let script = "{ db = db.getSiblingDB('loja'); db.c.drop(); db = db.getSiblingDB('fim') }";
    run_until_asked(&mut t, script, "loja.c.drop()");
    until_tab_on(&mut t, "loja");
    wait(&mut t, 1000);
    t.plain(KeyCode::Char('y'));
    until_idle(&mut t);
    until_tab_on(&mut t, "fim");
    assert_eq!(left(&server), "abc");
}

/// Production asks nothing, as nothing runs.
#[test]
fn production_shows_the_generated_javascript_too() {
    let (mut t, server) = production("mongo-flow-js-production");
    t.type_str("SELECT a FROM c");
    show_javascript(&mut t);
    assert_eq!(t.app.tabs().len(), 2);
    assert!(only_listed(&server), "{:?}", server.ops());
}

/// What is not a `SELECT` says what it is, and what is SQL never reads as JavaScript.
#[test]
fn what_is_not_a_select_has_no_javascript_to_show() {
    app_language();
    let (mut t, server) = app_answering("mongo-flow-js-already", vec![]);
    let already = |part: &str| trf(Msg::AlreadyJavaScript, &[("part", &part)]);
    show_javascript(&mut t);
    only_said(&t, tr(Msg::NoStatement));
    for (script, said) in [
        ("db.c.find()", already("db.c.find()")),
        (
            "/* a */ db.c.find(\n  {a: 1})",
            already("db.c.find( {a: 1})"),
        ),
        ("use loja", already("use loja")),
        ("show tables;", already("show tables")),
        // Meant as SQL: only what to write for it.
        ("SELECT(a) FROM c", tr(Msg::SqlSelectSpace).to_owned()),
        ("select", tr(Msg::SqlSelectAlone).to_owned()),
        (
            "TRUNCATE c",
            trf(Msg::SqlInsteadOfOther, &[("part", &"TRUNCATE")]),
        ),
        (
            "SHOW TABLES",
            trf(Msg::SqlShellCommand, &[("command", &"show tables")]),
        ),
    ] {
        paste(&mut t, script);
        show_javascript(&mut t);
        only_said(&t, &said);
    }
    assert!(only_listed(&server), "{:?}", server.ops());
}

/// An error of the translation is the one of running it, place included.
#[test]
fn an_error_shows_as_when_the_select_runs() {
    for (i, script) in [
        "print('ação')\n\nSELECT 'é', a\nFROM c WHERE COUNT(*) > 1",
        "/* é */ SELECT a FROM c WHERE b = NULL",
        "SELECT a\nFROM c\nWHERE",
        "-- é\nINSERT INTO c (a) VALUES (1)",
        "WITH x AS (SELECT 1) SELECT a FROM x",
    ]
    .into_iter()
    .enumerate()
    {
        let (mut t, _) = app_answering(&format!("mongo-flow-js-error-{i}"), vec![]);
        paste(&mut t, script);
        show_javascript(&mut t);
        let said = status(&t).expect("the error");
        only_said(&t, &said);
        run_shown(&mut t);
        assert_eq!(status(&t).as_deref(), Some(&*said), "{script}");
        let place = tr(Msg::ErrorAt).split_once('{').unwrap().0;
        assert!(said.starts_with(place), "{said}");
    }
}

/// With a selection, every `SELECT` of it, in order; another statement there stops it all.
#[test]
fn every_select_of_the_selection_is_shown() {
    let (mut t, server) = app_answering("mongo-flow-js-selection", vec![]);
    paste(&mut t, "SELECT a FROM c;\n\n-- b\nSELECT b\nFROM c");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    show_javascript(&mut t);
    let js = |sql| databasetui::mongo::sql::translate(sql).unwrap().js;
    let text = t.app.tabs().active().buffer.text();
    let want = format!(
        "// SELECT a FROM c\n{}\n\n// SELECT b\n// FROM c\n{}\n",
        js("SELECT a FROM c"),
        js("SELECT b\nFROM c")
    );
    assert_eq!(text, want);
    // Each one is a statement.
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    run_shown(&mut t);
    assert_eq!(server.cursor_requests().len(), 2, "{:?}", status(&t));

    let (mut t, _) = app_answering("mongo-flow-js-selection-mixed", vec![]);
    paste(&mut t, "SELECT a FROM c;\nuse loja\nSELECT b FROM c");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    show_javascript(&mut t);
    only_said(&t, &trf(Msg::AlreadyJavaScript, &[("part", &"use loja")]));
}

/// What ends a line in JavaScript ends the comment there, so nothing of the SQL is code.
#[test]
fn no_line_break_of_the_sql_leaves_the_comment() {
    let (mut t, server) = app_answering("mongo-flow-js-breaks", vec![]);
    let sql = ["\n", "\r", "\r\n", "\u{2028}", "\u{2029}"]
        .map(|end| format!("a <> 'x{end}db.c.drop() //'"))
        .join(" AND ");
    paste(&mut t, &format!("SELECT a FROM c WHERE {sql}"));
    show_javascript(&mut t);
    assert_eq!(t.app.tabs().len(), 2, "{:?}", status(&t));
    let text = t.app.tabs().active().buffer.text();
    assert_eq!(text.matches("// db.c.drop() //'").count(), 5, "{text}");
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    run_shown(&mut t);
    assert_eq!(server.cursor_requests().len(), 1, "{:?}", status(&t));
    let ops = server.ops();
    assert!(!ops.iter().any(|op| op.starts_with("drop")), "{ops:?}");
}

#[test]
fn generated_javascript_snapshot() {
    app_language();
    let (mut t, _) = app_answering("mongo-flow-js-snapshot", vec![]);
    paste(
        &mut t,
        "SELECT uf, COUNT(*) AS n\nFROM c\nWHERE total > 10\nGROUP BY uf\nORDER BY n DESC",
    );
    show_javascript(&mut t);
    let screen = without_timing(&t.screen_sized(80, 24));
    insta::assert_snapshot!("generated_javascript_80x24", screen);
}
