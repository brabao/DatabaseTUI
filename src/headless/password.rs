//! Where a connection's password comes from in the CLI (design §8.3):
//! `--password-stdin`, then `DATABASETUI_PASSWORD_<GROUP>_<NAME>` (grouped
//! connections) or `DATABASETUI_PASSWORD_<NAME>` (or
//! `DATABASETUI_PASSWORD` for `--url`), then the OS keyring.

use super::target::Target;
use super::{CliError, ErrorCode};
use crate::config::connections::{ConnectionConfig, ConnectionParams, PasswordMode};
use crate::secrets::Secret;

/// The variable that holds the password of `--url` connections.
pub const URL_PASSWORD_VAR: &str = "DATABASETUI_PASSWORD";

/// The password variable of a saved connection: `DATABASETUI_PASSWORD_`
/// and the name in upper case, every run of characters other than ASCII
/// letters and digits written as `_`.
pub fn env_var_name(conn_name: &str) -> String {
    let mut out = String::from("DATABASETUI_PASSWORD_");
    let mut in_run = false;
    for c in conn_name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_uppercase());
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    out
}

/// The password variable of a connection of group `group`:
/// [`env_var_name`] of "group name".
pub fn qualified_var_name(group: &str, name: &str) -> String {
    env_var_name(&format!("{group} {name}"))
}

/// The variable a connection owns: the qualified one in a group, the plain
/// one otherwise.
fn claim(c: &ConnectionConfig) -> String {
    match &c.group {
        Some(g) => qualified_var_name(g, &c.name),
        None => env_var_name(&c.name),
    }
}

/// The variables `target` may read, in order, and the one its hints name.
/// `peers`: the connections whose variables can collide with it (a
/// variable several of them would read is ignored for all).
fn variables(target: &Target, peers: &[ConnectionConfig]) -> (Vec<String>, String) {
    if target.ad_hoc {
        return (
            vec![URL_PASSWORD_VAR.to_owned()],
            URL_PASSWORD_VAR.to_owned(),
        );
    }
    let claims = |v: &str| peers.iter().filter(|c| claim(c) == v).count();
    let plain = env_var_name(&target.cfg.name);
    let mut usable = Vec::new();
    let primary = match &target.cfg.group {
        Some(g) => {
            let q = qualified_var_name(g, &target.cfg.name);
            if claims(&q) <= 1 {
                usable.push(q.clone());
            }
            let namesakes = peers
                .iter()
                .filter(|c| env_var_name(&c.name) == plain)
                .count();
            if namesakes <= 1 && claims(&plain) == 0 {
                usable.push(plain);
            }
            q
        }
        None => {
            if claims(&plain) <= 1 {
                usable.push(plain.clone());
            }
            plain
        }
    };
    (usable, primary)
}

