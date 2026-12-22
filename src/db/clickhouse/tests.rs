//! The driver against a scripted HTTP server: what it asks for, and what
//! it makes of what it is answered. No database: the server speaks
//! HTTP/1.1 on a local socket, chunked and keep-alive, as ClickHouse does.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{json, Value as Json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::*;
use crate::config::connections::{ConnectionConfig, PasswordMode, TxDefault};
use crate::db::types::Product;
use crate::secrets::Secret;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The version the scripted server runs.
const VERSION: &str = "23.8.9.54";
const SUMMARY: &str =
    r#"{"read_rows":"1","read_bytes":"1","written_rows":"0","written_bytes":"0"}"#;
/// A plan as `EXPLAIN json = 1` writes it.
const PLAN: &str = r#"[
  {
    "Plan": {
      "Node Type": "Expression",
      "Description": "(Projection + Before ORDER BY)",
      "Header": [
        {
          "Name": "1",
          "Type": "UInt8"
        }
      ],
      "Plans": [
        {
          "Node Type": "ReadFromStorage",
          "Description": "SystemOne",
          "Header": [
            {
              "Name": "dummy",
              "Type": "UInt8"
            }
          ]
        }
      ]
    }
  }
]"#;

/// A request the server got.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Got {
    /// The path and the query of the request.
    target: String,
    user: String,
    key: Option<String>,
    database: Option<String>,
    body: String,
}

impl Got {
    /// The value of the URL parameter `name`.
    fn param(&self, name: &str) -> Option<String> {
        self.target
            .split('?')
            .nth(1)?
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    }
}

/// One scripted answer.
struct Answer {
    status: u16,
    /// The `X-ClickHouse-…` headers, as the server sends them.
    headers: Vec<(&'static str, String)>,
    /// The body, in the pieces the server sends it in.
    pieces: Vec<Piece>,
}

#[derive(Clone)]
enum Piece {
    /// A chunk of the body.
    Text(String),
    /// The answer waits here until a request whose body holds the text
    /// came in (a running query, seen from the client).
    Until(&'static str),
}

/// A `JSONCompact` body as the server lays it out: tabs, a row per line.
fn compact(columns: &[(&str, &str)], rows: &[&[Json]]) -> String {
    let mut out = String::from("{\n\t\"meta\":\n\t[\n");
    for (i, (name, ty)) in columns.iter().enumerate() {
        out.push_str(&format!(
            "\t\t{{\n\t\t\t\"name\": \"{name}\",\n\t\t\t\"type\": \"{ty}\"\n\t\t}}{}\n",
            if i + 1 < columns.len() { "," } else { "" }
        ));
    }
    out.push_str("\t],\n\n\t\"data\":\n\t[\n");
    for (i, row) in rows.iter().enumerate() {
        let cells: Vec<String> = row.iter().map(|v| v.to_string()).collect();
        out.push_str(&format!(
            "\t\t[{}]{}\n",
            cells.join(","),
            if i + 1 < rows.len() { "," } else { "" }
        ));
    }
    out.push_str(&format!(
        "\t],\n\n\t\"rows\": {},\n\n\t\"statistics\":\n\t{{\n\t\t\"elapsed\": 0.001,\n\t\t\
         \"rows_read\": 1,\n\t\t\"bytes_read\": 1\n\t}}\n}}",
        rows.len()
    ));
    out
}

/// The answer to the version of a session.
fn version() -> Answer {
    Answer {
        status: 200,
        headers: Vec::new(),
        pieces: vec![Piece::Text(format!("{VERSION}\n"))],
    }
}

/// A successful answer in `format`, with the summary `summary` reports,
/// its body sent in `pieces`.
fn served_in(format: &str, summary: &str, pieces: Vec<Piece>) -> Answer {
    Answer {
        status: 200,
        headers: vec![
            ("X-ClickHouse-Format", format.to_owned()),
            ("X-ClickHouse-Summary", summary.to_owned()),
        ],
        pieces,
    }
}

/// A successful answer of rows in `JSONCompact`.
fn rows_answer(summary: &str, body: String) -> Answer {
    served_in(ROW_FORMAT, summary, vec![Piece::Text(body)])
}

/// A plan's text: no format, no summary.
fn text(body: String) -> Answer {
    Answer {
        status: 200,
        headers: Vec::new(),
        pieces: vec![Piece::Text(body)],
    }
}

/// The answer to a request the server refused, with its code.
fn refused(code: u16, body: &str) -> Answer {
    let status = match code {
        62 => 400,
        46 | 47 | 60 | 115 => 404,
        _ => 500,
    };
    Answer {
        status,
        headers: vec![("X-ClickHouse-Exception-Code", code.to_string())],
        pieces: vec![Piece::Text(format!("{body}\n"))],
    }
}

/// The syntax error a server without `EXPLAIN ANALYZE` answers the mode with.
fn no_analyze_mode() -> Answer {
    refused(
        62,
        "Code: 62. DB::Exception: Syntax error: failed at position 17 (json): json = 1, \
         header = 1, indexes = 1 SELECT 1. Expected one of: token, Dot, Equals. \
         (SYNTAX_ERROR) (version 23.8.9.54 (official build))",
    )
}

/// The scripted server: what it got, and what it answers next.
struct Scripted {
    got: Mutex<Vec<Got>>,
    answers: Mutex<VecDeque<Answer>>,
}

/// Where the scripted server listens.
#[derive(Debug)]
enum Endpoint {
    /// A local port, the system's choice.
    Tcp,
    /// A Unix socket (what the app's tunnels expose for a database).
    Socket(PathBuf),
}

/// A scripted server.
struct Server {
    /// The `host:port` a client is configured with: the one listened on,
    /// or only a name when the socket is what it connects to.
    addr: SocketAddr,
    state: Arc<Scripted>,
}

impl Server {
    /// Starts the server with `answers` after its version.
    fn start(answers: Vec<Answer>) -> Server {
        Self::served(scripted(answers), &Endpoint::Tcp)
    }

