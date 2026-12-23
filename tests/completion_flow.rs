//! Completion metadata in the app (design §6.2): which schemas load, when,
//! through which worker, and that a load nobody asked for never asks the
//! user anything.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::app::{TestApp, TIMEOUT};
use crossterm::event::{Event, KeyCode, KeyModifiers};
use databasetui::app::completion::Trigger;
use databasetui::app::event::AppEvent;
use databasetui::app::layout::Focus;
use databasetui::app::App;
use databasetui::db::testing::{
    register_fake, register_fake_docs, register_fake_ssh, FakeBehaviour, FakeConnect, FakeDocs,
    FakeExec, FakeServer, FakeSsh, FAKE_SSH_PREFIX,
};
use databasetui::db::types::{DriverKind, ForeignKey, StatementKind};
use databasetui::db::worker::{MetadataRequest, SessionEvent};
use databasetui::db::DbError;
use databasetui::editor::completion::CompletionState;
use databasetui::editor::vim::Mode;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::metadata::{LoadState, MetaKey};
use databasetui::output::RunStatus;
use databasetui::sql::complete::{ItemKind, MetaStatus};
use databasetui::sql::Dialect;
use databasetui::ssh::{HopLabel, PromptRequest};
use databasetui::ui::modal::Modal;
use databasetui::ui::statusbar::MessageLevel;
use tokio::sync::Notify;

/// A saved connection `f1` named `fake` of `kind` on the fake server
/// `host`, in database `app`, with password mode `mode`; `extra` lines
/// are added to it.
fn fake_toml(kind: &str, host: &str, mode: &str, extra: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"fake\"\nkind = \"{kind}\"\nhost = \"{host}\"\n\
         port = 5432\nuser = \"u\"\ndatabase = \"app\"\npassword = \"{mode}\"\n{extra}"
    )
}

/// The session file of one restored console on `f1`, database `app`.
fn one_restored_tab() -> String {
    "version = 1\nactive = 0\n\
     [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
     [[tabs]]\nkey = \"s1\"\ntitle = \"console-1\"\nconnection = \"f1\"\n\
     database = \"app\"\ntext = \"select 1\"\n"
        .to_string()
}

/// An app with `toml` whose session restores [`one_restored_tab`].
fn restored(toml: &str) -> TestApp {
    let t = TestApp::with_connections_toml(toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), one_restored_tab()).unwrap();
    });
    assert_eq!(
        t.app.tabs().active().connection_id.as_deref(),
        Some("f1"),
        "restored on f1"
    );
    t
}

/// The fake Postgres key of the tests: `f1`, database `app`.
fn pg_key() -> MetaKey {
    MetaKey::new("f1", Some("app"))
}

fn state(app: &App, key: &MetaKey, schema: &str) -> Option<LoadState> {
    app.metadata().schema_state(key, schema).cloned()
}

fn loaded(app: &App, key: &MetaKey, schema: &str) -> bool {
    state(app, key, schema) == Some(LoadState::Loaded)
}

/// The schema loads of `requests`: (kind, schema), in order.
fn schema_requests(requests: &[MetadataRequest]) -> Vec<(&'static str, String)> {
    requests
        .iter()
        .filter_map(|r| match r {
            MetadataRequest::Tables { schema } => Some(("tables", schema.clone())),
            MetadataRequest::Columns { schema } => Some(("columns", schema.clone())),
            MetadataRequest::ForeignKeys { schema } => Some(("fks", schema.clone())),
            _ => None,
        })
        .collect()
}

fn count(server: &FakeServer, request: &MetadataRequest) -> usize {
    server
        .metadata_requests()
        .iter()
        .filter(|r| *r == request)
        .count()
}

fn tables(schema: &str) -> MetadataRequest {
    MetadataRequest::Tables {
        schema: schema.into(),
    }
}

/// F6, Enter on the first connection, then (once the list came) Enter on
/// the database highlighted.
fn pick_first(t: &mut TestApp) {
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

fn warnings_about(app: &App, text: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.status == RunStatus::Warning && e.sql.contains(text))
        .count()
}

fn run_palette(t: &mut TestApp, title: Msg) {
    t.key(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
    t.type_str(tr(title));
    t.plain(KeyCode::Enter);
}

#[test]
fn picking_connection_loads_search_path_schemas() {
    let host = "fake://picking_connection_loads_search_path_schemas";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .search_path(&["app", "public"])
            .schemas(&["app", "public", "other"])
            .columns("app", "users", &[("id", "int")])
            .columns("other", "x", &[("y", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    t.pump_until("both schemas", TIMEOUT, |a| {
        loaded(a, &key, "app") && loaded(a, &key, "public")
    });
    let requests = server.metadata_requests();
    assert!(
        requests.contains(&MetadataRequest::SearchPath),
        "{requests:?}"
    );
    assert!(requests.contains(&MetadataRequest::Schemas), "{requests:?}");
    let mut loads = schema_requests(&requests);
    loads.sort();
    let want: Vec<(&str, String)> = ["app", "public"]
        .iter()
        .flat_map(|s| {
            [
                ("columns", s.to_string()),
                ("fks", s.to_string()),
                ("tables", s.to_string()),
            ]
        })
        .collect();
    let mut want = want;
    want.sort();
    assert_eq!(loads, want, "only the search path's schemas");
    assert_eq!(state(&t.app, &key, "other"), None);
    assert_eq!(
        t.app.completion_search_path_state(&key),
        Some(&LoadState::Loaded)
    );
    let (k, path) = t.app.completion_catalog(t.app.tabs().active().id).unwrap();
    assert_eq!((k, path), (key, None));
}

#[test]
fn implicit_load_never_prompts() {
    let host = "fake://implicit_load_never_prompts";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).password("ok"),
    );
    // `keyring` mode with nothing in the keyring: only the dialog could
    // give the password.
    let mut t = restored(&fake_toml("postgres", host, "keyring", ""));
    let key = pg_key();
    t.pump_until("the quiet load to give up", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::NeedsLogin)
    });
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(t.app.pending_connect().is_none());
    assert!(
        t.app.status_message().is_none(),
        "{:?}",
        t.app.status_message()
    );
    assert_eq!(
        server.attempts(),
        0,
        "no password: never reached the server"
    );
    assert!(t.app.metadata_session(&key).is_none(), "the worker stopped");
    // Activating the tab again does not retry (nor ask).
    t.key(KeyCode::Char('t'), KeyModifiers::CONTROL);
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    t.pump_for(Duration::from_millis(100));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(t.app.metadata_session(&key).is_none());
}

#[test]
fn ctrl_space_asks_for_password() {
    let host = "fake://ctrl_space_asks_for_password";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .password("ok")
            .columns("public", "users", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", host, "keyring", ""));
    let key = pg_key();
    t.pump_until("the quiet load to give up", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::NeedsLogin)
    });
    assert!(t.app.modal().is_none());
    let tab = t.app.tabs().active().id;
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    t.pump_until("the password dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Password { .. }))
    });
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(server.connections(), 1);
    assert!(t.app.metadata().columns(&key, "public", "users").is_some());
}

fn ssh_host(name: &str) -> String {
    format!("{FAKE_SSH_PREFIX}{name}")
}

#[test]
fn ssh_quiet_load_never_starts_a_tunnel() {
    let name = "ssh_quiet_load_never_starts_a_tunnel";
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host).columns("public", "users", &[("id", "int")]),
    );
    let ssh = ssh_host(name);
    let passphrase = PromptRequest::Passphrase {
        hop: HopLabel {
            user: "dbtui".into(),
            host: ssh.clone(),
            port: 22,
            via: None,
        },
        key_path: PathBuf::from("/k/id_ed25519"),
        retry: false,
    };
    let tunnel = register_fake_ssh(
        &ssh,
        FakeSsh {
            prompts: vec![passphrase],
            ..FakeSsh::default()
        },
    );
    let toml = format!(
        "{}[connection.ssh]\nhost = \"{ssh}\"\nsecrets = \"ask\"\n",
        fake_toml("postgres", &host, "none", "")
    );
    let mut t = restored(&toml);
    let key = pg_key();
    t.pump_until("the quiet load to give up", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::NeedsLogin)
    });
    t.pump_for(Duration::from_millis(100));
    assert_eq!(tunnel.establishments(), 0, "never starts a tunnel");
    assert_eq!(server.attempts(), 0);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());

    // `F5` asks the question as usual (the quiet load did not take it).
    t.plain(KeyCode::F(5));
    t.pump_until("the passphrase question", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::SshPrompt { .. }))
    });
    t.type_str("secret");
    t.plain(KeyCode::Enter);
    // Once the tab connected, the load goes on through its tunnel.
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    assert_eq!(tunnel.establishments(), 1);
    assert_eq!(
        t.app.completion_search_path_state(&key),
        Some(&LoadState::Loaded)
    );
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

#[test]
fn interactive_request_replaces_quiet_worker() {
    let host = "fake://interactive_request_replaces_quiet_worker";
    let hold = Arc::new(Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .hold(hold.clone())
            .columns("public", "users", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    t.pump_until("the quiet worker connecting", TIMEOUT, |_| {
        server.attempts() == 1
    });
    let quiet = t.app.metadata_session(&key).expect("quiet worker");
    // The tree expands the connection: an interactive request.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    let interactive = t.app.metadata_session(&key).expect("new worker");
    assert_ne!(quiet, interactive, "the quiet worker was replaced");
    t.pump_until("the new attempt", TIMEOUT, |_| server.attempts() == 2);
    // The quiet worker gives up its attempt once it reads the Close:
    // until then it waits first, and would take the signal.
    t.pump_until("the quiet attempt given up", TIMEOUT, |_| {
        server.held() == 1
    });
    hold.notify_one();
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    let requests = server.metadata_requests();
    // What the quiet worker was asked went to the new one.
    assert!(
        requests.contains(&MetadataRequest::SearchPath),
        "{requests:?}"
    );
    assert!(requests.contains(&MetadataRequest::Schemas), "{requests:?}");
    assert!(
        requests.contains(&MetadataRequest::Databases),
        "{requests:?}"
    );
    assert_eq!(server.connections(), 1, "the quiet one never connected");
    assert_eq!(t.app.metadata_session(&key), Some(interactive));
}

#[test]
fn typing_while_metadata_loads_never_waits() {
    let host = "fake://typing_while_metadata_loads_never_waits";
    let hold = Arc::new(Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).meta_hold(hold.clone()).columns(
            "public",
            "users",
            &[("id", "int")],
        ),
    );
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    t.pump_until("the search path asked", TIMEOUT, |_| {
        server
            .metadata_requests()
            .contains(&MetadataRequest::SearchPath)
    });
    let started = Instant::now();
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(" from us");
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(t
        .app
        .tabs()
        .active()
        .buffer
        .text()
        .ends_with("select 1 from us"));
    assert_eq!(
        t.app.completion_search_path_state(&key),
        Some(&LoadState::Pending)
    );
    // Let every answer through, one per signal.
    let deadline = Instant::now() + TIMEOUT;
    while !loaded(&t.app, &key, "public") {
        assert!(Instant::now() < deadline, "timed out loading");
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
        if state(&t.app, &key, "public").is_some() {
            assert_ne!(state(&t.app, &key, "public"), Some(LoadState::NeedsLogin));
        }
    }
}

#[test]
fn reload_drops_stale_answers() {
    let host = "fake://reload_drops_stale_answers";
    let hold = Arc::new(Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).meta_hold(hold.clone()).columns(
            "public",
            "users",
            &[("id", "int")],
        ),
    );
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    t.pump_until("the search path asked", TIMEOUT, |_| {
        count(&server, &MetadataRequest::SearchPath) == 1
    });
    let first = t.app.metadata_session(&key).expect("worker");
    // The old worker waits on its first answer.
    let asked = server.metadata_requests().len();
    run_palette(&mut t, Msg::KeyReloadConnection);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    let second = t.app.metadata_session(&key).expect("new worker");
    assert_ne!(first, second);
    t.pump_until("the new worker's first request", TIMEOUT, |_| {
        server.metadata_requests().len() == asked + 1
    });
    // The old worker's answer goes first: dropped.
    hold.notify_one();
    t.pump_for(Duration::from_millis(200));
    assert_eq!(t.app.metadata().search_path(&key), None, "stale answer");
    assert_eq!(
        t.app.completion_search_path_state(&key),
        Some(&LoadState::Pending)
    );
    // The new worker's answers load.
    let deadline = Instant::now() + TIMEOUT;
    while !loaded(&t.app, &key, "public") {
        assert!(Instant::now() < deadline, "timed out loading");
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
    }
    assert_eq!(
        t.app.metadata().search_path(&key),
        Some(&["public".to_string()][..])
    );
}

fn ddl_server(name: &str) -> (String, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host)
            .columns("public", "users", &[("id", "int")])
            .respond("create table novo(id int)", FakeExec::Ddl),
    );
    (host, server)
}

fn run_text(t: &mut TestApp, sql: &str) {
    t.key(KeyCode::Char('a'), KeyModifiers::CONTROL);
    t.type_str(sql);
    t.plain(KeyCode::F(5));
}

fn ok_entries(app: &App, sql: &str) -> usize {
    app.output()
        .entries
        .iter()
        .filter(|e| e.sql == sql && e.status == RunStatus::Ok)
        .count()
}

#[test]
fn ddl_refreshes_schema() {
    let (host, server) = ddl_server("ddl_refreshes_schema");
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", &host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    let worker = t.app.metadata_session(&key);
    assert_eq!(count(&server, &tables("public")), 1);
    run_text(&mut t, "create table novo(id int)");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "create table novo(id int)") == 1
    });
    t.pump_until("the reload", TIMEOUT, |a| {
        count(&server, &tables("public")) == 2 && loaded(a, &key, "public")
    });
    let requests = server.metadata_requests();
    let loads = schema_requests(&requests);
    for kind in ["tables", "columns", "fks"] {
        let n = loads
            .iter()
            .filter(|(k, s)| *k == kind && s == "public")
            .count();
        assert_eq!(n, 2, "{kind}: {loads:?}");
    }
    assert_eq!(t.app.metadata_session(&key), worker, "same worker");

    // In manual mode, only once committed.
    let (host, server) = ddl_server("ddl_refreshes_schema_manual");
    let toml = fake_toml("postgres", &host, "none", "transactions = \"manual\"\n");
    let mut t = TestApp::with_connections_toml(&toml);
    pick_first(&mut t);
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    run_text(&mut t, "create table novo(id int)");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "create table novo(id int)") == 1
    });
    t.pump_for(Duration::from_millis(150));
    assert_eq!(
        count(&server, &tables("public")),
        1,
        "not before the commit"
    );
    t.plain(KeyCode::F(7));
    t.pump_until("the reload", TIMEOUT, |a| {
        count(&server, &tables("public")) == 2 && loaded(a, &key, "public")
    });
    assert_eq!(server.commits(), 1);
}

