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
use databasetui::app::layout::Focus;
use databasetui::app::App;
use databasetui::db::testing::{
    register_fake, register_fake_ssh, FakeBehaviour, FakeConnect, FakeExec, FakeServer, FakeSsh,
    FAKE_SSH_PREFIX,
};
use databasetui::db::types::DriverKind;
use databasetui::db::worker::MetadataRequest;
use databasetui::db::DbError;
use databasetui::i18n::{tr, trf, Msg};
use databasetui::metadata::{LoadState, MetaKey};
use databasetui::output::RunStatus;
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
