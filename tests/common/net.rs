//! The database servers of `compose.yaml`, for the network integration
//! tests (`tests/net_*.rs`, run by `scripts/it.sh`).

use std::sync::Arc;

use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, MongoParams, PasswordMode, TlsMode, TxDefault,
};
use databasetui::db::types::DriverKind;
use databasetui::db::ConnectContext;
use databasetui::secrets::{MemorySecretStore, Secret, Secrets};
use databasetui::ssh::{SshEnv, Tunnels};

/// One server of the matrix.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    /// Compose service name (also the connection id and name).
    pub name: &'static str,
    /// The engine.
    pub kind: DriverKind,
    /// Port published on the host.
    pub port: u16,
}

/// The PostgreSQL servers.
pub const PG: [Target; 2] = [
    Target {
        name: "pg13",
        kind: DriverKind::Postgres,
        port: 54313,
    },
    Target {
        name: "pg18",
        kind: DriverKind::Postgres,
        port: 54318,
    },
];

/// The MySQL and MariaDB servers.
pub const MY: [Target; 4] = [
    Target {
        name: "mysql80",
        kind: DriverKind::Mysql,
        port: 33080,
    },
    Target {
        name: "mysql84",
        kind: DriverKind::Mysql,
        port: 33084,
    },
    Target {
        name: "mariadb106",
        kind: DriverKind::Mariadb,
        port: 33106,
    },
    Target {
        name: "mariadb114",
        kind: DriverKind::Mariadb,
        port: 33114,
    },
];

/// The MongoDB servers: `mongo60` without authentication, `mongo80` with
/// user `dbtui` (defined in `admin`) and optional TLS, and `mongo80-rs`
/// ([`MONGO_RS`]) without authentication (see `compose.yaml`).
pub const MONGO: [Target; 3] = [
    Target {
        name: "mongo60",
        kind: DriverKind::Mongodb,
        port: 27060,
    },
    Target {
        name: "mongo80",
        kind: DriverKind::Mongodb,
        port: 27080,
    },
    Target {
        name: MONGO_RS,
        kind: DriverKind::Mongodb,
        port: 27081,
    },
];

/// The MongoDB server that is a replica set, the only one with transactions.
pub const MONGO_RS: &str = "mongo80-rs";

/// The MongoDB server that runs with authentication (and TLS).
pub const MONGO_AUTH: &str = "mongo80";

/// The password of user `dbtui` on every server (see `compose.yaml`).
pub const PASSWORD: &str = "p@ss:w/ord ção\"'\\";

/// Whether the integration tests run (`DBTUI_IT=1`); prints why not.
pub fn enabled() -> bool {
    if std::env::var("DBTUI_IT").as_deref() == Ok("1") {
        return true;
    }
    println!("skipped: set DBTUI_IT=1 (see CONTRIBUTING.md)");
    false
}

/// The targets of `list` that are running: those named in
/// `DBTUI_IT_SERVICES` (set by `scripts/it.sh`), or all of them when it is
/// unset.
pub fn running(list: &[Target]) -> Vec<Target> {
    let services = std::env::var("DBTUI_IT_SERVICES").ok();
    list.iter()
        .filter(|t| {
            services
                .as_deref()
                .is_none_or(|s| s.split_whitespace().any(|n| n == t.name))
        })
        .copied()
        .collect()
}

/// Whether compose service `name` is running: named in
/// `DBTUI_IT_SERVICES`, or every service when it is unset.
pub fn service_running(name: &str) -> bool {
    std::env::var("DBTUI_IT_SERVICES")
        .ok()
        .is_none_or(|s| s.split_whitespace().any(|n| n == name))
}

/// A saved connection to `t` as user `dbtui`, database `dbtui`, password
/// from the keyring (see [`secrets`]). On MongoDB the user is defined in
/// `admin`; on the ones without authentication there is no user and no
/// password.
pub fn config(t: &Target) -> ConnectionConfig {
    let (user, password, mongo) = match t.kind {
        DriverKind::Mongodb if t.name != MONGO_AUTH => (
            String::new(),
            PasswordMode::None,
            Some(MongoParams::default()),
        ),
        DriverKind::Mongodb => (
            "dbtui".to_owned(),
            PasswordMode::Keyring,
            Some(MongoParams {
                auth_source: Some("admin".into()),
                ..MongoParams::default()
            }),
        ),
        _ => ("dbtui".to_owned(), PasswordMode::Keyring, None),
    };
    ConnectionConfig {
        id: t.name.into(),
        name: t.name.into(),
        group: None,
        kind: t.kind,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        ai_notice_accepted_for: Vec::new(),
        params: ConnectionParams::Network {
            host: "127.0.0.1".into(),
            port: t.port,
            user,
            database: Some("dbtui".into()),
            password,
            tls: TlsMode::Prefer,
            tls_ca: None,
            ssh: None,
            docker: None,
            mongo,
        },
    }
}

/// [`config`] with another TLS mode.
pub fn config_tls(t: &Target, mode: TlsMode) -> ConnectionConfig {
    let mut cfg = config(t);
    if let ConnectionParams::Network { tls, .. } = &mut cfg.params {
        *tls = mode;
    }
    cfg
}

/// Passwords in memory only, holding [`PASSWORD`] for every target.
pub fn secrets() -> Secrets {
    secrets_with(PASSWORD)
}

/// Passwords in memory only, holding `password` for every target.
pub fn secrets_with(password: &str) -> Secrets {
    let s = Secrets::new(Arc::new(MemorySecretStore::new()));
    for t in PG.iter().chain(MY.iter()).chain(MONGO.iter()) {
        s.remember(t.name, Secret::new(password.to_owned()));
    }
    s
}

/// A headless context on [`secrets`] (tunnels that are never used).
pub fn ctx() -> ConnectContext {
    ctx_with(PASSWORD)
}

/// A headless context on [`secrets_with`]`(password)`.
pub fn ctx_with(password: &str) -> ConnectContext {
    let env = SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
    ConnectContext::headless(secrets_with(password), Tunnels::new(env))
}
