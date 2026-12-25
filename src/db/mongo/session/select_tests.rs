//! A `SELECT` in a session: it goes the way of a typed `aggregate`, with its own columns,
//! errors and notes.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bson::doc;

use super::*;
use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer};
use crate::db::types::Value;
use crate::db::{open_agent_session, open_session, ConnectContext};
use crate::mongo::sql::{translate, Note, SqlErrorKind};
use crate::secrets::{MemorySecretStore, Secrets};
use crate::ssh::{SshEnv, Tunnels};

/// How a session opens.
#[derive(Default, Clone, Copy)]
struct As {
    read_only: bool,
    attended: bool,
    agent: bool,
    production: bool,
}

async fn open_as(host: &str, how: As) -> Box<dyn Session> {
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
    let ctx = ConnectContext {
        attended: how.attended,
        ..ConnectContext::headless(secrets, Tunnels::new(env))
    };
    let mut cfg = fake_mongo_config(host);
    cfg.production = how.production;
    let timeout = Duration::from_secs(10);
    let opened = match how.agent {
        true => open_agent_session(&cfg, None, &ctx, timeout, how.read_only).await,
        false => open_session(&cfg, None, &ctx, timeout, how.read_only).await,
    };
    opened.unwrap()
}

async fn open(host: &str) -> Box<dyn Session> {
    open_as(host, As::default()).await
}

/// What a statement sent, in order: `columns a, b`, `rows 2`, `log …`.
#[derive(Default, Debug)]
struct Sent {
    order: Vec<String>,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    log: Vec<String>,
}

/// Runs `text`; any question it asks fails the test.
async fn run(s: &mut Box<dyn Session>, text: &str) -> (Sent, Result<ExecSummary, DbError>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let collect = tokio::spawn(async move {
        let mut sent = Sent::default();
        while let Some(msg) = rx.recv().await {
            let line = match msg {
                SinkMsg::Columns(all) | SinkMsg::MoreColumns(all) => {
                    let names: Vec<String> = all.into_iter().map(|c| c.name).collect();
                    sent.columns.extend(names.clone());
                    format!("columns {}", names.join(", "))
                }
                SinkMsg::Rows(rows) => {
                    let line = format!("rows {}", rows.len());
                    sent.rows.extend(rows);
                    line
                }
                SinkMsg::Log(line) => {
                    sent.log.push(line.clone());
                    format!("log {line}")
                }
                SinkMsg::Confirm(q) => panic!("asked: {}", q.detail),
                SinkMsg::Wrote(kind) => format!("wrote {kind:?}"),
                SinkMsg::Database(name) => format!("database {name}"),
            };
            sent.order.push(line);
        }
        sent
    });
    let ended = s.execute(text, tx).await;
    (collect.await.unwrap(), ended)
}

/// Runs `text`, which has to end well.
async fn runs(s: &mut Box<dyn Session>, text: &str) -> Sent {
    let (sent, ended) = run(s, text).await;
    assert_eq!(ended.map(|s| s.kind), Ok(StatementKind::Select), "{text}");
    sent
}

/// The message and the position of the query error `ended` is.
fn error<T: std::fmt::Debug>(ended: Result<T, DbError>) -> (String, Option<usize>) {
    match ended {
        Err(DbError::Query { message, position }) => (message, position),
        other => panic!("{other:?}"),
    }
}

/// The database, the collection and the pipeline of the last cursor `server` opened.
fn last(server: &FakeDocsServer) -> (String, String, Vec<Document>) {
    match server.cursor_requests().pop() {
        Some(CursorRequest::Aggregate {
            db,
            coll: Some(coll),
            pipeline,
            options,
            ..
        }) => {
            assert_eq!(options, doc! {});
            (db, coll, pipeline)
        }
        other => panic!("{other:?}"),
    }
}

/// A server at `host` where every `aggregate` on `test.c` gives `docs`.
fn answering(host: &str, docs: Vec<Document>) -> FakeDocsServer {
    register_fake_docs(FakeDocs::new(host).answer_aggregate("test", "c", docs))
}

