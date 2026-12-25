//! Saved connection definitions. Passwords are never stored here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use super::settings::ProviderKind;
use crate::db::types::{DriverKind, TxMode};

/// One saved connection, as stored in a `[[connection]]` TOML table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    /// Stable unique identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// The group (a company or client folder) the connection is shown in;
    /// `None` for a loose connection. Trimmed; never empty.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "trimmed_group"
    )]
    pub group: Option<String>,
    /// Database engine.
    pub kind: DriverKind,
    /// Marks the connection as production (extra safeguards in the UI).
    #[serde(default)]
    pub production: bool,
    /// Transaction mode new tabs start in (see
    /// [`ConnectionConfig::initial_tx_mode`]).
    #[serde(default)]
    pub transactions: TxDefault,
    /// The user accepted the AI agent's first-use notice (what it sends to
    /// the provider) for this connection, with the Anthropic API.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ai_notice_accepted: bool,
    /// The other providers it was accepted for
    /// ([`notice_id`](super::settings::ProviderSettings::notice_id)): each one gets the data, so each one asks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ai_notice_accepted_for: Vec<String>,
    /// Engine-specific parameters, flattened into the same TOML table.
    #[serde(flatten)]
    pub params: ConnectionParams,
}

impl ConnectionConfig {
    /// Whether the AI agent's first-use notice was accepted for `notice`
    /// ([`notice_id`](super::settings::ProviderSettings::notice_id)).
    pub fn ai_notice_accepted_by(&self, notice: &str) -> bool {
        if notice == ProviderKind::Anthropic.id() {
            return self.ai_notice_accepted;
        }
        self.ai_notice_accepted_for.iter().any(|p| p == notice)
    }

    /// Records that the notice was accepted for `notice`.
    pub fn accept_ai_notice(&mut self, notice: &str) {
        if notice == ProviderKind::Anthropic.id() {
            self.ai_notice_accepted = true;
        } else if !self.ai_notice_accepted_by(notice) {
            self.ai_notice_accepted_for.push(notice.to_string());
        }
    }

    /// The transaction mode a new tab on this connection starts in: an
    /// explicit `auto` or `manual` as is; `default` is manual on production
    /// connections and autocommit elsewhere. A MongoDB server without
    /// transactions (a standalone one) opens in autocommit all the same.
    pub fn initial_tx_mode(&self) -> TxMode {
        match self.transactions {
            TxDefault::Auto => TxMode::Auto,
            TxDefault::Manual => TxMode::Manual,
            TxDefault::Default if self.production => TxMode::Manual,
            TxDefault::Default => TxMode::Auto,
        }
    }

    /// The connection's name, after its group's when it has one
    /// ("Vebi › Produção").
    pub fn label(&self) -> String {
        match &self.group {
            Some(g) => format!("{g} › {}", self.name),
            None => self.name.clone(),
        }
    }

    /// Whether the connection is in the group of key `key` (a
    /// [`group_key`]).
    pub fn in_group(&self, key: &str) -> bool {
        self.group.as_deref().is_some_and(|g| group_key(g) == key)
    }

    /// The SSH tunnel of this connection; `None` for direct and SQLite
    /// connections.
    pub fn ssh(&self) -> Option<&SshParams> {
        match &self.params {
            ConnectionParams::Network { ssh, .. } => ssh.as_ref(),
            ConnectionParams::Sqlite { .. } => None,
        }
    }

    /// The Docker container of this connection; `None` without one, for
    /// SQLite, and when an SSH tunnel is set (the tunnel wins).
    pub fn docker(&self) -> Option<&DockerLink> {
        match &self.params {
            ConnectionParams::Network {
                docker, ssh: None, ..
            } => docker.as_ref(),
            _ => None,
        }
    }
}

/// Where a network connection's password comes from. The password itself is
/// never stored in `connections.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PasswordMode {
    /// Kept in the OS keyring (and in memory once read).
    #[default]
    Keyring,
    /// Asked once per process, kept in memory only.
    Ask,
    /// No password is sent (trust or peer authentication).
    None,
}

/// TLS policy of a network connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    /// Plain connection only.
    Disable,
    /// TLS when the server offers it, plain otherwise.
    #[default]
    Prefer,
    /// TLS required, certificate not verified.
    Require,
    /// TLS required, certificate chain verified.
    VerifyCa,
    /// TLS required, certificate chain and host name verified.
    VerifyFull,
}