    /// The same, on the tunnel socket a database on `port` has under
    /// `dir` (`dir/.s.PGSQL.<port>`): the client is configured with a
    /// `host:port` nothing listens on.
    fn start_on_socket(dir: &Path, port: u16, answers: Vec<Answer>) -> Server {
        Self::served(
            scripted(answers),
            &Endpoint::Socket(dir.join(format!(".s.PGSQL.{port}"))),
        )
    }

    fn served(state: Arc<Scripted>, endpoint: &Endpoint) -> Server {
        let addr = state.listen(endpoint);
        Server { addr, state }
    }

    /// Every request it got, the version's first.
    fn requests(&self) -> Vec<Got> {
        lock(&self.state.got).clone()
    }

    /// The statements it got after the version.
    fn statements(&self) -> Vec<String> {
        self.requests()[1..]
            .iter()
            .map(|g| g.body.clone())
            .collect()
    }
}

/// The scripted server with `answers` after its version.
fn scripted(answers: Vec<Answer>) -> Arc<Scripted> {
    let mut script = VecDeque::from([version()]);
    script.extend(answers);
    Arc::new(Scripted {
        got: Mutex::new(Vec::new()),
        answers: Mutex::new(script),
    })
}

impl Scripted {
    /// Serves on `endpoint`; the `host:port` a client is configured with.
    fn listen(self: &Arc<Self>, endpoint: &Endpoint) -> SocketAddr {
        let me = Arc::clone(self);
        match endpoint {
            Endpoint::Tcp => {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
                listener.set_nonblocking(true).expect("non-blocking");
                let addr = listener.local_addr().expect("the port");
                tokio::spawn(async move {
                    let Ok(listener) = TcpListener::from_std(listener) else {
                        return;
                    };
                    loop {
                        let Ok((stream, _)) = listener.accept().await else {
                            return;
                        };
                        let (read, write) = stream.into_split();
                        tokio::spawn(serve(read, write, Arc::clone(&me)));
                    }
                });
                addr
            }
            Endpoint::Socket(path) => {
                let listener = std::os::unix::net::UnixListener::bind(path).expect("the socket");
                listener.set_nonblocking(true).expect("non-blocking");
                tokio::spawn(async move {
                    let Ok(listener) = tokio::net::UnixListener::from_std(listener) else {
                        return;
                    };
                    loop {
                        let Ok((stream, _)) = listener.accept().await else {
                            return;
                        };
                        let (read, write) = stream.into_split();
                        tokio::spawn(serve(read, write, Arc::clone(&me)));
                    }
                });
                // Nothing listens there: the client goes to the socket.
                SocketAddr::from(([127, 0, 0, 1], 8123))
            }
        }
    }
}

/// One connection, keep-alive: a request at a time.
async fn serve<R, W>(read: R, mut write: W, state: Arc<Scripted>)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut read = BufReader::new(read);
    loop {
        let mut line = String::new();
        if read.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let target = line.split_whitespace().nth(1).unwrap_or("").to_owned();
        let (mut user, mut key, mut database, mut length) = (String::new(), None, None, 0usize);
        loop {
            let mut header = String::new();
            if read.read_line(&mut header).await.unwrap_or(0) == 0 {
                return;
            }
            if header == "\r\n" {
                break;
            }
            let Some((name, value)) = header.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "x-clickhouse-user" => user = value.to_owned(),
                "x-clickhouse-key" => key = Some(value.to_owned()),
                "x-clickhouse-database" => database = Some(value.to_owned()),
                "content-length" => length = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        let mut body = vec![0u8; length];
        if read.read_exact(&mut body).await.is_err() {
            return;
        }
        let body = String::from_utf8_lossy(&body).into_owned();
        lock(&state.got).push(Got {
            target,
            user,
            key,
            database,
            body,
        });
        // Nothing left to answer with: the connection closes.
        let Some(answer) = lock(&state.answers).pop_front() else {
            return;
        };
        write_answer(&mut write, answer, &state).await;
    }
}

async fn write_answer<W: AsyncWrite + Unpin>(write: &mut W, answer: Answer, state: &Scripted) {
    let reason = match answer.status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: text/html; charset=UTF-8\r\n\
         Connection: Keep-Alive\r\nTransfer-Encoding: chunked\r\n",
        answer.status
    );
    for (name, value) in &answer.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = write.write_all(head.as_bytes()).await;
    let _ = write.flush().await;
    for piece in answer.pieces {
        match piece {
            Piece::Text(text) => {
                let _ = write
                    .write_all(format!("{:x}\r\n{text}\r\n", text.len()).as_bytes())
                    .await;
                let _ = write.flush().await;
            }
            Piece::Until(needle) => {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                while !lock(&state.got).iter().any(|g| g.body.contains(needle)) {
                    if tokio::time::Instant::now() >= deadline {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }
    let _ = write.write_all(b"0\r\n\r\n").await;
    let _ = write.flush().await;
}

/// A target on the server, with the given password and flags.
fn target(addr: SocketAddr, password: Option<&str>, read_only: bool, agent: bool) -> ConnectTarget {
    ConnectTarget {
        config: ConnectionConfig {
            id: "ck".into(),
            name: "ck".into(),
            group: None,
            kind: DriverKind::Clickhouse,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            params: ConnectionParams::Network {
                host: "127.0.0.1".into(),
                port: addr.port(),
                user: "api_asia".into(),
                database: Some("default".into()),
                password: PasswordMode::None,
                tls: TlsMode::Disable,
                tls_ca: None,
                ssh: None,
                docker: None,
            },
        },
        database: None,
        password: password.map(|p| Secret::new(p.to_owned())),
        timeout: Duration::from_secs(5),
        via: None,
        read_only,
        agent,
    }
}

/// Opens a session on the scripted server.
async fn open(target: &ConnectTarget) -> Box<dyn Session> {
    ClickHouseDriver
        .connect(target)
        .await
        .expect("the session opens")
}

/// A sink with room for several messages.
fn sink() -> (RowSink, mpsc::Receiver<SinkMsg>) {
    mpsc::channel(8)
}

/// Everything the session streams until its channel closes.
async fn drained(mut rx: mpsc::Receiver<SinkMsg>) -> Vec<SinkMsg> {
    let mut out = Vec::new();
    while let Some(msg) = rx.recv().await {
        out.push(msg);
    }
    out
}

#[tokio::test]
async fn connecting_asks_the_version_with_the_credentials() {
    let server = Server::start(Vec::new());
    let session = open(&target(server.addr, Some("s3cret"), false, false)).await;
    assert_eq!(
        session.server_version(),
        &ServerVersion::new(Product::Clickhouse, VERSION.into())
    );
    assert_eq!(session.current_database(), Some("default"));
    let got = server.requests();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].body, "SELECT version()");
    assert_eq!(got[0].user, "api_asia");
    assert_eq!(got[0].key.as_deref(), Some("s3cret"));
    assert_eq!(got[0].database.as_deref(), Some("default"));
    let url = &got[0].target;
    assert!(url.starts_with("/?query_id=dbtui-"), "{url}");
    assert_eq!(got[0].param("default_format").as_deref(), Some("TSVRaw"));
    assert_eq!(got[0].param("readonly"), None, "{url}");
}

#[tokio::test]
async fn a_server_that_is_not_clickhouse_is_not_connected_to() {
    let server = Server::start(Vec::new());
    // The version's answer is replaced by a web page.
    lock(&server.state.answers).clear();
    lock(&server.state.got).clear();
    lock(&server.state.answers).push_back(text("<html>play</html>".to_owned()));
    let err = ClickHouseDriver
        .connect(&target(server.addr, None, false, false))
        .await
        .err()
        .expect("no session");
    assert!(
        matches!(err, DbError::Connect(ref m) if m.contains("not a ClickHouse HTTP endpoint")),
        "{err:?}"
    );
}

#[tokio::test]
async fn refused_credentials_are_an_authentication_failure() {
    let server = Server::start(Vec::new());
    lock(&server.state.answers).clear();
    lock(&server.state.answers).push_back(refused(
        516,
        "Code: 516. DB::Exception: api_asia: Authentication failed: password is \
         incorrect, or there is no user with such name. (AUTHENTICATION_FAILED) \
         (version 23.8.9.54 (official build))",
    ));
    let err = ClickHouseDriver
        .connect(&target(server.addr, Some("wrong"), false, false))
        .await
        .err()
        .expect("no session");
    assert_eq!(
        err,
        DbError::AuthFailed(
            "api_asia: Authentication failed: password is incorrect, or there is no user \
             with such name. (AUTHENTICATION_FAILED)"
                .into()
        )
    );
}

#[tokio::test]
async fn rows_stream_in_batches_by_their_columns_types() {
    let rows: Vec<Vec<Json>> = (0..250)
        .map(|n| vec![json!(n), json!(format!("s{n}")), json!(null)])
        .collect();
    let refs: Vec<&[Json]> = rows.iter().map(Vec::as_slice).collect();
    let body = compact(
        &[("n", "UInt32"), ("s", "String"), ("x", "Nullable(UInt8)")],
        &refs,
    );
    // The server sends it in two pieces, as a long answer comes.
    let (a, b) = body.split_at(body.len() / 2);
    let server = Server::start(vec![served_in(
        ROW_FORMAT,
        SUMMARY,
        vec![Piece::Text(a.to_owned()), Piece::Text(b.to_owned())],
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, rx) = sink();
    let summary = session.execute("SELECT n, s, x FROM t", tx).await.unwrap();
    assert_eq!(
        summary,
        ExecSummary {
            kind: StatementKind::Select,
            rows_affected: None,
            extra_results: 0,
        }
    );
    let got = drained(rx).await;
    assert_eq!(got.len(), 4, "the columns, then 100, 100 and 50 rows");
    assert_eq!(
        got[0],
        SinkMsg::Columns(vec![
            Column {
                name: "n".into(),
                type_name: "UInt32".into()
            },
            Column {
                name: "s".into(),
                type_name: "String".into()
            },
            Column {
                name: "x".into(),
                type_name: "Nullable(UInt8)".into()
            },
        ])
    );
    let count = |i: usize| match &got[i] {
        SinkMsg::Rows(rows) => rows.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!((count(1), count(2), count(3)), (100, 100, 50));
    let last = match &got[3] {
        SinkMsg::Rows(rows) => rows.last().unwrap().clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        last,
        vec![Value::Int(249), Value::Text("s249".into()), Value::Null]
    );
    let url = &server.requests()[1].target;
    assert!(!url.contains("wait_end_of_query"), "{url}");
    assert_eq!(
        server.requests()[1]
            .param("output_format_json_quote_64bit_integers")
            .as_deref(),
        Some("0")
    );
}

#[tokio::test]
async fn a_dropped_receiver_loses_nothing_of_the_reading() {
    let rows: Vec<Vec<Json>> = (0..7).map(|n| vec![json!(n)]).collect();
    let refs: Vec<&[Json]> = rows.iter().map(Vec::as_slice).collect();
    let server = Server::start(vec![rows_answer(
        SUMMARY,
        compact(&[("n", "UInt8")], &refs),
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, rx) = sink();
    drop(rx);
    // The statement ends once the whole answer was read and dropped.
    let summary = tokio::time::timeout(
        Duration::from_secs(5),
        session.execute("SELECT n FROM t", tx),
    )
    .await
    .expect("the statement ends")
    .unwrap();
    assert_eq!(summary.kind, StatementKind::Select);
}

#[tokio::test]
async fn a_format_of_its_own_streams_its_output_as_text() {
    let server = Server::start(vec![served_in(
        "TabSeparated",
        SUMMARY,
        vec![Piece::Text("1\tone\n2\ttwo\n".to_owned())],
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, rx) = sink();
    session
        .execute("SELECT 1, 'one' FORMAT TabSeparated", tx)
        .await
        .unwrap();
    assert_eq!(
        drained(rx).await,
        vec![
            SinkMsg::Columns(vec![Column {
                name: "output".into(),
                type_name: "String".into()
            }]),
            SinkMsg::Rows(vec![
                vec![Value::Text("1\tone".into())],
                vec![Value::Text("2\ttwo".into())]
            ])
        ]
    );
}

#[tokio::test]
async fn an_insert_reports_the_rows_it_wrote_and_waits_for_them() {
    let server = Server::start(vec![rows_answer(
        r#"{"read_rows":"0","written_rows":"3","written_bytes":"36"}"#,
        compact(&[], &[]),
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, rx) = sink();
    let summary = session
        .execute("INSERT INTO t VALUES (1), (2), (3)", tx)
        .await
        .unwrap();
    assert_eq!(
        summary,
        ExecSummary {
            kind: StatementKind::Insert,
            rows_affected: Some(3),
            extra_results: 0
        }
    );
    // An answer without rows names no column.
    assert!(drained(rx).await.is_empty());
    assert_eq!(
        server.requests()[1].param("wait_end_of_query").as_deref(),
        Some("1")
    );
}

#[tokio::test]
async fn an_error_is_the_servers_with_its_position() {
    let server = Server::start(vec![refused(
        62,
        "Code: 62. DB::Exception: Syntax error: failed at position 10 ('FRM'): SELECT 1 \
         FRM t. Expected one of: token, Dot, end of query. (SYNTAX_ERROR) (version \
         23.8.9.54 (official build))",
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, rx) = sink();
    let err = session.execute("SELECT 1 FRM t", tx).await.err().unwrap();
    assert_eq!(
        err,
        DbError::Query {
            message: "Syntax error: failed at position 10 ('FRM'): SELECT 1 FRM t. \
                      (SYNTAX_ERROR)"
                .into(),
            position: Some(9),
        }
    );
    assert!(drained(rx).await.is_empty());
    // The session goes on.
    lock(&server.state.answers).push_back(rows_answer(
        SUMMARY,
        compact(&[("1", "UInt8")], &[&[json!(1)]]),
    ));
    let (tx, rx) = sink();
    session.execute("SELECT 1", tx).await.unwrap();
    assert_eq!(drained(rx).await.len(), 2);
}

#[tokio::test]
async fn a_read_only_session_is_read_only_on_the_server() {
    let server = Server::start(vec![rows_answer(
        SUMMARY,
        compact(&[("1", "UInt8")], &[&[json!(1)]]),
    )]);
    let mut session = open(&target(server.addr, None, true, false)).await;
    let (tx, _rx) = sink();
    session.execute("SELECT 1", tx).await.unwrap();
    for got in server.requests() {
        assert_eq!(
            got.param("readonly").as_deref(),
            Some("1"),
            "{}",
            got.target
        );
    }
    assert_eq!(
        session.set_tx_mode(TxMode::Manual).await,
        Err(DbError::Unsupported(NO_MANUAL_TX))
    );
    session.set_tx_mode(TxMode::Auto).await.unwrap();
    assert_eq!(session.tx_state(), TxState::Idle);
    session.commit().await.unwrap();
    session.rollback().await.unwrap();
    assert!(!session.has_database_level());
    assert_eq!(session.release_policy("SELECT 1"), Release::CancelThenDrain);
}

#[tokio::test]
async fn an_agent_session_runs_one_statement_at_a_time() {
    let server = Server::start(Vec::new());
    let mut session = open(&target(server.addr, None, false, true)).await;
    let (tx, _rx) = sink();
    let err = session
        .execute("SELECT 1; DROP TABLE t", tx)
        .await
        .err()
        .unwrap();
    assert_eq!(err, DbError::Unsupported(net::AGENT_SEVERAL));
    // Nothing was sent: there is no answer left to need.
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn a_cancel_kills_the_query_id_of_the_statement_in_flight() {
    let body = compact(&[("n", "UInt8")], &[&[json!(1)], &[json!(2)]]);
    let (a, b) = body.split_at(body.find("[2]").unwrap());
    let server = Server::start(vec![
        Answer {
            status: 200,
            headers: vec![("X-ClickHouse-Format", ROW_FORMAT.to_owned())],
            // The answer starts, then waits as a running query does, and
            // goes on once the kill came in.
            pieces: vec![
                Piece::Text(a.to_owned()),
                Piece::Until("KILL QUERY"),
                Piece::Text(b.to_owned()),
            ],
        },
        // The kill's own answer.
        Answer {
            status: 200,
            headers: Vec::new(),
            pieces: vec![Piece::Text(String::new())],
        },
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let handle = session.cancel_handle();
    let (tx, mut rx) = sink();
    let run = tokio::spawn(async move { session.execute("SELECT n FROM sleep", tx).await });
    // The columns came: the statement runs.
    assert!(
        matches!(rx.recv().await, Some(SinkMsg::Columns(_))),
        "the statement started"
    );
    handle.cancel().await.unwrap();
    assert_eq!(run.await.unwrap(), Err(DbError::Cancelled));
    let got = server.requests();
    assert_eq!(got.len(), 3);
    let id = got[1]
        .param("query_id")
        .expect("the statement has a query id");
    assert_eq!(got[2].body, format!("KILL QUERY WHERE query_id = '{id}'"));
    // The kill is its own bare request: neither read-only nor bound.
    assert_eq!(got[2].param("query_id"), None);
    assert_eq!(got[2].param("readonly"), None);
    assert_eq!(got[2].database, None);
}

#[tokio::test]
async fn a_cancel_before_any_statement_is_harmless() {
    let server = Server::start(Vec::new());
    let session = open(&target(server.addr, None, false, false)).await;
    session.cancel_handle().cancel().await.unwrap();
    assert_eq!(server.requests().len(), 1, "nothing to kill: nothing sent");
}

#[tokio::test]
async fn a_killed_statement_is_the_users_cancel_even_with_a_clean_answer() {
    // The server ends a killed query's answer without an error.
    let server = Server::start(vec![
        Answer {
            status: 200,
            headers: vec![("X-ClickHouse-Format", ROW_FORMAT.to_owned())],
            pieces: vec![Piece::Until("KILL QUERY")],
        },
        Answer {
            status: 200,
            headers: Vec::new(),
            pieces: vec![Piece::Text(String::new())],
        },
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let handle = session.cancel_handle();
    let (tx, _rx) = sink();
    let run = tokio::spawn(async move { session.execute("SELECT n FROM sleep", tx).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    handle.cancel().await.unwrap();
    assert_eq!(run.await.unwrap(), Err(DbError::Cancelled));
}

#[tokio::test]
async fn a_kill_the_server_refuses_is_a_failed_cancel() {
    let server = Server::start(vec![
        Answer {
            status: 200,
            headers: vec![("X-ClickHouse-Format", ROW_FORMAT.to_owned())],
            pieces: vec![Piece::Until("KILL QUERY")],
        },
        refused(497, "Code: 497. DB::Exception: api_asia: Not enough privileges. (ACCESS_DENIED) (version 23.8.9.54 (official build))"),
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let handle = session.cancel_handle();
    let (tx, _rx) = sink();
    let run = tokio::spawn(async move { session.execute("SELECT n FROM sleep", tx).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        handle.cancel().await,
        Err(DbError::CancelFailed(
            "api_asia: Not enough privileges. (ACCESS_DENIED)".into()
        ))
    );
    // The statement itself ended without an error.
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("the statement ends")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_plan_is_asked_for_as_json() {
    let server = Server::start(vec![text(PLAN.to_owned())]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let plan = session.explain("SELECT 1", false).await.unwrap();
    assert_eq!(
        plan,
        RawPlan {
            format: PlanFormat::ClickhouseJson,
            text: PLAN.to_owned(),
            analyzed: false,
            notes: Vec::new(),
        }
    );
    let got = &server.requests()[1];
    assert_eq!(
        got.body,
        "EXPLAIN json = 1, header = 1, indexes = 1 SELECT 1"
    );
    assert_eq!(got.param("default_format").as_deref(), Some("TSVRaw"));
}

#[tokio::test]
async fn analyze_is_asked_for_once_on_a_server_without_the_mode() {
    let server = Server::start(vec![
        no_analyze_mode(),
        text(PLAN.to_owned()),
        text(PLAN.to_owned()),
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let plan = session.explain("SELECT 1", true).await.unwrap();
    assert_eq!(
        plan,
        RawPlan {
            format: PlanFormat::ClickhouseJson,
            text: PLAN.to_owned(),
            analyzed: false,
            notes: vec![PlanNote::NoAnalyze],
        }
    );
    // Asked again: the plain plan, without trying the mode first.
    let plan = session.explain("SELECT 2", true).await.unwrap();
    assert_eq!(plan.notes, vec![PlanNote::NoAnalyze]);
    assert_eq!(
        server.statements(),
        vec![
            "EXPLAIN ANALYZE json = 1, header = 1, indexes = 1 SELECT 1",
            "EXPLAIN json = 1, header = 1, indexes = 1 SELECT 1",
            "EXPLAIN json = 1, header = 1, indexes = 1 SELECT 2",
        ]
    );
}

#[tokio::test]
async fn analyze_runs_where_the_server_has_the_mode() {
    let server = Server::start(vec![text(PLAN.to_owned()), text(PLAN.to_owned())]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let plan = session.explain("SELECT 1", true).await.unwrap();
    assert!(plan.analyzed);
    assert!(plan.notes.is_empty());
    // Known now: asked for again, without the fallback.
    session.explain("SELECT 2", true).await.unwrap();
    assert_eq!(
        server.statements(),
        vec![
            "EXPLAIN ANALYZE json = 1, header = 1, indexes = 1 SELECT 1",
            "EXPLAIN ANALYZE json = 1, header = 1, indexes = 1 SELECT 2",
        ]
    );
}

#[tokio::test]
async fn analyze_is_never_asked_for_a_statement_that_writes() {
    let server = Server::start(Vec::new());
    let mut session = open(&target(server.addr, None, false, false)).await;
    let err = session
        .explain("INSERT INTO t SELECT x FROM u", true)
        .await
        .err()
        .unwrap();
    assert_eq!(err, DbError::Unsupported(NO_ANALYZE_WRITES));
    assert_eq!(server.requests().len(), 1, "nothing was run");
}

#[tokio::test]
async fn an_error_of_the_explained_statement_keeps_its_place() {
    let server = Server::start(vec![
        refused(
            62,
            "Code: 62. DB::Exception: Syntax error: failed at position 51 ('FRM'): \
             EXPLAIN json = 1, header = 1, indexes = 1 SELECT 1 FRM t. Expected one of: \
             token. (SYNTAX_ERROR) (version 23.8.9.54 (official build))",
        ),
        refused(
            47,
            "Code: 47. DB::Exception: Missing columns: 'x' while processing query: \
             'SELECT x FROM t', required columns: 'x'. (UNKNOWN_IDENTIFIER) (version \
             23.8.9.54 (official build))",
        ),
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    // The position is one in the user's statement, not in the request.
    let prefix = "EXPLAIN json = 1, header = 1, indexes = 1 ".len();
    let err = session
        .explain("SELECT 1 FRM t", false)
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        DbError::Query {
            message: "Syntax error: failed at position 51 ('FRM'): EXPLAIN json = 1, header \
                      = 1, indexes = 1 SELECT 1 FRM t. (SYNTAX_ERROR)"
                .into(),
            position: Some(50 - prefix),
        }
    );
    // A position inside the prefix is dropped.
    let err = session
        .explain("SELECT x FROM t", false)
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        DbError::Query {
            message: "Missing columns: 'x' (UNKNOWN_IDENTIFIER)".into(),
            position: None,
        }
    );
    assert_eq!(
        session.explain("SELECT 1; SELECT 2", false).await,
        Err(DbError::Unsupported(net::SEVERAL_STATEMENTS))
    );
}

#[tokio::test]
async fn several_statements_are_not_explained() {
    let server = Server::start(Vec::new());
    let mut session = open(&target(server.addr, None, false, false)).await;
    assert_eq!(
        session.explain("SELECT 1; SELECT 2", false).await,
        Err(DbError::Unsupported(net::SEVERAL_STATEMENTS))
    );
}

#[tokio::test]
async fn the_catalog_comes_from_the_system_tables() {
    let schemas = || {
        rows_answer(
            SUMMARY,
            compact(
                &[("name", "String")],
                &[&[json!("amazon")], &[json!("default")]],
            ),
        )
    };
    let server = Server::start(vec![
        schemas(),
        // `list_databases` asks for the schemas again.
        schemas(),
        rows_answer(
            SUMMARY,
            compact(
                &[("name", "String"), ("engine", "String")],
                &[
                    &[json!("items"), json!("MergeTree")],
                    &[json!("v"), json!("View")],
                    &[json!("mv"), json!("MaterializedView")],
                ],
            ),
        ),
        rows_answer(
            SUMMARY,
            compact(&[("engine", "String")], &[&[json!("MergeTree")]]),
        ),
        rows_answer(
            SUMMARY,
            compact(
                &[
                    ("name", "String"),
                    ("type", "String"),
                    ("default_kind", "String"),
                    ("is_in_primary_key", "UInt8"),
                ],
                &[
                    &[json!("id"), json!("UInt64"), json!(""), json!(1)],
                    &[
                        json!("title"),
                        json!("Nullable(String)"),
                        json!(""),
                        json!(0),
                    ],
                    &[json!("ts"), json!("DateTime"), json!("DEFAULT"), json!(1)],
                ],
            ),
        ),
        rows_answer(
            SUMMARY,
            compact(
                &[("primary_key", "String"), ("sorting_key", "String")],
                &[&[json!("id"), json!("id, ts")]],
            ),
        ),
        rows_answer(
            SUMMARY,
            compact(
                &[("name", "String"), ("expr", "String")],
                &[&[json!("idx_title"), json!("lower(title)")]],
            ),
        ),
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    assert_eq!(
        session.list_schemas().await.unwrap(),
        vec![
            SchemaInfo {
                name: "amazon".into()
            },
            SchemaInfo {
                name: "default".into()
            }
        ]
    );
    assert_eq!(
        session.list_databases().await.unwrap(),
        vec!["amazon", "default"]
    );
    let tables = session.list_tables("default").await.unwrap();
    assert_eq!(tables.len(), 3);
    assert_eq!(tables[0].kind, TableType::Table);
    assert_eq!(tables[1].kind, TableType::View);
    assert_eq!(
        tables[2].kind,
        TableType::Table,
        "a materialized view holds data"
    );
    assert!(tables
        .iter()
        .all(|t| t.schema == "default" && t.partition_of.is_none()));
    let detail = session.describe_table("default", "items").await.unwrap();
    assert_eq!(detail.table, tables[0]);
    assert_eq!(
        detail.columns,
        vec![
            ColumnInfo {
                name: "id".into(),
                type_name: "UInt64".into(),
                nullable: false,
                primary_key: true,
                generated: false
            },
            ColumnInfo {
                name: "title".into(),
                type_name: "Nullable(String)".into(),
                nullable: true,
                primary_key: false,
                generated: false
            },
            ColumnInfo {
                name: "ts".into(),
                type_name: "DateTime".into(),
                nullable: false,
                primary_key: true,
                generated: false
            },
        ]
    );
    assert_eq!(
        detail.indexes,
        vec![
            IndexInfo {
                name: "PRIMARY KEY".into(),
                columns: vec!["id".into()],
                unique: false
            },
            IndexInfo {
                name: "ORDER BY".into(),
                columns: vec!["id".into(), "ts".into()],
                unique: false
            },
            IndexInfo {
                name: "idx_title".into(),
                columns: vec!["lower(title)".into()],
                unique: false
            },
        ]
    );
    assert!(detail.foreign_keys.is_empty());
    assert!(session.foreign_keys("default").await.unwrap().is_empty());
    assert_eq!(session.search_path().await.unwrap(), vec!["default"]);
    // The parameters went in the URL, bound by the server.
    let got = server.requests();
    let tables_request = &got[3];
    assert!(
        tables_request.body.contains("{schema:String}"),
        "{}",
        tables_request.body
    );
    assert_eq!(
        tables_request.param("param_schema").as_deref(),
        Some("default")
    );
    let columns_request = &got[6];
    assert_eq!(
        columns_request.param("param_table").as_deref(),
        Some("items")
    );
    assert!(
        !columns_request.body.contains("items"),
        "{}",
        columns_request.body
    );
}

#[tokio::test]
async fn a_table_the_server_does_not_know_does_not_exist() {
    let server = Server::start(vec![rows_answer(
        SUMMARY,
        compact(&[("engine", "String")], &[]),
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let err = session
        .describe_table("default", "nope")
        .await
        .err()
        .unwrap();
    assert_eq!(
        err,
        DbError::Query {
            message: "Table default.nope does not exist. (UNKNOWN_TABLE)".into(),
            position: None,
        }
    );
}

#[tokio::test]
async fn a_schema_without_access_to_the_skipping_indices_is_still_described() {
    let server = Server::start(vec![
        rows_answer(SUMMARY, compact(&[("engine", "String")], &[&[json!("MergeTree")]])),
        rows_answer(
            SUMMARY,
            compact(&[("name", "String"), ("type", "String"), ("default_kind", "String"), ("is_in_primary_key", "UInt8")],
                &[&[json!("id"), json!("UInt64"), json!(""), json!(1)]]),
        ),
        rows_answer(SUMMARY, compact(&[("primary_key", "String"), ("sorting_key", "String")], &[&[json!("id"), json!("")]])),
        refused(497, "Code: 497. DB::Exception: api_asia: Not enough privileges. (ACCESS_DENIED) (version 23.8.9.54 (official build))"),
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let detail = session.describe_table("default", "t").await.unwrap();
    assert_eq!(detail.columns.len(), 1);
    assert_eq!(detail.indexes.len(), 1, "{:?}", detail.indexes);
}

#[tokio::test]
async fn the_columns_of_a_schema_come_in_one_round_trip() {
    let server = Server::start(vec![rows_answer(
        SUMMARY,
        compact(
            &[
                ("table", "String"),
                ("name", "String"),
                ("type", "String"),
                ("default_kind", "String"),
                ("is_in_primary_key", "UInt8"),
            ],
            &[
                &[json!("a"), json!("x"), json!("UInt8"), json!(""), json!(1)],
                &[
                    json!("b"),
                    json!("y"),
                    json!("String"),
                    json!("ALIAS"),
                    json!(0),
                ],
                &[json!("b"), json!("z"), json!("Date"), json!(""), json!(0)],
            ],
        ),
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let tables = session.schema_columns("default").await.unwrap();
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].table, "a");
    assert_eq!(tables[0].columns.len(), 1);
    assert_eq!(tables[1].table, "b");
    assert_eq!(tables[1].columns.len(), 2);
    assert!(tables[1].columns[0].generated);
    assert!(!tables[1].columns[1].generated);
    assert_eq!(
        server.requests()[1].param("param_schema").as_deref(),
        Some("default")
    );
}

#[tokio::test]
async fn switching_the_database_is_a_header_of_the_next_requests() {
    let server = Server::start(vec![rows_answer(
        SUMMARY,
        compact(&[("name", "String")], &[&[json!("amazon")]]),
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    session.use_database("amazon").await.unwrap();
    assert_eq!(session.current_database(), Some("amazon"));
    assert_eq!(session.list_schemas().await.unwrap().len(), 1);
    assert_eq!(server.requests()[1].database.as_deref(), Some("amazon"));
    assert_eq!(server.requests().len(), 2, "nothing was sent to switch");
}

#[tokio::test]
async fn query_ids_are_never_reused() {
    let server = Server::start(vec![rows_answer(
        SUMMARY,
        compact(&[("1", "UInt8")], &[&[json!(1)]]),
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, _rx) = sink();
    session.execute("SELECT 1", tx).await.unwrap();
    let got = server.requests();
    let (a, b) = (
        got[0].param("query_id").unwrap(),
        got[1].param("query_id").unwrap(),
    );
    assert_ne!(a, b);
    assert!(
        a.starts_with("dbtui-") && b.starts_with("dbtui-"),
        "{a} {b}"
    );
}

#[tokio::test]
async fn through_a_tunnel_the_requests_go_to_its_socket() {
    // Under `/tmp`, as the app's own sockets: a socket's path is short.
    let dir = tempfile::Builder::new()
        .prefix("databasetui-ck-")
        .tempdir_in("/tmp")
        .expect("a short directory");
    // The client is configured with `127.0.0.1:8123`, where nothing
    // listens: the lease's socket is what it connects to.
    let server = Server::start_on_socket(dir.path(), 8123, Vec::new());
    let mut t = target(server.addr, None, false, false);
    t.via = Some(crate::ssh::tunnel::paths_only_lease(dir.path(), 8123));
    let session = open(&t).await;
    assert_eq!(
        session.server_version(),
        &ServerVersion::new(Product::Clickhouse, VERSION.into())
    );
    assert_eq!(server.requests()[0].body, "SELECT version()");
    assert!(dir.path().join(".s.PGSQL.8123").exists(), "served there");
}

#[tokio::test]
async fn a_use_statement_names_the_database_of_the_requests_that_follow() {
    let server = Server::start(vec![
        // The `USE` itself: an empty answer.
        rows_answer(SUMMARY, compact(&[], &[])),
        rows_answer(SUMMARY, compact(&[("1", "UInt8")], &[&[json!(1)]])),
    ]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    assert_eq!(session.current_database(), Some("default"));
    let (tx, rx) = sink();
    let summary = session.execute("USE amazon", tx).await.unwrap();
    assert_eq!(summary.kind, StatementKind::Other);
    assert!(drained(rx).await.is_empty());
    assert_eq!(session.current_database(), Some("amazon"));
    // The header of the next request, as a `use_database` would set it.
    let (tx, _rx) = sink();
    session.execute("SELECT 1", tx).await.unwrap();
    let got = server.requests();
    assert_eq!(got[1].body, "USE amazon");
    assert_eq!(
        got[1].database.as_deref(),
        Some("default"),
        "the request itself carries the old one"
    );
    assert_eq!(got[2].database.as_deref(), Some("amazon"));
}

#[tokio::test]
async fn a_use_the_server_refuses_changes_nothing() {
    let server = Server::start(vec![refused(
        81,
        "Code: 81. DB::Exception: Database nope does not exist (UNKNOWN_DATABASE) (version 23.8.9.54 (official build))",
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, _rx) = sink();
    let err = session.execute("USE nope", tx).await.err().unwrap();
    assert_eq!(
        err,
        DbError::Query {
            message: "Database nope does not exist (UNKNOWN_DATABASE)".into(),
            position: None,
        }
    );
    assert_eq!(session.current_database(), Some("default"));
}

#[tokio::test]
async fn a_use_in_a_read_only_session_is_checked_not_run() {
    // The server refuses a `USE` under `readonly = 1`: the name is looked up.
    let server = Server::start(vec![
        rows_answer(
            SUMMARY,
            compact(&[("name", "String")], &[&[json!("amazon")]]),
        ),
        rows_answer(SUMMARY, compact(&[("name", "String")], &[])),
    ]);
    let mut session = open(&target(server.addr, None, true, false)).await;
    let (tx, _rx) = sink();
    session.execute("USE amazon", tx).await.unwrap();
    assert_eq!(session.current_database(), Some("amazon"));
    let got = &server.requests()[1];
    assert_eq!(
        got.body,
        "SELECT name FROM system.databases WHERE name = {name:String}"
    );
    assert_eq!(got.param("param_name").as_deref(), Some("amazon"));
    let (tx, _rx) = sink();
    assert_eq!(
        session.execute("USE nope", tx).await,
        Err(DbError::Query {
            message: "Database nope does not exist. (UNKNOWN_DATABASE)".into(),
            position: None,
        })
    );
    assert_eq!(session.current_database(), Some("amazon"));
}

#[tokio::test]
async fn a_statement_the_server_killed_is_a_cancel() {
    // Someone else's `KILL QUERY`, or a `max_execution_time` of the server:
    // the answer is the server's, and the statement was cancelled.
    let server = Server::start(vec![refused(
        394,
        "Code: 394. DB::Exception: Query was cancelled. (QUERY_WAS_CANCELLED) (version 23.8.9.54 \
         (official build))",
    )]);
    let mut session = open(&target(server.addr, None, false, false)).await;
    let (tx, rx) = sink();
    assert_eq!(
        session.execute("SELECT sleep(10)", tx).await,
        Err(DbError::Cancelled)
    );
    assert!(drained(rx).await.is_empty());
}