#[test]
fn ddl_rolled_back_does_not_refresh() {
    let (host, server) = ddl_server("ddl_rolled_back_does_not_refresh");
    let toml = fake_toml("postgres", &host, "none", "transactions = \"manual\"\n");
    let mut t = TestApp::with_connections_toml(&toml);
    pick_first(&mut t);
    let key = pg_key();
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    run_text(&mut t, "create table novo(id int)");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "create table novo(id int)") == 1
    });
    t.plain(KeyCode::F(8));
    t.pump_until("the rollback", TIMEOUT, |_| server.rollbacks() == 1);
    // A later commit has no DDL to refresh for.
    run_text(&mut t, "select 2");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 2") == 1);
    t.plain(KeyCode::F(7));
    t.pump_until("the commit", TIMEOUT, |_| server.commits() == 1);
    t.pump_for(Duration::from_millis(150));
    assert_eq!(count(&server, &tables("public")), 1);
}

#[test]
fn mysql_search_path_is_the_tab_database() {
    let host = "fake://mysql_search_path_is_the_tab_database";
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["shop", "other"])
            .columns("shop", "orders", &[("id", "int")]),
    );
    let toml = fake_toml("mysql", host, "none", "").replace("database = \"app\"\n", "");
    let mut t = TestApp::with_connections_toml(&toml);
    pick_first(&mut t);
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("shop"));
    let key = MetaKey::new("f1", None);
    t.pump_until("the database", TIMEOUT, |a| loaded(a, &key, "shop"));
    let requests = server.metadata_requests();
    assert!(
        !requests.contains(&MetadataRequest::SearchPath),
        "{requests:?}"
    );
    let loads = schema_requests(&requests);
    assert!(loads.iter().all(|(_, s)| s == "shop"), "{loads:?}");
    assert_eq!(loads.len(), 3, "{loads:?}");
    let tab = t.app.tabs().active().id;
    assert_eq!(
        t.app.completion_catalog(tab),
        Some((key, Some(vec!["shop".to_string()])))
    );
}

#[test]
fn metadata_failure_noted_once() {
    // SQLite refuses an unknown schema (PostgreSQL and MySQL answer an
    // empty one).
    let mut t = TestApp::new();
    t.pick_connection();
    let key = MetaKey::new("c1", None);
    t.pump_until("main", TIMEOUT, |a| loaded(a, &key, "main"));
    t.app.ensure_schema(&key, "outro", Trigger::Implicit);
    t.pump_until("the failure", TIMEOUT, |a| {
        matches!(state(a, &key, "outro"), Some(LoadState::Failed(_)))
    });
    let notice = trf(
        Msg::CompletionMetaNotice,
        &[("schema", &"outro"), ("msg", &"")],
    );
    t.pump_until("the notice", TIMEOUT, |a| warnings_about(a, &notice) == 1);
    t.pump_for(Duration::from_millis(150));
    assert_eq!(
        warnings_about(&t.app, &notice),
        1,
        "once for three requests"
    );
    assert!(
        t.app.status_message().is_none(),
        "{:?}",
        t.app.status_message()
    );
    // An implicit trigger does not try again.
    t.app.ensure_schema(&key, "outro", Trigger::Implicit);
    t.pump_for(Duration::from_millis(150));
    assert_eq!(warnings_about(&t.app, &notice), 1);
    // An explicit one does, in a new generation: noted again.
    t.app.ensure_schema(&key, "outro", Trigger::Explicit);
    t.pump_until("the second notice", TIMEOUT, |a| {
        warnings_about(a, &notice) == 2
    });
    assert!(matches!(
        state(&t.app, &key, "outro"),
        Some(LoadState::Failed(_))
    ));
    t.pump_until("main again", TIMEOUT, |a| loaded(a, &key, "main"));
}

#[test]
fn reload_snippets_reads_file() {
    let mut t = TestApp::new();
    assert!(t.app.snippets().get("mine", Dialect::Postgres).is_none());
    let path = t.tmp.path().join("config").join("snippets.toml");
    assert!(path.parent().unwrap().is_dir(), "{path:?}");
    std::fs::write(
        &path,
        "[[snippet]]\nprefix = \"mine\"\nbody = \"SELECT 42\"\n",
    )
    .unwrap();
    run_palette(&mut t, Msg::KeyReloadSnippets);
    assert!(t.app.snippets().get("mine", Dialect::Postgres).is_some());
    assert!(t.app.snippets().get("sel", Dialect::Postgres).is_some());

    // An invalid file: only the built-ins, and a warning in the Output.
    std::fs::write(&path, "[[snippet]]\nprefix = \"x\"\nbody = \"${\"\n").unwrap();
    run_palette(&mut t, Msg::KeyReloadSnippets);
    assert!(t.app.snippets().get("mine", Dialect::Postgres).is_none());
    assert!(t.app.snippets().get("sel", Dialect::Postgres).is_some());
    let line = trf(Msg::SnippetsInvalid, &[("line", &3), ("msg", &"")]);
    let line = line.trim_end_matches(": ").to_string();
    t.pump_until("the warning", TIMEOUT, |a| warnings_about(a, &line) == 1);
}

/// Closes the active tab (`Ctrl+W`).
fn close_tab(t: &mut TestApp) {
    t.key(KeyCode::Char('w'), KeyModifiers::CONTROL);
    // The restored console has text: discard it.
    if matches!(t.app.modal(), Some(Modal::Confirm { .. })) {
        t.plain(KeyCode::Enter);
    }
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

/// Waits until the search path of `key` and every schema in it loaded.
fn wait_loaded(t: &mut TestApp, key: &MetaKey) {
    t.pump_until("completion's metadata", TIMEOUT, |a| {
        let cache = a.metadata();
        a.completion_search_path_state(key) == Some(&LoadState::Loaded)
            && cache.search_path(key).is_some_and(|path| {
                path.iter()
                    .all(|s| cache.schema_state(key, s) == Some(&LoadState::Loaded))
            })
    });
}

#[test]
fn closing_the_only_tab_closes_its_completion_worker() {
    let host = "fake://closing_the_only_tab_closes_its_completion_worker";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).columns("public", "users", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    wait_loaded(&mut t, &key);
    assert!(t.app.metadata_session(&key).is_some());
    close_tab(&mut t);
    t.pump_until("the worker to close", TIMEOUT, |a| {
        a.metadata_session(&key).is_none() && server.open_sessions() == 0
    });
    // What loaded stays cached.
    assert!(loaded(&t.app, &key, "public"));
}

#[test]
fn tree_keeps_the_worker_of_a_key_it_expanded() {
    let host = "fake://tree_keeps_the_worker_of_a_key_it_expanded";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).columns("public", "users", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    wait_loaded(&mut t, &key);
    let worker = t.app.metadata_session(&key).expect("worker");
    // The tree expands the connection, then its database `app`.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.pump_until("the databases", TIMEOUT, |a| {
        a.metadata().databases("f1").is_some()
    });
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    close_tab(&mut t);
    t.pump_for(Duration::from_millis(200));
    assert_eq!(
        t.app.metadata_session(&key),
        Some(worker),
        "the tree uses it"
    );
    assert_eq!(server.open_sessions(), 1);
    // Expanding a schema goes through it, as before.
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Enter);
    t.pump_until("the tables", TIMEOUT, |a| {
        a.metadata().tables(&key, "public").is_some()
    });
    assert_eq!(t.app.metadata_session(&key), Some(worker));
}

#[test]
fn ssh_completion_lease_ends_with_its_tab() {
    let name = "ssh_completion_lease_ends_with_its_tab";
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host).columns("public", "users", &[("id", "int")]),
    );
    let ssh = ssh_host(name);
    register_fake_ssh(&ssh, FakeSsh::default());
    let toml = format!(
        "{}[connection.ssh]\nhost = \"{ssh}\"\n",
        fake_toml("postgres", &host, "none", "")
    );
    let mut t = restored(&toml);
    let key = pg_key();
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    wait_loaded(&mut t, &key);
    // The tab's session and completion's worker.
    assert_eq!(t.app.tunnels().leases(), 2);
    close_tab(&mut t);
    t.pump_until("no lease left", TIMEOUT, |a| a.tunnels().leases() == 0);
    assert!(t.app.metadata_session(&key).is_none());
    t.pump_until("the sessions closed", TIMEOUT, |_| {
        server.open_sessions() == 0
    });
}

/// A Postgres fake at `host` that refuses every connection.
fn down(host: &str) -> FakeServer {
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).connect(FakeConnect::Fail(DbError::Connect("down".into()))),
    )
}

fn conn_notice() -> String {
    trf(
        Msg::CompletionConnNotice,
        &[("conn", &"fake"), ("msg", &"")],
    )
}

#[test]
fn quiet_connection_failure_retried_when_the_tab_connects() {
    let host = "fake://quiet_connection_failure_retried_when_the_tab_connects";
    down(host);
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    t.pump_until("the quiet load to fail", TIMEOUT, |a| {
        matches!(
            a.completion_search_path_state(&key),
            Some(LoadState::Failed(_))
        )
    });
    // Silent: the tab's own session reports its connection errors.
    t.pump_for(Duration::from_millis(100));
    assert_eq!(warnings_about(&t.app, &conn_notice()), 0);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    // Never retried on its own.
    assert!(t.app.metadata_session(&key).is_none());
    // The server is back; the tab connects.
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).columns("public", "users", &[("id", "int")]),
    );
    t.plain(KeyCode::F(5));
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 1") == 1);
    wait_loaded(&mut t, &key);
    assert!(t.app.metadata().columns(&key, "public", "users").is_some());
    assert_eq!(server.connections(), 2, "the tab's session and the worker");
    assert_eq!(warnings_about(&t.app, &conn_notice()), 0);
}

#[test]
fn explicit_load_notes_a_connection_failure_once() {
    let host = "fake://explicit_load_notes_a_connection_failure_once";
    let server = down(host);
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    t.pump_until("the quiet load to fail", TIMEOUT, |a| {
        matches!(
            a.completion_search_path_state(&key),
            Some(LoadState::Failed(_))
        )
    });
    t.pump_for(Duration::from_millis(100));
    assert_eq!(
        warnings_about(&t.app, &conn_notice()),
        0,
        "implicit: silent"
    );
    let attempts = server.attempts();
    let tab = t.app.tabs().active().id;
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    t.pump_until("the notice", TIMEOUT, |a| {
        warnings_about(a, &conn_notice()) == 1
    });
    t.pump_for(Duration::from_millis(200));
    assert_eq!(warnings_about(&t.app, &conn_notice()), 1, "once");
    assert_eq!(server.attempts(), attempts + 1, "no retry loop");
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert!(matches!(
        t.app.completion_search_path_state(&key),
        Some(LoadState::Failed(_))
    ));
}

#[test]
fn palette_reload_from_the_editor_leaves_the_tree_alone() {
    let host = "fake://palette_reload_from_the_editor_leaves_the_tree_alone";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).columns("public", "users", &[("id", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    wait_loaded(&mut t, &key);
    assert_eq!(t.app.focus(), Focus::Editor);
    let databases = count(&server, &MetadataRequest::Databases);
    assert_eq!(count(&server, &MetadataRequest::SearchPath), 1);
    let screen = t.screen();
    run_palette(&mut t, Msg::KeyReloadConnection);
    assert_eq!(t.app.focus(), Focus::Editor, "the tree is not focused");
    t.pump_until("completion's requests again", TIMEOUT, |a| {
        count(&server, &MetadataRequest::SearchPath) == 2
            && count(&server, &tables("public")) == 2
            && loaded(a, &key, "public")
    });
    wait_loaded(&mut t, &key);
    // No tree node was expanded, so the tree asked nothing.
    assert_eq!(count(&server, &MetadataRequest::Databases), databases);
    assert_eq!(t.screen(), screen, "nothing else changed on screen");
}

#[test]
fn password_dialog_asked_once_per_explicit_load() {
    let host = "fake://password_dialog_asked_once_per_explicit_load";
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .password("ok")
            .columns("public", "users", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", host, "keyring", ""));
    let key = pg_key();
    t.pump_until("the quiet load to give up", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::NeedsLogin)
    });
    assert!(!t.app.completion_asks_password(&key));
    let tab = t.app.tabs().active().id;
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    assert!(t.app.completion_asks_password(&key));
    t.pump_until("the password dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Password { .. }))
    });
    // The dialog it asked for opened: a later failure asks nothing.
    assert!(!t.app.completion_asks_password(&key));
    t.plain(KeyCode::Esc);
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    // Again, now answered: loaded, and nothing left to ask for.
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    t.pump_until("the password dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Password { .. }))
    });
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    wait_loaded(&mut t, &key);
    assert!(!t.app.completion_asks_password(&key));
}

fn mysql_ddl_server(name: &str) -> (String, FakeServer) {
    let host = format!("fake://{name}");
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(&host)
            .databases(&["shop"])
            .columns("shop", "orders", &[("id", "int")])
            .respond("create table novo(id int)", FakeExec::Ddl),
    );
    (host, server)
}

#[test]
fn mysql_ddl_refreshes_at_once_even_in_manual_mode() {
    let (host, server) = mysql_ddl_server("mysql_ddl_refreshes_at_once_even_in_manual_mode");
    let toml = fake_toml("mysql", &host, "none", "transactions = \"manual\"\n")
        .replace("database = \"app\"\n", "");
    let mut t = TestApp::with_connections_toml(&toml);
    pick_first(&mut t);
    let key = MetaKey::new("f1", None);
    t.pump_until("the database", TIMEOUT, |a| loaded(a, &key, "shop"));
    let worker = t.app.metadata_session(&key);
    assert_eq!(count(&server, &tables("shop")), 1);
    run_text(&mut t, "create table novo(id int)");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "create table novo(id int)") == 1
    });
    // MySQL commits DDL implicitly: no wait for a commit.
    t.pump_until("the refresh", TIMEOUT, |a| {
        count(&server, &tables("shop")) == 2 && loaded(a, &key, "shop")
    });
    assert_eq!(t.app.metadata_session(&key), worker, "same worker");
    assert_eq!(server.commits(), 0);
    // A rollback afterwards takes nothing back, and a commit adds nothing.
    t.plain(KeyCode::F(8));
    t.pump_until("the rollback", TIMEOUT, |_| server.rollbacks() == 1);
    run_text(&mut t, "select 2");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 2") == 1);
    t.plain(KeyCode::F(7));
    t.pump_until("the commit", TIMEOUT, |_| server.commits() == 1);
    t.pump_for(Duration::from_millis(150));
    assert_eq!(count(&server, &tables("shop")), 2);
    assert!(loaded(&t.app, &key, "shop"));
}