/// The `transactions` setting of a saved connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TxDefault {
    /// Manual on production connections, autocommit elsewhere.
    #[default]
    Default,
    /// Always start in autocommit.
    Auto,
    /// Always start in manual mode.
    Manual,
}

/// `deserialize_with` of [`ConnectionConfig::group`]: trimmed, empty as
/// `None`.
fn trimmed_group<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let g: Option<String> = Option::deserialize(d)?;
    Ok(g.as_deref().and_then(normalize_group))
}

/// A group name as typed: trimmed, `None` when empty.
pub fn normalize_group(g: &str) -> Option<String> {
    let g = g.trim();
    (!g.is_empty()).then(|| g.to_owned())
}

/// The key groups are compared by: trimmed and lowercased, so "Vebi" and
/// "vebi" are one group.
pub fn group_key(g: &str) -> String {
    g.trim().to_lowercase()
}

/// One group of connections in display order (see [`sections`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSection {
    /// The group's display name (its spelling in the first connection of
    /// the file that uses it); `None` for the loose connections.
    pub name: Option<String>,
    /// The connections of the group, as indexes into the given slice, in
    /// file order.
    pub members: Vec<usize>,
}

/// The connections grouped in display order: the groups alphabetically by
/// key, then the loose connections (only when there are some).
pub fn sections(conns: &[ConnectionConfig]) -> Vec<GroupSection> {
    let mut groups: std::collections::BTreeMap<String, GroupSection> = Default::default();
    let mut loose = Vec::new();
    for (i, c) in conns.iter().enumerate() {
        match &c.group {
            Some(g) => groups
                .entry(group_key(g))
                .or_insert_with(|| GroupSection {
                    name: Some(g.clone()),
                    members: Vec::new(),
                })
                .members
                .push(i),
            None => loose.push(i),
        }
    }
    let mut out: Vec<GroupSection> = groups.into_values().collect();
    if !loose.is_empty() {
        out.push(GroupSection {
            name: None,
            members: loose,
        });
    }
    out
}

/// The connections' indexes in display order ([`sections`] flattened).
pub fn display_order(conns: &[ConnectionConfig]) -> Vec<usize> {
    sections(conns)
        .into_iter()
        .flat_map(|s| s.members)
        .collect()
}

/// The groups' display names, in display order.
pub fn group_names(conns: &[ConnectionConfig]) -> Vec<String> {
    sections(conns).into_iter().filter_map(|s| s.name).collect()
}

/// `skip_serializing_if` helper: a `false` flag is left out of the file.
fn is_false(b: &bool) -> bool {
    !*b
}

/// Engine-specific connection parameters.
///
/// Untagged so that the TOML table stays flat: the engine is selected by the
/// sibling `kind` field of [`ConnectionConfig`]. The variants are told apart
/// by their required fields (`path` against `host`, `port` and `user`); the
/// newer network fields are all defaulted so older files keep loading.
// A config value, cloned rarely and never kept in bulk: the size of the
// network variant does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConnectionParams {
    /// A local SQLite database file.
    Sqlite {
        /// Path to the database file.
        path: PathBuf,
    },
    /// A network server (PostgreSQL, MySQL, MariaDB, MongoDB).
    Network {
        /// Server host name or address.
        host: String,
        /// Server port.
        port: u16,
        /// User name.
        user: String,
        /// Default database, if any.
        database: Option<String>,
        /// Where the password comes from.
        #[serde(default)]
        password: PasswordMode,
        /// TLS policy.
        #[serde(default)]
        tls: TlsMode,
        /// Extra CA certificate (PEM) trusted by the `verify-*` modes.
        #[serde(default)]
        tls_ca: Option<PathBuf>,
        /// SSH tunnel to reach the server through, if any (a
        /// `[connection.ssh]` subtable; absent from files without one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ssh: Option<SshParams>,
        /// The Docker container the server runs in, if any (a
        /// `[connection.docker]` subtable): its published port is looked
        /// up again at each connect, `host` and `port` being the fallback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        docker: Option<DockerLink>,
        /// MongoDB options (`[connection.mongo]`); `None` for the SQL engines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mongo: Option<MongoParams>,
    },
}