fn note_of(sql: &str) -> String {
    let notes: Vec<String> = translate(sql)
        .unwrap()
        .notes
        .iter()
        .map(Note::message)
        .collect();
    assert_eq!(notes.len(), 1, "{sql}");
    notes[0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_is_an_aggregate() {
    let host = "fake://select-aggregate";
    let server = answering(host, vec![doc! {"b": 2, "a": "x"}]);
    let mut s = open(host).await;
    let sent = runs(
        &mut s,
        "SELECT a, b FROM c WHERE uf = 'SP' ORDER BY b LIMIT 3",
    )
    .await;
    assert_eq!(sent.order, ["columns a, b", "rows 1"]);
    assert_eq!(sent.rows, [[Value::Text("x".into()), Value::Int(2)]]);
    let pipeline = vec![
        doc! {"$match": {"uf": "SP"}},
        doc! {"$sort": {"b": 1}},
        doc! {"$limit": 3},
        doc! {"$project": {"_id": 0, "a": 1, "b": 1}},
    ];
    assert_eq!(last(&server), ("test".into(), "c".into(), pipeline));
    assert_eq!(server.ops()[0], "aggregate test.c");
}

/// With what the agent sends: the whole text, comments and `;` included.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_between_comments_and_a_semicolon() {
    let host = "fake://select-comments";
    let server = answering(host, vec![doc! {"a": 1}]);
    let mut s = open(host).await;
    for text in [
        "// é a = 1;\n-- b\nSELECT a FROM c;",
        "  SELECT a FROM c ;  \n// fim\n",
        "/* x */ select a from c",
        ";; -- b\n ; /* c */ ;SELECT a FROM c",
        "\u{feff}SELECT a FROM c",
        "\u{feff}// b\nSELECT a FROM c",
    ] {
        assert_eq!(runs(&mut s, text).await.columns, ["a"], "{text}");
        assert_eq!(last(&server).1, "c");
    }
    let text = "// é\nSELECT a FROM c WHERE a = ;\n";
    let (_, position) = error(run(&mut s, text).await.1);
    // Where the statement ends.
    assert_eq!(position, text.find(" ;"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_variables_of_the_session_stay() {
    let host = "fake://select-variables";
    let server = answering(host, vec![doc! {"a": 1}]);
    let mut s = open(host).await;
    // Every name that the generated text has, a parameter of its own or a column.
    let mine = "const x = 1; const c = 2; let a = 3; var self = 4; \
                ObjectId = 5; ISODate = 6; NumberLong = 7; UUID = 8; Date = 9; undefined";
    let names = "Object.getOwnPropertyNames(globalThis).sort().join()";
    assert!(run(&mut s, mine).await.1.is_ok());
    let before = runs(&mut s, names).await.rows;
    let id = "65f0a1b2c3d4e5f6a7b8c9d0";
    let uuid = "12345678-1234-1234-1234-123456789012";
    let sql = format!(
        "SELECT a FROM c WHERE i = ObjectId('{id}') AND d > DATE '2026-01-01' \
         AND u = UUID('{uuid}') AND n = 9007199254740993 AND m < NOW()"
    );
    runs(&mut s, &sql).await;
    let filter = format!("{:?}", last(&server).2[0]);
    assert!(filter.contains(id), "{filter}");
    assert!(filter.contains("9007199254740993"), "{filter}");
    let after = runs(&mut s, names).await.rows;
    assert_eq!(before, after);
    let all = "[x, c, a, self, ObjectId, ISODate, NumberLong, UUID, Date].join()";
    let read = runs(&mut s, all).await.rows;
    assert_eq!(read, [[Value::Text("1,2,3,4,5,6,7,8,9".into())]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_columns_are_those_of_the_select() {
    let host = "fake://select-columns";
    let docs = (0..150)
        .map(|i| match i {
            // The first ones lack the first column.
            0..120 => doc! {"b": i},
            _ => doc! {"b": i, "a": "x"},
        })
        .collect();
    answering(host, docs);
    let mut s = open(host).await;
    let sent = runs(&mut s, "SELECT a, b, x AS nada FROM c").await;
    assert_eq!(sent.order, ["columns a, b, nada", "rows 100", "rows 50"]);
    assert_eq!(sent.rows[0], [Value::Null, Value::Int(0), Value::Null]);
    let last = [Value::Text("x".into()), Value::Int(149), Value::Null];
    assert_eq!(sent.rows[149], last);
    // Nothing found: the same columns.
    let host = "fake://select-columns-empty";
    answering(host, vec![]);
    let mut s = open(host).await;
    let sent = runs(&mut s, "SELECT b, _id, a + 1 FROM c").await;
    assert_eq!(sent.order, ["columns b, _id, a + 1"]);
    let sent = runs(&mut s, "SELECT * FROM c").await;
    assert_eq!(sent.order, ["columns _id"]);
}

/// Only the documents know the columns of a `*`: a field that one lacks is missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_star_has_the_columns_of_the_documents() {
    let host = "fake://select-star";
    let docs = vec![doc! {"b": 1, "_id": 1}, doc! {"_id": 2, "a": 2}];
    answering(host, docs);
    let mut s = open(host).await;
    let sent = runs(&mut s, "SELECT * FROM c").await;
    assert_eq!(sent.columns, ["_id", "b", "a"]);
    assert_eq!(sent.rows[0][2], Value::Missing);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_notes_are_for_a_select_that_finds_nothing() {
    let sql = "SELECT a FROM c WHERE a = '2026-01-01'";
    let note = note_of(sql);
    let host = "fake://select-notes-none";
    answering(host, vec![]);
    let mut s = open(host).await;
    let sent = runs(&mut s, sql).await;
    assert_eq!(sent.order, ["columns a".into(), format!("log {note}")]);
    let sent = runs(&mut s, "SELECT * FROM c WHERE a = '2026-01-01'").await;
    assert_eq!(sent.order, ["columns _id".into(), format!("log {note}")]);
    // Nothing to say.
    assert!(runs(&mut s, "SELECT a FROM c").await.log.is_empty());
    let host = "fake://select-notes-some";
    answering(host, vec![doc! {"a": "2026-01-01"}]);
    let mut s = open(host).await;
    assert!(runs(&mut s, sql).await.log.is_empty());
}

/// Where a row proves nothing, it may be a wrong one: the note is there too.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_that_goes_with_rows() {
    let host = "fake://select-notes-with-rows";
    answering(host, vec![doc! {"n": 14}]);
    let mut s = open(host).await;
    for sql in [
        "SELECT COUNT(*) AS n FROM c WHERE uf = 'SP' OR uf = \"RJ\"",
        "SELECT SUM(CASE WHEN d >= '2026-06-01' THEN 1 ELSE 0 END) AS n FROM c",
    ] {
        let note = note_of(sql);
        let sent = runs(&mut s, sql).await;
        assert_eq!(
            sent.order,
            ["columns n".into(), "rows 1".into(), format!("log {note}")]
        );
    }
}

/// The row of an aggregate is there with nothing found: only its values tell.
#[tokio::test(flavor = "multi_thread")]
async fn the_notes_of_a_select_with_one_row() {
    for (i, (columns, doc, is_nothing)) in [
        ("COUNT(*) AS n", doc! {"n": 0}, true),
        ("COUNT(*) AS n", doc! {"n": 3}, false),
        ("MAX(b) AS m", doc! {"m": null}, true),
        ("MAX(b) AS m", doc! {}, true),
        // The greatest of what was found.
        ("MAX(b) AS m", doc! {"m": 0}, false),
        ("SUM(b) AS s, COUNT(*) AS n", doc! {"s": 0, "n": 2}, false),
        ("SUM(b) AS s, AVG(b) AS m", doc! {"s": 0, "m": null}, true),
        ("ROUND(AVG(b), 2) AS m", doc! {"m": 1.5}, false),
        ("ROUND(AVG(b), 2) AS m", doc! {"m": null}, true),
        ("'x' AS k, COUNT(*) AS n", doc! {"k": "x", "n": 0}, true),
        ("SUM(b) / 100 AS m", doc! {"m": 0.0}, true),
        ("SUM(b) / 100 AS m", doc! {"m": 0.5}, false),
        ("COUNT(*) / 2 AS m", doc! {"m": 1.5}, false),
        ("SUM(b) % 7 AS m", doc! {"m": 0}, true),
        ("SUM(b) % 7 AS m", doc! {"m": 3}, false),
        // No column tells, so nothing is said.
        ("COALESCE(MAX(b), 7) AS m", doc! {"m": 7}, false),
        ("SUM(b) / COUNT(*) AS m", doc! {"m": 2.5}, false),
        ("SUM(b) / COUNT(*) AS m", doc! {"m": null}, false),
        ("ROUND(SUM(b) / COUNT(*), 2) AS m", doc! {"m": 2.5}, false),
        ("COUNT(*) + 1 AS m", doc! {"m": 4}, false),
        ("CAST(COUNT(*) AS TEXT) AS m", doc! {"m": "3"}, false),
        (
            "CASE WHEN COUNT(*) > 0 THEN 'y' ELSE 'n' END AS m",
            doc! {"m": "y"},
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let host = format!("fake://select-notes-row-{i}");
        answering(&host, vec![doc.clone()]);
        let mut s = open(&host).await;
        let sql = format!("SELECT {columns} FROM c WHERE a = '2026-01-01'");
        let note = note_of(&sql);
        let sent = runs(&mut s, &sql).await;
        assert_eq!(sent.rows.len(), 1);
        let want: &[String] = if is_nothing { &[note] } else { &[] };
        assert_eq!(sent.log, want, "{sql}: {doc}");
        // After the row.
        assert!(sent.order[1].starts_with("rows"), "{:?}", sent.order);
    }
}

/// Each statement of SQL that is not run, and what its message names.
const OTHERS: &[(&str, &str, &str)] = &[
    ("INSERT INTO c (a) VALUES (1)", "INSERT", "`insertOne`"),
    ("UPDATE c SET a = 1", "UPDATE", "`updateMany`"),
    ("DELETE FROM c WHERE a = 1", "DELETE", "`deleteMany`"),
    ("CREATE TABLE c (a INT)", "CREATE", "`db.createCollection`"),
    ("DROP TABLE c", "DROP", "`drop`"),
    ("ALTER TABLE c ADD b INT", "ALTER", "`updateMany`"),
    ("TRUNCATE TABLE c", "TRUNCATE", "`deleteMany({})`"),
    ("EXPLAIN SELECT a FROM c", "EXPLAIN", "`explain`"),
];

#[tokio::test(flavor = "multi_thread")]
async fn other_statements_of_sql_say_what_to_use() {
    let host = "fake://select-others";
    let server = register_fake_docs(FakeDocs::new(host));
    let mut s = open(host).await;
    for (sql, word, instead) in OTHERS {
        // The comment above is no part of the statement; the one on its line is.
        for text in [format!("-- é\n{sql};"), format!("/* é */ {sql}")] {
            let (message, position) = error(run(&mut s, &text).await.1);
            assert_eq!(message, SqlErrorKind::OtherStatement(word).message());
            assert!(message.starts_with(&format!("`{word}")), "{message}");
            assert!(message.contains(instead), "{message}");
            assert_eq!(position, text.find(sql), "{text}");
            for analyze in [false, true] {
                let explained = s.explain(&text, analyze).await;
                assert_eq!(error(explained), (message.clone(), position), "{text}");
            }
        }
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_that_is_refused_sends_nothing() {
    let host = "fake://select-refused";
    let server = answering(host, vec![]);
    let mut s = open(host).await;
    let sql = "SELECT 'é', a FROM c WHERE COUNT(*) > 1";
    let refused = translate(sql).unwrap_err();
    let want = (refused.message(), sql.find("COUNT"));
    let (sent, ended) = run(&mut s, sql).await;
    assert_eq!(error(ended), want);
    assert!(sent.order.is_empty(), "{:?}", sent.order);
    assert_eq!(error(s.explain(sql, false).await), want);
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

/// A read: a read-only session, the agent and a production tab run it, and ask nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_is_a_read() {
    let host = "fake://select-read";
    let docs = FakeDocs::new(host).replica_set();
    register_fake_docs(docs.answer_aggregate("test", "c", vec![doc! {"a": 1}]));
    for (read_only, attended, agent, production) in [
        (true, false, false, false),
        (true, false, true, true),
        (false, false, true, false),
        (false, false, true, true),
        (false, true, false, true),
    ] {
        let how = As {
            read_only,
            attended,
            agent,
            production,
        };
        let mut s = open_as(host, how).await;
        let sent = runs(&mut s, "SELECT a FROM c").await;
        assert_eq!(sent.rows, [[Value::Int(1)]]);
        assert_eq!(s.write_counts(), WriteCounts::default());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_reads_in_the_open_transaction() {
    let host = "fake://select-tx";
    let docs = FakeDocs::new(host).replica_set();
    let server = register_fake_docs(docs.answer_aggregate("test", "c", vec![doc! {"a": 1}]));
    let tab = As {
        attended: true,
        ..As::default()
    };
    let mut s = open_as(host, tab).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    // As a typed read, it does not open one in a tab.
    runs(&mut s, "SELECT a FROM c").await;
    assert_eq!(s.tx_state(), TxState::Idle);
    assert!(run(&mut s, "db.c.insertOne({a: 1})").await.1.is_ok());
    let typed = {
        let before = server.ops().len();
        runs(&mut s, "db.c.aggregate([])").await;
        server.ops().split_off(before)
    };
    let before = server.ops().len();
    runs(&mut s, "SELECT a FROM c").await;
    assert_eq!(server.ops().split_off(before), typed);
    assert_eq!(s.tx_state(), TxState::Open);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_reads_the_database_of_the_session() {
    let host = "fake://select-use";
    let docs = FakeDocs::new(host).answer_aggregate("loja", "c", vec![]);
    let server = register_fake_docs(docs.answer_aggregate("outra", "c", vec![]));
    let mut s = open(host).await;
    assert!(run(&mut s, "use loja").await.1.is_ok());
    runs(&mut s, "SELECT a FROM c").await;
    assert_eq!(last(&server).0, "loja");
    // As the shell's own way to change it.
    let other = "db = db.getSiblingDB('outra'); undefined";
    assert!(run(&mut s, other).await.1.is_ok());
    runs(&mut s, "SELECT a FROM c").await;
    assert_eq!(last(&server).0, "outra");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_is_cancelled() {
    let host = "fake://select-cancel";
    let docs = FakeDocs::new(host).hold_reads();
    let server = register_fake_docs(docs.answer_aggregate("test", "c", vec![doc! {"a": 1}]));
    let mut s = open(host).await;
    let cancel = s.cancel_handle();
    let ops = server.clone();
    let canceller = tokio::spawn(async move {
        for _ in 0..1000 {
            if !ops.ops().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel().await.unwrap();
    });
    let (_, ended) = run(&mut s, "SELECT a FROM c").await;
    canceller.await.unwrap();
    assert_eq!(ended.unwrap_err(), DbError::Cancelled);
    assert_eq!(server.killed().len(), 1);
}

/// The server's own words, which say what is wrong in the data or in a function.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_of_the_server_is_kept() {
    let host = "fake://select-server-error";
    let refused = DbError::Query {
        message: "$toLower requires a string (Code 16007)".into(),
        position: None,
    };
    register_fake_docs(FakeDocs::new(host).reject_aggregate("test", "c", refused.clone()));
    let mut s = open(host).await;
    let (_, ended) = run(&mut s, "SELECT LOWER(a) FROM c").await;
    assert_eq!(ended.unwrap_err(), refused);
}

/// What the engine says of the generated text is about a text nobody wrote.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_of_the_engine_has_no_position() {
    let host = "fake://select-engine-error";
    let server = answering(host, vec![]);
    let mut s = open(host).await;
    let not_run = |error: &str| trf(Msg::SqlNotRun, &[("error", &error)]);
    // A script can still take the shell's `db` away, as from a typed aggregate.
    assert!(run(&mut s, "db = {c: 1}; undefined").await.1.is_ok());
    let sql = "SELECT a FROM c";
    let (message, position) = error(run(&mut s, sql).await.1);
    let start = not_run("");
    assert!(message.starts_with(&start), "{message}");
    assert!(message.contains("TypeError"), "{message}");
    assert_eq!(position, None);
    assert_eq!(error(s.explain(sql, false).await), (message, None));
    let fake = "db = {c: {aggregate: () => [{a: 1}]}}; undefined";
    assert!(run(&mut s, fake).await.1.is_ok());
    let replaced = not_run(tr(Msg::SqlDbReplaced));
    let (sent, ended) = run(&mut s, sql).await;
    assert_eq!(error(ended), (replaced.clone(), None));
    assert!(sent.order.is_empty());
    assert_eq!(error(s.explain(sql, false).await), (replaced, None));
    assert!(server.ops().is_empty());
}

/// `select` alone on its line is a name of JavaScript: the error says how to write SQL.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_alone_has_a_hint() {
    let host = "fake://select-alone";
    register_fake_docs(FakeDocs::new(host));
    let mut s = open(host).await;
    for (script, name) in [
        ("SELECT", "SELECT"),
        ("select;", "select"),
        ("  Select + 1", "Select"),
        ("print(1), select", "select"),
    ] {
        let engine = format!("ReferenceError: {name} is not defined");
        let hint = format!("{engine}. {}", tr(Msg::SqlSelectAlone));
        let (message, position) = error(run(&mut s, script).await.1);
        assert_eq!(message, hint, "{script}");
        assert_eq!(position, script.find(name), "{script}");
        assert_eq!(error(s.explain(script, false).await), (message, position));
    }
    for script in ["selected", "throw new Error('select is not defined')"] {
        let (message, _) = error(run(&mut s, script).await.1);
        assert!(message.ends_with("is not defined"), "{message}");
    }
    // A name of the person's.
    let own = "var select = 5; select";
    assert_eq!(runs(&mut s, own).await.rows, [[Value::Int(5)]]);
}

/// SQL that the splitter reads as JavaScript: the engine's error is about the syntax.
#[tokio::test(flavor = "multi_thread")]
async fn sql_that_is_bad_javascript_has_a_hint() {
    let host = "fake://select-syntax";
    let server = register_fake_docs(FakeDocs::new(host));
    let mut s = open(host).await;
    let engine = "SyntaxError: expecting ';'";
    let star = "SyntaxError: unexpected token in expression: '*'";
    for (script, engine) in [
        ("SELECT(a) FROM b", engine),
        ("/* é */ select(COUNT(*)) from c", star),
        ("SELECT*FROM c", engine),
        ("Select\"a\"FROM c", engine),
    ] {
        let (message, position) = error(run(&mut s, script).await.1);
        let hint = format!("{engine}. {}", tr(Msg::SqlSelectSpace));
        assert_eq!(message, hint, "{script}");
        assert!(position.is_some(), "{script}");
        assert_eq!(error(s.explain(script, false).await), (message, position));
    }
    for (script, word) in [
        ("TRUNCATE c", "TRUNCATE"),
        ("create unique index i ON c (a)", "CREATE"),
        ("ALTER VIEW v AS x", "ALTER"),
        ("/* é */ DROP /* x */ INDEX i", "DROP"),
        ("SHOW CREATE TABLE c", "SHOW"),
        ("EXPLAIN ANALYZE SELECT a FROM c", "EXPLAIN"),
        ("INSERT IGNORE INTO c VALUES (1)", "INSERT"),
        ("GRANT ALL ON c", "GRANT"),
        ("Revoke ALL ON c", "REVOKE"),
    ] {
        let (message, position) = error(run(&mut s, script).await.1);
        let hint = trf(Msg::SqlInsteadOfOther, &[("part", &word)]);
        assert_eq!(message, format!("{engine}. {hint}"), "{script}");
        assert!(position.is_some(), "{script}");
        assert_eq!(error(s.explain(script, false).await), (message, position));
    }
    // JavaScript, or what may be: the engine's message as it is.
    for (script, want) in [
        ("db.c.find({a: 1)", "SyntaxError: Unexpected token ')'"),
        (
            "let a = ;",
            "SyntaxError: unexpected token in expression: ';'",
        ),
        ("x SELECT(a)", "SyntaxError: expecting ';'"),
        ("selected x", "SyntaxError: expecting ';'"),
        (
            "select = = 1",
            "SyntaxError: unexpected token in expression: '='",
        ),
        ("select in o p", "SyntaxError: expecting ';'"),
        ("create(a b)", "SyntaxError: Unexpected identifier 'b'"),
        (
            "drop = = 1",
            "SyntaxError: unexpected token in expression: '='",
        ),
        ("show in o p", "SyntaxError: expecting ';'"),
        // Commands of mongosh.
        ("show users", "SyntaxError: expecting ';'"),
        ("show profile", "SyntaxError: expecting ';'"),
        ("show log global", "SyntaxError: expecting ';'"),
        ("grant 1", "SyntaxError: expecting ';'"),
        ("delete a.b c", "SyntaxError: expecting ';'"),
        ("DELETE c WHERE a = 1", "SyntaxError: expecting ';'"),
        ("create", "ReferenceError: create is not defined"),
        ("throw new Error('SELECT')", "Error: SELECT"),
    ] {
        let (message, _) = error(run(&mut s, script).await.1);
        assert_eq!(message, want, "{script}");
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

/// SQL of other databases, and parts of a `SELECT` cut by a blank line.
#[tokio::test(flavor = "multi_thread")]
async fn sql_that_is_not_a_select_says_what_to_write() {
    let host = "fake://select-other-sql";
    let server = register_fake_docs(FakeDocs::new(host));
    let mut s = open(host).await;
    let part = |msg, part: &str| trf(msg, &[("part", &part)]);
    let command = |command: &str| trf(Msg::SqlShellCommand, &[("command", &command)]);
    for (script, hint) in [
        ("WHERE _id > 38", part(Msg::SqlAfterBlankLine, "WHERE")),
        ("from c", part(Msg::SqlAfterBlankLine, "FROM")),
        ("ORDER BY a", part(Msg::SqlAfterBlankLine, "ORDER")),
        ("LIMIT 5", part(Msg::SqlAfterBlankLine, "LIMIT")),
        ("AND a = 1", part(Msg::SqlAfterBlankLine, "AND")),
        (
            "LEFT JOIN d ON d.a = c.a",
            part(Msg::SqlAfterBlankLine, "LEFT"),
        ),
        (
            "SELECT\u{a0}a FROM c",
            SqlErrorKind::OddCharacter("SELECT".into(), '\u{a0}').message(),
        ),
        ("SHOW TABLES;", command("show tables")),
        ("USE Loja;", command("use Loja")),
        ("DESCRIBE c", part(Msg::SqlInsteadOfDescribe, "DESCRIBE")),
        ("desc c", part(Msg::SqlInsteadOfDescribe, "DESC")),
        (
            "show columns from c",
            part(Msg::SqlInsteadOfDescribe, "SHOW"),
        ),
        ("SHOW INDEX FROM c", part(Msg::SqlInsteadOfIndexes, "SHOW")),
        (
            "SHOW /* x */ Indexes FROM c",
            part(Msg::SqlInsteadOfIndexes, "SHOW"),
        ),
        ("START TRANSACTION", part(Msg::SqlInsteadOfOther, "START")),
        ("CALL p()", part(Msg::SqlInsteadOfOther, "CALL")),
        (
            "REPLACE INTO c VALUES (1)",
            part(Msg::SqlInsteadOfOther, "REPLACE"),
        ),
        ("SELEC * FROM c", part(Msg::SqlInsteadOfOther, "SELEC")),
        ("SELCET a FROM c", part(Msg::SqlInsteadOfOther, "SELCET")),
        ("(SELECT a FROM c)", tr(Msg::SqlParentheses).to_owned()),
        (
            "# note\nSELECT a FROM c",
            tr(Msg::SqlHashComment).to_owned(),
        ),
    ] {
        let (message, position) = error(run(&mut s, script).await.1);
        assert!(message.starts_with("SyntaxError: "), "{script}: {message}");
        assert!(
            message.ends_with(&format!(". {hint}")),
            "{script}: {message}"
        );
        assert_eq!(error(s.explain(script, false).await), (message, position));
    }
    // JavaScript, or what may be.
    for script in [
        "selector x",
        "from = = 1",
        "desc 1",
        "start(a b)",
        "(a b)",
        "use(a b)",
    ] {
        let (message, _) = error(run(&mut s, script).await.1);
        let engine = message.split_once(". ").is_none();
        assert!(engine && message.starts_with("SyntaxError: "), "{message}");
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

/// The server's error for a number where a text goes, by its code and not by what it says.
#[tokio::test(flavor = "multi_thread")]
async fn a_function_of_texts_says_to_cast() {
    let boom = || DbError::Query {
        message: "boom".into(),
        position: None,
    };
    for (code, want) in [
        (Some(16702), format!("boom. {}", tr(Msg::SqlOnlyTexts))),
        (Some(2), "boom".to_owned()),
        (None, "boom".to_owned()),
    ] {
        let host = format!("fake://select-code-{}", code.unwrap_or_default());
        let mut docs = FakeDocs::new(&host).fail_aggregate("test", "c", boom());
        if let Some(code) = code {
            docs = docs.cursor_error_code(code);
        }
        register_fake_docs(docs);
        let mut s = open(&host).await;
        let (message, _) = error(run(&mut s, "SELECT * FROM c").await.1);
        assert_eq!(message, want);
        // Not for JavaScript, where nothing is a `CONCAT`.
        let (message, _) = error(run(&mut s, "db.c.aggregate([])").await.1);
        assert_eq!(message, "boom");
    }
}

/// A `SELECT` in a transaction that failed is not sent: the code of an earlier cursor is not its.
#[tokio::test(flavor = "multi_thread")]
async fn the_code_of_an_earlier_error_gives_no_hint() {
    let host = "fake://select-old-code";
    let boom = DbError::Query {
        message: "boom".into(),
        position: None,
    };
    let docs = FakeDocs::new(host).replica_set();
    let docs = docs.fail_aggregate("test", "c", boom);
    register_fake_docs(docs.cursor_error_code(16702));
    for before in ["SELECT LENGTH(n) FROM c", "db.c.aggregate([])"] {
        let tab = As {
            attended: true,
            ..As::default()
        };
        let mut s = open_as(host, tab).await;
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let (message, _) = error(run(&mut s, before).await.1);
        assert!(message.starts_with("boom"), "{message}");
        let insert = "db.d.insertOne({_id: 50})";
        assert!(run(&mut s, insert).await.1.is_ok());
        let (message, _) = error(run(&mut s, insert).await.1);
        assert!(message.contains("E11000"), "{message}");
        assert_eq!(s.tx_state(), TxState::Failed);
        let (message, _) = error(run(&mut s, "SELECT s FROM c").await.1);
        assert!(message.contains("E11000"), "{message}");
        let hint = tr(Msg::SqlOnlyTexts);
        assert!(!message.contains(hint), "after {before}: {message}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_a_select_is_the_plan_of_its_aggregate() {
    let host = "fake://select-explain";
    let docs = FakeDocs::new(host).explained(doc! {"queryPlanner": {}, "ok": 1.0});
    let server = register_fake_docs(docs);
    let mut s = open(host).await;
    let text = "-- c\nSELECT a FROM c WHERE b = '2026-01-01';";
    for analyze in [false, true] {
        let plan = s.explain(text, analyze).await.unwrap();
        assert_eq!(plan.analyzed, analyze);
        assert_eq!(plan.notes, []);
    }
    let of = |verbosity: &str| {
        let pipeline = [
            doc! {"$match": {"b": "2026-01-01"}},
            doc! {"$project": {"_id": 0, "a": 1}},
        ];
        doc! {
            "explain": {"aggregate": "c", "pipeline": pipeline, "cursor": {}},
            "verbosity": verbosity,
        }
    };
    let sent: Vec<Document> = server.commands().into_iter().map(|(_, c)| c).collect();
    assert_eq!(sent, ["queryPlanner", "executionStats"].map(of));
}
