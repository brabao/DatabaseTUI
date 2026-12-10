//! Where a connection's password comes from in the CLI (design §8.3):
//! `--password-stdin`, then `DATABASETUI_PASSWORD_<NAME>` (or
//! `DATABASETUI_PASSWORD` for `--url`), then the OS keyring.

use super::target::Target;
use super::{CliError, ErrorCode};
use crate::config::connections::{ConnectionParams, PasswordMode};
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

/// The variable to read for `target`, or `None` when two saved names
/// share it (then it is ignored for both).
fn variable(target: &Target, saved_names: &[String]) -> Result<String, String> {
    if target.ad_hoc {
        return Ok(URL_PASSWORD_VAR.to_owned());
    }
    let var = env_var_name(&target.cfg.name);
    let sharing = saved_names
        .iter()
        .filter(|n| env_var_name(n) == var)
        .count();
    if sharing > 1 {
        Err(var)
    } else {
        Ok(var)
    }
}

/// The password from the explicit sources. `Ok(None)`: the connection
/// needs none, or the keyring is left to provide it (`keyring` mode).
/// `saved_names`: every saved connection's name (to detect two names with
/// the same variable). `env` reads a variable.
pub fn resolve(
    target: &Target,
    saved_names: &[String],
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
    if let Ok(var) = variable(target, saved_names) {
        if let Some(value) = env(&var) {
            return Ok(Some(Secret::new(value)));
        }
    }
    if mode == PasswordMode::Keyring && !target.ad_hoc {
        return Ok(None);
    }
    Err(missing(target, saved_names))
}

/// The error for a connection whose password was not found, naming the
/// variable to set.
pub fn missing(target: &Target, saved_names: &[String]) -> CliError {
    let message = format!("Connection '{}' needs a password.", target.cfg.name);
    let hint = match variable(target, saved_names) {
        Ok(var) => format!("Set {var} or pass --password-stdin."),
        Err(var) => format!(
            "Two connections share {var}: rename one of the connections, or pass --password-stdin."
        ),
    };
    CliError::new(ErrorCode::PasswordRequired, message).with_hint(hint)
}

/// [`missing`] for the MCP server, which has no standard input to read a
/// password from.
pub fn missing_for_mcp(target: &Target, saved_names: &[String]) -> CliError {
    let message = format!("Connection '{}' needs a password.", target.cfg.name);
    let hint = match variable(target, saved_names) {
        Ok(var) => format!(
            "Set {var} in the env of this MCP server's configuration, or save the password \
             in the TUI (OS keyring)."
        ),
        Err(var) => format!(
            "Two connections share {var}: rename one of the connections, or save the password \
             in the TUI (OS keyring)."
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
                params: ConnectionParams::Network {
                    host: "h".into(),
                    port: 5432,
                    user: "u".into(),
                    database: None,
                    password: mode,
                    tls: TlsMode::Prefer,
                    tls_ca: None,
                    ssh: None,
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
        let names = vec!["vendas".to_owned()];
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
        let e = resolve(&t, &["vendas".into()], None, &env_of(&[])).unwrap_err();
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
            got(resolve(&t, &["vendas".into()], Some("y".into()), &env)),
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
        let names = vec!["Vendas Prod".to_owned(), "vendas-prod".to_owned()];
        let env = env_of(&[("DATABASETUI_PASSWORD_VENDAS_PROD", "x")]);
        let e = resolve(&t, &names, None, &env).unwrap_err();
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        assert!(e.hint.unwrap().contains("rename one of the connections"));
    }

    #[test]
    fn missing_for_mcp_names_the_variable_only() {
        let t = target("Vendas Prod", PasswordMode::Ask, false);
        let e = missing_for_mcp(&t, &["Vendas Prod".into()]);
        assert_eq!(e.code, ErrorCode::PasswordRequired);
        let hint = e.hint.unwrap();
        assert!(hint.contains("DATABASETUI_PASSWORD_VENDAS_PROD"), "{hint}");
        assert!(hint.contains("MCP"), "{hint}");
        assert!(!hint.contains("--password-stdin"), "{hint}");
        let e = missing_for_mcp(&t, &["Vendas Prod".into(), "vendas-prod".into()]);
        assert!(e.hint.unwrap().contains("rename"));
    }
}
