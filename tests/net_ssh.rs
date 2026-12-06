//! Connections through SSH tunnels against the servers of `compose.yaml`:
//! the `ssh-bastion` server (published on port 2222) in front of `pg18`,
//! `mysql84` and `mariadb114`, and `ssh-inner` behind it (ProxyJump only).
//! Queries, cancelling (the side connection goes through the tunnel too),
//! a transaction over TLS, password authentication, a refused forward, a
//! ProxyJump and a bastion that restarts under an open session.
//! Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh ssh-bastion ssh-inner pg18 mysql84 mariadb114`).

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, SshParams, TlsMode,
};
use databasetui::db::types::*;
use databasetui::db::{open_session, ConnectContext, DbError, Session};
use databasetui::i18n::{self, trf, Locale, Msg};
use databasetui::secrets::Secret;
use databasetui::ssh::prompt::ScriptedPrompter;
use databasetui::ssh::{PromptAnswer, PromptRequest, SshEnv, SshError, Tunnels};
use tempfile::TempDir;
use tokio::sync::{mpsc as tmpsc, RwLock};

use common::net::{config, enabled, running, secrets, service_running, Target, MY, PASSWORD, PG};

const CONNECT: Duration = Duration::from_secs(10);

/// The test-only key of user `dbtui` on the SSH servers.
const USER_KEY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh/id_ed25519");

/// Every test holds it for reading; the one that restarts the bastion
/// holds it for writing (the restart cuts every tunnel through it).
static BASTION: RwLock<()> = RwLock::const_new(());

/// The databases reached through the bastion that are running, or none
/// when the tests are skipped (or the bastion is not running).
fn targets() -> Vec<Target> {
    if !enabled() || !service_running("ssh-bastion") {
        return Vec::new();
    }
    let wanted = ["pg18", "mysql84", "mariadb114"];
    running(&PG)
        .into_iter()
        .chain(running(&MY))
        .filter(|t| wanted.contains(&t.name))
        .collect()
}

/// The port the database listens on inside the compose network.
fn inner_port(t: &Target) -> u16 {
    match t.kind {
        DriverKind::Postgres => 5432,
        _ => 3306,
    }
}

/// A home for the tunnels (under `/tmp`, so socket paths stay short), with
/// an `ssh_config` whose `Host bastion` is the compose bastion.
struct Home {
    dir: TempDir,
    tunnels: Tunnels,
}

