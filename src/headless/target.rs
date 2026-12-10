//! The connection a command uses: a saved one (`-c`) or an ad-hoc one
//! built from `--url`, never saved.

use std::path::PathBuf;

use super::{CliError, ErrorCode};
use crate::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
};
use crate::db::types::DriverKind;

/// The resolved connection of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The connection.
    pub cfg: ConnectionConfig,
    /// Built from `--url` (not saved).
    pub ad_hoc: bool,
}

/// Finds a saved connection by exact name, then by name in any case, then
/// by id.
pub fn find_saved<'a>(
    conns: &'a [ConnectionConfig],
    key: &str,
) -> Result<&'a ConnectionConfig, CliError> {
    if let Some(c) = conns.iter().find(|c| c.name == key) {
        return Ok(c);
    }
    let folded: Vec<&ConnectionConfig> = conns
        .iter()
        .filter(|c| c.name.to_lowercase() == key.to_lowercase())
        .collect();
    match folded.as_slice() {
        [one] => return Ok(one),
        [] => {}
        many => {
            let names: Vec<String> = many.iter().map(|c| format!("'{}'", c.name)).collect();
            return Err(CliError::new(
                ErrorCode::Usage,
                format!("'{key}' matches several connections: {}", names.join(", ")),
            )
            .with_hint("Give the exact name, or the id from 'databasetui connections'."));
        }
    }
    conns.iter().find(|c| c.id == key).ok_or_else(|| {
        CliError::new(
            ErrorCode::Connection,
            format!("No saved connection named '{key}'."),
        )
        .with_hint("Run 'databasetui connections' to list them, or use --url.")
    })
}

/// Builds an ad-hoc connection from a URL (design §8.2).
pub fn parse_url(url: &str, production: bool) -> Result<ConnectionConfig, CliError> {
    let bad = |what: &str| CliError::new(ErrorCode::Usage, format!("invalid --url: {what}"));
    let make = |kind: DriverKind, id: String, params: ConnectionParams| ConnectionConfig {
        name: id.clone(),
        group: None,
        id,
        kind,
        production,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        params,
    };
    if let Some(rest) = url.strip_prefix("sqlite:") {
        let path = rest.strip_prefix("//").unwrap_or(rest);
        if path.is_empty() {
            return Err(bad("sqlite: needs a file path (sqlite:<path>)"));
        }
        return Ok(make(
            DriverKind::Sqlite,
            format!("url:{path}"),
            ConnectionParams::Sqlite {
                path: PathBuf::from(path),
            },
        ));
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        bad("expected postgres://, postgresql://, mysql://, mariadb:// or sqlite:<path>")
    })?;
    let (kind, default_port) = match scheme {
        "postgres" | "postgresql" => (DriverKind::Postgres, 5432),
        "mysql" => (DriverKind::Mysql, 3306),
        "mariadb" => (DriverKind::Mariadb, 3306),
        other => return Err(bad(&format!("unknown scheme '{other}'"))),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((r, q)) => (r, Some(q)),
        None => (rest, None),
    };
    let (authority, db) = match rest.split_once('/') {
        Some((a, d)) => (a, d),
        None => (rest, ""),
    };
    let (user, hostport) = authority
        .rsplit_once('@')
        .ok_or_else(|| bad("the URL needs a user (user@host)"))?;
    if user.contains(':') {
        return Err(CliError::new(
            ErrorCode::Usage,
            "invalid --url: a password in the URL would show in the process list and the shell history",
        )
        .with_hint(format!(
            "Remove it from the URL and set {} or pass --password-stdin.",
            super::password::URL_PASSWORD_VAR
        )));
    }
    let user = decode(user).ok_or_else(|| bad("bad %-escape in the user"))?;
    if user.is_empty() {
        return Err(bad("the URL needs a user (user@host)"));
    }
    let (host, port) = if let Some(inner) = hostport.strip_prefix('[') {
        let (h, after) = inner
            .split_once(']')
            .ok_or_else(|| bad("unclosed [ in the host"))?;
        match after {
            "" => (h.to_owned(), None),
            p => (
                h.to_owned(),
                Some(p.strip_prefix(':').ok_or_else(|| bad("bad port"))?),
            ),
        }
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_owned(), Some(p)),
            None => (hostport.to_owned(), None),
        }
    };
    if host.is_empty() {
        return Err(bad("the URL needs a host"));
    }
    let port = match port {
        None => default_port,
        Some(p) => p
            .parse::<u16>()
            .map_err(|_| bad(&format!("bad port '{p}'")))?,
    };
    let database = decode(db).ok_or_else(|| bad("bad %-escape in the database"))?;
    let database = (!database.is_empty()).then_some(database);
    let mut tls = TlsMode::Prefer;
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "sslmode" | "ssl-mode" | "ssl_mode" => {
                tls = match v.to_ascii_lowercase().replace('_', "-").as_str() {
                    "disable" | "disabled" => TlsMode::Disable,
                    "prefer" | "preferred" => TlsMode::Prefer,
                    "require" | "required" => TlsMode::Require,
                    "verify-ca" => TlsMode::VerifyCa,
                    "verify-full" | "verify-identity" => TlsMode::VerifyFull,
                    _ => return Err(bad(&format!("unknown {k} '{v}'"))),
                }
            }
            other => return Err(bad(&format!("unknown option '{other}'"))),
        }
    }
    let id = match &database {
        Some(d) => format!("url:{host}/{d}"),
        None => format!("url:{host}"),
    };
    Ok(make(
        kind,
        id,
        ConnectionParams::Network {
            host,
            port,
            user,
            database,
            password: PasswordMode::Ask,
            tls,
            tls_ca: None,
            ssh: None,
        },
    ))
}