/// MongoDB options of a network connection: the `[connection.mongo]` table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MongoParams {
    /// `mongodb+srv://`: hosts come from DNS SRV/TXT records and the port is ignored.
    #[serde(default, skip_serializing_if = "is_false")]
    pub srv: bool,
    /// The database the user is defined in (`authSource`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_source: Option<String>,
    /// The replica set name (`replicaSet`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_set: Option<String>,
    /// The rest of the URI's query string, without credentials.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub options: String,
}

/// The container of a Docker-linked connection: the `[connection.docker]`
/// table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerLink {
    /// Which container.
    #[serde(flatten)]
    pub target: DockerTarget,
    /// The database's port inside the container; `None` is the engine's
    /// default port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_port: Option<u16>,
}

/// How a Docker-linked connection finds its container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DockerTarget {
    /// A Compose service: the same project and service survive `docker
    /// compose down` and `up`, the container itself does not.
    Compose {
        /// `com.docker.compose.project`.
        project: String,
        /// `com.docker.compose.service`.
        service: String,
    },
    /// A container outside Compose, by name.
    Container {
        /// The container's name.
        container: String,
    },
}

impl DockerLink {
    /// The container as the UI names it: "project · service", or its name.
    pub fn label(&self) -> String {
        match &self.target {
            DockerTarget::Compose { project, service } => format!("{project} · {service}"),
            DockerTarget::Container { container } => container.clone(),
        }
    }

    /// The container as the CLI prints it: "project/service", or its name.
    pub fn cli_text(&self) -> String {
        match &self.target {
            DockerTarget::Compose { project, service } => format!("{project}/{service}"),
            DockerTarget::Container { container } => container.clone(),
        }
    }

    /// The database's port inside the container, for an engine.
    pub fn port_in(&self, kind: DriverKind) -> u16 {
        self.container_port
            .unwrap_or(kind.caps().default_port.unwrap_or(3306))
    }
}

/// The SSH tunnel of a network connection: the `[connection.ssh]` table.
/// The database `host` and `port` are then seen from the SSH server. The
/// optional fields override `~/.ssh/config`, like `ssh -l user -p port -i
/// key host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshParams {
    /// A `~/.ssh/config` alias, a host name or an address.
    pub host: String,
    /// SSH user name (overrides the config).
    #[serde(default)]
    pub user: Option<String>,
    /// SSH port (overrides the config).
    #[serde(default)]
    pub port: Option<u16>,
    /// Private key tried before the config's `IdentityFile`s.
    #[serde(default)]
    pub identity_file: Option<PathBuf>,
    /// Where the SSH password and the key passphrase come from.
    #[serde(default)]
    pub secrets: PasswordMode,
}

/// On-disk shape of `connections.toml`.
#[derive(Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default, rename = "connection")]
    connections: Vec<ConnectionConfig>,
}

/// The saved connections, backed by a TOML file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionStore {
    path: PathBuf,
    /// Saved connections, in file order.
    pub connections: Vec<ConnectionConfig>,
}

impl ConnectionStore {
    /// Loads the store from `path`; a missing file yields an empty store.
    pub fn load(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let path = path.into();
        let connections = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let file: StoreFile = toml::from_str(&text)
                    .with_context(|| format!("invalid connections file {}", path.display()))?;
                file.connections
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("cannot read connections file {}", path.display()))
            }
        };
        Ok(ConnectionStore { path, connections })
    }

    /// An empty store backed by `path`, without reading it (used when the
    /// file exists but cannot be loaded).
    pub fn empty(path: impl Into<PathBuf>) -> Self {
        ConnectionStore {
            path: path.into(),
            connections: Vec::new(),
        }
    }

    /// Path of the backing file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the store atomically (temp file + rename), creating the parent
    /// directory and restricting the file to the owner on unix.
    pub fn save(&self) -> anyhow::Result<()> {
        let text = toml::to_string(&StoreFile {
            connections: self.connections.clone(),
        })
        .context("cannot serialize connections")?;
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        write_private(&tmp, &text).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("cannot replace {}", self.path.display()))?;
        Ok(())
    }

    /// Inserts `conn`, or replaces the connection with the same id.
    pub fn upsert(&mut self, conn: ConnectionConfig) {
        match self.connections.iter_mut().find(|c| c.id == conn.id) {
            Some(slot) => *slot = conn,
            None => self.connections.push(conn),
        }
    }

    /// Removes the connection with this id, if present.
    pub fn remove(&mut self, id: &str) {
        self.connections.retain(|c| c.id != id);
    }

    /// Looks a connection up by id.
    pub fn get(&self, id: &str) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|c| c.id == id)
    }
}