impl Home {
    /// A home whose `ssh_config` has `Host bastion`, then `extra`, then
    /// `Host *` with the test key (unless `with_key` is false) and a
    /// `known_hosts` of its own that takes new keys without asking.
    fn new(with_key: bool, extra: &str) -> Home {
        let dir = tempfile::Builder::new()
            .prefix("dbtui-it")
            .tempdir_in("/tmp")
            .unwrap();
        for sub in [".ssh", "run"] {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(dir.path().join(sub))
                .unwrap();
        }
        let key = dir.path().join(".ssh/id_test");
        if with_key {
            // Git keeps no file modes: a private copy of the key.
            use std::os::unix::fs::PermissionsExt;
            std::fs::copy(USER_KEY, &key).unwrap();
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let identity = if with_key {
            format!("  IdentityFile {}\n", key.display())
        } else {
            String::new()
        };
        let config = format!(
            "Host bastion\n  HostName 127.0.0.1\n  Port 2222\n  User dbtui\n\
             {extra}\
             Host *\n{identity}  UserKnownHostsFile {}\n  StrictHostKeyChecking accept-new\n",
            dir.path().join("known_hosts").display()
        );
        std::fs::write(dir.path().join(".ssh/config"), config).unwrap();
        let tunnels = Tunnels::new(SshEnv::isolated(dir.path()));
        Home { dir, tunnels }
    }

    /// The known hosts recorded so far, one line each.
    fn known_hosts(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("known_hosts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A context with the database passwords and no SSH questions.
    fn ctx(&self) -> ConnectContext {
        ConnectContext::headless(secrets(), self.tunnels.clone())
    }
}

/// The connection to `t` through `ssh_host`, with the database's host and
/// port as the SSH server sees them.
fn tunneled(t: &Target, ssh_host: &str) -> ConnectionConfig {
    let mut cfg = config(t);
    if let ConnectionParams::Network {
        host, port, ssh, ..
    } = &mut cfg.params
    {
        *host = t.name.to_owned();
        *port = inner_port(t);
        *ssh = Some(SshParams {
            host: ssh_host.to_owned(),
            user: None,
            port: None,
            identity_file: None,
            secrets: PasswordMode::Ask,
        });
    }
    cfg
}

fn with_tls(mut cfg: ConnectionConfig, mode: TlsMode) -> ConnectionConfig {
    if let ConnectionParams::Network { tls, .. } = &mut cfg.params {
        *tls = mode;
    }
    cfg
}

fn with_host(mut cfg: ConnectionConfig, db_host: &str) -> ConnectionConfig {
    if let ConnectionParams::Network { host, .. } = &mut cfg.params {
        *host = db_host.to_owned();
    }
    cfg
}

async fn open(cfg: &ConnectionConfig, ctx: &ConnectContext) -> Box<dyn Session> {
    open_session(cfg, None, ctx, CONNECT, false)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", cfg.name))
}

/// Runs `sql` and returns its rows.
async fn query(s: &mut Box<dyn Session>, sql: &str) -> Result<Vec<Vec<Value>>, DbError> {
    let (tx, mut rx) = tmpsc::channel(4);
    let collect = async move {
        let mut rows = Vec::new();
        while let Some(m) = rx.recv().await {
            if let SinkMsg::Rows(r) = m {
                rows.extend(r);
            }
        }
        rows
    };
    let (res, rows) = tokio::join!(s.execute(sql, tx), collect);
    res.map(|_| rows)
}

async fn select_one(s: &mut Box<dyn Session>, what: &str) {
    let rows = query(s, "select 1")
        .await
        .unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(rows, vec![vec![Value::Int(1)]], "{what}");
}

/// Waits until a statement starting with `prefix` runs on the server of
/// `s` (seen from `s`, another session).
async fn wait_active(s: &mut Box<dyn Session>, kind: DriverKind, prefix: &str) {
    // Split so this query never matches itself.
    let (head, tail) = prefix.split_at(1);
    let sql = match kind {
        DriverKind::Postgres => format!(
            "select count(*) from pg_stat_activity \
             where query like '{head}' || '{tail}%' and pid <> pg_backend_pid()"
        ),
        _ => format!(
            "select count(*) from information_schema.processlist \
             where info like concat('{head}', '{tail}%') and id <> connection_id()"
        ),
    };
    let deadline = Instant::now() + CONNECT;
    loop {
        let rows = query(s, &sql).await.unwrap();
        if rows.first().map(|r| &r[0]) != Some(&Value::Int(0)) {
            return;
        }
        assert!(Instant::now() < deadline, "{prefix} never showed up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn query_through_bastion() {
    let _bastion = BASTION.read().await;
    for t in targets() {
        let home = Home::new(true, "");
        let ctx = home.ctx();
        let cfg = tunneled(&t, "bastion");
        let mut s = open(&cfg, &ctx).await;
        select_one(&mut s, t.name).await;
        // A second session shares the tunnel: one host key recorded.
        let mut other = open(&cfg, &ctx).await;
        select_one(&mut other, t.name).await;
        assert_eq!(home.known_hosts().len(), 1, "{:?}", home.known_hosts());
        assert!(home.known_hosts()[0].starts_with("[127.0.0.1]:2222 "));
        drop((s, other));
        home.tunnels.shutdown().await;
    }
}

#[tokio::test]
async fn cancel_through_tunnel() {
    let _bastion = BASTION.read().await;
    for t in targets() {
        let home = Home::new(true, "");
        let ctx = home.ctx();
        let cfg = tunneled(&t, "bastion");
        let mut s = open(&cfg, &ctx).await;
        let mut watcher = open(&cfg, &ctx).await;
        let sql = match t.kind {
            DriverKind::Postgres => "select pg_sleep(30) as ssh_cancel_me",
            _ => "select sleep(30) as ssh_cancel_me",
        };
        let cancel = s.cancel_handle();
        let canceller = async {
            wait_active(&mut watcher, t.kind, sql).await;
            let at = Instant::now();
            // The cancel opens a side connection: through the tunnel too.
            cancel.cancel().await.unwrap();
            at
        };
        let (res, at) = tokio::join!(query(&mut s, sql), canceller);
        // MySQL answers a SLEEP interrupted by KILL QUERY with the row `1`
        // (the worker reports it as cancelled); the others fail it.
        let interrupted_sleep = Ok(vec![vec![Value::Int(1)]]);
        assert!(
            res == Err(DbError::Cancelled) || (t.name == "mysql84" && res == interrupted_sleep),
            "{}: {res:?}",
            t.name
        );
        assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
        // The session goes on.
        select_one(&mut s, t.name).await;
        drop((s, watcher));
        home.tunnels.shutdown().await;
    }
}

#[tokio::test]
async fn transaction_and_tls_require() {
    let _bastion = BASTION.read().await;
    for t in targets() {
        let home = Home::new(true, "");
        let ctx = home.ctx();
        let cfg = with_tls(tunneled(&t, "bastion"), TlsMode::Require);
        let mut s = open(&cfg, &ctx).await;
        // TLS runs end to end, over the tunnel's socket.
        let tls = match t.kind {
            DriverKind::Postgres => {
                let rows = query(
                    &mut s,
                    "select case when ssl then 'on' else 'off' end \
                     from pg_stat_ssl where pid = pg_backend_pid()",
                )
                .await
                .unwrap();
                rows[0][0] == Value::Text("on".into())
            }
            _ => {
                let rows = query(&mut s, "show session status like 'Ssl_cipher'")
                    .await
                    .unwrap();
                !matches!(&rows[0][1], Value::Text(c) if c.is_empty())
            }
        };
        assert!(tls, "{}: no TLS through the tunnel", t.name);
        query(
            &mut s,
            "create table if not exists it_ssh_tx (x varchar(16))",
        )
        .await
        .unwrap();
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        query(&mut s, "insert into it_ssh_tx values ('ssh-rollback')")
            .await
            .unwrap();
        assert_eq!(s.tx_state(), TxState::Open, "{}", t.name);
        s.rollback().await.unwrap();
        let rows = query(
            &mut s,
            "select count(*) from it_ssh_tx where x = 'ssh-rollback'",
        )
        .await
        .unwrap();
        assert_eq!(rows, vec![vec![Value::Int(0)]], "{}", t.name);
        s.rollback().await.unwrap();
        drop(s);
        home.tunnels.shutdown().await;
    }
}

#[tokio::test]
async fn password_auth() {
    let _bastion = BASTION.read().await;
    let Some(t) = targets().into_iter().next() else {
        return;
    };
    // No key anywhere (and no agent): the password, asked once.
    let home = Home::new(false, "");
    let prompter = Arc::new(ScriptedPrompter::new(vec![PromptAnswer::Secret(
        Secret::new(PASSWORD.to_owned()),
    )]));
    let ctx = ConnectContext {
        prompter: prompter.clone(),
        ..home.ctx()
    };
    let cfg = tunneled(&t, "bastion");
    let mut s = open(&cfg, &ctx).await;
    select_one(&mut s, t.name).await;
    let asked = prompter.requests();
    assert!(
        matches!(
            asked.as_slice(),
            [PromptRequest::Password { retry: false, .. }]
        ),
        "{asked:?}"
    );
    drop(s);
    home.tunnels.shutdown().await;
}

#[tokio::test]
async fn forward_refused_wrong_db_host() {
    let _bastion = BASTION.read().await;
    let Some(t) = targets().into_iter().next() else {
        return;
    };
    let home = Home::new(true, "");
    let cfg = with_host(tunneled(&t, "bastion"), "nao-existe");
    match open_session(&cfg, None, &home.ctx(), CONNECT, false).await {
        Err(DbError::Ssh(e)) => assert!(
            matches!(
                e.as_ref(),
                SshError::ForwardRefused { db_host, db_port, .. }
                    if db_host == "nao-existe" && *db_port == inner_port(&t)
            ),
            "{e:?}"
        ),
        Err(e) => panic!("not an SSH error: {e:?}"),
        Ok(_) => panic!("connected to a host that does not exist"),
    }
    home.tunnels.shutdown().await;
}

#[tokio::test]
async fn proxyjump_to_inner() {
    let _bastion = BASTION.read().await;
    if !service_running("ssh-inner") {
        return;
    }
    let Some(t) = targets().into_iter().next() else {
        return;
    };
    let home = Home::new(
        true,
        "Host inner\n  HostName ssh-inner\n  User dbtui\n  ProxyJump bastion\n",
    );
    let mut s = open(&tunneled(&t, "inner"), &home.ctx()).await;
    select_one(&mut s, t.name).await;
    // Both servers checked: the bastion by its published port, the inner
    // one by the name the bastion reached it at.
    let known = home.known_hosts();
    assert_eq!(known.len(), 2, "{known:?}");
    assert!(known.iter().any(|l| l.starts_with("[127.0.0.1]:2222 ")));
    assert!(known.iter().any(|l| l.starts_with("ssh-inner ")));
    drop(s);
    home.tunnels.shutdown().await;
}

/// Runs `docker compose restart ssh-bastion` from the repository; false
/// when there is no `docker` to run.
fn restart_bastion() -> bool {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    match std::process::Command::new("docker")
        .args(["compose", "restart", "ssh-bastion"])
        .current_dir(root)
        .status()
    {
        Ok(status) => {
            assert!(status.success(), "docker compose restart: {status}");
            true
        }
        Err(e) => {
            println!("skipped: cannot run docker ({e})");
            false
        }
    }
}

#[tokio::test]
async fn bastion_restart() {
    i18n::init(Locale::PtBr);
    let _bastion = BASTION.write().await;
    let Some(t) = targets().into_iter().next() else {
        return;
    };
    let home = Home::new(true, "");
    let ctx = home.ctx();
    let cfg = tunneled(&t, "bastion");
    let mut s = open(&cfg, &ctx).await;
    select_one(&mut s, t.name).await;
    if !tokio::task::spawn_blocking(restart_bastion).await.unwrap() {
        return;
    }
    // The open session lost its tunnel, and says so.
    let lost = trf(Msg::SshLost, &[("msg", &"")]);
    match query(&mut s, "select 1").await {
        Err(DbError::ConnectionLost(m)) => assert!(m.starts_with(&lost), "{m}"),
        other => panic!("{other:?}"),
    }
    drop(s);
    // A new session opens a new tunnel, once sshd is back (same host key).
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut s = loop {
        match open_session(&cfg, None, &ctx, CONNECT, false).await {
            Ok(s) => break s,
            Err(e) if Instant::now() < deadline => {
                println!("bastion not back yet: {e}");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(e) => panic!("no new tunnel after the restart: {e}"),
        }
    };
    select_one(&mut s, t.name).await;
    assert_eq!(home.known_hosts().len(), 1);
    drop(s);
    home.tunnels.shutdown().await;
}
