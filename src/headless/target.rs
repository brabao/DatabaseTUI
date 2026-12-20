//! The connection a command uses: a saved one (`-c`) or an ad-hoc one
//! built from `--url`, never saved.

use std::path::PathBuf;

use super::{CliError, ErrorCode};
use crate::config::connections::{
    group_key, ConnectionConfig, ConnectionParams, MongoParams, PasswordMode, TlsMode, TxDefault,
};
use crate::db::types::DriverKind;
use crate::mongo;

/// The resolved connection of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The connection.
    pub cfg: ConnectionConfig,
    /// Built from `--url` (not saved).
    pub ad_hoc: bool,
}

/// The error for a group no saved connection is in.
fn no_group(group: &str) -> CliError {
    CliError::new(
        ErrorCode::Connection,
        format!("No connection group named '{group}'."),
    )
    .with_hint("List the groups with 'databasetui connections'.")
}

/// `Ok` when some connection of `conns` is in group `group` (any case).
pub fn check_group(conns: &[ConnectionConfig], group: &str) -> Result<(), CliError> {
    let key = group_key(group);
    if conns.iter().any(|c| c.in_group(&key)) {
        Ok(())
    } else {
        Err(no_group(group))
    }
}

/// `'name' (group)`, or `'name'` for a loose connection.
fn labelled(c: &ConnectionConfig) -> String {
    match &c.group {
        Some(g) => format!("'{}' ({g})", c.name),
        None => format!("'{}'", c.name),
    }
}

/// The ambiguity error for `key` matching several connections.
fn ambiguous(key: &str, many: &[&ConnectionConfig]) -> CliError {
    let names: Vec<String> = many.iter().map(|c| labelled(c)).collect();
    CliError::new(
        ErrorCode::Usage,
        format!("'{key}' matches several connections: {}", names.join(", ")),
    )
    .with_hint("Give the group (--group) or the id from 'databasetui connections'.")
}

/// Finds a saved connection by exact name, then by name in any case, then
/// by id; with `group`, only among the connections of that group (any
/// case). A name several connections share is an ambiguity error.
pub fn find_saved<'a>(
    conns: &'a [ConnectionConfig],
    key: &str,
    group: Option<&str>,
) -> Result<&'a ConnectionConfig, CliError> {
    let candidates: Vec<&ConnectionConfig> = match group {
        Some(g) => {
            check_group(conns, g)?;
            let k = group_key(g);
            conns.iter().filter(|c| c.in_group(&k)).collect()
        }
        None => conns.iter().collect(),
    };
    let exact: Vec<&ConnectionConfig> = candidates
        .iter()
        .copied()
        .filter(|c| c.name == key)
        .collect();
    match exact.as_slice() {
        [one] => return Ok(one),
        [] => {}
        many => return Err(ambiguous(key, many)),
    }
    let folded: Vec<&ConnectionConfig> = candidates
        .iter()
        .copied()
        .filter(|c| c.name.to_lowercase() == key.to_lowercase())
        .collect();
    match folded.as_slice() {
        [one] => return Ok(one),
        [] => {}
        many => return Err(ambiguous(key, many)),
    }
    candidates.into_iter().find(|c| c.id == key).ok_or_else(|| {
        CliError::new(
            ErrorCode::Connection,
            format!("No saved connection named '{key}'."),
        )
        .with_hint("Run 'databasetui connections' to list them, or use --url.")
    })
}

/// `Ok` when the CLI and the MCP server can use `cfg`: MongoDB connections
/// are refused with [`mongodb_unsupported`] until they speak its shell.
pub fn ensure_supported(cfg: &ConnectionConfig) -> Result<(), CliError> {
    match cfg.kind {
        DriverKind::Mongodb => Err(mongodb_unsupported()),
        DriverKind::Sqlite | DriverKind::Postgres | DriverKind::Mysql | DriverKind::Mariadb => {
            Ok(())
        }
    }
}