pub(crate) fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The temp file may have pre-existed with looser permissions.
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

/// Generates a connection id from the current time and a process-wide counter.
pub fn new_connection_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{millis:x}-{n:x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::TxMode;

    #[derive(Serialize, Deserialize)]
    struct File {
        connection: Vec<ConnectionConfig>,
    }

    #[test]
    fn toml_is_flat_and_round_trips() {
        let text = r#"
[[connection]]
id = "a"
name = "Local"
kind = "sqlite"
production = false
path = "/tmp/x.db"

[[connection]]
id = "b"
name = "Prod"
kind = "postgres"
production = true
host = "db.example.com"
port = 5432
user = "me"
"#;
        let file: File = toml::from_str(text).unwrap();
        assert_eq!(
            file.connection[0].params,
            ConnectionParams::Sqlite {
                path: "/tmp/x.db".into()
            }
        );
        assert!(matches!(
            file.connection[1].params,
            ConnectionParams::Network { port: 5432, .. }
        ));
        let again: File = toml::from_str(&toml::to_string(&file).unwrap()).unwrap();
        assert_eq!(again.connection, file.connection);
    }

    const OLD_TOML: &str = r#"
[[connection]]
id = "a"
name = "Local"
kind = "sqlite"
production = false
path = "/tmp/x.db"

[[connection]]
id = "b"
name = "Prod"
kind = "postgres"
production = true
host = "db.example.com"
port = 5432
user = "me"
"#;

    #[test]
    fn old_network_toml_reads_with_defaults() {
        let file: File = toml::from_str(OLD_TOML).unwrap();
        let net = &file.connection[1];
        assert_eq!(net.transactions, TxDefault::Default);
        match &net.params {
            ConnectionParams::Network {
                password,
                tls,
                tls_ca,
                database,
                ..
            } => {
                assert_eq!(*password, PasswordMode::Keyring);
                assert_eq!(*tls, TlsMode::Prefer);
                assert_eq!(*tls_ca, None);
                assert_eq!(*database, None);
            }
            other => panic!("expected a network entry, got {other:?}"),
        }
    }

    #[test]
    fn old_connections_file_reads_without_the_field() {
        let file: File = toml::from_str(OLD_TOML).unwrap();
        assert!(file.connection.iter().all(|c| !c.ai_notice_accepted));
        // A `false` flag is not written back; a `true` one is.
        let mut store = ConnectionStore::empty("unused.toml");
        store.upsert(file.connection[0].clone());
        let text = toml::to_string(&StoreFile {
            connections: store.connections.clone(),
        })
        .unwrap();
        assert!(!text.contains("ai_notice_accepted"), "{text}");
        let mut accepted = file.connection[0].clone();
        accepted.ai_notice_accepted = true;
        let text = toml::to_string(&StoreFile {
            connections: vec![accepted],
        })
        .unwrap();
        assert!(text.contains("ai_notice_accepted = true"), "{text}");
        let back: StoreFile = toml::from_str(&text).unwrap();
        assert!(back.connections[0].ai_notice_accepted);
    }

    #[test]
    fn untagged_params_pick_the_right_variant() {
        // Old files: the new defaulted fields must not blur the variants.
        let file: File = toml::from_str(OLD_TOML).unwrap();
        assert!(matches!(
            file.connection[0].params,
            ConnectionParams::Sqlite { .. }
        ));
        assert_eq!(file.connection[0].transactions, TxDefault::Default);
        assert!(matches!(
            file.connection[1].params,
            ConnectionParams::Network { .. }
        ));
        // A SQLite entry with the shared `transactions` key stays SQLite.
        let text = "[[connection]]\nid = \"s\"\nname = \"S\"\nkind = \"sqlite\"\n\
                    path = \"/tmp/s.db\"\ntransactions = \"manual\"\n";
        let file: File = toml::from_str(text).unwrap();
        assert_eq!(
            file.connection[0].params,
            ConnectionParams::Sqlite {
                path: "/tmp/s.db".into()
            }
        );
        assert_eq!(file.connection[0].transactions, TxDefault::Manual);
        // A network entry with every new field is still a network entry.
        let text = "[[connection]]\nid = \"n\"\nname = \"N\"\nkind = \"mysql\"\n\
                    host = \"h\"\nport = 3306\nuser = \"u\"\npassword = \"none\"\n\
                    tls = \"disable\"\n";
        let file: File = toml::from_str(text).unwrap();
        assert!(matches!(
            file.connection[0].params,
            ConnectionParams::Network {
                password: PasswordMode::None,
                tls: TlsMode::Disable,
                ..
            }
        ));
        // Written back, each variant reads as itself again.
        let again: File = toml::from_str(&toml::to_string(&file).unwrap()).unwrap();
        assert_eq!(again.connection, file.connection);
        let sqlite = File {
            connection: vec![sqlite_conn("x")],
        };
        let again: File = toml::from_str(&toml::to_string(&sqlite).unwrap()).unwrap();
        assert_eq!(again.connection, sqlite.connection);
    }

    fn network_conn(production: bool, transactions: TxDefault) -> ConnectionConfig {
        ConnectionConfig {
            id: "n".into(),
            name: "Net".into(),
            group: None,
            kind: DriverKind::Postgres,
            production,
            transactions,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "db".into(),
                port: 5432,
                user: "app".into(),
                database: Some("app".into()),
                password: PasswordMode::Keyring,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    #[test]
    fn network_fields_round_trip() {
        let mut c = network_conn(true, TxDefault::Manual);
        c.params = ConnectionParams::Network {
            host: "db".into(),
            port: 5432,
            user: "app".into(),
            database: Some("app".into()),
            password: PasswordMode::Ask,
            tls: TlsMode::VerifyFull,
            tls_ca: Some("/x/ca.pem".into()),
            ssh: None,
            docker: None,
            mongo: None,
        };
        let file = File {
            connection: vec![c.clone()],
        };
        let text = toml::to_string(&file).unwrap();
        assert!(text.contains("tls = \"verify-full\""), "{text}");
        assert!(text.contains("tls_ca = \"/x/ca.pem\""), "{text}");
        assert!(text.contains("transactions = \"manual\""), "{text}");
        assert!(!text.contains("secret"), "{text}");
        let password_lines: Vec<&str> = text.lines().filter(|l| l.contains("password")).collect();
        assert_eq!(password_lines, vec!["password = \"ask\""], "{text}");
        let again: File = toml::from_str(&text).unwrap();
        assert_eq!(again.connection, vec![c]);

        let text = "[[connection]]\nid = \"n\"\nname = \"N\"\nkind = \"postgres\"\n\
                    host = \"h\"\nport = 1\nuser = \"u\"\ntls = \"verify-ca\"\n\
                    transactions = \"auto\"\n";
        let file: File = toml::from_str(text).unwrap();
        assert_eq!(file.connection[0].transactions, TxDefault::Auto);
        assert!(matches!(
            file.connection[0].params,
            ConnectionParams::Network {
                tls: TlsMode::VerifyCa,
                ..
            }
        ));
    }

    /// The `[connection.ssh]` example of the design (§6.3).
    const SSH_TOML: &str = r#"
[[connection]]
id = "s"
name = "7lagoas"
kind = "mysql"
host = "db"
port = 3306
user = "app"
password = "keyring"

[connection.ssh]
host = "tunel-7lagoas-db"
secrets = "keyring"
"#;

    #[test]
    fn ssh_block_round_trips() {
        let file: File = toml::from_str(SSH_TOML).unwrap();
        let conn = &file.connection[0];
        assert_eq!(
            conn.ssh(),
            Some(&SshParams {
                host: "tunel-7lagoas-db".into(),
                user: None,
                port: None,
                identity_file: None,
                secrets: PasswordMode::Keyring,
            })
        );
        assert!(matches!(
            conn.params,
            ConnectionParams::Network { port: 3306, .. }
        ));
        let text = toml::to_string(&file).unwrap();
        assert!(text.contains("[connection.ssh]"), "{text}");
        let again: File = toml::from_str(&text).unwrap();
        assert_eq!(again.connection, file.connection);

        // Every field set, including a non-default secrets mode.
        let mut full = file.connection[0].clone();
        if let ConnectionParams::Network { ssh, .. } = &mut full.params {
            *ssh = Some(SshParams {
                host: "bastion".into(),
                user: Some("srvmgf".into()),
                port: Some(22222),
                identity_file: Some("~/.ssh/id_ed25519".into()),
                secrets: PasswordMode::Ask,
            });
        }
        let file = File {
            connection: vec![full.clone(), sqlite_conn("x")],
        };
        let text = toml::to_string(&file).unwrap();
        assert!(text.contains("secrets = \"ask\""), "{text}");
        let again: File = toml::from_str(&text).unwrap();
        assert_eq!(again.connection, file.connection);
        assert_eq!(again.connection[1].ssh(), None);
    }

    #[test]
    fn no_ssh_block_unchanged() {
        let file: File = toml::from_str(OLD_TOML).unwrap();
        assert_eq!(file.connection[1].ssh(), None);
        assert!(matches!(
            file.connection[1].params,
            ConnectionParams::Network { ssh: None, .. }
        ));
        let text = toml::to_string(&file).unwrap();
        assert!(!text.contains("ssh"), "{text}");
        let again: File = toml::from_str(&text).unwrap();
        assert_eq!(again.connection, file.connection);
    }

    const DOCKER_COMPOSE_TOML: &str = r#"
[[connection]]
id = "d"
name = "meuprojeto-db"
kind = "postgres"
host = "127.0.0.1"
port = 55432
user = "app"
database = "app"

[connection.docker]
project = "meuprojeto"
service = "db"
container_port = 5432
"#;

    const DOCKER_CONTAINER_TOML: &str = r#"
[[connection]]
id = "c"
name = "legado"
kind = "mysql"
host = "127.0.0.1"
port = 3307
user = "root"

[connection.docker]
container = "legado-mysql"
"#;

    #[test]
    fn docker_compose_round_trips() {
        let file: File = toml::from_str(DOCKER_COMPOSE_TOML).unwrap();
        let link = file.connection[0].docker().cloned();
        assert_eq!(
            link,
            Some(DockerLink {
                target: DockerTarget::Compose {
                    project: "meuprojeto".into(),
                    service: "db".into(),
                },
                container_port: Some(5432),
            })
        );
        let text = toml::to_string(&file).unwrap();
        assert!(text.contains("[connection.docker]"), "{text}");
        assert!(text.contains("project = \"meuprojeto\""), "{text}");
        let again: File = toml::from_str(&text).unwrap();
        assert_eq!(again.connection, file.connection);
    }

    #[test]
    fn docker_container_round_trips() {
        let file: File = toml::from_str(DOCKER_CONTAINER_TOML).unwrap();
        let link = file.connection[0].docker().cloned().unwrap();
        assert_eq!(
            link.target,
            DockerTarget::Container {
                container: "legado-mysql".into()
            }
        );
        assert_eq!(link.container_port, None);
        let text = toml::to_string(&file).unwrap();
        assert!(!text.contains("container_port"), "{text}");
        let again: File = toml::from_str(&text).unwrap();
        assert_eq!(again.connection, file.connection);
    }

    #[test]
    fn old_files_have_no_docker() {
        let file: File = toml::from_str(OLD_TOML).unwrap();
        assert!(file.connection.iter().all(|c| c.docker().is_none()));
        let text = toml::to_string(&file).unwrap();
        assert!(!text.contains("docker"), "{text}");
    }

    #[test]
    fn ssh_wins_over_docker() {
        let mut file: File = toml::from_str(DOCKER_COMPOSE_TOML).unwrap();
        if let ConnectionParams::Network { ssh, .. } = &mut file.connection[0].params {
            *ssh = Some(SshParams {
                host: "bastion".into(),
                user: None,
                port: None,
                identity_file: None,
                secrets: PasswordMode::Keyring,
            });
        }
        assert_eq!(file.connection[0].docker(), None);
    }

    #[test]
    fn docker_label_and_port() {
        let compose = DockerLink {
            target: DockerTarget::Compose {
                project: "meuprojeto".into(),
                service: "db".into(),
            },
            container_port: None,
        };
        assert_eq!(compose.label(), "meuprojeto · db");
        assert_eq!(compose.cli_text(), "meuprojeto/db");
        assert_eq!(compose.port_in(DriverKind::Mysql), 3306);
        assert_eq!(compose.port_in(DriverKind::Postgres), 5432);
        let named = DockerLink {
            target: DockerTarget::Container {
                container: "legado".into(),
            },
            container_port: Some(3307),
        };
        assert_eq!(named.label(), "legado");
        assert_eq!(named.cli_text(), "legado");
        assert_eq!(named.port_in(DriverKind::Mysql), 3307);
    }

    #[test]
    fn initial_tx_mode_is_the_same_on_mongo() {
        for production in [false, true] {
            for transactions in [TxDefault::Default, TxDefault::Auto, TxDefault::Manual] {
                let sql = network_conn(production, transactions);
                let mut mongo = sql.clone();
                mongo.kind = DriverKind::Mongodb;
                assert_eq!(
                    mongo.initial_tx_mode(),
                    sql.initial_tx_mode(),
                    "production {production}, {transactions:?}"
                );
            }
        }
    }

    #[test]
    fn initial_tx_mode_rules() {
        assert_eq!(
            network_conn(true, TxDefault::Default).initial_tx_mode(),
            TxMode::Manual
        );
        assert_eq!(
            network_conn(false, TxDefault::Default).initial_tx_mode(),
            TxMode::Auto
        );
        assert_eq!(
            network_conn(true, TxDefault::Auto).initial_tx_mode(),
            TxMode::Auto
        );
        assert_eq!(
            network_conn(false, TxDefault::Manual).initial_tx_mode(),
            TxMode::Manual
        );
        assert_eq!(
            sqlite_conn("s").initial_tx_mode(),
            TxMode::Manual,
            "the SQLite helper is a production connection"
        );
    }

    fn sqlite_conn(id: &str) -> ConnectionConfig {
        ConnectionConfig {
            id: id.into(),
            name: "Local".into(),
            group: None,
            kind: DriverKind::Sqlite,
            production: true,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Sqlite {
                path: "/tmp/x.db".into(),
            },
        }
    }

    #[test]
    fn store_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("sub/connections.toml");
        let mut store = ConnectionStore::load(&path).unwrap();
        store.upsert(sqlite_conn("a"));
        store.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("password"));
        let loaded = ConnectionStore::load(&path).unwrap();
        assert_eq!(loaded.connections, store.connections);
        assert!(loaded.get("a").unwrap().production);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn store_upsert_replaces_and_remove_deletes() {
        let d = tempfile::tempdir().unwrap();
        let mut store = ConnectionStore::load(d.path().join("c.toml")).unwrap();
        store.upsert(sqlite_conn("a"));
        let mut renamed = sqlite_conn("a");
        renamed.name = "Other".into();
        store.upsert(renamed);
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.get("a").unwrap().name, "Other");
        store.remove("a");
        assert!(store.get("a").is_none());
    }

    #[test]
    fn store_missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let store = ConnectionStore::load(d.path().join("nope.toml")).unwrap();
        assert!(store.connections.is_empty());
    }

    #[test]
    fn store_malformed_error_names_file() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bad.toml");
        std::fs::write(&path, "[[connection]\nid =").unwrap();
        let err = ConnectionStore::load(&path).unwrap_err();
        assert!(format!("{err:#}").contains("bad.toml"));
    }

    #[test]
    fn connection_ids_are_unique() {
        let a = new_connection_id();
        let b = new_connection_id();
        assert_ne!(a, b);
    }

    #[test]
    fn unicode_path_with_spaces_round_trips() {
        let mut c = sqlite_conn("u");
        c.params = ConnectionParams::Sqlite {
            path: "/tmp/dados é/ação x.db".into(),
        };
        let file = File {
            connection: vec![c.clone()],
        };
        let again: File = toml::from_str(&toml::to_string(&file).unwrap()).unwrap();
        assert_eq!(again.connection, vec![c]);
    }

    fn grouped(name: &str, group: Option<&str>) -> ConnectionConfig {
        let mut c = network_conn(false, TxDefault::Default);
        c.id = format!("id-{name}");
        c.name = name.into();
        c.group = group.map(str::to_owned);
        c
    }

    #[test]
    fn group_is_optional_and_trimmed() {
        let file: File = toml::from_str(OLD_TOML).unwrap();
        assert_eq!(file.connection[0].group, None);
        let text = |g: &str| {
            format!(
                "[[connection]]\nid = \"a\"\nname = \"L\"\nkind = \"sqlite\"\ngroup = \"{g}\"\npath = \"/tmp/x.db\"\n"
            )
        };
        let f: File = toml::from_str(&text("  Vebi ")).unwrap();
        assert_eq!(f.connection[0].group.as_deref(), Some("Vebi"));
        let f: File = toml::from_str(&text("")).unwrap();
        assert_eq!(f.connection[0].group, None);
        let out = toml::to_string(&f).unwrap();
        assert!(!out.contains("group"), "{out}");
        let f: File = toml::from_str(&text("Vebi")).unwrap();
        let again: File = toml::from_str(&toml::to_string(&f).unwrap()).unwrap();
        assert_eq!(again.connection, f.connection);
    }

    #[test]
    fn sections_order_groups_then_loose() {
        let conns = vec![
            grouped("a", Some("Vebi")),
            grouped("b", None),
            grouped("c", Some("gestcom")),
            grouped("d", Some("vebi")),
            grouped("e", None),
        ];
        let s = sections(&conns);
        let got: Vec<(Option<&str>, Vec<usize>)> = s
            .iter()
            .map(|g| (g.name.as_deref(), g.members.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (Some("gestcom"), vec![2]),
                (Some("Vebi"), vec![0, 3]),
                (None, vec![1, 4]),
            ]
        );
        assert_eq!(display_order(&conns), vec![2, 0, 3, 1, 4]);
        assert_eq!(group_names(&conns), vec!["gestcom", "Vebi"]);
        assert!(conns[3].in_group(&group_key("VEBI")));
        assert!(!conns[1].in_group("vebi"));
    }

    #[test]
    fn no_groups_is_one_loose_section() {
        let conns = vec![grouped("a", None), grouped("b", None)];
        let s = sections(&conns);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name, None);
        assert_eq!(s[0].members, vec![0, 1]);
        assert!(sections(&[]).is_empty());
    }

    #[test]
    fn mongo_subtable_round_trips() {
        let toml = r#"
[[connection]]
id = "c1"
name = "Atlas produção"
kind = "mongodb"
host = "cluster0.abcde.mongodb.net"
port = 27017
user = "app"
database = "loja"
password = "keyring"
tls = "verify-full"

[connection.mongo]
srv = true
auth_source = "admin"
replica_set = "atlas-xyz"
options = "retryWrites=true&w=majority"
"#;
        let file: File = toml::from_str(toml).unwrap();
        let c = &file.connection[0];
        assert_eq!(c.kind, DriverKind::Mongodb);
        let ConnectionParams::Network { mongo: Some(m), .. } = &c.params else {
            panic!("{c:?}")
        };
        assert_eq!(
            m,
            &MongoParams {
                srv: true,
                auth_source: Some("admin".into()),
                replica_set: Some("atlas-xyz".into()),
                options: "retryWrites=true&w=majority".into(),
            }
        );
        let back = toml::to_string(&file).unwrap();
        assert!(
            back.contains("[connection.mongo]") && back.contains("srv = true"),
            "{back}"
        );
        assert_eq!(
            toml::from_str::<File>(&back).unwrap().connection,
            file.connection
        );
    }

    #[test]
    fn sql_connections_have_no_mongo_table() {
        let file: File = toml::from_str(
            "[[connection]]\nid = \"p\"\nname = \"pg\"\nkind = \"postgres\"\nhost = \"h\"\nport = 5432\nuser = \"u\"\npassword = \"none\"\n",
        )
        .unwrap();
        let ConnectionParams::Network { mongo, .. } = &file.connection[0].params else {
            panic!()
        };
        assert_eq!(mongo, &None);
        assert!(!toml::to_string(&file).unwrap().contains("mongo"));
    }

    #[test]
    fn label_names_the_group() {
        assert_eq!(grouped("Produção", Some("Vebi")).label(), "Vebi › Produção");
        assert_eq!(grouped("Local", None).label(), "Local");
    }

    #[test]
    fn normalize_group_trims() {
        assert_eq!(normalize_group("  Vebi "), Some("Vebi".to_owned()));
        assert_eq!(normalize_group("   "), None);
    }
}