/// The password from the explicit sources. `Ok(None)`: the connection
/// needs none, or the keyring is left to provide it (`keyring` mode).
/// `peers`: the connections whose password variables can collide with
/// `target`'s (see `variables`). `env` reads a variable.
pub fn resolve(
    target: &Target,
    peers: &[ConnectionConfig],
    stdin_line: Option<String>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Secret>, CliError> {
    let mode = match &target.cfg.params {
        ConnectionParams::Sqlite { .. } => return Ok(None),
        ConnectionParams::Network { password, .. } => *password,
    };
    if mode == PasswordMode::None {
        return Ok(None);
    }
    if let Some(line) = stdin_line {
        return Ok(Some(Secret::new(line)));
    }
    let (usable, _) = variables(target, peers);
    if let Some(value) = usable.iter().find_map(|v| env(v)) {
        return Ok(Some(Secret::new(value)));
    }
    if mode == PasswordMode::Keyring && !target.ad_hoc {
        return Ok(None);
    }
    Err(missing(target, peers))
}

/// The error for a connection whose password was not found, naming the
/// variable to set.
pub fn missing(target: &Target, peers: &[ConnectionConfig]) -> CliError {
    let message = format!("Connection '{}' needs a password.", target.cfg.name);
    let hint = match variables(target, peers) {
        (usable, _) if !usable.is_empty() => {
            format!("Set {} or pass --password-stdin.", usable[0])
        }
        (_, var) => format!(
            "Two connections share {var}: put one of them in a group or rename it, or pass \
             --password-stdin."
        ),
    };
    CliError::new(ErrorCode::PasswordRequired, message).with_hint(hint)
}

/// [`missing`] for the MCP server, which has no standard input to read a
/// password from.
pub fn missing_for_mcp(target: &Target, peers: &[ConnectionConfig]) -> CliError {
    let message = format!("Connection '{}' needs a password.", target.cfg.name);
    let hint = match variables(target, peers) {
        (usable, _) if !usable.is_empty() => format!(
            "Set {} in the env of this MCP server's configuration, or save the password \
             in the TUI (OS keyring).",
            usable[0]
        ),
        (_, var) => format!(
            "Two connections share {var}: put one of them in a group or rename it, or save \
             the password in the TUI (OS keyring)."
        ),
    };
    CliError::new(ErrorCode::PasswordRequired, message).with_hint(hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionConfig, TlsMode, TxDefault};
    use crate::db::types::DriverKind;

    fn target(name: &str, mode: PasswordMode, ad_hoc: bool) -> Target {
        Target {
            cfg: ConnectionConfig {
                id: format!("id-{name}"),
                name: name.into(),
                group: None,
                kind: DriverKind::Postgres,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Network {
                    host: "h".into(),
                    port: 5432,
                    user: "u".into(),
                    database: None,
                    password: mode,
                    tls: TlsMode::Prefer,
                    tls_ca: None,
                    ssh: None,
                    docker: None,
                    mongo: None,
                },
            },
            ad_hoc,
        }
    }

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn got(r: Result<Option<Secret>, CliError>) -> Option<String> {
        r.unwrap().map(|s| s.expose().to_owned())
    }

    #[test]
    fn variable_names() {
        assert_eq!(env_var_name("vendas"), "DATABASETUI_PASSWORD_VENDAS");
        assert_eq!(
            env_var_name("Vendas Prod"),
            "DATABASETUI_PASSWORD_VENDAS_PROD"
        );
        assert_eq!(
            env_var_name("Vendas Produção"),
            "DATABASETUI_PASSWORD_VENDAS_PRODU_O"
        );
        assert_eq!(env_var_name("a--b"), "DATABASETUI_PASSWORD_A_B");
    }

    #[test]
    fn order_of_sources() {
        let t = target("vendas", PasswordMode::Keyring, false);
        let names = vec![t.cfg.clone()];
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS", "from-env")]);
        assert_eq!(
            got(resolve(&t, &names, Some("from-stdin".into()), &env)),
            Some("from-stdin".into())
        );
        assert_eq!(
            got(resolve(&t, &names, None, &env)),
            Some("from-env".into())
        );
        assert_eq!(got(resolve(&t, &names, None, &env_of(&[]))), None);
    }

    #[test]
    fn ask_without_source_is_an_error() {
        let t = target("vendas", PasswordMode::Ask, false);
        let e = resolve(&t, std::slice::from_ref(&t.cfg), None, &env_of(&[])).unwrap_err();
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        let all = format!("{} {}", e.message, e.hint.unwrap_or_default());
        assert!(all.contains("DATABASETUI_PASSWORD_VENDAS"), "{all}");
        assert!(all.contains("--password-stdin"), "{all}");
    }

    #[test]
    fn no_password_mode_ignores_sources() {
        let t = target("vendas", PasswordMode::None, false);
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS", "x")]);
        assert_eq!(
            got(resolve(
                &t,
                std::slice::from_ref(&t.cfg),
                Some("y".into()),
                &env
            )),
            None
        );
    }

    #[test]
    fn url_uses_the_generic_variable_only() {
        let t = target("url:h", PasswordMode::Ask, true);
        let env = env_of(&[
            ("DATABASETUI_PASSWORD", "generic"),
            ("DATABASETUI_PASSWORD_URL_H", "no"),
        ]);
        assert_eq!(got(resolve(&t, &[], None, &env)), Some("generic".into()));
        let e = missing(&t, &[]);
        assert!(
            format!("{} {:?}", e.message, e.hint).contains("DATABASETUI_PASSWORD "),
            "{e:?}"
        );
    }

    #[test]
    fn colliding_names_ignore_the_variable() {
        let t = target("Vendas Prod", PasswordMode::Ask, false);
        let names = vec![t.cfg.clone(), peer("vendas-prod", None)];
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS_PROD", "x")]);
        let e = resolve(&t, &names, None, &env).unwrap_err();
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        let hint = e.hint.unwrap();
        assert!(
            hint.contains("put one of them in a group or rename it"),
            "{hint}"
        );
    }

    #[test]
    fn missing_for_mcp_names_the_variable_only() {
        let t = target("Vendas Prod", PasswordMode::Ask, false);
        let e = missing_for_mcp(&t, std::slice::from_ref(&t.cfg));
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        let hint = e.hint.unwrap();
        assert!(hint.contains("DATABASETUI_PASSWORD_VENDAS_PROD"), "{hint}");
        assert!(hint.contains("MCP"), "{hint}");
        assert!(!hint.contains("--password-stdin"), "{hint}");
        let e = missing_for_mcp(&t, &[t.cfg.clone(), peer("vendas-prod", None)]);
        assert!(e.hint.unwrap().contains("rename"));
    }

    fn peer(name: &str, group: Option<&str>) -> ConnectionConfig {
        let mut c = target(name, PasswordMode::Ask, false).cfg;
        c.id = format!("id-{name}-{group:?}");
        c.group = group.map(str::to_owned);
        c
    }

    fn grouped(name: &str, group: &str) -> Target {
        Target {
            cfg: peer(name, Some(group)),
            ad_hoc: false,
        }
    }

    #[test]
    fn grouped_reads_the_qualified_variable() {
        let t = grouped("Produção", "Vebi");
        let env = env_of(&[("DATABASETUI_PASSWORD_VEBI_PRODU_O", "q")]);
        assert_eq!(
            got(resolve(&t, std::slice::from_ref(&t.cfg), None, &env)),
            Some("q".into())
        );
        assert_eq!(
            qualified_var_name("Vebi", "Produção"),
            "DATABASETUI_PASSWORD_VEBI_PRODU_O"
        );
    }

    #[test]
    fn grouped_falls_back_to_the_plain_variable() {
        let t = grouped("vendas", "Vebi");
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS", "p")]);
        assert_eq!(
            got(resolve(&t, std::slice::from_ref(&t.cfg), None, &env)),
            Some("p".into())
        );
    }

    #[test]
    fn same_name_in_two_groups_ignores_the_plain_variable() {
        let t = grouped("vendas", "Gestcom");
        let peers = vec![t.cfg.clone(), peer("vendas", Some("Vebi"))];
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS", "p")]);
        let e = resolve(&t, &peers, None, &env).unwrap_err();
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        let hint = e.hint.unwrap();
        assert!(
            hint.contains("DATABASETUI_PASSWORD_GESTCOM_VENDAS"),
            "{hint}"
        );
        assert!(!hint.contains("Vebi"), "{hint}");
    }

    #[test]
    fn ungrouped_keeps_its_plain_variable_beside_a_grouped_namesake() {
        let t = target("vendas", PasswordMode::Ask, false);
        let peers = vec![t.cfg.clone(), peer("vendas", Some("Vebi"))];
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS", "p")]);
        assert_eq!(got(resolve(&t, &peers, None, &env)), Some("p".into()));
        let g = Target {
            cfg: peers[1].clone(),
            ad_hoc: false,
        };
        assert!(resolve(&g, &peers, None, &env).is_err());
    }
}
