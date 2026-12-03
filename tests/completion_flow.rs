//! Completion metadata in the app (design §6.2): which schemas load, when,
//! through which worker, and that a load nobody asked for never asks the
//! user anything.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::app::{TestApp, TIMEOUT};
use crossterm::event::{KeyCode, KeyModifiers};
use databasetui::app::completion::Trigger;
use databasetui::app::App;
use databasetui::db::testing::{
    register_fake, register_fake_ssh, FakeBehaviour, FakeExec, FakeServer, FakeSsh, FAKE_SSH_PREFIX,
};
use databasetui::db::types::DriverKind;
use databasetui::db::worker::MetadataRequest;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::metadata::{LoadState, MetaKey};
use databasetui::output::RunStatus;
use databasetui::sql::Dialect;
use databasetui::ssh::{HopLabel, PromptRequest};
use databasetui::ui::modal::Modal;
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
    run_palette(&mut t, Msg::KeyReloadEditorMetadata);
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