#[test]
fn typed_commit_refreshes_after_ddl() {
    let (host, server) = ddl_server("typed_commit_refreshes_after_ddl");
    let toml = fake_toml("postgres", &host, "none", "transactions = \"manual\"\n");
    let mut t = TestApp::with_connections_toml(&toml);
    pick_first(&mut t);
    let key = pg_key();
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    run_text(&mut t, "create table novo(id int)");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "create table novo(id int)") == 1
    });
    t.pump_for(Duration::from_millis(150));
    assert_eq!(
        count(&server, &tables("public")),
        1,
        "not before the commit"
    );
    run_text(&mut t, "commit");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "commit") == 1);
    t.pump_until("the refresh", TIMEOUT, |a| {
        count(&server, &tables("public")) == 2 && loaded(a, &key, "public")
    });

    // A typed rollback forgets the DDL: the next commit refreshes nothing.
    let (host, server) = ddl_server("typed_commit_refreshes_after_ddl_rollback");
    let toml = fake_toml("postgres", &host, "none", "transactions = \"manual\"\n");
    let mut t = TestApp::with_connections_toml(&toml);
    pick_first(&mut t);
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    run_text(&mut t, "create table novo(id int)");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "create table novo(id int)") == 1
    });
    run_text(&mut t, "rollback");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "rollback") == 1);
    run_text(&mut t, "select 2");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "select 2") == 1);
    run_text(&mut t, "commit");
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, "commit") == 1);
    t.pump_for(Duration::from_millis(150));
    assert_eq!(count(&server, &tables("public")), 1);
}

#[test]
fn mysql_tab_without_database_lists_databases_as_schemas() {
    let host = "fake://mysql_tab_without_database_lists_databases_as_schemas";
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["shop", "other"])
            .schemas(&["shop", "other"]),
    );
    let toml = fake_toml("mysql", host, "none", "").replace("database = \"app\"\n", "");
    let session = one_restored_tab().replace("database = \"app\"\n", "");
    let t = TestApp::with_connections_toml(&toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    let mut t = t;
    assert_eq!(t.app.tabs().active().database, None);
    let key = MetaKey::new("f1", None);
    t.pump_until("the schemas", TIMEOUT, |a| {
        a.metadata().schemas(&key).is_some()
    });
    t.pump_for(Duration::from_millis(100));
    let requests = server.metadata_requests();
    assert!(
        !requests.contains(&MetadataRequest::SearchPath),
        "{requests:?}"
    );
    assert_eq!(count(&server, &MetadataRequest::Schemas), 1);
    assert!(schema_requests(&requests).is_empty(), "{requests:?}");
    let tab = t.app.tabs().active().id;
    assert_eq!(
        t.app.completion_catalog(tab),
        Some((key.clone(), Some(Vec::new())))
    );
    assert_eq!(
        t.app.completion_search_path_state(&key),
        Some(&LoadState::Loaded)
    );
    let names: Vec<&str> = t
        .app
        .metadata()
        .schemas(&key)
        .unwrap()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["shop", "other"], "the databases, as schemas");
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
}

#[test]
fn bad_snippets_file_warns_at_startup() {
    let mut t = TestApp::new().restart(|p| {
        std::fs::write(
            p.config_dir.join("snippets.toml"),
            "[[snippet]]\nprefix = \"x\"\nbody = \"${\"\n",
        )
        .unwrap();
    });
    let line = trf(Msg::SnippetsInvalid, &[("line", &3), ("msg", &"")]);
    let line = line.trim_end_matches(": ").to_string();
    t.pump_until("the warning", TIMEOUT, |a| warnings_about(a, &line) == 1);
    let (status, level) = t.app.status_message().expect("a status");
    assert!(status.contains(&line), "{status}");
    assert_eq!(level, MessageLevel::Warning);
    assert!(t.app.snippets().get("sel", Dialect::Postgres).is_some());
}

#[test]
fn palette_reload_asks_again_what_the_tree_shows() {
    let host = "fake://palette_reload_asks_again_what_the_tree_shows";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).columns("public", "users", &[("id", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    wait_loaded(&mut t, &key);
    let table = MetadataRequest::Table {
        schema: "public".into(),
        table: "users".into(),
    };
    // The tree shows the connection, `app`, `public` and table `users`.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    for _ in 0..3 {
        t.plain(KeyCode::Enter);
        t.plain(KeyCode::Down);
    }
    t.plain(KeyCode::Enter);
    t.pump_until("the table", TIMEOUT, |a| {
        a.metadata().table(&key, "public", "users").is_some()
    });
    assert_eq!(count(&server, &table), 1);
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    let screen = t.screen();
    let databases = count(&server, &MetadataRequest::Databases);
    run_palette(&mut t, Msg::KeyReloadConnection);
    assert_eq!(t.app.focus(), Focus::Editor);
    // What the tree shows is asked again; nothing collapses or expands.
    t.pump_until("the tree's table again", TIMEOUT, |a| {
        count(&server, &table) == 2 && a.metadata().table(&key, "public", "users").is_some()
    });
    wait_loaded(&mut t, &key);
    assert_eq!(count(&server, &MetadataRequest::Databases), databases);
    assert_eq!(count(&server, &tables("public")), 2, "one for both");
    assert_eq!(t.screen(), screen);
}

// ---- Keys, auto-open, accepting and snippets in the editor (design §6.6, §6.7) ----

/// Far enough in the future for any pending auto-open.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

/// A fake PostgreSQL server with `orders(id, customer_id, total)` and
/// `customers(id, name)` in `public`, `orders.customer_id` referencing
/// `customers.id`.
fn shop_server(name: &str) -> String {
    let host = format!("fake://{name}");
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host)
            .columns(
                "public",
                "orders",
                &[("id", "int"), ("customer_id", "int"), ("total", "numeric")],
            )
            .columns("public", "customers", &[("id", "int"), ("name", "text")])
            .foreign_key(ForeignKey {
                name: Some("orders_customer_fk".into()),
                from_schema: "public".into(),
                from_table: "orders".into(),
                from_columns: vec!["customer_id".into()],
                to_schema: "public".into(),
                to_table: "customers".into(),
                to_columns: vec!["id".into()],
            }),
    );
    host
}

/// An app whose empty console is on [`shop_server`] `name`, with its
/// completion metadata loaded.
fn shop(name: &str) -> TestApp {
    let host = shop_server(name);
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", &host, "none", ""));
    pick_first(&mut t);
    wait_loaded(&mut t, &pg_key());
    assert_eq!(t.app.tabs().active().buffer.text(), "");
    t
}

fn text(t: &TestApp) -> String {
    t.app.tabs().active().buffer.text()
}

fn list(t: &TestApp) -> Option<&CompletionState> {
    t.app.tabs().active().completion.as_ref()
}

fn labels(t: &TestApp) -> Vec<String> {
    labels_of(&t.app)
}

/// The labels of the active tab's open list, from inside `pump_until`.
fn labels_of(app: &App) -> Vec<String> {
    app.tabs()
        .active()
        .completion
        .as_ref()
        .map(|l| l.items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

fn selected_label(t: &TestApp) -> Option<String> {
    list(t)
        .and_then(|l| l.selected_item())
        .map(|i| i.label.clone())
}

fn ctrl(t: &mut TestApp, c: char) {
    t.key(KeyCode::Char(c), KeyModifiers::CONTROL);
}

fn ctrl_space(t: &mut TestApp) {
    ctrl(t, ' ');
}

/// The active tab's snippet placeholders as `(text, active)`.
fn placeholders(t: &TestApp) -> Vec<(String, bool)> {
    let tab = t.app.tabs().active();
    tab.snippet
        .as_ref()
        .map(|s| {
            s.session
                .ranges(&tab.buffer)
                .into_iter()
                .map(|(r, active)| (tab.buffer.slice_chars(r.start, r.end), active))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn auto_opens_after_delay() {
    let mut t = shop("auto_opens_after_delay");
    t.type_str("SELECT * FROM c");
    let before = Instant::now();
    t.plain(KeyCode::Char('u'));
    let after = Instant::now();
    let due = t
        .app
        .tabs()
        .active()
        .completion_due
        .expect("an auto-open due");
    let delay = Duration::from_millis(60);
    assert!(due >= before + delay && due <= after + delay, "{due:?}");
    assert_eq!(t.app.next_wakeup(), Some(due));
    // The moment the key was typed.
    let now = due - delay;
    t.app.poll_timers(now + Duration::from_millis(59));
    assert!(list(&t).is_none(), "not before the delay");
    t.app.poll_timers(now + Duration::from_millis(61));
    assert_eq!(labels(&t).first().map(String::as_str), Some("customers"));
    assert!(t.app.tabs().active().completion_due.is_none());
    // Typing with the list open filters it at once.
    t.plain(KeyCode::Char('s'));
    assert_eq!(labels(&t).first().map(String::as_str), Some("customers"));
    assert!(t.app.tabs().active().completion_due.is_none());
    // A char that is not part of a name closes it and is typed.
    t.plain(KeyCode::Char(' '));
    assert!(list(&t).is_none());
    assert_eq!(text(&t), "SELECT * FROM cus ");
    // `.` opens it too (after the delay), with the columns.
    t.type_str(";\nSELECT * FROM orders o WHERE o.");
    t.app.poll_timers(later());
    assert!(
        labels(&t).contains(&"customer_id".to_string()),
        "{:?}",
        labels(&t)
    );
}

#[test]
fn paste_and_undo_do_not_open() {
    let mut t = shop("paste_and_undo_do_not_open");
    t.send(AppEvent::Input(Event::Paste("SELECT * FROM cu".into())));
    assert!(t.app.tabs().active().completion_due.is_none());
    t.app.poll_timers(later());
    assert!(list(&t).is_none(), "a paste does not open");
    // Undo, redo and moves cancel what typing asked for.
    for (code, mods) in [
        (KeyCode::Char('z'), KeyModifiers::CONTROL),
        (KeyCode::Char('y'), KeyModifiers::CONTROL),
        (KeyCode::Left, KeyModifiers::NONE),
        (KeyCode::Backspace, KeyModifiers::NONE),
    ] {
        t.plain(KeyCode::Char('s'));
        assert!(t.app.tabs().active().completion_due.is_some());
        t.key(code, mods);
        assert!(
            t.app.tabs().active().completion_due.is_none(),
            "{code:?} {mods:?}"
        );
        t.app.poll_timers(later());
        assert!(list(&t).is_none(), "{code:?} {mods:?}");
    }
    assert_eq!(t.app.next_wakeup(), None);
}

#[test]
fn enter_accepts_tab_replaces_word() {
    let mut t = shop("enter_accepts_tab_replaces_word");
    t.type_str("SELECT customer FROM orders");
    t.plain(KeyCode::Home);
    for _ in 0.."SELECT cust".len() {
        t.plain(KeyCode::Right);
    }
    ctrl_space(&mut t);
    assert_eq!(selected_label(&t).as_deref(), Some("customer_id"));
    t.plain(KeyCode::Tab);
    assert_eq!(text(&t), "SELECT customer_id FROM orders");
    assert!(list(&t).is_none());
    // `Enter` replaces the prefix only.
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(" WHERE cu");
    ctrl_space(&mut t);
    assert_eq!(selected_label(&t).as_deref(), Some("customer_id"));
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "SELECT customer_id FROM orders WHERE customer_id");
    assert!(list(&t).is_none());
    assert!(t.app.tabs().active().completion_due.is_none());
    // Accepting is an undo step of its own.
    ctrl(&mut t, 'z');
    assert_eq!(text(&t), "SELECT customer_id FROM orders WHERE cu");
    ctrl(&mut t, 'y');
    // With the list closed, `Enter` breaks the line.
    t.plain(KeyCode::Enter);
    assert_eq!(
        text(&t),
        "SELECT customer_id FROM orders WHERE customer_id\n"
    );
    assert!(list(&t).is_none());
}

#[test]
fn esc_closes_list_only() {
    let mut t = shop("esc_closes_list_only");
    t.type_str("SELECT * FROM cu");
    t.app.poll_timers(later());
    assert!(list(&t).is_some());
    t.plain(KeyCode::Esc);
    assert!(list(&t).is_none());
    assert_eq!(text(&t), "SELECT * FROM cu");
    assert_eq!(t.app.focus(), Focus::Editor);
    assert!(t.app.modal().is_none());
    // Moving closes it too, and moves.
    ctrl_space(&mut t);
    assert!(list(&t).is_some());
    t.plain(KeyCode::Left);
    assert!(list(&t).is_none());
    assert_eq!(t.app.tabs().active().buffer.cursor().col, 15);
}

#[test]
fn ctrl_p_is_palette_when_closed() {
    let mut t = shop("ctrl_p_is_palette_when_closed");
    t.type_str("SELECT * FROM ");
    ctrl_space(&mut t);
    let n = labels(&t).len();
    assert!(n > 1, "{:?}", labels(&t));
    assert_eq!(list(&t).unwrap().selected, 0);
    // Open: Ctrl+P and Ctrl+N walk the list (wrapping), as the arrows do.
    ctrl(&mut t, 'p');
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(list(&t).unwrap().selected, n - 1);
    ctrl(&mut t, 'n');
    assert_eq!(list(&t).unwrap().selected, 0);
    t.plain(KeyCode::Down);
    assert_eq!(list(&t).unwrap().selected, 1);
    t.plain(KeyCode::Up);
    assert_eq!(list(&t).unwrap().selected, 0);
    // Ctrl+E closes it; closed, Ctrl+P is the palette again.
    ctrl(&mut t, 'e');
    assert!(list(&t).is_none());
    ctrl(&mut t, 'p');
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
}

#[test]
fn join_clause_accepted() {
    let mut t = shop("join_clause_accepted");
    t.type_str("SELECT * FROM orders o JOIN ");
    ctrl_space(&mut t);
    let first = list(&t)
        .and_then(|l| l.items.first())
        .cloned()
        .expect("items");
    assert_eq!(first.kind, ItemKind::Join, "{:?}", labels(&t));
    t.plain(KeyCode::Enter);
    assert_eq!(
        text(&t),
        "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id"
    );
}

#[test]
fn snippet_prefix_tab_expands_and_navigates() {
    let mut t = TestApp::new();
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    assert_eq!(text(&t), "SELECT *\nFROM table;");
    let buf = &t.app.tabs().active().buffer;
    assert_eq!(buf.selected_text().as_deref(), Some("table"));
    assert_eq!(
        placeholders(&t),
        vec![("*".to_string(), false), ("table".to_string(), true)]
    );
    t.type_str("users");
    assert_eq!(text(&t), "SELECT *\nFROM users;");
    t.plain(KeyCode::Tab);
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("*")
    );
    // Shift+Tab goes back, Tab forth again.
    t.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("users")
    );
    t.plain(KeyCode::Tab);
    t.type_str("id");
    t.plain(KeyCode::Tab);
    assert_eq!(text(&t), "SELECT id\nFROM users;");
    assert!(t.app.tabs().active().snippet.is_none(), "the session ended");
    // The cursor is at `$0`, before the `;`.
    assert_eq!(t.app.tabs().active().buffer.cursor().col, 10);
    // A Tab after a word that is no prefix indents, as before.
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str("\nfoo");
    t.plain(KeyCode::Tab);
    assert_eq!(text(&t), "SELECT id\nFROM users;\nfoo ");
}

#[test]
fn snippet_session_ends_on_esc_and_tab_switch() {
    let mut t = TestApp::new();
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    assert!(t.app.tabs().active().snippet.is_some());
    t.plain(KeyCode::Esc);
    assert!(t.app.tabs().active().snippet.is_none());
    assert_eq!(text(&t), "SELECT *\nFROM table;");
    // The expansion is one undo step.
    ctrl(&mut t, 'z');
    assert_eq!(text(&t), "sel");
    t.plain(KeyCode::Tab);
    assert!(t.app.tabs().active().snippet.is_some());
    let first = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    assert_ne!(t.app.tabs().active().id, first);
    let old = t.app.tabs().iter().find(|tab| tab.id == first).unwrap();
    assert!(old.snippet.is_none(), "switching tabs ends it");
    assert_eq!(old.buffer.text(), "SELECT *\nFROM table;");
    assert!(!old.buffer.in_group(), "its undo group is closed");
    // The cursor leaving the snippet ends it too.
    t.type_str("\nsel");
    t.plain(KeyCode::Tab);
    t.key(KeyCode::Home, KeyModifiers::CONTROL);
    assert!(t.app.tabs().active().snippet.is_none());
}

#[test]
fn list_tab_inside_snippet_accepts_item() {
    let mut t = shop("list_tab_inside_snippet_accepts_item");
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    t.type_str("cu");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("customers"));
    // Esc closes only the list: the session goes on.
    t.plain(KeyCode::Esc);
    assert!(list(&t).is_none());
    assert!(t.app.tabs().active().snippet.is_some());
    ctrl_space(&mut t);
    t.plain(KeyCode::Tab);
    assert_eq!(text(&t), "SELECT *\nFROM customers;");
    assert!(list(&t).is_none());
    assert_eq!(
        placeholders(&t),
        vec![("*".to_string(), false), ("customers".to_string(), true)]
    );
    t.plain(KeyCode::Tab);
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("*")
    );
    assert!(t.app.tabs().active().snippet.is_some());
}