/// The error the CLI and the MCP server answer a MongoDB connection with
/// ([`ErrorCode::Rejected`]): what [`ensure_supported`] refuses it with, and
/// what a path that reached the shell's language without it returns.
pub fn mongodb_unsupported() -> CliError {
    CliError::new(
        ErrorCode::Rejected,
        "MongoDB connections are not supported by the CLI and the MCP server yet.",
    )
    .with_hint("Use the TUI for now; CLI and MCP support arrives in a later version.")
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
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("mongodb://") || lower.starts_with("mongodb+srv://") {
        return parse_mongodb_url(url, make);
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        bad("expected postgres://, postgresql://, mysql://, mariadb://, mongodb://, mongodb+srv:// or sqlite:<path>")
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
        return Err(password_in_url());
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
            docker: None,
            mongo: None,
        },
    ))
}

/// The refusal of a password written in a `--url`; it never repeats the password.
fn password_in_url() -> CliError {
    CliError::new(
        ErrorCode::Usage,
        "invalid --url: a password in the URL would show in the process list and the shell history",
    )
    .with_hint(format!(
        "Remove it from the URL and set {} or pass --password-stdin.",
        super::password::URL_PASSWORD_VAR
    ))
}

/// Builds the connection of a `mongodb://` or `mongodb+srv://` `--url`: one host
/// (an SRV address stands for the whole cluster), no password, the user's password
/// asked for only when the URL names a user.
fn parse_mongodb_url(
    url: &str,
    make: impl Fn(DriverKind, String, ConnectionParams) -> ConnectionConfig,
) -> Result<ConnectionConfig, CliError> {
    let uri = mongo::uri::parse(url)
        .map_err(|e| CliError::new(ErrorCode::Usage, format!("invalid --url: {}", e.message())))?;
    if uri.password.is_some() {
        return Err(password_in_url());
    }
    if uri.other_hosts > 0 {
        return Err(CliError::new(
            ErrorCode::Usage,
            format!(
                "invalid --url: {} hosts; give one host, or a mongodb+srv:// address",
                uri.other_hosts + 1
            ),
        ));
    }
    let id = match &uri.database {
        Some(d) => format!("url:{}/{d}", uri.host),
        None => format!("url:{}", uri.host),
    };
    let password = if uri.user.is_empty() {
        PasswordMode::None
    } else {
        PasswordMode::Ask
    };
    Ok(make(
        DriverKind::Mongodb,
        id,
        ConnectionParams::Network {
            host: uri.host,
            port: uri.port.unwrap_or(27017),
            user: uri.user,
            database: uri.database,
            password,
            tls: uri.tls.unwrap_or(TlsMode::Prefer),
            tls_ca: uri.tls_ca.map(PathBuf::from),
            ssh: None,
            docker: None,
            mongo: Some(MongoParams {
                srv: uri.srv,
                auth_source: uri.auth_source,
                replica_set: uri.replica_set,
                options: uri.options,
            }),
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

    #[test]
    fn parses_mongodb_urls() {
        let c = parse_url(
            "mongodb://ana@db.local:27018/loja?authSource=admin&tls=true",
            false,
        )
        .unwrap();
        assert_eq!(c.kind, DriverKind::Mongodb);
        assert_eq!(c.id, "url:db.local/loja");
        let ConnectionParams::Network {
            host,
            port,
            user,
            database,
            password,
            tls,
            mongo,
            ..
        } = &c.params
        else {
            panic!("not a network connection")
        };
        assert_eq!(
            (host.as_str(), *port, user.as_str()),
            ("db.local", 27018, "ana")
        );
        assert_eq!(database.as_deref(), Some("loja"));
        assert_eq!(*password, PasswordMode::Ask);
        // `uri::parse` maps tls=true to VerifyFull.
        assert_eq!(*tls, TlsMode::VerifyFull);
        assert_eq!(
            mongo.as_ref().unwrap().auth_source.as_deref(),
            Some("admin")
        );

        let s = parse_url("mongodb+srv://cluster0.example.net/", false).unwrap();
        let ConnectionParams::Network {
            port,
            user,
            password,
            tls,
            mongo,
            ..
        } = &s.params
        else {
            panic!("not a network connection")
        };
        assert!(mongo.as_ref().unwrap().srv);
        assert_eq!(
            (*port, user.as_str(), *password),
            (27017, "", PasswordMode::None)
        );
        assert_eq!(*tls, TlsMode::Prefer);
    }

    #[test]
    fn mongodb_urls_refuse_a_password_and_several_hosts() {
        let e = parse_url("mongodb://ana:segredo@h/db", false).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(e.hint.clone().unwrap().contains("DATABASETUI_PASSWORD"));
        assert!(
            !format!("{} {}", e.message, e.hint.clone().unwrap_or_default()).contains("segredo")
        );
        let e = parse_url("mongodb://h1,h2,h3/db", false).unwrap_err();
        assert_eq!(
            e.message,
            "invalid --url: 3 hosts; give one host, or a mongodb+srv:// address"
        );
        assert!(parse_url("just text", false)
            .unwrap_err()
            .message
            .contains("mongodb+srv://"));
    }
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
        assert_eq!(find_saved(&all, "Vendas", None).unwrap().id, "id1");
        assert_eq!(find_saved(&all, "vendas", None).unwrap().id, "id1");
        assert_eq!(find_saved(&all, "ESTOQUE", None).unwrap().id, "id2");
        assert_eq!(find_saved(&all, "id2", None).unwrap().id, "id2");
        let e = find_saved(&all, "nope", None).unwrap_err();
        assert_eq!(e.code, ErrorCode::Connection);
        assert!(e.message.contains("nope"), "{e:?}");
        assert!(e.hint.unwrap().contains("databasetui connections"));
    }

    #[test]
    fn exact_name_wins_and_ambiguity_is_reported() {
        let all = [conn("a", "Prod"), conn("b", "prod")];
        assert_eq!(find_saved(&all, "prod", None).unwrap().id, "b");
        let e = find_saved(&all, "PROD", None).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(
            e.message.contains("Prod") && e.message.contains("prod"),
            "{e:?}"
        );
    }

    #[test]
    fn mongodb_is_not_supported_yet() {
        for kind in [
            DriverKind::Sqlite,
            DriverKind::Postgres,
            DriverKind::Mysql,
            DriverKind::Mariadb,
        ] {
            let c = ConnectionConfig {
                kind,
                ..conn("a", "A")
            };
            assert_eq!(ensure_supported(&c), Ok(()), "{kind:?}");
        }
        let mongo = ConnectionConfig {
            kind: DriverKind::Mongodb,
            ..conn("m", "M")
        };
        let e = ensure_supported(&mongo).unwrap_err();
        assert_eq!(e.code, ErrorCode::Rejected);
        assert_eq!(
            e.message,
            "MongoDB connections are not supported by the CLI and the MCP server yet."
        );
        assert_eq!(
            e.hint.as_deref(),
            Some("Use the TUI for now; CLI and MCP support arrives in a later version.")
        );
    }

    fn in_group(id: &str, name: &str, group: Option<&str>) -> ConnectionConfig {
        ConnectionConfig {
            group: group.map(str::to_owned),
            ..conn(id, name)
        }
    }

    #[test]
    fn group_narrows_the_lookup() {
        let all = [
            in_group("g", "Produção", Some("Gestcom")),
            in_group("v", "Produção", Some("Vebi")),
        ];
        let e = find_saved(&all, "Produção", None).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(
            e.message.contains("(Gestcom)") && e.message.contains("(Vebi)"),
            "{e:?}"
        );
        assert!(e.hint.unwrap().contains("--group"));
        assert_eq!(find_saved(&all, "Produção", Some("vebi")).unwrap().id, "v");
        assert_eq!(
            find_saved(&all, "produção", Some("GESTCOM")).unwrap().id,
            "g"
        );
        let e = find_saved(&all, "Produção", Some("Nada")).unwrap_err();
        assert_eq!(e.code, ErrorCode::Connection);
        assert_eq!(e.message, "No connection group named 'Nada'.");
        assert_eq!(find_saved(&all, "v", None).unwrap().id, "v");
        assert!(check_group(&all, "vebi").is_ok());
        assert!(check_group(&all, "nada").is_err());
    }

    #[test]
    fn exact_duplicates_are_ambiguous() {
        let all = [conn("a", "x"), conn("b", "x")];
        let e = find_saved(&all, "x", None).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(e.message.contains("'x', 'x'"), "{e:?}");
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