/// Decodes `%XX` escapes; `None` for a broken escape or invalid UTF-8.
fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: &str, name: &str) -> ConnectionConfig {
        ConnectionConfig {
            id: id.into(),
            name: name.into(),
            group: None,
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            params: ConnectionParams::Sqlite {
                path: PathBuf::from("/x.db"),
            },
        }
    }

    #[test]
    fn finds_by_name_case_and_id() {
        let all = [conn("id1", "Vendas"), conn("id2", "estoque")];
        assert_eq!(find_saved(&all, "Vendas").unwrap().id, "id1");
        assert_eq!(find_saved(&all, "vendas").unwrap().id, "id1");
        assert_eq!(find_saved(&all, "ESTOQUE").unwrap().id, "id2");
        assert_eq!(find_saved(&all, "id2").unwrap().id, "id2");
        let e = find_saved(&all, "nope").unwrap_err();
        assert_eq!(e.code, ErrorCode::Connection);
        assert!(e.message.contains("nope"), "{e:?}");
        assert!(e.hint.unwrap().contains("databasetui connections"));
    }

    #[test]
    fn exact_name_wins_and_ambiguity_is_reported() {
        let all = [conn("a", "Prod"), conn("b", "prod")];
        assert_eq!(find_saved(&all, "prod").unwrap().id, "b");
        let e = find_saved(&all, "PROD").unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(
            e.message.contains("Prod") && e.message.contains("prod"),
            "{e:?}"
        );
    }

    fn net(c: &ConnectionConfig) -> (&str, u16, &str, Option<&str>, TlsMode, PasswordMode) {
        match &c.params {
            ConnectionParams::Network {
                host,
                port,
                user,
                database,
                tls,
                password,
                ssh,
                ..
            } => {
                assert!(ssh.is_none());
                (host, *port, user, database.as_deref(), *tls, *password)
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parses_network_urls() {
        let c = parse_url("postgres://ana@db.local:6543/vendas?sslmode=require", true).unwrap();
        assert_eq!(c.kind, DriverKind::Postgres);
        assert!(c.production);
        assert_eq!(
            net(&c),
            (
                "db.local",
                6543,
                "ana",
                Some("vendas"),
                TlsMode::Require,
                PasswordMode::Ask
            )
        );
        assert_eq!(c.id, "url:db.local/vendas");
        assert_eq!(c.name, c.id);
        let c = parse_url("postgresql://u@h/db?ssl-mode=verify-full", false).unwrap();
        assert!(!c.production);
        assert_eq!(net(&c).1, 5432);
        assert_eq!(net(&c).4, TlsMode::VerifyFull);
        let c = parse_url("mysql://root@[::1]/x", true).unwrap();
        assert_eq!(c.kind, DriverKind::Mysql);
        assert_eq!(net(&c).0, "::1");
        assert_eq!(net(&c).1, 3306);
        let c = parse_url("mariadb://u@h", true).unwrap();
        assert_eq!(c.kind, DriverKind::Mariadb);
        assert_eq!(net(&c).3, None);
        assert_eq!(c.id, "url:h");
        let c = parse_url("postgres://me%40corp@h/my%20db", true).unwrap();
        assert_eq!(net(&c).2, "me@corp");
        assert_eq!(net(&c).3, Some("my db"));
    }

    #[test]
    fn parses_sqlite_urls() {
        for u in ["sqlite:/tmp/a.db", "sqlite:///tmp/a.db"] {
            let c = parse_url(u, true).unwrap();
            assert_eq!(c.kind, DriverKind::Sqlite);
            assert_eq!(
                c.params,
                ConnectionParams::Sqlite {
                    path: PathBuf::from("/tmp/a.db")
                }
            );
            assert_eq!(c.id, "url:/tmp/a.db");
        }
        let c = parse_url("sqlite:rel.db", true).unwrap();
        assert_eq!(
            c.params,
            ConnectionParams::Sqlite {
                path: PathBuf::from("rel.db")
            }
        );
    }

    #[test]
    fn refuses_passwords_and_bad_urls() {
        let e = parse_url("postgres://ana:segredo@h/db", true).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        let all = format!("{} {}", e.message, e.hint.clone().unwrap_or_default());
        assert!(all.contains("DATABASETUI_PASSWORD"), "{all}");
        assert!(!all.contains("segredo"), "{all}");
        for bad in [
            "oracle://u@h/db",
            "postgres://",
            "postgres://u@h:notaport/db",
            "postgres://u@h/db?sslmode=bogus",
            "just text",
        ] {
            assert_eq!(
                parse_url(bad, true).unwrap_err().code,
                ErrorCode::Usage,
                "{bad}"
            );
        }
    }
}