#[test]
fn list_closes_on_tab_switch_and_focus() {
    let mut t = shop("list_closes_on_tab_switch_and_focus");
    t.type_str("SELECT * FROM cu");
    t.app.poll_timers(later());
    assert!(list(&t).is_some());
    let first = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    let old = t.app.tabs().iter().find(|tab| tab.id == first).unwrap();
    assert!(old.completion.is_none());
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().id, first);
    assert!(list(&t).is_none(), "coming back does not reopen it");
    // The focus leaving the editor.
    ctrl_space(&mut t);
    assert!(list(&t).is_some());
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Databases);
    assert!(list(&t).is_none());
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
    // A modal.
    ctrl_space(&mut t);
    assert!(list(&t).is_some());
    t.plain(KeyCode::F(12));
    assert!(matches!(t.app.modal(), Some(Modal::Help { .. })));
    assert!(list(&t).is_none());
    // A pending auto-open of a tab left behind never fires.
    t.plain(KeyCode::Esc);
    t.plain(KeyCode::Char('s'));
    ctrl(&mut t, 't');
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    t.app.poll_timers(later());
    assert!(list(&t).is_none());
}

#[test]
fn needs_login_footer_and_ctrl_space_asks() {
    let host = "fake://needs_login_footer_and_ctrl_space_asks";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .password("ok")
            .columns("public", "users", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", host, "keyring", ""));
    let key = pg_key();
    t.pump_until("the quiet load to give up", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::NeedsLogin)
    });
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(";");
    t.plain(KeyCode::Enter);
    t.type_str("select co");
    t.app.poll_timers(later());
    let state = list(&t).expect("the list opened");
    assert_eq!(state.status, MetaStatus::NeedsLogin);
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::CompletionNeedsLogin)), "{screen}");
    assert!(t.app.modal().is_none());
    // The real key: Ctrl+Space asks for the password.
    ctrl_space(&mut t);
    t.pump_until("the password dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Password { .. }))
    });
    assert!(list(&t).is_none(), "a modal closes the list");
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the schema", TIMEOUT, |a| loaded(a, &key, "public"));
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    assert_eq!(text(&t), "select 1;\nselect co");
    assert!(server.connections() >= 1);
    // Now the columns are there.
    t.plain(KeyCode::Backspace);
    t.plain(KeyCode::Backspace);
    t.type_str("* from users where i");
    ctrl_space(&mut t);
    assert_eq!(list(&t).map(|l| l.status), Some(MetaStatus::Ready));
    assert_eq!(selected_label(&t).as_deref(), Some("id"));
}

#[test]
fn list_refreshes_when_metadata_arrives() {
    let host = "fake://list_refreshes_when_metadata_arrives";
    let hold = Arc::new(Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).meta_hold(hold.clone()).columns(
            "public",
            "users",
            &[("id", "int")],
        ),
    );
    let mut t = restored(&fake_toml("postgres", host, "none", ""));
    let key = pg_key();
    t.pump_until("the search path asked", TIMEOUT, |_| {
        server
            .metadata_requests()
            .contains(&MetadataRequest::SearchPath)
    });
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(";\nselect * from users where i");
    ctrl_space(&mut t);
    assert_eq!(list(&t).map(|l| l.status), Some(MetaStatus::Loading));
    assert!(!labels(&t).contains(&"id".to_string()));
    let selected = selected_label(&t);
    assert!(selected.is_some());
    let deadline = Instant::now() + TIMEOUT;
    while !loaded(&t.app, &key, "public") {
        assert!(Instant::now() < deadline, "timed out loading");
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
    }
    // The open list took the new items, without a key; the selection
    // was never moved, so the new best item is selected.
    assert_eq!(list(&t).map(|l| l.status), Some(MetaStatus::Ready));
    assert_eq!(labels(&t).first().map(String::as_str), Some("id"));
    assert_ne!(selected_label(&t), selected);
    assert_eq!(selected_label(&t).as_deref(), Some("id"));
    // Typing selects the best item again.
    t.plain(KeyCode::Char('d'));
    assert_eq!(selected_label(&t).as_deref(), Some("id"));
}

#[test]
fn ctrl_space_without_suggestions_shows_it_briefly() {
    let mut t = shop("ctrl_space_without_suggestions_shows_it_briefly");
    t.type_str("SELECT 'zzz");
    t.app.poll_timers(later());
    assert!(list(&t).is_none(), "nothing opens inside a string");
    ctrl_space(&mut t);
    let until = list(&t)
        .and_then(|l| l.empty_until)
        .expect("no suggestions");
    assert!(labels(&t).is_empty());
    assert!(t.screen().contains(tr(Msg::CompletionNoSuggestions)));
    assert_eq!(t.app.next_wakeup(), Some(until));
    t.app.poll_timers(until + Duration::from_millis(1));
    assert!(list(&t).is_none());
}

#[test]
fn completion_popup_in_editor() {
    let mut t = shop("completion_popup_in_editor");
    t.type_str("SELECT * FROM orders o WHERE o.");
    ctrl_space(&mut t);
    assert!(list(&t).is_some());
    let screen = t.screen_sized(100, 30);
    insta::assert_snapshot!(screen);
}

// ---- vim (design §6.6; Review Focus 5) ----

/// A vim app on the SQLite fixture (`customers`, `five`, `n`), its
/// completion metadata loaded.
fn vim_fixture() -> TestApp {
    let mut t = TestApp::vim();
    t.pick_connection();
    wait_loaded(&mut t, &MetaKey::new("c1", None));
    t
}

fn vim_mode(t: &TestApp) -> Mode {
    t.app.tabs().active().vim.mode()
}

#[test]
fn vim_keys_follow_design() {
    let mut t = vim_fixture();
    t.keys("iSELECT * FROM cu");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("customers"));
    // The first Esc closes only the list; the second leaves insert.
    t.keys("<Esc>");
    assert!(list(&t).is_none());
    assert_eq!(vim_mode(&t), Mode::Insert);
    t.keys("<Esc>");
    assert_eq!(vim_mode(&t), Mode::Normal);
    assert_eq!(text(&t), "SELECT * FROM cu");
    // Ctrl+N with the list closed opens it; Ctrl+N/Ctrl+P walk it.
    t.keys("A<BS><BS><C-n>");
    let n = labels(&t).len();
    assert!(n > 2, "{:?}", labels(&t));
    assert_eq!(list(&t).unwrap().selected, 0);
    t.keys("<C-n>");
    assert_eq!(list(&t).unwrap().selected, 1);
    t.keys("<C-p><C-p>");
    assert_eq!(list(&t).unwrap().selected, n - 1);
    // Ctrl+E closes it and stays in insert.
    t.keys("<C-e>");
    assert!(list(&t).is_none());
    assert_eq!(vim_mode(&t), Mode::Insert);
    assert!(t.app.modal().is_none());
    // Ctrl+P with the list closed opens it too; Ctrl+Y accepts.
    t.keys("<C-p>");
    assert!(t.app.modal().is_none());
    assert_eq!(selected_label(&t).as_deref(), Some("customers"));
    t.keys("<C-y>");
    assert_eq!(text(&t), "SELECT * FROM customers");
    assert!(list(&t).is_none());
    assert_eq!(vim_mode(&t), Mode::Insert);
    // With the list closed, Enter breaks the line.
    t.keys("<CR>");
    assert_eq!(text(&t), "SELECT * FROM customers\n");
    // Ctrl+Space opens it in insert.
    t.keys("WHERE na<C-Space>");
    assert_eq!(selected_label(&t).as_deref(), Some("name"));
    t.keys("<Esc><Esc>");
    assert_eq!(vim_mode(&t), Mode::Normal);
    // Normal mode: Ctrl+P is the palette.
    t.keys("<C-p>");
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
}

#[test]
fn ctrl_e_closes_list_else_explains() {
    let mut t = vim_fixture();
    t.keys("iSELECT * FROM cu");
    t.app.poll_timers(later());
    assert!(list(&t).is_some());
    // Open: Ctrl+E only closes the list.
    t.keys("<C-e>");
    assert!(list(&t).is_none());
    assert_eq!(vim_mode(&t), Mode::Insert);
    assert!(t.app.tabs().active().running.is_none());
    assert!(t.app.output().entries.is_empty());
    // Closed: Ctrl+E explains the statement, still in insert.
    // Typing does not open it again until its timer runs.
    t.keys("stomers");
    assert!(list(&t).is_none());
    t.keys("<C-e>");
    assert_eq!(vim_mode(&t), Mode::Insert);
    assert!(t.app.tabs().active().running.is_some());
    t.pump_until("the plan", TIMEOUT, |a| {
        a.tabs().active().running.is_none()
            && a.output()
                .entries
                .iter()
                .any(|e| e.kind == StatementKind::Explain && e.status == RunStatus::Ok)
    });
    assert!(t
        .app
        .tabs()
        .active()
        .results
        .active()
        .is_some_and(|r| r.plan.is_some()));
}

#[test]
fn vim_dot_repeats_accepted_item_and_snippet() {
    let mut t = vim_fixture();
    t.keys("iselect * from foo, bar<Esc>");
    let original = text(&t);
    t.keys("/foo<CR>ciwcu");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("customers"));
    t.keys("<CR><Esc>");
    assert_eq!(text(&t), "select * from customers, bar");
    t.keys("/bar<CR>.");
    assert_eq!(text(&t), "select * from customers, customers");
    // `u` undoes the `.`, then the whole first insert, item included.
    t.keys("u");
    assert_eq!(text(&t), "select * from customers, bar");
    t.keys("u");
    assert_eq!(text(&t), original);
    // A snippet: its final text is what `.` puts in again.
    t.keys("osel<Tab>users<Tab><Esc>");
    assert_eq!(text(&t), format!("{original}\nSELECT *\nFROM users;"));
    assert!(t.app.tabs().active().snippet.is_none());
    assert_eq!(vim_mode(&t), Mode::Normal);
    t.keys("G.");
    assert_eq!(
        text(&t),
        format!("{original}\nSELECT *\nFROM users;\nSELECT *\nFROM users;")
    );
    t.keys("u");
    assert_eq!(text(&t), format!("{original}\nSELECT *\nFROM users;"));
    t.keys("u");
    assert_eq!(text(&t), original);
}

// ---- Review fixes: timers, chords, selection, named schemas, vim repeat ----

#[test]
fn snippet_keys_cancel_the_auto_open() {
    let mut t = TestApp::new();
    // Tab expanding the prefix just typed.
    t.type_str("sel");
    t.plain(KeyCode::Tab);
    assert!(t.app.tabs().active().completion_due.is_none());
    t.app.poll_timers(later());
    assert!(list(&t).is_none(), "nothing opens over the placeholder");
    // Tab to the next placeholder right after typing.
    t.type_str("users");
    t.plain(KeyCode::Tab);
    assert!(t.app.tabs().active().completion_due.is_none());
    t.app.poll_timers(later());
    assert!(
        list(&t).is_none(),
        "nothing opens over the next placeholder"
    );
    assert_eq!(
        t.app.tabs().active().buffer.selected_text().as_deref(),
        Some("*")
    );
    assert_eq!(
        placeholders(&t),
        vec![("*".to_string(), true), ("users".to_string(), false)]
    );
    // The next Tab ends the snippet (no list took it).
    t.plain(KeyCode::Tab);
    assert_eq!(text(&t), "SELECT *\nFROM users;");
    assert!(t.app.tabs().active().snippet.is_none(), "the session ended");
    // Shift+Tab right after typing does not leave one either.
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str("\nsel");
    t.plain(KeyCode::Tab);
    t.type_str("users");
    t.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert!(t.app.tabs().active().completion_due.is_none());
    t.app.poll_timers(later());
    assert!(list(&t).is_none());
    assert!(t.app.tabs().active().snippet.is_some());
}

#[test]
fn ctrl_shift_chords_are_not_the_lists() {
    let mut t = shop("ctrl_shift_chords_are_not_the_lists");
    t.type_str("SELECT * FROM ");
    let shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
    for code in [KeyCode::Char('N'), KeyCode::Char('n')] {
        ctrl_space(&mut t);
        assert_eq!(list(&t).map(|l| l.selected), Some(0));
        t.key(code, shift);
        assert_ne!(
            list(&t).map(|l| l.selected),
            Some(1),
            "{code:?} walked the list"
        );
        t.plain(KeyCode::Esc);
    }
    for c in ['Y', 'y'] {
        ctrl_space(&mut t);
        t.key(KeyCode::Char(c), shift);
        assert_eq!(text(&t), "SELECT * FROM ", "Ctrl+Shift+{c} accepted");
        t.plain(KeyCode::Esc);
    }
    // Ctrl+Shift+P is the palette's, not the list's.
    ctrl_space(&mut t);
    t.key(KeyCode::Char('P'), shift);
    assert!(list(&t).is_none());
    assert!(matches!(t.app.modal(), Some(Modal::Palette(_))));
}

#[test]
fn typing_a_schema_loads_it_quietly() {
    let host = "fake://typing_a_schema_loads_it_quietly";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .schemas(&["public", "other"])
            .columns("public", "users", &[("id", "int")])
            .columns("other", "things", &[("y", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    wait_loaded(&mut t, &key);
    t.pump_until("the schemas listed", TIMEOUT, |a| {
        a.metadata().schemas(&key).is_some()
    });
    assert_eq!(count(&server, &tables("other")), 0);
    t.type_str("SELECT * FROM other.");
    t.app.poll_timers(later());
    assert!(
        !t.app.completion_asks_password(&key),
        "a quiet load never asks"
    );
    t.pump_until("the schema named", TIMEOUT, |a| loaded(a, &key, "other"));
    let requests = server.metadata_requests();
    let loads: Vec<_> = schema_requests(&requests)
        .into_iter()
        .filter(|(_, s)| s == "other")
        .collect();
    assert_eq!(
        loads,
        vec![
            ("tables", "other".to_string()),
            ("columns", "other".to_string()),
            ("fks", "other".to_string()),
        ]
    );
}

#[test]
fn ctrl_space_loads_a_named_schema_explicitly() {
    let host = "fake://ctrl_space_loads_a_named_schema_explicitly";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .schemas(&["public", "other"])
            .columns("public", "users", &[("id", "int")])
            .columns("other", "things", &[("y", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    wait_loaded(&mut t, &key);
    t.pump_until("the schemas listed", TIMEOUT, |a| {
        a.metadata().schemas(&key).is_some()
    });
    t.type_str("SELECT * FROM other.");
    ctrl_space(&mut t);
    assert!(
        t.app.completion_asks_password(&key),
        "an explicit load may ask"
    );
    t.pump_until("the schema named", TIMEOUT, |a| loaded(a, &key, "other"));
    assert_eq!(count(&server, &tables("other")), 1);
    assert_eq!(
        count(
            &server,
            &MetadataRequest::Columns {
                schema: "other".into()
            }
        ),
        1
    );
    // The open list took the schema's tables once they came.
    assert_eq!(labels(&t), vec!["things".to_string()]);
}

#[test]
fn vim_dot_after_a_key_that_ends_the_snippet() {
    let mut t = TestApp::vim();
    t.keys("ia<CR>b<Esc>gg");
    assert_eq!(text(&t), "a\nb");
    t.keys("osel<Tab>users<Up><Up>Z<Esc>");
    assert_eq!(text(&t), "aZ\nSELECT *\nFROM users;\nb");
    assert!(t.app.tabs().active().snippet.is_none());
    t.keys("G.");
    assert_eq!(
        text(&t),
        "aZ\nSELECT *\nFROM users;\nbZ\nSELECT *\nFROM users;"
    );
}

#[test]
fn vim_counted_insert_with_an_item_inserts_once() {
    let mut t = vim_fixture();
    t.keys("iSELECT <CR>SELECT <CR>x<Esc>gg$");
    t.keys("3acoun<C-Space>");
    assert_eq!(selected_label(&t).as_deref(), Some("count"));
    t.keys("<CR>x<Esc>");
    assert_eq!(text(&t), "SELECT count(x)\nSELECT \nx");
    // `.` drops the count the same way.
    t.keys("j$.");
    assert_eq!(text(&t), "SELECT count(x)\nSELECT count(x)\nx");
}

// ---- Final review fixes ----

/// The session file of one restored console on `f1` with no database.
fn restored_without_database(toml: &str) -> TestApp {
    let session = one_restored_tab().replace("database = \"app\"\n", "");
    let t = TestApp::with_connections_toml(toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    assert_eq!(t.app.tabs().active().database, None);
    t
}

#[test]
fn mysql_tab_without_database_ctrl_space_asks_for_password() {
    let host = "fake://mysql_tab_without_database_ctrl_space_asks_for_password";
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .password("ok")
            .databases(&["shop", "other"])
            .schemas(&["shop", "other"]),
    );
    let toml = fake_toml("mysql", host, "keyring", "").replace("database = \"app\"\n", "");
    let mut t = restored_without_database(&toml);
    let key = MetaKey::new("f1", None);
    t.pump_until("the quiet load to give up", TIMEOUT, |a| {
        a.completion_search_path_state(&key) == Some(&LoadState::NeedsLogin)
    });
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(";");
    t.plain(KeyCode::Enter);
    t.type_str("select * from ");
    ctrl_space(&mut t);
    assert_eq!(list(&t).map(|l| l.status), Some(MetaStatus::NeedsLogin));
    let screen = t.screen();
    assert!(screen.contains(tr(Msg::CompletionNeedsLogin)), "{screen}");
    t.pump_until("the password dialog", TIMEOUT, |a| {
        matches!(a.modal(), Some(Modal::Password { .. }))
    });
    t.type_str("ok");
    t.plain(KeyCode::Enter);
    t.pump_until("the schemas", TIMEOUT, |a| {
        a.metadata().schemas(&key).is_some()
            && a.completion_search_path_state(&key) == Some(&LoadState::Loaded)
    });
    assert!(t.app.modal().is_none(), "{:?}", t.app.modal());
    ctrl_space(&mut t);
    assert_eq!(list(&t).map(|l| l.status), Some(MetaStatus::Ready));
    let offered = labels(&t);
    assert!(
        offered.contains(&"shop".to_string()) && offered.contains(&"other".to_string()),
        "{offered:?}"
    );
}

#[test]
fn mysql_tab_uses_the_connections_default_database() {
    let host = "fake://mysql_tab_uses_the_connections_default_database";
    register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["app", "other"])
            .columns("app", "orders", &[("id", "int")]),
    );
    let mut t = restored_without_database(&fake_toml("mysql", host, "none", ""));
    let key = MetaKey::new("f1", None);
    let tab = t.app.tabs().active().id;
    assert_eq!(
        t.app.completion_catalog(tab),
        Some((key.clone(), Some(vec!["app".to_string()])))
    );
    t.pump_until("the database", TIMEOUT, |a| loaded(a, &key, "app"));
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(";\nselect * from o");
    ctrl_space(&mut t);
    assert!(
        labels(&t).contains(&"orders".to_string()),
        "{:?}",
        labels(&t)
    );
}

/// A held Postgres fake with `public.users` and `billing.invoices`, on a
/// restored tab whose `public` and list of schemas loaded; the hold is
/// returned to let the next answers through.
fn billing(name: &str) -> (TestApp, Arc<Notify>) {
    let host = format!("fake://{name}");
    let hold = Arc::new(Notify::new());
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(&host)
            .meta_hold(hold.clone())
            .schemas(&["public", "billing"])
            .columns("public", "users", &[("id", "int")])
            .columns("billing", "invoices", &[("id", "int")]),
    );
    let mut t = restored(&fake_toml("postgres", &host, "none", ""));
    let key = pg_key();
    release_until(&mut t, &hold, |a| {
        loaded(a, &key, "public") && a.metadata().schemas(&key).is_some()
    });
    t.key(KeyCode::End, KeyModifiers::CONTROL);
    t.type_str(";\n");
    (t, hold)
}

/// Lets held answers through, one per signal, until `pred` holds.
fn release_until(t: &mut TestApp, hold: &Notify, pred: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !pred(&t.app) {
        assert!(Instant::now() < deadline, "timed out loading");
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
    }
}

#[test]
fn typing_a_schema_opens_the_list_when_it_loads() {
    let (mut t, hold) = billing("typing_a_schema_opens_the_list_when_it_loads");
    let key = pg_key();
    t.type_str("select * from billing.");
    t.app.poll_timers(later());
    assert!(list(&t).is_none(), "nothing to show yet");
    release_until(&mut t, &hold, |a| loaded(a, &key, "billing"));
    assert_eq!(labels(&t), vec!["invoices".to_string()]);
    assert!(!list(&t).unwrap().manual);
}

#[test]
fn typing_a_schema_does_not_open_once_the_cursor_moved() {
    for leave in [KeyCode::Left, KeyCode::Esc] {
        let (mut t, hold) = billing(&format!(
            "typing_a_schema_does_not_open_once_the_cursor_moved_{leave:?}"
        ));
        let key = pg_key();
        t.type_str("select * from billing.");
        t.app.poll_timers(later());
        assert!(list(&t).is_none());
        t.plain(leave);
        release_until(&mut t, &hold, |a| loaded(a, &key, "billing"));
        t.pump_for(Duration::from_millis(50));
        assert!(list(&t).is_none(), "{leave:?}: {:?}", labels(&t));
    }
}

/// A tab left with the mouse while its list waited does not open it once back there (a key
/// would drop the wait by itself).
#[test]
fn a_waiting_tab_left_with_the_mouse_does_not_open_once_back() {
    let (mut t, hold) = billing("a_waiting_tab_left_with_the_mouse_does_not_open_once_back");
    let tab = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    assert_eq!(t.app.tabs().active().id, tab);
    t.type_str("select * from billing.");
    t.app.poll_timers(later());
    assert!(list(&t).is_none(), "nothing to show yet");
    for (title, first) in [("console-2", false), ("console-1", true)] {
        let (x, y) = t.find_on_screen(title);
        t.click(x, y);
        assert_eq!(t.app.tabs().active().id == tab, first);
    }
    release_until(&mut t, &hold, |a| loaded(a, &pg_key(), "billing"));
    assert!(list(&t).is_none(), "{:?}", labels(&t));
}

#[test]
fn ctrl_space_empty_list_waits_while_loading() {
    let (mut t, hold) = billing("ctrl_space_empty_list_waits_while_loading");
    let key = pg_key();
    t.type_str("select * from billing.");
    ctrl_space(&mut t);
    assert_eq!(list(&t).map(|l| l.status), Some(MetaStatus::Loading));
    assert!(labels(&t).is_empty());
    // Still loading: the empty list waits instead of going away.
    t.app.poll_timers(later());
    assert!(list(&t).is_some(), "the empty list stays while loading");
    assert!(
        t.app.next_wakeup().is_none_or(|w| w > Instant::now()),
        "no busy wakeup"
    );
    release_until(&mut t, &hold, |a| loaded(a, &key, "billing"));
    assert_eq!(labels(&t), vec!["invoices".to_string()]);
}

#[test]
fn tree_reload_reports_a_connection_failure_once() {
    let host = "fake://tree_reload_reports_a_connection_failure_once";
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).columns("public", "users", &[("id", "int")]),
    );
    let mut t = TestApp::with_connections_toml(&fake_toml("postgres", host, "none", ""));
    pick_first(&mut t);
    let key = pg_key();
    wait_loaded(&mut t, &key);
    // The tree expands the connection (on the active tab's key).
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.plain(KeyCode::Enter);
    t.pump_until("the databases", TIMEOUT, |a| {
        a.metadata().databases("f1").is_some()
    });
    down(host);
    t.key(KeyCode::Char('R'), KeyModifiers::SHIFT);
    t.pump_until("the tree's error", TIMEOUT, |a| {
        a.status_message()
            .is_some_and(|(_, level)| level == MessageLevel::Error)
    });
    t.pump_for(Duration::from_millis(200));
    assert_eq!(warnings_about(&t.app, &conn_notice()), 0, "only the tree");
    let msg = DbError::Connect("down".into()).localized();
    let (status, _) = t.app.status_message().unwrap();
    assert!(status.contains(&msg), "{status}");
}

#[test]
fn popup_stays_right_of_the_gutter_when_scrolled() {
    let mut t = TestApp::new();
    t.type_str(&format!("SELECT {}", "x".repeat(200)));
    ctrl_space(&mut t);
    assert!(list(&t).is_some());
    let screen = t.screen();
    assert!(t.app.tabs().active().view.left_col > 0);
    let rows: Vec<Vec<char>> = screen.lines().map(|l| l.chars().collect()).collect();
    let msg: Vec<char> = tr(Msg::CompletionNoSuggestions).chars().collect();
    let (row, col) = rows
        .iter()
        .enumerate()
        .find_map(|(r, l)| {
            l.windows(msg.len())
                .position(|w| w == msg.as_slice())
                .map(|c| (r, c))
        })
        .unwrap_or_else(|| panic!("no popup: {screen}"));
    // The popup's left border, and where the text starts on the line
    // above it (after the line number, the run mark column and a space).
    let left = col - 2;
    let line = &rows[row - 2];
    let digit = line
        .windows(4)
        .position(|w| w == ['1', ' ', ' ', 'x'])
        .unwrap_or_else(|| panic!("no line 1: {screen}"));
    assert!(
        left >= digit + 3,
        "popup at {left}, text at {}: {screen}",
        digit + 3
    );
}

/// Columns of a CTE named like non-reserved keywords are offered after
/// the CTE's name and a `.`.
#[test]
fn keyword_named_column_in_cte() {
    let mut t = shop("keyword_named_column_in_cte");
    t.type_str(
        "with c as (select next, skip, first, key, rows, zone, current from orders) select c.",
    );
    t.app.poll_timers(later());
    let got = labels(&t);
    for col in ["next", "skip", "first", "key", "rows", "zone", "current"] {
        assert!(got.contains(&col.to_string()), "{col}: {got:?}");
    }
}

// ---- MongoDB (plan 2b, task 13) ----

/// A MongoDB connection `f1` with no database of its own.
fn mongo_toml(host: &str) -> String {
    format!(
        "[[connection]]\nid = \"f1\"\nname = \"mongo\"\nkind = \"mongodb\"\nhost = \"{host}\"\n\
         port = 27017\nuser = \"\"\npassword = \"none\"\n"
    )
}

/// An app on [`mongo_toml`] whose session restores one empty console on `f1`, on
/// `database` when given (none: the tab never chose one).
fn mongo_tab(host: &str, database: Option<&str>) -> TestApp {
    mongo_tab_on(&mongo_toml(host), database)
}

/// [`mongo_tab`] on the connection of `toml`.
fn mongo_tab_on(toml: &str, database: Option<&str>) -> TestApp {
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
fn mongo_key() -> MetaKey {
    MetaKey::new("f1", None)
}

fn cursor_col(t: &TestApp) -> usize {
    t.app.tabs().active().buffer.cursor().col
}

#[test]
fn mongo_completion_lists_collections_and_methods() {
    let host = "fake://mongo_completion_lists_collections_and_methods";
    register_fake_docs(FakeDocs::new(host).collection(
        "test",
        "pedidos",
        vec![bson::doc! {"_id": 1}],
    ));
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("db.");
    t.app.poll_timers(later());
    t.pump_until("the collections", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("pedidos")
    });
    assert!(
        labels(&t).contains(&"getSiblingDB".to_string()),
        "{:?}",
        labels(&t)
    );
    t.type_str("pe");
    assert_eq!(selected_label(&t).as_deref(), Some("pedidos"));
    t.plain(KeyCode::Enter);
    assert_eq!((text(&t), cursor_col(&t)), ("db.pedidos".to_string(), 10));
    t.type_str(".fi");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("find"));
    t.plain(KeyCode::Enter);
    assert_eq!(
        (text(&t), cursor_col(&t)),
        ("db.pedidos.find()".to_string(), 16)
    );
    t.plain(KeyCode::End);
    t.type_str(".so");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("sort"));
    t.plain(KeyCode::Enter);
    assert_eq!(
        (text(&t), cursor_col(&t)),
        ("db.pedidos.find().sort()".to_string(), 23)
    );
}

/// Text that is not ASCII before the cursor (a comment, a string and a
/// collection name): the analysis gets byte offsets on char boundaries and
/// what accepting writes lands where the chars are.
#[test]
fn mongo_completion_after_non_ascii_text() {
    let host = "fake://mongo_completion_after_non_ascii_text";
    register_fake_docs(FakeDocs::new(host).collection("test", "açaí", vec![bson::doc! {"_id": 1}]));
    let mut t = mongo_tab(host, Some("test"));
    let before = "// café ☕\nprint(\"é\")\n";
    t.type_str(before);
    t.type_str("db.a");
    t.app.poll_timers(later());
    t.pump_until("the collection", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("açaí")
    });
    t.plain(KeyCode::Enter);
    let written = "db.getCollection(\"açaí\")";
    assert_eq!(
        (text(&t), cursor_col(&t)),
        (format!("{before}{written}"), written.chars().count())
    );
    t.type_str(".fi");
    t.app.poll_timers(later());
    assert_eq!(selected_label(&t).as_deref(), Some("find"));
    t.plain(KeyCode::Enter);
    let line = format!("{written}.find()");
    assert_eq!(
        (text(&t), cursor_col(&t)),
        (format!("{before}{line}"), line.chars().count() - 1)
    );
}

#[test]
fn accepting_an_odd_collection_name_runs() {
    let host = "fake://accepting_an_odd_collection_name_runs";
    register_fake_docs(FakeDocs::new(host).collection("test", "a-b", vec![bson::doc! {"_id": 1}]));
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("db.a");
    t.app.poll_timers(later());
    t.pump_until("the collection", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("a-b")
    });
    t.plain(KeyCode::Enter);
    let written = "db.getCollection(\"a-b\")";
    assert_eq!(
        (text(&t), cursor_col(&t)),
        (written.to_string(), written.len())
    );
    t.type_str(".find()");
    assert_eq!(text(&t), format!("{written}.find()"));
    t.plain(KeyCode::F(5));
    t.pump_until("the row", TIMEOUT, |a| {
        a.tabs().active().running.is_none() && TestApp::result_rows(a) == 1
    });
}

/// Inside a string and where the insertion brings quotes, `Enter` replaces the whole name, as
/// `Tab` does: the text left is the name chosen.
#[test]
fn mongo_enter_replaces_the_whole_quoted_name() {
    let host = "fake://mongo_enter_replaces_the_whole_quoted_name";
    let docs = || vec![bson::doc! {"_id": 1}];
    register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs())
            .collection("test", "a-b", docs()),
    );
    let mut t = mongo_tab(host, Some("test"));
    let stages = "db.pedidos.aggregate([{$set: {\"end.cidade\": 1}}, {$sort: ";
    for (before, after, label, want) in [
        (
            "db.getCollection(\"".to_string(),
            "a-b\")",
            "pedidos",
            "db.getCollection(\"pedidos\")".to_string(),
        ),
        (
            format!("{stages}{{en"),
            "d: 1}}])",
            "end.cidade",
            format!("{stages}{{\"end.cidade\": 1}}}}])"),
        ),
        (
            format!("{stages}{{end.ci"),
            "d: 1}}])",
            "end.cidade",
            format!("{stages}{{\"end.cidade\": 1}}}}])"),
        ),
    ] {
        ctrl(&mut t, 'a');
        t.plain(KeyCode::Delete);
        t.type_str(&format!("{before}{after}"));
        for _ in after.chars() {
            t.plain(KeyCode::Left);
        }
        ctrl_space(&mut t);
        t.pump_until("the item", TIMEOUT, |a| {
            labels_of(a).iter().any(|l| l == label)
        });
        while selected_label(&t).as_deref() != Some(label) {
            t.plain(KeyCode::Down);
        }
        t.plain(KeyCode::Enter);
        assert_eq!(text(&t), want);
    }
}

#[test]
fn mongo_completion_loads_names_only() {
    let host = "fake://mongo_completion_loads_names_only";
    let server = register_fake(
        DriverKind::Mongodb,
        FakeBehaviour::new(host).tables("test", &["pedidos"]),
    );
    let mut t = mongo_tab(host, None);
    let key = mongo_key();
    // The tab's quiet load first: `Ctrl+Space` then finds it loaded and
    // asks for nothing again.
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &key, "test"));
    t.type_str("db.");
    ctrl_space(&mut t);
    let tab = t.app.tabs().active().id;
    assert_eq!(
        t.app.completion_catalog(tab),
        Some((key.clone(), Some(vec!["test".to_string()])))
    );
    t.pump_until("the list", TIMEOUT, |a| {
        labels_of(a).contains(&"pedidos".to_string())
    });
    assert_eq!(count(&server, &tables("test")), 1);
    let requests = server.metadata_requests();
    assert!(
        !requests.iter().any(|r| matches!(
            r,
            MetadataRequest::Columns { .. }
                | MetadataRequest::ForeignKeys { .. }
                | MetadataRequest::SearchPath
        )),
        "{requests:?}"
    );
}

#[test]
fn mongo_use_lists_databases() {
    let host = "fake://mongo_use_lists_databases";
    register_fake_docs(
        FakeDocs::new(host)
            .collection("loja", "a", vec![bson::doc! {"_id": 1}])
            .collection("test", "b", vec![bson::doc! {"_id": 1}]),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("use ");
    ctrl_space(&mut t);
    t.pump_until("the databases", TIMEOUT, |a| {
        labels_of(a) == ["loja", "test"]
    });
    assert!(list(&t)
        .unwrap()
        .items
        .iter()
        .all(|i| i.kind == ItemKind::Schema));
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "use loja");
}

#[test]
fn sibling_database_collections_load_quietly() {
    let host = "fake://sibling_database_collections_load_quietly";
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "a", vec![bson::doc! {"_id": 1}])
            .collection("loja", "clientes", vec![bson::doc! {"_id": 1}]),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.type_str("db.getSiblingDB('loja').");
    t.app.poll_timers(later());
    t.pump_until("loja's collections", TIMEOUT, |a| {
        labels_of(a).first().map(String::as_str) == Some("clientes")
    });
    assert!(server.ops().contains(&"listCollections loja".to_string()));
    assert!(
        !labels(&t).contains(&"a".to_string()),
        "not the tab's database"
    );
    assert!(t.app.modal().is_none(), "loaded quietly");
}

#[test]
fn mongo_ddl_refreshes_completion() {
    // `FakeExec::Ddl` stands in for stage 3's first MongoDB DDL (decision 23).
    let host = "fake://mongo_ddl_refreshes_completion";
    let server = register_fake(
        DriverKind::Mongodb,
        FakeBehaviour::new(host)
            .tables("test", &["pedidos"])
            .respond("db.createCollection('x')", FakeExec::Ddl),
    );
    let mut t = mongo_tab(host, None);
    let key = mongo_key();
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &key, "test"));
    t.type_str("db.");
    ctrl_space(&mut t);
    assert_eq!(count(&server, &tables("test")), 1);
    run_text(&mut t, "db.createCollection('x')");
    t.pump_until("the run", TIMEOUT, |a| {
        ok_entries(a, "db.createCollection('x')") == 1
    });
    t.pump_until("the reload", TIMEOUT, |a| {
        count(&server, &tables("test")) == 2 && loaded(a, &key, "test")
    });
    assert!(!server
        .metadata_requests()
        .contains(&MetadataRequest::SearchPath));
}

#[test]
fn typing_db_dot_before_names_arrive_opens_when_they_do() {
    let host = "fake://typing_db_dot_before_names_arrive_opens_when_they_do";
    let hold = Arc::new(Notify::new());
    register_fake(
        DriverKind::Mongodb,
        FakeBehaviour::new(host)
            .meta_hold(hold.clone())
            .tables("test", &["pedidos"]),
    );
    let mut t = mongo_tab(host, None);
    let started = Instant::now();
    t.type_str("db.");
    t.app.poll_timers(later());
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "typing never waits"
    );
    assert_eq!(text(&t), "db.");
    // The database methods show at once; the collections are still loading.
    let open = list(&t).expect("the list opens with the methods");
    assert_eq!(open.status, MetaStatus::Loading);
    assert!(labels(&t).contains(&"getName".to_string()));
    assert!(!labels(&t).contains(&"pedidos".to_string()));
    // Let every answer through, one per signal: the collections join the open list.
    let deadline = Instant::now() + TIMEOUT;
    while labels(&t).first().map(String::as_str) != Some("pedidos") {
        assert!(
            Instant::now() < deadline,
            "the names never came: {:?}",
            labels(&t)
        );
        hold.notify_one();
        t.pump_for(Duration::from_millis(20));
    }
    assert_eq!(list(&t).unwrap().status, MetaStatus::Ready);
}

// ---- MongoDB fields (plan of stage 4, task 10) ----

/// The request that samples `test.<collection>`, as the tree sends it.
fn sample(collection: &str) -> MetadataRequest {
    MetadataRequest::Table {
        schema: "test".into(),
        table: collection.into(),
    }
}

/// The samples of any collection that `server` was asked for.
fn samples(server: &FakeServer) -> usize {
    let requests = server.metadata_requests();
    let is_sample = |r: &&MetadataRequest| matches!(r, MetadataRequest::Table { .. });
    requests.iter().filter(is_sample).count()
}

/// A MongoDB server at `host` with `test.pedidos` (`_id`, `cliente`, `total`) and
/// `test.clientes` (`_id`, `nome`).
fn fields_behaviour(host: &str) -> FakeBehaviour {
    let pedidos = [
        ("_id", "objectId"),
        ("cliente", "string"),
        ("total", "double"),
    ];
    let clientes = [("_id", "objectId"), ("nome", "string")];
    FakeBehaviour::new(host)
        .databases(&["test"])
        .schemas(&["test"])
        .columns("test", "pedidos", &pedidos)
        .columns("test", "clientes", &clientes)
}

/// [`mongo_tab`] on `behaviour`, registered at `host`, with its collections listed.
fn fields_tab(host: &str, behaviour: FakeBehaviour) -> (TestApp, FakeServer) {
    let server = register_fake(DriverKind::Mongodb, behaviour);
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    (t, server)
}

/// [`fields_tab`] on a server whose metadata answers wait for the `Notify`, one per signal.
fn held_fields_tab(host: &str) -> (TestApp, FakeServer, Arc<Notify>) {
    let hold = Arc::new(Notify::new());
    let behaviour = fields_behaviour(host).meta_hold(hold.clone());
    let server = register_fake(DriverKind::Mongodb, behaviour);
    let mut t = mongo_tab(host, Some("test"));
    release_until(&mut t, &hold, |a| {
        loaded(a, &mongo_key(), "test") && a.metadata().schemas(&mongo_key()).is_some()
    });
    (t, server, hold)
}

/// Empties the active console and types `text`, the auto-open due after each key.
fn retype(t: &mut TestApp, text: &str) {
    ctrl(t, 'a');
    t.plain(KeyCode::Delete);
    type_slowly(t, text);
}

/// Types `text`, the auto-open due after each key.
fn type_slowly(t: &mut TestApp, text: &str) {
    for c in text.chars() {
        t.plain(KeyCode::Char(c));
        t.app.poll_timers(later());
    }
}

fn has(app: &App, label: &str) -> bool {
    labels_of(app).iter().any(|l| l == label)
}

fn status(t: &TestApp) -> Option<MetaStatus> {
    list(t).map(|l| l.status)
}

/// Opens the node of the tree labelled `label`, from any focus.
fn expand(t: &mut TestApp, label: &str) {
    if t.app.focus() != Focus::Databases {
        t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    }
    t.select_tree_row(label);
    t.plain(KeyCode::Enter);
}

/// Opens `test` in the tree.
fn expand_test(t: &mut TestApp) {
    expand(t, "mongo");
    expand(t, "test");
    t.pump_until("the tree's collections", TIMEOUT, |a| {
        a.db_tree_rows().iter().any(|r| r.label == "pedidos")
    });
}

fn focus_editor(t: &mut TestApp) {
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
}

/// Review Focus 5: a name still being typed, or of no collection, samples nothing; a listed
/// one is sampled once, whatever is typed after and in every tab of the connection.
#[test]
fn fields_are_asked_once_and_only_for_a_listed_collection() {
    let host = "fake://fields_are_asked_once_and_only_for_a_listed_collection";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    for unlisted in [
        "db.pedido.find({n",
        "db.Pedidos.find({n",
        "db.nada.aggregate([{$match: {n",
        "db.getCollection('pedid').find({n",
        "db.getSiblingDB('outro').pedidos.find({n",
        // Listed, where no field goes.
        "db.pedidos.find({$a",
        "db.pedidos.aggregate([{$m",
        "db.pedidos.fi",
    ] {
        retype(&mut t, unlisted);
        assert!(list(&t).is_some(), "{unlisted:?}: the rest shows");
        ctrl_space(&mut t);
        t.pump_for(Duration::from_millis(30));
        assert!(!has(&t.app, "cliente"), "{unlisted:?}");
        assert_eq!(samples(&server), 0, "{unlisted:?}");
    }
    // Typed at once: the list never opened where the fields go.
    retype(&mut t, "");
    t.type_str("db.pedidos.find({a: {$g");
    t.app.poll_timers(later());
    assert!(has(&t.app, "$gt"));
    assert_eq!(samples(&server), 0);
    retype(&mut t, "db.pedidos.find({c");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    let item = |t: &TestApp| list(t).unwrap().items[0].clone();
    assert_eq!(
        (item(&t).label.as_str(), item(&t).detail.as_str()),
        ("cliente", "string")
    );
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    type_slowly(&mut t, "li");
    t.plain(KeyCode::Backspace);
    retype(&mut t, "db.pedidos.updateOne({_id: 1}, {$set: {to");
    assert_eq!(labels(&t), ["total"]);
    ctrl_space(&mut t);
    // Another tab of the connection.
    let first = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    assert_ne!(t.app.tabs().active().id, first);
    pick_first(&mut t);
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("test"));
    type_slowly(&mut t, "db.pedidos.distinct('cl");
    assert_eq!(labels(&t), ["cliente"]);
    t.pump_for(Duration::from_millis(50));
    assert_eq!(count(&server, &sample("pedidos")), 1);
    assert_eq!(samples(&server), 1);
}

/// Moving the cursor into the arguments, or pasting them, samples nothing.
#[test]
fn moving_the_cursor_samples_nothing() {
    let host = "fake://moving_the_cursor_samples_nothing";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    t.send(AppEvent::Input(Event::Paste(
        "db.pedidos.find({cli: 1})".into(),
    )));
    for key in [KeyCode::Left; 8].into_iter().chain([KeyCode::Right; 3]) {
        t.plain(key);
        t.app.poll_timers(later());
        t.pump_for(Duration::from_millis(5));
    }
    assert!(list(&t).is_none());
    assert_eq!(samples(&server), 0);
}

#[test]
fn operators_show_while_the_fields_load() {
    let host = "fake://operators_show_while_the_fields_load";
    let (mut t, server, hold) = held_fields_tab(host);
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    let operators = labels(&t);
    assert!(
        operators.iter().all(|l| l.starts_with('$')),
        "{operators:?}"
    );
    // The item chosen stays when the fields come, above it.
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Down);
    let chosen = selected_label(&t);
    assert_eq!(chosen.as_deref(), Some(operators[2].as_str()));
    release_until(&mut t, &hold, |a| has(a, "cliente"));
    let all = [
        &["_id", "cliente", "total"].map(String::from)[..],
        &operators,
    ]
    .concat();
    assert_eq!(labels(&t), all);
    assert_eq!(selected_label(&t), chosen);
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!(samples(&server), 1);
    // So does the first one, which nobody moved to: `Enter` accepts what was on the screen.
    retype(&mut t, "db.clientes.find({");
    ctrl_space(&mut t);
    let first = selected_label(&t);
    assert_eq!(first.as_deref(), Some(operators[0].as_str()));
    release_until(&mut t, &hold, |a| has(a, "nome"));
    assert_eq!(selected_label(&t), first);
    // A key typed selects the best again.
    t.type_str("n");
    assert_eq!(selected_label(&t).as_deref(), Some("nome"));
}

/// With nothing but fields to offer, the list opens when they come: also when it was open with
/// an operator that the last key typed left out.
#[test]
fn the_list_opens_when_the_fields_it_waits_for_come() {
    for typed in ["cli", "cl"] {
        let host = format!("fake://the_list_opens_when_the_fields_it_waits_for_come_{typed}");
        let (mut t, _server, hold) = held_fields_tab(&host);
        type_slowly(&mut t, "db.pedidos.find({c");
        assert_eq!(labels(&t), ["$comment", "$jsonSchema"]);
        type_slowly(&mut t, &typed[1..]);
        assert!(list(&t).is_none(), "{typed}: {:?}", labels(&t));
        release_until(&mut t, &hold, |a| {
            a.metadata()
                .table(&mongo_key(), "test", "pedidos")
                .is_some()
        });
        assert_eq!(labels(&t), ["cliente"], "{typed}");
    }
}

/// Fields that come after the person closed the list, moved on or changed tab are kept, and
/// open nothing.
#[test]
fn late_fields_open_nothing() {
    for (how, key, mods) in [
        ("esc", KeyCode::Esc, KeyModifiers::NONE),
        ("move", KeyCode::Left, KeyModifiers::NONE),
        ("tab", KeyCode::Char('t'), KeyModifiers::CONTROL),
        ("focus", KeyCode::Char('2'), KeyModifiers::ALT),
    ] {
        // The list open with the operators, and still closed for want of an item.
        for typed in ["db.pedidos.find({$nor: [{", "db.pedidos.find({cli"] {
            let shows = typed.ends_with('{');
            let host = format!("fake://late_fields_open_nothing_{how}_{shows}");
            let (mut t, server, hold) = held_fields_tab(&host);
            type_slowly(&mut t, typed);
            if shows {
                ctrl_space(&mut t);
            }
            assert_eq!(list(&t).is_some(), shows);
            let tab = t.app.tabs().active().id;
            t.key(key, mods);
            release_until(&mut t, &hold, |a| {
                a.metadata()
                    .table(&mongo_key(), "test", "pedidos")
                    .is_some()
            });
            let still = t.app.tabs().iter().find(|t| t.id == tab).unwrap();
            assert!(still.completion.is_none(), "{how} {typed:?}");
            assert!(list(&t).is_none(), "{how} {typed:?}");
            assert_eq!(samples(&server), 1);
        }
    }
}

/// A tab left while its list waited for the fields does not open it once back there.
#[test]
fn a_tab_left_opens_nothing_once_back() {
    let host = "fake://a_tab_left_opens_nothing_once_back";
    let (mut t, _server, hold) = held_fields_tab(host);
    let tab = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    type_slowly(&mut t, "db.pedidos.find({cli");
    // With the mouse: any key would drop the wait too.
    for (title, first) in [("console-2", false), ("console-1", true)] {
        let (x, y) = t.find_on_screen(title);
        t.click(x, y);
        assert_eq!(t.app.tabs().active().id == tab, first);
    }
    assert_eq!(t.app.focus(), Focus::Editor);
    release_until(&mut t, &hold, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    assert!(list(&t).is_none(), "{:?}", labels(&t));
}

#[test]
fn a_failed_sample_is_not_retried_on_each_key() {
    let host = "fake://a_failed_sample_is_not_retried_on_each_key";
    let denied = DbError::Query {
        message: "not authorized on test".into(),
        position: None,
    };
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, denied.clone()),
    );
    let asked = || {
        let ops = server.ops();
        ops.iter()
            .filter(|o| *o == "aggregate test.pedidos")
            .count()
    };
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    assert!(has(&t.app, "$and"), "the operators show");
    assert!(t.screen().contains(tr(Msg::CompletionMetaFailed)));
    let noted = |a: &App| warnings_about(a, "test.pedidos");
    t.pump_until("the notice", TIMEOUT, |a| noted(a) == 1);
    assert_eq!(asked(), 1);
    type_slowly(&mut t, "co");
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    t.plain(KeyCode::Backspace);
    retype(&mut t, "db.pedidos.find({$or: [{e");
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    t.pump_for(Duration::from_millis(50));
    assert_eq!((asked(), noted(&t.app)), (1, 1));
    // Opening the collection in the tree asks again.
    expand_test(&mut t);
    expand(&mut t, "pedidos");
    t.pump_until("the tree's fields", TIMEOUT, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    focus_editor(&mut t);
    retype(&mut t, "db.pedidos.find({c");
    assert_eq!(labels(&t)[0], "cliente");
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!(asked(), 2);
}

/// `Ctrl+Space` loads again what failed, as it does on SQL.
#[test]
fn ctrl_space_asks_a_failed_sample_again() {
    let host = "fake://ctrl_space_asks_a_failed_sample_again";
    let timeout = DbError::Query {
        message: "operation exceeded time limit".into(),
        position: None,
    };
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, timeout),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
}

#[test]
fn ddl_and_refresh_ask_again() {
    let host = "fake://ddl_and_refresh_ask_again";
    let ddl = "db.pedidos.createIndex({total: 1})";
    let (mut t, server) = fields_tab(host, fields_behaviour(host).respond(ddl, FakeExec::Ddl));
    let filter = "db.pedidos.find({c";
    retype(&mut t, filter);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    assert_eq!(samples(&server), 1);
    // After a DDL statement: when the fields are needed again, the old ones showing meanwhile.
    ctrl(&mut t, 'a');
    t.plain(KeyCode::Delete);
    run_text(&mut t, ddl);
    t.pump_until("the reload", TIMEOUT, |a| {
        count(&server, &tables("test")) == 2 && loaded(a, &mongo_key(), "test")
    });
    t.pump_for(Duration::from_millis(50));
    assert_eq!(samples(&server), 1, "nothing asked for them yet");
    retype(&mut t, filter);
    assert_eq!(labels(&t)[0], "cliente");
    t.pump_until("the new fields", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        samples(&server) == 2 && open.is_some_and(|l| l.status == MetaStatus::Ready)
    });
    type_slowly(&mut t, "l");
    // The tree's reload drops them.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("mongo");
    t.plain(KeyCode::Char('R'));
    t.pump_until("the names again", TIMEOUT, |a| {
        count(&server, &tables("test")) == 3 && loaded(a, &mongo_key(), "test")
    });
    focus_editor(&mut t);
    assert_eq!(samples(&server), 2);
    retype(&mut t, filter);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    assert_eq!(samples(&server), 3);
}

#[test]
fn the_tree_and_completion_share_the_fields() {
    let host = "fake://the_tree_and_completion_share_the_fields";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    // Sampled by the tree first.
    expand_test(&mut t);
    expand(&mut t, "pedidos");
    t.pump_until("the tree's fields", TIMEOUT, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    focus_editor(&mut t);
    retype(&mut t, "db.pedidos.find({c");
    assert_eq!(labels(&t)[0], "cliente");
    // Then by completion.
    retype(&mut t, "db.clientes.find({n");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "nome"));
    expand(&mut t, "clientes");
    let folders = |a: &App| {
        let rows = a.db_tree_rows();
        rows.iter()
            .filter(|r| r.label == tr(Msg::FolderFields))
            .count()
    };
    assert_eq!(folders(&t.app), 2, "open at once");
    t.pump_for(Duration::from_millis(50));
    assert_eq!(count(&server, &sample("pedidos")), 1);
    assert_eq!(count(&server, &sample("clientes")), 1);
}

/// A collection opened in the tree while completion samples it waits for that sample.
#[test]
fn the_tree_joins_a_sample_on_its_way() {
    let host = "fake://the_tree_joins_a_sample_on_its_way";
    let (mut t, server, hold) = held_fields_tab(host);
    expand_test(&mut t);
    focus_editor(&mut t);
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    expand(&mut t, "pedidos");
    release_until(&mut t, &hold, |a| {
        a.db_tree_rows()
            .iter()
            .any(|r| r.label == tr(Msg::FolderFields))
    });
    hold.notify_one();
    t.pump_for(Duration::from_millis(50));
    assert_eq!(samples(&server), 1);
}

/// Two connections never share fields, also with equal names of database and collection.
#[test]
fn connections_do_not_share_fields() {
    let hosts = ["f1", "f2"].map(|c| format!("fake://connections_do_not_share_fields_{c}"));
    let servers = [("um", 0), ("dois", 1)].map(|(field, i): (&str, usize)| {
        let behaviour = FakeBehaviour::new(&hosts[i]);
        let behaviour = behaviour.columns("test", "pedidos", &[(field, "int")]);
        register_fake(DriverKind::Mongodb, behaviour)
    });
    let second = mongo_toml(&hosts[1]).replace("f1", "f2");
    let second = second.replace("\"mongo\"", "\"outra\"");
    let session = "version = 1\nactive = 0\n\
         [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
         [[tabs]]\nkey = \"s1\"\ntitle = \"console-1\"\nconnection = \"f1\"\ntext = \"\"\n\
         [[tabs]]\nkey = \"s2\"\ntitle = \"console-2\"\nconnection = \"f2\"\ntext = \"\"\n";
    let toml = format!("{}{second}", mongo_toml(&hosts[0]));
    let mut t = TestApp::with_connections_toml(&toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    for (i, field) in ["um", "dois"].into_iter().enumerate() {
        let key = MetaKey::new(["f1", "f2"][i], None);
        t.pump_until("the names", TIMEOUT, |a| loaded(a, &key, "test"));
        type_slowly(&mut t, "db.pedidos.distinct('");
        t.pump_until("the fields", TIMEOUT, |a| labels_of(a) == [field]);
        assert_eq!(samples(&servers[i]), 1);
        t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    }
    assert_eq!(samples(&servers[0]), 1);
}

/// Nothing is sampled while the tab's session is connecting, nor once it was lost, until one
/// connects again.
#[test]
fn a_tab_without_its_connection_samples_nothing() {
    let host = "fake://a_tab_without_its_connection_samples_nothing";
    let hold = Arc::new(Notify::new());
    let lose = FakeExec::Fail(DbError::ConnectionLost("eof".into()));
    let behaviour = fields_behaviour(host)
        .hold(hold.clone())
        .respond("db.cair()", lose);
    let server = register_fake(DriverKind::Mongodb, behaviour);
    let mut t = mongo_tab(host, Some("test"));
    release_until(&mut t, &hold, |a| loaded(a, &mongo_key(), "test"));
    let quiet = |t: &mut TestApp, when: &str, says: MetaStatus| {
        for asks in ["c", "co"] {
            retype(t, &format!("db.pedidos.find({{{asks}"));
            ctrl_space(t);
            t.pump_for(Duration::from_millis(30));
            assert!(has(&t.app, "$comment"), "{when}: the operators show");
            assert_eq!(status(t), Some(says), "{when}");
            assert_eq!(samples(&server), 0, "{when}");
        }
        ctrl(t, 'a');
        t.plain(KeyCode::Delete);
    };
    run_text(&mut t, "db.cair()");
    assert!(t.app.tabs().active().connecting);
    quiet(&mut t, "connecting", MetaStatus::Loading);
    release_until(&mut t, &hold, |a| a.tabs().active().session.is_none());
    quiet(&mut t, "lost", MetaStatus::Failed);
    // An open list that says it loads gets the fields once the session connects.
    run_text(&mut t, "db.x.find()");
    retype(&mut t, "db.pedidos.find({c");
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    release_until(&mut t, &hold, |a| has(a, "cliente"));
    assert_eq!(samples(&server), 1);
}

/// A sample dropped with the worker of a connection no tab is on is as if never asked.
#[test]
fn a_sample_dropped_with_its_worker_is_forgotten() {
    let host = "fake://a_sample_dropped_with_its_worker_is_forgotten";
    let (mut t, server, _hold) = held_fields_tab(host);
    let state = |a: &App| {
        let cache = a.metadata();
        cache.detail_state(&mongo_key(), "test", "pedidos").cloned()
    };
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    assert_eq!(state(&t.app), Some(LoadState::Pending));
    close_tab(&mut t);
    assert_eq!(t.app.metadata_session(&mongo_key()), None);
    assert_eq!(state(&t.app), None);
}

/// A sample lost with its connection fails, and is asked again once the tab connects.
#[test]
fn a_sample_lost_with_its_connection_loads_once_the_tab_connects() {
    let host = "fake://a_sample_lost_with_its_connection_loads_once_the_tab_connects";
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    let lost = DbError::ConnectionLost("eof".into());
    register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, lost),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the loss", TIMEOUT, |a| {
        a.metadata_session(&mongo_key()).is_none()
    });
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    assert!(t.app.modal().is_none());
    ctrl(&mut t, 'a');
    t.plain(KeyCode::Delete);
    run_text(&mut t, "db.pedidos.countDocuments()");
    t.pump_until("the run", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.session.is_some() && !tab.connecting && tab.running.is_none()
    });
    retype(&mut t, "db.pedidos.find({c");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
}

/// Loses the metadata worker of [`mongo_key`], as a dropped connection does.
fn lose_worker(t: &mut TestApp) {
    let id = t.app.metadata_session(&mongo_key()).expect("a worker");
    let lost = SessionEvent::Disconnected {
        error: DbError::ConnectionLost("eof".into()),
        tx_lost: false,
    };
    t.send(AppEvent::Session(id, lost));
    assert_eq!(t.app.metadata_session(&mongo_key()), None);
}

/// In a tab that has run nothing, a sample lost with the metadata worker stays failed until
/// `Ctrl+Space` asks for it, which starts another worker; typing starts none, and says so.
#[test]
fn ctrl_space_recovers_a_lost_sample_in_a_tab_that_ran_nothing() {
    let host = "fake://ctrl_space_recovers_a_lost_sample_in_a_tab_that_ran_nothing";
    let docs = |field: &str| vec![bson::doc! {"_id": 1, field: "a"}];
    let lost = DbError::ConnectionLost("eof".into());
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs("cliente"))
            .collection("test", "clientes", docs("nome"))
            .fail_batch("test", "pedidos", 1, lost),
    );
    let asked = |coll: &str| {
        let op = format!("aggregate test.{coll}");
        server.ops().iter().filter(|o| **o == op).count()
    };
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the loss", TIMEOUT, |a| {
        a.metadata_session(&mongo_key()).is_none()
    });
    for _ in 0..2 {
        // One never asked for has no fields to show for another reason.
        retype(&mut t, "db.clientes.find({n");
        assert_eq!(status(&t), Some(MetaStatus::NeedsLogin));
        assert!(has(&t.app, "$nor"));
        retype(&mut t, "db.pedidos.find({c");
        assert_eq!(status(&t), Some(MetaStatus::Failed));
        t.pump_for(Duration::from_millis(30));
        assert_eq!(t.app.metadata_session(&mongo_key()), None, "typing");
    }
    assert_eq!((asked("pedidos"), asked("clientes")), (1, 0));
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!((asked("pedidos"), asked("clientes")), (2, 0));
    // With a worker connected again, typing samples.
    retype(&mut t, "db.clientes.find({n");
    t.pump_until("the other fields", TIMEOUT, |a| has(a, "nome"));
}

/// The `Ctrl+Space` that finds no worker may need a password (here, another one than before):
/// the dialog's answer goes on with the sample.
#[test]
fn ctrl_space_goes_on_with_the_sample_after_the_password() {
    let host = "fake://ctrl_space_goes_on_with_the_sample_after_the_password";
    let behaviour = |password: &str| fields_behaviour(host).password(password);
    let answer = |t: &mut TestApp, password: &str| {
        t.pump_until("the password dialog", TIMEOUT, |a| {
            matches!(a.modal(), Some(Modal::Password { .. }))
        });
        t.type_str(password);
        t.plain(KeyCode::Enter);
    };
    let _first = register_fake(DriverKind::Mongodb, behaviour("old"));
    let toml = mongo_toml(host).replace("\"none\"", "\"ask\"");
    let mut t = mongo_tab_on(&toml, Some("test"));
    let tab = t.app.tabs().active().id;
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    answer(&mut t, "old");
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    lose_worker(&mut t);
    let server = register_fake(DriverKind::Mongodb, behaviour("new"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    answer(&mut t, "new");
    let sampled = |a: &App| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    };
    t.pump_until("the fields", TIMEOUT, sampled);
    assert_eq!((server.connections(), samples(&server)), (1, 1));
}

/// A list that failed and loads again once a worker connects does not send again the sample
/// that worker has.
#[test]
fn a_list_loaded_again_does_not_repeat_a_sample() {
    let host = "fake://a_list_loaded_again_does_not_repeat_a_sample";
    let docs = || vec![bson::doc! {"_id": 1, "campo": "a"}];
    let lost = DbError::ConnectionLost("eof".into());
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs())
            .collection("test", "clientes", docs())
            .collection("loja", "itens", docs())
            .fail_batch("test", "pedidos", 1, lost),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    // The worker is lost with the list of `loja` on its way too.
    type_slowly(&mut t, "db.pedidos.find({c");
    retype(&mut t, "db.getSiblingDB('loja').i");
    assert_eq!(
        state(&t.app, &mongo_key(), "loja"),
        Some(LoadState::Pending)
    );
    t.pump_until("the loss", TIMEOUT, |a| {
        matches!(state(a, &mongo_key(), "loja"), Some(LoadState::Failed(_)))
    });
    retype(&mut t, "db.clientes.find({c");
    ctrl_space(&mut t);
    t.pump_until("the fields and the list", TIMEOUT, |a| {
        has(a, "campo") && loaded(a, &mongo_key(), "loja") && loaded(a, &mongo_key(), "test")
    });
    t.pump_for(Duration::from_millis(50));
    let ops = server.ops();
    let asked = ops.iter().filter(|o| *o == "aggregate test.clientes");
    assert_eq!(asked.count(), 1, "{ops:?}");
}

/// The tree joins a sample on its way, also when the lists started a new generation since.
#[test]
fn the_tree_joins_a_sample_after_the_lists_load_again() {
    let host = "fake://the_tree_joins_a_sample_after_the_lists_load_again";
    let (mut t, server, hold) = held_fields_tab(host);
    expand(&mut t, "mongo");
    release_until(&mut t, &hold, |a| {
        a.db_tree_rows().iter().any(|r| r.label == "test")
    });
    expand(&mut t, "test");
    release_until(&mut t, &hold, |a| {
        a.db_tree_rows().iter().any(|r| r.label == "pedidos")
    });
    focus_editor(&mut t);
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    // The server refuses another list, which `Ctrl+Space` loads again.
    retype(&mut t, "db.getSiblingDB('loja').i");
    let generation = t.app.metadata().generation(&mongo_key());
    let refused = SessionEvent::Metadata {
        generation,
        request: MetadataRequest::Tables {
            schema: "loja".into(),
        },
        result: Err(DbError::Query {
            message: "not authorized".into(),
            position: None,
        }),
    };
    let id = t.app.metadata_session(&mongo_key()).expect("a worker");
    t.send(AppEvent::Session(id, refused));
    ctrl_space(&mut t);
    assert!(t.app.metadata().generation(&mongo_key()) > generation);
    expand(&mut t, "pedidos");
    release_until(&mut t, &hold, |a| {
        let sampled = a
            .metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some();
        sampled && loaded(a, &mongo_key(), "loja") && loaded(a, &mongo_key(), "test")
    });
    for _ in 0..5 {
        hold.notify_one();
        t.pump_for(Duration::from_millis(10));
    }
    assert_eq!(samples(&server), 1);
    let rows = t.app.db_tree_rows();
    let folder = tr(Msg::FolderFields);
    assert!(rows.iter().any(|r| r.label == folder), "the tree has them");
}

/// A sample on its way when a DDL statement ends may be out of date: it is asked again.
#[test]
fn ddl_asks_again_for_a_sample_on_its_way() {
    let host = "fake://ddl_asks_again_for_a_sample_on_its_way";
    let ddl = "db.pedidos.drop()";
    let hold = Arc::new(Notify::new());
    let behaviour = fields_behaviour(host).meta_hold(hold.clone());
    let server = register_fake(DriverKind::Mongodb, behaviour.respond(ddl, FakeExec::Ddl));
    let mut t = mongo_tab(host, Some("test"));
    release_until(&mut t, &hold, |a| loaded(a, &mongo_key(), "test"));
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    run_text(&mut t, ddl);
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, ddl) == 1);
    release_until(&mut t, &hold, |a| {
        samples(&server) == 2 && loaded(a, &mongo_key(), "test")
    });
}

/// Picking a connection, in any tab, does not ask again for a sample the server refused.
#[test]
fn a_pick_does_not_ask_a_refused_sample_again() {
    let host = "fake://a_pick_does_not_ask_a_refused_sample_again";
    let denied = DbError::Query {
        message: "not authorized on test".into(),
        position: None,
    };
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, denied),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    ctrl(&mut t, 't');
    pick_first(&mut t);
    type_slowly(&mut t, "db.pedidos.find({c");
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    t.pump_for(Duration::from_millis(50));
    let ops = server.ops();
    let asked = ops.iter().filter(|o| *o == "aggregate test.pedidos");
    assert_eq!(asked.count(), 1);
}

/// `$` and an opening quote ask for the list inside the arguments of a call, and keep it open.
#[test]
fn dollar_and_a_quote_open_the_list_inside_arguments() {
    let host = "fake://dollar_and_a_quote_open_the_list_inside_arguments";
    let (mut t, _server) = fields_tab(host, fields_behaviour(host));
    t.type_str("db.pedidos.find({c");
    t.app.poll_timers(later());
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    let opens = |t: &mut TestApp, before: &str, key: char| {
        ctrl(t, 'a');
        t.plain(KeyCode::Delete);
        t.type_str(before);
        t.plain(KeyCode::Esc);
        t.app.poll_timers(later());
        assert!(list(t).is_none(), "{before:?}");
        t.plain(KeyCode::Char(key));
        t.app.poll_timers(later());
        labels(t).first().cloned()
    };
    for (before, key, first) in [
        ("db.pedidos.find({", '$', Some("$or")),
        ("db.pedidos.find({", '"', Some("_id")),
        ("db.pedidos.find({", '\'', Some("_id")),
        ("db.pedidos.aggregate([{", '$', Some("$out")),
        ("db.pedidos.aggregate([{$unwind: \"", '$', Some("$_id")),
        ("db.getCollection(", '"', Some("clientes")),
        // A closing quote, a value, and outside the arguments.
        ("db.pedidos.find({\"cliente", '"', None),
        ("db.pedidos.find({a: ", '"', None),
        ("db.", '$', None),
        ("print(", '"', None),
        ("db.pedidos.find({a: 1})", '"', None),
        // Neither asks for it anywhere, as in SQL.
        ("db.pedidos.find(", '{', None),
        ("db.pedidos.find({a: 1", ',', None),
    ] {
        assert_eq!(
            opens(&mut t, before, key).as_deref(),
            first,
            "{before:?} {key}"
        );
    }
    // An open list goes on while its context fits.
    retype(&mut t, "");
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    for (key, first) in [('"', "_id"), ('t', "total"), ('o', "total")] {
        t.plain(KeyCode::Char(key));
        assert_eq!(labels(&t).first().map(String::as_str), Some(first), "{key}");
    }
    t.plain(KeyCode::Char('"'));
    assert!(list(&t).is_none(), "the string is closed");
    retype(&mut t, "");
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.plain(KeyCode::Char('$'));
    assert!(labels(&t).iter().all(|l| l.starts_with('$')));
    t.plain(KeyCode::Char('o'));
    assert_eq!(selected_label(&t).as_deref(), Some("$or"));
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "db.pedidos.find({$or");
}

/// In an SQL tab, `$` and a quote open nothing and close the list, as ever.
#[test]
fn dollar_and_a_quote_are_not_sql_triggers() {
    let mut t = shop("dollar_and_a_quote_are_not_sql_triggers");
    for key in ['$', '"', '\''] {
        retype(&mut t, "");
        t.type_str("SELECT * FROM orders WHERE ");
        t.plain(KeyCode::Char(key));
        t.app.poll_timers(later());
        assert!(list(&t).is_none(), "{key}");
        t.plain(KeyCode::Backspace);
        ctrl_space(&mut t);
        assert!(list(&t).is_some());
        t.plain(KeyCode::Char(key));
        assert!(list(&t).is_none(), "{key}");
    }
}

#[test]
fn mongo_field_popup_80x24() {
    let host = "fake://mongo_field_popup_80x24";
    let fields = [
        ("_id", "objectId"),
        ("cliente", "string"),
        ("endereco.cidade", "string"),
        ("itens[].sku", "string"),
        ("total", "mixed"),
    ];
    let behaviour = FakeBehaviour::new(host).columns("test", "pedidos", &fields);
    let (mut t, _server) = fields_tab(host, behaviour);
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    // Opened again with the fields there, the first item is the first field.
    ctrl_space(&mut t);
    let screen = t.screen_sized(80, 24);
    insta::assert_snapshot!(screen);
}
