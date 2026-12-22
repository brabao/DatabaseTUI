//! The new/edit connection form: its state, keys and lines.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use std::cell::Cell;
use std::path::PathBuf;

use super::form_docker::{list_key, list_lines, DockerScan};
use super::form_ssh::{placeholder, preview_rows, SshPreview};
use super::{field_view, ModalOutcome};
use crate::config::connections::{
    normalize_group, ConnectionConfig, ConnectionParams, DockerLink, PasswordMode, SshParams,
    TlsMode, TxDefault,
};
use crate::db::types::DriverKind;
use crate::docker::Candidate;
use crate::i18n::{tr, trf, Msg};
use crate::secrets::{Secret, SshKept, SshSecretKind};
use crate::ssh::config::Overrides;
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::theme::Theme;

/// A field of the connection form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormField {
    /// Where the connection comes from: typed by hand or a Docker
    /// container (shown only when Docker has database containers, or the
    /// connection is linked to one).
    Origin,
    /// The Docker container (linked connections).
    Container,
    /// Display name.
    Name,
    /// Group (company or client folder); empty for none.
    Group,
    /// Engine.
    Kind,
    /// SQLite file path.
    Path,
    /// Server host.
    Host,
    /// Server port.
    Port,
    /// User name.
    User,
    /// Password (masked).
    Password,
    /// Where the password comes from.
    PasswordMode,
    /// Default database.
    Database,
    /// TLS policy.
    Tls,
    /// Extra CA certificate (only with the `verify-*` TLS modes).
    TlsCa,
    /// Production flag.
    Production,
    /// Transaction mode new tabs start in.
    Transactions,
    /// SSH tunnel on or off (network engines).
    Ssh,
    /// SSH host: an `ssh_config` alias or a host name (tunnel on).
    SshHost,
    /// SSH user; empty leaves it to `ssh_config` (tunnel on).
    SshUser,
    /// SSH port; empty leaves it to `ssh_config` (tunnel on).
    SshPort,
    /// SSH private key, tried first; empty leaves it to `ssh_config`
    /// (tunnel on).
    SshKey,
    /// Where SSH passwords and passphrases are kept (tunnel on).
    SshSecrets,
}

impl FormField {
    /// Fields cycled with `←`/`→`/`Space` instead of typed into.
    pub(super) fn is_choice(self) -> bool {
        matches!(
            self,
            FormField::Origin
                | FormField::Kind
                | FormField::PasswordMode
                | FormField::Tls
                | FormField::Production
                | FormField::Transactions
                | FormField::Ssh
                | FormField::SshSecrets
        )
    }

    /// The SSH fields whose text the resolution line depends on.
    fn is_ssh_text(self) -> bool {
        matches!(
            self,
            FormField::SshHost | FormField::SshUser | FormField::SshPort | FormField::SshKey
        )
    }
}

/// Engines offered by the form.
const KINDS: [(DriverKind, &str); 5] = [
    (DriverKind::Sqlite, "sqlite"),
    (DriverKind::Postgres, "postgres"),
    (DriverKind::Mysql, "mysql"),
    (DriverKind::Mariadb, "mariadb"),
    (DriverKind::Clickhouse, "clickhouse"),
];

/// Password sources, in the form's order.
const PASSWORD_MODES: [PasswordMode; 3] =
    [PasswordMode::Keyring, PasswordMode::Ask, PasswordMode::None];

/// TLS modes, with their `connections.toml` names (shown as is).
const TLS_MODES: [(TlsMode, &str); 5] = [
    (TlsMode::Disable, "disable"),
    (TlsMode::Prefer, "prefer"),
    (TlsMode::Require, "require"),
    (TlsMode::VerifyCa, "verify-ca"),
    (TlsMode::VerifyFull, "verify-full"),
];

/// Transaction defaults, in the form's order.
const TX_DEFAULTS: [TxDefault; 3] = [TxDefault::Default, TxDefault::Auto, TxDefault::Manual];

/// The same, for an engine without manual transactions
/// ([`DriverKind::manual_transactions`]).
const NO_MANUAL_TX_DEFAULTS: [TxDefault; 2] = [TxDefault::Default, TxDefault::Auto];

/// The transaction defaults the form offers for an engine.
fn tx_defaults(kind: DriverKind) -> &'static [TxDefault] {
    if kind.manual_transactions() {
        &TX_DEFAULTS
    } else {
        &NO_MANUAL_TX_DEFAULTS
    }
}

/// The port the form suggests for an engine.
fn default_port(kind: DriverKind) -> Option<u16> {
    match kind {
        DriverKind::Sqlite => None,
        DriverKind::Postgres => Some(5432),
        DriverKind::Mysql | DriverKind::Mariadb => Some(3306),
        // The HTTP interface; the native one is 9000.
        DriverKind::Clickhouse => Some(8123),
    }
}

/// The next (or previous) item of `items` after `current`.
fn cycle<T: Copy + PartialEq>(items: &[T], current: T, forward: bool) -> T {
    let n = items.len();
    let i = items.iter().position(|x| *x == current).unwrap_or(0);
    items[if forward {
        (i + 1) % n
    } else {
        (i + n - 1) % n
    }]
}

/// Progress of the form's "Test connection".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestState {
    /// Not tested (or the fields changed since).
    Idle,
    /// Connecting in the background.
    Running,
    /// Connected; the line to show (product and version).
    Ok(String),
    /// Could not connect; the localized error.
    Failed(String),
}

/// State of the new/edit connection form.
#[derive(Debug)]
pub struct ConnectionFormState {
    /// Id of the connection being edited, `None` for a new one.
    pub editing: Option<String>,
    /// Engine of the connection being edited, as saved (its saved password
    /// belongs to that engine's account).
    pub original_kind: Option<DriverKind>,
    /// Name field.
    pub name: String,
    /// Engine field.
    pub kind: DriverKind,
    /// Path field (SQLite).
    pub path: String,
    /// Host field.
    pub host: String,
    /// Port field, as typed.
    pub port: String,
    /// Whether the port was typed by hand (then changing the engine keeps
    /// it instead of suggesting the engine's default port).
    pub port_edited: bool,
    /// User field.
    pub user: String,
    /// Password typed in this form; `None` when empty. Never shown: the
    /// form draws one `•` per character. While editing, empty keeps the
    /// saved password.
    pub password: Option<Secret>,
    /// Password mode field.
    pub password_mode: PasswordMode,
    /// Database field (empty: the server's default).
    pub database: String,
    /// TLS field.
    pub tls: TlsMode,
    /// CA certificate field.
    pub tls_ca: String,
    /// Production field.
    pub production: bool,
    /// Transactions field.
    pub transactions: TxDefault,
    /// Group field (empty: no group).
    pub group: String,
    /// The groups other connections are in, for the group field's
    /// suggestion. Not part of what was typed.
    pub groups: Vec<String>,
    /// Focused field.
    pub field: FormField,
    /// Validation message shown under the fields.
    pub error: Option<Msg>,
    /// "Test connection" progress, shown under the fields.
    pub test: TestState,
    /// SSH tunnel field (network engines).
    pub ssh_on: bool,
    /// SSH host field.
    pub ssh_host: String,
    /// SSH user field (empty: from `ssh_config`).
    pub ssh_user: String,
    /// SSH port field, as typed (empty: from `ssh_config`).
    pub ssh_port: String,
    /// SSH key field (empty: from `ssh_config`), kept as typed (`~` is
    /// expanded by the tunnel).
    pub ssh_key: String,
    /// SSH secrets field.
    pub ssh_secrets: PasswordMode,
    /// The SSH password typed (or first used) during "Test connection",
    /// with its owner; saving the form hands it to the app's secrets.
    /// Dropped when the SSH host, user, port or key change.
    pub ssh_password: Option<SshKept>,
    /// Like [`ConnectionFormState::ssh_password`], for a key's passphrase.
    pub ssh_passphrase: Option<SshKept>,
    /// What `ssh_config` resolves for the SSH fields (or the config
    /// error), shown under the `SSH host`; it stays until a newer one
    /// replaces it.
    pub ssh_preview: Option<Result<SshPreview, String>>,
    /// The SSH fields ([`ConnectionFormState::ssh_preview_text`]) the
    /// resolution shown is for; empty when none is.
    pub ssh_preview_for: String,
    /// For a form opened to edit a connection: the SSH fields
    /// ([`ConnectionFormState::ssh_preview_text`], empty when none) it was
    /// opened with. A `LocalForward` suggestion only applies once they
    /// differ (the saved host counts as typed by the user); `None` for a
    /// new connection.
    pub ssh_opened: Option<String>,
    /// What the scan of the local Docker found (the app fills it).
    pub docker: DockerScan,
    /// The list was opened: the app scans again.
    pub docker_rescan: bool,
    /// The container the connection is linked to, if any.
    pub docker_link: Option<DockerLink>,
    /// The container list is open, with this row highlighted.
    pub docker_picker: Option<usize>,
    /// Where the values taken from the container came from, per field,
    /// shown dim after the value until the field is edited.
    pub docker_hints: Vec<(FormField, String)>,
    /// First row of the fields shown when they do not all fit (kept
    /// between frames so the window only moves to follow the focus).
    pub(super) scroll: Cell<usize>,
}

impl Clone for ConnectionFormState {
    fn clone(&self) -> Self {
        ConnectionFormState {
            editing: self.editing.clone(),
            original_kind: self.original_kind,
            name: self.name.clone(),
            kind: self.kind,
            path: self.path.clone(),
            host: self.host.clone(),
            port: self.port.clone(),
            port_edited: self.port_edited,
            user: self.user.clone(),
            // An explicit copy: `Secret` has no `Clone` on purpose.
            password: self
                .password
                .as_ref()
                .map(|s| Secret::new(s.expose().to_owned())),
            password_mode: self.password_mode,
            database: self.database.clone(),
            tls: self.tls,
            tls_ca: self.tls_ca.clone(),
            production: self.production,
            transactions: self.transactions,
            group: self.group.clone(),
            groups: self.groups.clone(),
            field: self.field,
            error: self.error,
            test: self.test.clone(),
            ssh_on: self.ssh_on,
            ssh_host: self.ssh_host.clone(),
            ssh_user: self.ssh_user.clone(),
            ssh_port: self.ssh_port.clone(),
            ssh_key: self.ssh_key.clone(),
            ssh_secrets: self.ssh_secrets,
            ssh_password: self.ssh_password.clone(),
            ssh_passphrase: self.ssh_passphrase.clone(),
            ssh_preview: self.ssh_preview.clone(),
            ssh_preview_for: self.ssh_preview_for.clone(),
            ssh_opened: self.ssh_opened.clone(),
            docker: self.docker.clone(),
            docker_rescan: self.docker_rescan,
            docker_link: self.docker_link.clone(),
            docker_picker: self.docker_picker,
            docker_hints: self.docker_hints.clone(),
            scroll: self.scroll.clone(),
        }
    }
}

impl PartialEq for ConnectionFormState {
    fn eq(&self, other: &Self) -> bool {
        self.editing == other.editing
            && self.original_kind == other.original_kind
            && self.name == other.name
            && self.kind == other.kind
            && self.path == other.path
            && self.host == other.host
            && self.port == other.port
            && self.port_edited == other.port_edited
            && self.user == other.user
            && self.password.as_ref().map(Secret::expose)
                == other.password.as_ref().map(Secret::expose)
            && self.password_mode == other.password_mode
            && self.database == other.database
            && self.tls == other.tls
            && self.tls_ca == other.tls_ca
            && self.production == other.production
            && self.transactions == other.transactions
            && self.group == other.group
            && self.field == other.field
            && self.error == other.error
            && self.test == other.test
            && self.ssh_on == other.ssh_on
            && self.ssh_host == other.ssh_host
            && self.ssh_user == other.ssh_user
            && self.ssh_port == other.ssh_port
            && self.ssh_key == other.ssh_key
            && self.ssh_secrets == other.ssh_secrets
            && self.ssh_password == other.ssh_password
            && self.ssh_passphrase == other.ssh_passphrase
            && self.ssh_preview == other.ssh_preview
            && self.ssh_preview_for == other.ssh_preview_for
            && self.ssh_opened == other.ssh_opened
            && self.docker == other.docker
            && self.docker_rescan == other.docker_rescan
            && self.docker_link == other.docker_link
            && self.docker_picker == other.docker_picker
            && self.docker_hints == other.docker_hints
        // `scroll` is where the window was drawn, not what was typed.
    }
}

impl Eq for ConnectionFormState {}

impl Default for ConnectionFormState {
    fn default() -> Self {
        ConnectionFormState {
            editing: None,
            original_kind: None,
            name: String::new(),
            kind: DriverKind::Sqlite,
            path: String::new(),
            host: String::new(),
            port: String::new(),
            port_edited: false,
            user: String::new(),
            password: None,
            password_mode: PasswordMode::default(),
            database: String::new(),
            tls: TlsMode::default(),
            tls_ca: String::new(),
            production: false,
            transactions: TxDefault::default(),
            group: String::new(),
            groups: Vec::new(),
            field: FormField::Name,
            error: None,
            test: TestState::Idle,
            ssh_on: false,
            ssh_host: String::new(),
            ssh_user: String::new(),
            ssh_port: String::new(),
            ssh_key: String::new(),
            ssh_secrets: PasswordMode::Keyring,
            ssh_password: None,
            ssh_passphrase: None,
            ssh_preview: None,
            ssh_preview_for: String::new(),
            ssh_opened: None,
            docker: DockerScan::Pending,
            docker_rescan: false,
            docker_link: None,
            docker_picker: None,
            docker_hints: Vec::new(),
            scroll: Cell::new(0),
        }
    }
}

impl ConnectionFormState {
    /// A new-connection form in group `group`; `groups` are the existing
    /// groups the group field suggests.
    pub fn new_in(group: Option<String>, groups: Vec<String>) -> Self {
        ConnectionFormState {
            group: group.unwrap_or_default(),
            groups,
            ..Default::default()
        }
    }

    /// The first existing group the typed group starts (any case), when
    /// it is not that group already.
    pub fn suggested_group(&self) -> Option<&str> {
        let typed = self.group.to_lowercase();
        if typed.trim().is_empty() {
            return None;
        }
        self.groups
            .iter()
            .find(|g| {
                let lower = g.to_lowercase();
                lower != typed && lower.starts_with(&typed)
            })
            .map(String::as_str)
    }

    /// What [`Self::suggested_group`] adds to the typed text.
    pub fn suggestion(&self) -> Option<&str> {
        let g = self.suggested_group()?;
        // Cut by characters, as typed (a lowercase can differ in length).
        let n = self.group.chars().count();
        let at = g.char_indices().nth(n).map_or(g.len(), |(i, _)| i);
        Some(&g[at..])
    }

    /// A form pre-filled with `c`, for editing. The password field starts
    /// empty (it keeps the saved password).
    pub fn edit(c: &ConnectionConfig) -> Self {
        let mut f = ConnectionFormState {
            editing: Some(c.id.clone()),
            original_kind: Some(c.kind),
            name: c.name.clone(),
            group: c.group.clone().unwrap_or_default(),
            kind: c.kind,
            production: c.production,
            transactions: c.transactions,
            ..Default::default()
        };
        match &c.params {
            ConnectionParams::Sqlite { path } => f.path = path.display().to_string(),
            ConnectionParams::Network {
                host,
                port,
                user,
                database,
                password,
                tls,
                tls_ca,
                ssh,
                docker: _,
            } => {
                if let Some(link) = c.docker() {
                    f.docker_link = Some(link.clone());
                    f.docker_hints = vec![
                        (
                            FormField::Host,
                            tr(Msg::FormDockerFromContainer).to_string(),
                        ),
                        (FormField::Port, tr(Msg::FormDockerPortLive).to_string()),
                    ];
                }
                f.host = host.clone();
                f.port = port.to_string();
                // A port other than the engine's default was chosen by hand.
                f.port_edited = default_port(c.kind) != Some(*port);
                f.user = user.clone();
                f.database = database.clone().unwrap_or_default();
                f.password_mode = *password;
                f.tls = *tls;
                f.tls_ca = tls_ca
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                if let Some(ssh) = ssh {
                    f.ssh_on = true;
                    f.ssh_host = ssh.host.clone();
                    f.ssh_user = ssh.user.clone().unwrap_or_default();
                    f.ssh_port = ssh.port.map(|p| p.to_string()).unwrap_or_default();
                    f.ssh_key = ssh
                        .identity_file
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    f.ssh_secrets = ssh.secrets;
                }
            }
        }
        f.ssh_opened = Some(f.ssh_preview_text().unwrap_or_default());
        f
    }

    /// Whether a `LocalForward` suggestion may fill the database's host:
    /// always for a new connection, and for an edited one only after the
    /// SSH fields changed from what was saved.
    pub fn ssh_suggestion_allowed(&self) -> bool {
        match &self.ssh_opened {
            None => true,
            Some(opened) => self.ssh_preview_text().as_deref() != Some(opened.as_str()),
        }
    }

    /// The fields shown for the chosen engine, in order.
    pub fn fields(&self) -> Vec<FormField> {
        use FormField as F;
        let mut head = Vec::new();
        if self.origin_shown() {
            head.push(F::Origin);
            if self.docker_link.is_some() {
                head.push(F::Container);
            }
        }
        let mut out = head;
        out.extend(self.own_fields());
        out
    }

    /// Whether the origin row shows: Docker has database containers, or
    /// the connection is linked to one.
    pub fn origin_shown(&self) -> bool {
        self.docker_link.is_some() || !self.docker.list().is_empty()
    }

    /// Opens the container list (the app scans again).
    pub fn open_docker_list(&mut self) {
        let at = self
            .docker_link
            .as_ref()
            .and_then(|l| self.docker.list().iter().position(|c| &c.link == l));
        self.docker_picker = Some(at.unwrap_or(0));
        self.docker_rescan = true;
        self.error = None;
    }

    /// Fills the form with container `c` and links the connection to it:
    /// engine, host, port, user, password, database, and the name when
    /// none was typed. The SSH tunnel goes off (a container is local).
    pub fn apply_candidate(&mut self, c: &Candidate) {
        self.kind = c.kind;
        self.host = c.host.clone();
        self.port = c
            .port
            .unwrap_or_else(|| crate::docker::detect::default_port(c.kind))
            .to_string();
        self.port_edited = true;
        self.user = c.user.clone().unwrap_or_default();
        self.password = c
            .password
            .as_ref()
            .map(|s| Secret::new(s.expose().to_owned()));
        self.database = c.database.clone().unwrap_or_default();
        if self.name.trim().is_empty() {
            self.name = c.suggested_name.clone();
        }
        self.docker_link = Some(c.link.clone());
        self.ssh_on = false;
        let from = |var: &str| trf(Msg::FormDockerFromVar, &[("var", &var)]);
        let mut hints = vec![
            (
                FormField::Host,
                tr(Msg::FormDockerFromContainer).to_string(),
            ),
            (FormField::Port, tr(Msg::FormDockerPortLive).to_string()),
        ];
        let vars = [
            (FormField::User, c.user_from),
            (FormField::Password, c.password_from),
            (FormField::Database, c.database_from),
        ];
        hints.extend(
            vars.into_iter()
                .filter_map(|(f, v)| v.map(|v| (f, from(v)))),
        );
        self.docker_hints = hints;
        self.error = None;
        if self.test != TestState::Running {
            self.test = TestState::Idle;
        }
    }

    /// The hint shown after field `field`'s value, if any.
    pub fn hint_of(&self, field: FormField) -> Option<String> {
        if field == FormField::Host && self.ssh_on {
            return Some(tr(Msg::FormHostViaSsh).to_string());
        }
        self.docker_hints
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, h)| h.clone())
    }

    /// The fields after the origin rows, for the chosen engine.
    fn own_fields(&self) -> Vec<FormField> {
        use FormField as F;
        if self.kind == DriverKind::Sqlite {
            return vec![
                F::Name,
                F::Group,
                F::Kind,
                F::Path,
                F::Production,
                F::Transactions,
            ];
        }
        let mut out = vec![
            F::Name,
            F::Group,
            F::Kind,
            F::Host,
            F::Port,
            F::User,
            F::Password,
            F::PasswordMode,
            F::Database,
            F::Tls,
        ];
        if matches!(self.tls, TlsMode::VerifyCa | TlsMode::VerifyFull) {
            out.push(F::TlsCa);
        }
        out.extend([F::Production, F::Transactions]);
        if self.docker_link.is_some() {
            // A container is local: no tunnel.
            return out;
        }
        out.push(F::Ssh);
        if self.ssh_on {
            out.extend([F::SshHost, F::SshUser, F::SshPort, F::SshKey, F::SshSecrets]);
        }
        out
    }

    /// The SSH fields the resolution line depends on, as one text (to tell
    /// whether a resolution is still current); `None` while the tunnel is
    /// off or its host is empty.
    pub fn ssh_preview_text(&self) -> Option<String> {
        let host = self.ssh_host.trim();
        if !self.ssh_on || host.is_empty() || self.kind == DriverKind::Sqlite {
            return None;
        }
        Some(
            [
                host,
                self.ssh_user.trim(),
                self.ssh_port.trim(),
                self.ssh_key.trim(),
            ]
            .join("\n"),
        )
    }

    /// The SSH host and the overrides the SSH fields give `ssh_config`
    /// (an unusable port is left out).
    pub fn ssh_overrides(&self) -> (String, Overrides) {
        let user = self.ssh_user.trim();
        let key = self.ssh_key.trim();
        (
            self.ssh_host.trim().to_string(),
            Overrides {
                user: (!user.is_empty()).then(|| user.to_string()),
                port: self.ssh_port.trim().parse::<u16>().ok().filter(|p| *p > 0),
                identity_file: (!key.is_empty()).then(|| PathBuf::from(key)),
            },
        )
    }

    /// Fills the database host and port with the alias's `LocalForward`
    /// destination, when the host is empty, `127.0.0.1` or `localhost`
    /// (never over a host the user typed); returns whether it did.
    pub fn apply_local_forward(&mut self, host: &str, port: u16) -> bool {
        let current = self.host.trim();
        if !matches!(current, "" | "127.0.0.1" | "localhost") {
            return false;
        }
        self.host = host.to_string();
        self.port = port.to_string();
        self.port_edited = true;
        if self.test != TestState::Running {
            self.test = TestState::Idle;
        }
        true
    }

    /// Copies of the SSH secrets typed (or first used) during "Test
    /// connection", when the tunnel is on.
    pub fn tested_ssh_secrets(&self) -> Vec<SshKept> {
        if !self.ssh_on {
            return Vec::new();
        }
        self.ssh_password
            .iter()
            .chain(self.ssh_passphrase.iter())
            .cloned()
            .collect()
    }

    /// Takes the SSH secrets a "Test connection" kept: for each kind, the
    /// one verified on the last hop (see [`SshKept::in_keyring`]), else the
    /// first. A kind the test kept none of keeps what the form had.
    pub fn take_tested_ssh_secrets(&mut self, kept: Vec<SshKept>) {
        let pick = |kind: SshSecretKind| {
            let mut of_kind: Vec<&SshKept> = kept.iter().filter(|k| k.kind == kind).collect();
            of_kind.sort_by_key(|k| !k.in_keyring);
            of_kind.first().map(|k| (*k).clone())
        };
        if let Some(p) = pick(SshSecretKind::Password) {
            self.ssh_password = Some(p);
        }
        if let Some(p) = pick(SshSecretKind::Passphrase) {
            self.ssh_passphrase = Some(p);
        }
    }

    /// Whether the empty password field keeps a saved password (editing,
    /// same engine, a mode that has one).
    pub fn keeps_saved_password(&self) -> bool {
        self.editing.is_some()
            && self.original_kind == Some(self.kind)
            && self.password_mode != PasswordMode::None
    }

    /// A copy of the typed password, when the connection uses one: a
    /// network engine whose mode is not `none`, and a non-empty field.
    pub fn typed_password(&self) -> Option<Secret> {
        if self.kind == DriverKind::Sqlite || self.password_mode == PasswordMode::None {
            return None;
        }
        self.password
            .as_ref()
            .filter(|s| !s.is_empty())
            .map(|s| Secret::new(s.expose().to_owned()))
    }

    /// Checks the fields; on success returns the connection to save (using
    /// `new_id` when this is a new connection) and the typed password, if
    /// the connection uses one (see [`ConnectionFormState::typed_password`]).
    pub fn validate(
        &self,
        new_id: impl FnOnce() -> String,
    ) -> Result<(ConnectionConfig, Option<Secret>), Msg> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(Msg::FormNameRequired);
        }
        let params = if self.kind == DriverKind::Sqlite {
            let path = self.path.trim();
            if path.is_empty() {
                return Err(Msg::FormPathRequired);
            }
            ConnectionParams::Sqlite {
                path: crate::paths::resolve_user_path(path),
            }
        } else {
            let host = self.host.trim();
            if host.is_empty() {
                return Err(Msg::FormHostRequired);
            }
            let port = match self.port.trim().parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => return Err(Msg::FormPortInvalid),
            };
            let user = self.user.trim();
            if user.is_empty() {
                return Err(Msg::FormUserRequired);
            }
            let database = self.database.trim();
            let ca = self.tls_ca.trim();
            ConnectionParams::Network {
                host: host.to_string(),
                port,
                user: user.to_string(),
                database: (!database.is_empty()).then(|| database.to_string()),
                password: self.password_mode,
                tls: self.tls,
                tls_ca: (!ca.is_empty()).then(|| crate::paths::resolve_user_path(ca)),
                ssh: if self.docker_link.is_some() {
                    None
                } else {
                    self.ssh_params()?
                },
                docker: self.docker_link.clone(),
            }
        };
        let config = ConnectionConfig {
            id: self.editing.clone().unwrap_or_else(new_id),
            name: name.to_string(),
            group: normalize_group(&self.group),
            kind: self.kind,
            production: self.production,
            transactions: self.transactions,
            // Kept by the app when it saves an edit (see `save_connection`).
            ai_notice_accepted: false,
            params,
        };
        Ok((config, self.typed_password()))
    }

    /// The tunnel the SSH fields describe (`None` while it is off).
    fn ssh_params(&self) -> Result<Option<SshParams>, Msg> {
        if !self.ssh_on {
            return Ok(None);
        }
        let host = self.ssh_host.trim();
        if host.is_empty() {
            return Err(Msg::FormSshHostRequired);
        }
        let port = match self.ssh_port.trim() {
            "" => None,
            p => match p.parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ => return Err(Msg::FormPortInvalid),
            },
        };
        let (_, ov) = self.ssh_overrides();
        Ok(Some(SshParams {
            host: host.to_string(),
            user: ov.user,
            port,
            identity_file: ov.identity_file,
            secrets: self.ssh_secrets,
        }))
    }

    fn text_field(&mut self) -> Option<&mut String> {
        match self.field {
            FormField::Name => Some(&mut self.name),
            FormField::Group => Some(&mut self.group),
            FormField::Path => Some(&mut self.path),
            FormField::Host => Some(&mut self.host),
            FormField::Port => Some(&mut self.port),
            FormField::User => Some(&mut self.user),
            FormField::Database => Some(&mut self.database),
            FormField::TlsCa => Some(&mut self.tls_ca),
            FormField::SshHost => Some(&mut self.ssh_host),
            FormField::SshUser => Some(&mut self.ssh_user),
            FormField::SshPort => Some(&mut self.ssh_port),
            FormField::SshKey => Some(&mut self.ssh_key),
            FormField::Password
            | FormField::Origin
            | FormField::Container
            | FormField::Kind
            | FormField::PasswordMode
            | FormField::Tls
            | FormField::Production
            | FormField::Transactions
            | FormField::Ssh
            | FormField::SshSecrets => None,
        }
    }

    /// Typing changed the fields: the old validation and test results no
    /// longer apply (a test still running keeps going).
    fn changed(&mut self) {
        self.error = None;
        let field = self.field;
        self.docker_hints.retain(|(f, _)| *f != field);
        if self.test != TestState::Running {
            self.test = TestState::Idle;
        }
        if self.field == FormField::Port {
            // An emptied port is no choice: the engine's default comes back.
            self.port_edited = !self.port.trim().is_empty();
        }
        if self.field.is_ssh_text() {
            // Their owner may no longer be the tunnel's.
            self.ssh_password = None;
            self.ssh_passphrase = None;
        }
    }

    /// Types `c` into the focused text field; false when it has none.
    fn type_char(&mut self, c: char) -> bool {
        if self.field == FormField::Password {
            self.password
                .get_or_insert_with(|| Secret::new(String::new()))
                .push(c);
        } else if let Some(f) = self.text_field() {
            f.push(c);
        } else {
            return false;
        }
        self.changed();
        true
    }

    /// Deletes the last character of the focused text field.
    fn backspace(&mut self) {
        if self.field == FormField::Password {
            if let Some(s) = self.password.as_mut() {
                s.pop();
                if s.is_empty() {
                    self.password = None;
                }
            }
        } else if let Some(f) = self.text_field() {
            f.pop();
        } else {
            return;
        }
        self.changed();
    }

    /// Moves the focus through the fields shown.
    fn step_field(&mut self, forward: bool) {
        self.field = cycle(&self.fields(), self.field, forward);
    }

    /// Cycles the focused choice field.
    fn step_choice(&mut self, forward: bool) {
        match self.field {
            FormField::Origin => {
                if self.docker_link.is_some() {
                    // Manual: the values stay, the link goes.
                    self.docker_link = None;
                    self.docker_hints.clear();
                } else {
                    self.open_docker_list();
                    return;
                }
            }
            FormField::Kind => {
                // A container runs a server: no SQLite.
                let linked = self.docker_link.is_some();
                let kinds: Vec<DriverKind> = KINDS
                    .iter()
                    .map(|(k, _)| *k)
                    .filter(|k| !linked || *k != DriverKind::Sqlite)
                    .collect();
                self.kind = cycle(&kinds, self.kind, forward);
                if let Some(p) = default_port(self.kind).filter(|_| !self.port_edited) {
                    self.port = p.to_string();
                }
                // An engine without manual transactions keeps a default it
                // can honor.
                if !self.kind.manual_transactions() && self.transactions == TxDefault::Manual {
                    self.transactions = TxDefault::Default;
                }
            }
            FormField::PasswordMode => {
                self.password_mode = cycle(&PASSWORD_MODES, self.password_mode, forward);
            }
            FormField::Tls => {
                let modes: Vec<TlsMode> = TLS_MODES.iter().map(|(m, _)| *m).collect();
                self.tls = cycle(&modes, self.tls, forward);
            }
            FormField::Production => self.production = !self.production,
            FormField::Transactions => {
                self.transactions = cycle(tx_defaults(self.kind), self.transactions, forward);
            }
            FormField::Ssh => self.ssh_on = !self.ssh_on,
            FormField::SshSecrets => {
                self.ssh_secrets = cycle(&PASSWORD_MODES, self.ssh_secrets, forward);
            }
            _ => return,
        }
        self.error = None;
        if self.test != TestState::Running {
            self.test = TestState::Idle;
        }
    }

    /// Inserts pasted text into the focused text field.
    pub fn paste(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            if !self.type_char(c) {
                return;
            }
        }
    }

    /// The line shown for the test result, if any.
    pub(super) fn test_line(&self) -> Option<String> {
        match &self.test {
            TestState::Idle => None,
            TestState::Running => Some(tr(Msg::FormTesting).to_string()),
            TestState::Ok(s) | TestState::Failed(s) => Some(s.clone()),
        }
    }
}

pub(super) fn form_key(form: &mut ConnectionFormState, key: KeyEvent) -> ModalOutcome {
    if form.docker_picker.is_some() {
        return list_key(form, key);
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right
            if form.field == FormField::Container =>
        {
            form.open_docker_list();
        }
        KeyCode::Char('t') if ctrl => {
            if form.test == TestState::Running {
                return ModalOutcome::Stay;
            }
            match form.validate(crate::config::connections::new_connection_id) {
                Ok((c, _)) => {
                    form.error = None;
                    form.test = TestState::Running;
                    return ModalOutcome::TestConnection(c);
                }
                Err(m) => form.error = Some(m),
            }
        }
        KeyCode::Tab | KeyCode::Down => form.step_field(true),
        KeyCode::BackTab | KeyCode::Up => form.step_field(false),
        KeyCode::Enter => match form.validate(crate::config::connections::new_connection_id) {
            // The app takes the password from the form itself.
            Ok((c, _)) => return ModalOutcome::SaveConnection(c),
            Err(m) => form.error = Some(m),
        },
        KeyCode::Char(' ') | KeyCode::Right if form.field.is_choice() => form.step_choice(true),
        KeyCode::Right if form.field == FormField::Group => {
            // The group as the other connections spell it.
            if let Some(g) = form.suggested_group().map(str::to_owned) {
                form.group = g;
            }
        }
        KeyCode::Left if form.field.is_choice() => form.step_choice(false),
        KeyCode::Backspace => form.backspace(),
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            form.type_char(c);
        }
        _ => {}
    }
    ModalOutcome::Stay
}

/// Width of the connection form.
pub(super) const FORM_WIDTH: u16 = 70;

/// Most rows the test result takes.
const TEST_ROWS: usize = 6;

pub(super) fn form_label_width() -> usize {
    [
        Msg::FormOrigin,
        Msg::FormContainer,
        Msg::FormName,
        Msg::FormGroup,
        Msg::FormKind,
        Msg::FormPath,
        Msg::FormHost,
        Msg::FormPort,
        Msg::FormUser,
        Msg::FormPassword,
        Msg::FormPasswordMode,
        Msg::FormDatabase,
        Msg::FormTls,
        Msg::FormTlsCa,
        Msg::FormProduction,
        Msg::FormTransactions,
        Msg::FormSsh,
        Msg::FormSshHost,
        Msg::FormSshUser,
        Msg::FormSshPort,
        Msg::FormSshKey,
        Msg::FormSshSecrets,
    ]
    .iter()
    .map(|m| unicode_width::UnicodeWidthStr::width(tr(*m)))
    .max()
    .unwrap_or(0)
}

/// The test result as rows `width` columns wide: each of its lines
/// hard-wrapped (so the rows are known before drawing), at most
/// [`TEST_ROWS`].
fn test_rows(f: &ConnectionFormState, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let Some(text) = f.test_line() else {
        return Vec::new();
    };
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0;
        for c in line.chars() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(c);
            used += w;
        }
        rows.push(row);
    }
    if rows.len() > TEST_ROWS {
        rows.truncate(TEST_ROWS);
        if let Some(last) = rows.last_mut() {
            last.pop();
            last.push('…');
        }
    }
    rows
}

/// The rows under the fields, which never scroll: a blank line, the test
/// result and the validation error, when there are any.
fn footer_lines(f: &ConnectionFormState, t: &Theme, width: usize) -> Vec<Line<'static>> {
    let test = test_rows(f, width);
    let mut out = Vec::new();
    if !test.is_empty() || f.error.is_some() {
        out.push(Line::raw(""));
    }
    let color = match f.test {
        TestState::Ok(_) => t.ok,
        TestState::Failed(_) => t.error,
        _ => t.dim,
    };
    out.extend(
        test.into_iter()
            .map(|row| Line::styled(row, Style::default().fg(color))),
    );
    if let Some(e) = f.error {
        out.push(Line::styled(tr(e), Style::default().fg(t.error)));
    }
    out
}

/// The columns a text field's value may take in a row with `room` columns
/// after the label: a field with a hint ([`ConnectionFormState::hint_of`])
/// leaves room for it.
fn value_room(f: &ConnectionFormState, field: FormField, room: usize) -> usize {
    if let Some(hint) = f.hint_of(field) {
        let hint = unicode_width::UnicodeWidthStr::width(hint.as_str());
        let rest = room.saturating_sub(hint + 2);
        // A narrow form drops the hint rather than the value.
        if rest >= room / 2 {
            return rest;
        }
    }
    room
}

/// The form's scrolling part: one row per field and, under the `SSH host`,
/// the rows of its resolution (tagged `None`).
fn body_rows(
    f: &ConnectionFormState,
    t: &Theme,
    icons: IconSet,
    width: usize,
) -> Vec<(Option<FormField>, Line<'static>)> {
    let lw = form_label_width();
    let room = width.saturating_sub(lw + 2);
    let value = Style::default().fg(t.text);
    let dim = Style::default().fg(t.dim);
    // A value, then the field's hint (dim) when there is room for it.
    let hinted = |field: FormField, shown_value: &str| -> Vec<Span<'static>> {
        let shown = value_room(f, field, room);
        let text = field_view(shown_value, shown);
        let used = unicode_width::UnicodeWidthStr::width(text.as_str());
        let mut spans = vec![Span::styled(text, value)];
        if shown < room {
            if let Some(hint) = f.hint_of(field) {
                spans.push(Span::raw(" ".repeat(shown - used + 2)));
                spans.push(Span::styled(hint, dim));
            }
        }
        spans
    };
    // One row per field: a long value shows its end, where the cursor is.
    let text_field = |s: &str| vec![Span::styled(field_view(s, room), value)];
    // An engine's name after its icon, when the set has one.
    let with_icon = |icon: Icon, name: &str| match glyph(icons, icon) {
        Some(g) => format!("{g} {name}"),
        None => name.to_string(),
    };
    // One choice row: every option, the chosen one highlighted.
    let choices = |options: Vec<(String, bool)>| -> Vec<Span<'static>> {
        options
            .into_iter()
            .flat_map(|(name, chosen)| {
                let style = if chosen {
                    value.add_modifier(Modifier::BOLD | Modifier::REVERSED)
                } else {
                    value
                };
                [Span::styled(name, style), Span::raw("  ")]
            })
            .collect()
    };
    // An SSH field left to `ssh_config` shows what it gives (dim).
    let ssh_text = |field: FormField, s: &str| match placeholder(f, field) {
        Some(hint) => vec![Span::styled(super::cut(&hint, room), dim)],
        None => text_field(s),
    };
    let mut out = Vec::new();
    for field in f.fields() {
        let (label, rest): (Msg, Vec<Span>) = match field {
            FormField::Origin => {
                let linked = f.docker_link.is_some();
                (
                    Msg::FormOrigin,
                    choices(vec![
                        (with_icon(Icon::Manual, tr(Msg::FormOriginManual)), !linked),
                        (with_icon(Icon::Docker, tr(Msg::FormOriginDocker)), linked),
                    ]),
                )
            }
            FormField::Container => {
                let link = f.docker_link.as_ref();
                let found = link.and_then(|l| f.docker.list().iter().find(|c| &c.link == l));
                let mut spans = Vec::new();
                match (link, found) {
                    (_, Some(c)) => {
                        spans.push(Span::styled(
                            super::cut(&with_icon(Icon::Engine(c.kind), &c.label), room),
                            value,
                        ));
                        spans.push(Span::styled(format!("   {}", c.image), dim));
                    }
                    (Some(l), None) => {
                        spans.push(Span::styled(
                            super::cut(&with_icon(Icon::Engine(f.kind), &l.label()), room),
                            value,
                        ));
                        if !matches!(f.docker, DockerScan::Pending) {
                            spans.push(Span::styled(
                                format!("   {}", tr(Msg::FormDockerNotFound)),
                                dim,
                            ));
                        }
                    }
                    (None, None) => {}
                }
                (Msg::FormContainer, spans)
            }
            FormField::Name => (Msg::FormName, text_field(&f.name)),
            FormField::Group => {
                let mut spans = text_field(&f.group);
                if let Some(rest) = f.suggestion().filter(|_| f.field == FormField::Group) {
                    spans.push(Span::styled(rest.to_owned(), dim));
                }
                (Msg::FormGroup, spans)
            }
            FormField::Kind => {
                let kinds: Vec<(DriverKind, &str)> = KINDS
                    .iter()
                    .copied()
                    .filter(|(k, _)| f.docker_link.is_none() || *k != DriverKind::Sqlite)
                    .collect();
                // The engines' icons when they fit with their names on the
                // row: without them the names alone fit (at 80 columns).
                let names: usize = kinds
                    .iter()
                    .map(|(_, name)| unicode_width::UnicodeWidthStr::width(*name) + 2)
                    .sum::<usize>()
                    .saturating_sub(2);
                let icons: usize = kinds
                    .iter()
                    .filter_map(|(k, _)| glyph(icons, Icon::Engine(*k)))
                    .map(|g| unicode_width::UnicodeWidthStr::width(g) + 1)
                    .sum();
                let with_icons = icons > 0 && names + icons <= room;
                (
                    Msg::FormKind,
                    choices(
                        kinds
                            .into_iter()
                            .map(|(k, name)| {
                                let shown = if with_icons {
                                    with_icon(Icon::Engine(k), name)
                                } else {
                                    name.to_string()
                                };
                                (shown, k == f.kind)
                            })
                            .collect(),
                    ),
                )
            }
            FormField::Path => (Msg::FormPath, text_field(&f.path)),
            FormField::Host => (Msg::FormHost, hinted(field, &f.host)),
            FormField::Port => (Msg::FormPort, hinted(field, &f.port)),
            FormField::User => (Msg::FormUser, hinted(field, &f.user)),
            FormField::Password => {
                let spans = match &f.password {
                    Some(s) if !s.is_empty() => hinted(field, &"•".repeat(s.char_count())),
                    _ if f.keeps_saved_password() => {
                        vec![Span::styled(tr(Msg::FormPasswordKeep), dim)]
                    }
                    _ => vec![Span::raw("")],
                };
                (Msg::FormPassword, spans)
            }
            FormField::PasswordMode => (
                Msg::FormPasswordMode,
                choices(
                    PASSWORD_MODES
                        .iter()
                        .map(|m| (tr(password_mode_msg(*m)).to_string(), *m == f.password_mode))
                        .collect(),
                ),
            ),
            FormField::Database => (Msg::FormDatabase, hinted(field, &f.database)),
            FormField::Tls => (
                Msg::FormTls,
                choices(
                    TLS_MODES
                        .iter()
                        .map(|(m, name)| (name.to_string(), *m == f.tls))
                        .collect(),
                ),
            ),
            FormField::TlsCa => (Msg::FormTlsCa, text_field(&f.tls_ca)),
            FormField::Production => {
                let prod = if f.production {
                    tr(Msg::Yes)
                } else {
                    tr(Msg::No)
                };
                (
                    Msg::FormProduction,
                    vec![Span::styled(
                        format!("[{}] {prod}", if f.production { "x" } else { " " }),
                        Style::default().fg(if f.production { t.production } else { t.text }),
                    )],
                )
            }
            FormField::Transactions => (
                Msg::FormTransactions,
                choices(
                    tx_defaults(f.kind)
                        .iter()
                        .map(|d| (tr(tx_default_msg(*d)).to_string(), *d == f.transactions))
                        .collect(),
                ),
            ),
            FormField::Ssh => (
                Msg::FormSsh,
                choices(vec![
                    (tr(Msg::No).to_string(), !f.ssh_on),
                    (tr(Msg::Yes).to_string(), f.ssh_on),
                ]),
            ),
            FormField::SshHost => (Msg::FormSshHost, text_field(&f.ssh_host)),
            FormField::SshUser => (Msg::FormSshUser, ssh_text(field, &f.ssh_user)),
            FormField::SshPort => (Msg::FormSshPort, ssh_text(field, &f.ssh_port)),
            FormField::SshKey => (Msg::FormSshKey, ssh_text(field, &f.ssh_key)),
            FormField::SshSecrets => (
                Msg::FormSshSecrets,
                choices(
                    PASSWORD_MODES
                        .iter()
                        .map(|m| (tr(ssh_secrets_msg(*m)).to_string(), *m == f.ssh_secrets))
                        .collect(),
                ),
            ),
        };
        let style = if f.field == field {
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
        } else {
            dim
        };
        let mut spans = vec![Span::styled(format!("{:<lw$}  ", tr(label)), style)];
        spans.extend(rest);
        out.push((Some(field), Line::from(spans)));
        if field == FormField::SshHost {
            out.extend(
                preview_rows(f, t, lw + 2, width)
                    .into_iter()
                    .map(|l| (None, l)),
            );
        }
    }
    out
}

/// Rows of the connection form when nothing scrolls: its fields (with the
/// SSH resolution), then a blank line and the test result and validation
/// error when there are any, plus the borders.
pub(super) fn form_height(f: &ConnectionFormState) -> u16 {
    let width = usize::from(FORM_WIDTH - 4);
    let t = Theme::default();
    let body = if f.docker_picker.is_some() {
        list_lines(f, &t, IconSet::None, width).len()
    } else {
        body_rows(f, &t, IconSet::None, width).len()
    };
    let rows = body + footer_lines(f, &t, width).len();
    u16::try_from(rows + 2).unwrap_or(u16::MAX)
}

/// The first row of a window `height` rows tall over `total` rows that
/// keeps rows `focus.0..=focus.1` in view, moving the window drawn last
/// (from `prev`) as little as possible.
fn window_start(prev: usize, focus: (usize, usize), total: usize, height: usize) -> usize {
    if total <= height {
        return 0;
    }
    let mut first = prev.min(total - height);
    if focus.1 >= first + height {
        first = focus.1 + 1 - height;
    }
    if focus.0 < first {
        first = focus.0;
    }
    first
}

/// Where the body's window starts in an inside `height` rows tall with
/// `footer` rows under the fields, and how tall it is.
fn body_window(
    f: &ConnectionFormState,
    rows: &[(Option<FormField>, Line<'static>)],
    footer: usize,
    height: usize,
) -> (usize, usize) {
    let window = height.saturating_sub(footer).max(1);
    let at = rows
        .iter()
        .position(|(field, _)| *field == Some(f.field))
        .unwrap_or(0);
    // The focused field with the rows that belong to it (its resolution).
    let end = at
        + rows[at.saturating_add(1).min(rows.len())..]
            .iter()
            .take_while(|(field, _)| field.is_none())
            .count();
    (
        window_start(f.scroll.get(), (at, end), rows.len(), window),
        window,
    )
}

/// What the form draws in an inside `width` x `height`.
pub(super) struct FormView {
    /// The rows: the window over the fields, then the footer.
    pub(super) lines: Vec<Line<'static>>,
    /// Fields above the window are hidden (`▲` on the top border).
    pub(super) up: bool,
    /// Fields below the window are hidden (`▼` on the bottom border).
    pub(super) down: bool,
}

/// The form as drawn in an inside `width` x `height`: the fields scroll so
/// the focused one shows, and the test result and the error stay below
/// them. Remembers where the window is for the next frame.
pub(super) fn form_view(
    f: &ConnectionFormState,
    t: &Theme,
    icons: IconSet,
    width: usize,
    height: usize,
) -> FormView {
    if f.docker_picker.is_some() {
        return list_view(f, t, icons, width, height);
    }
    let rows = body_rows(f, t, icons, width);
    let footer = footer_lines(f, t, width);
    let (first, window) = body_window(f, &rows, footer.len(), height);
    f.scroll.set(first);
    let total = rows.len();
    let mut lines: Vec<Line<'static>> = rows
        .into_iter()
        .skip(first)
        .take(window)
        .map(|(_, l)| l)
        .collect();
    lines.extend(footer);
    FormView {
        lines,
        up: first > 0,
        down: first + window < total,
    }
}

/// The first row of the container list's window and its height, in an
/// inside `height` rows tall.
fn list_window(f: &ConnectionFormState, total: usize, height: usize) -> (usize, usize) {
    let footer = footer_lines(f, &Theme::default(), 1).len();
    let window = height.saturating_sub(footer).max(1);
    let at = f.docker_picker.unwrap_or(0);
    (
        window_start(f.scroll.get(), (at, at), total, window),
        window,
    )
}

/// The container list in place of the fields, the highlighted row in view.
fn list_view(
    f: &ConnectionFormState,
    t: &Theme,
    icons: IconSet,
    width: usize,
    height: usize,
) -> FormView {
    let rows = list_lines(f, t, icons, width);
    let total = rows.len();
    let (first, window) = list_window(f, total, height);
    f.scroll.set(first);
    let mut lines: Vec<Line<'static>> = rows.into_iter().skip(first).take(window).collect();
    lines.extend(footer_lines(f, t, width));
    FormView {
        lines,
        up: first > 0,
        down: first + window < total,
    }
}

/// The rows of the container list on screen in an inside `height` rows
/// tall, as (container index, row from the inside's top); empty while the
/// list is closed or has no containers.
pub(super) fn list_rows(f: &ConnectionFormState, height: usize) -> Vec<(usize, usize)> {
    let total = f.docker.list().len();
    if f.docker_picker.is_none() || total == 0 {
        return Vec::new();
    }
    let (first, window) = list_window(f, total, height);
    (first..total.min(first + window))
        .map(|i| (i, i - first))
        .collect()
}

/// The fields on screen in an inside `width` x `height`, each with its row
/// from the inside's top (the rows the drawing puts them on, scroll
/// included).
pub(super) fn form_field_rows(
    f: &ConnectionFormState,
    width: usize,
    height: usize,
) -> Vec<(FormField, usize)> {
    if f.docker_picker.is_some() {
        return Vec::new();
    }
    let t = Theme::default();
    let rows = body_rows(f, &t, IconSet::None, width);
    let footer = footer_lines(f, &t, width).len();
    let (first, window) = body_window(f, &rows, footer, height);
    rows.iter()
        .enumerate()
        .skip(first)
        .take(window)
        .filter_map(|(i, (field, _))| field.map(|fl| (fl, i - first)))
        .collect()
}

/// The cursor of the focused text field in an inside `width` x `height`,
/// as (column, row) from the inside's corner; `None` for choice fields or
/// when the field is out of view.
pub(super) fn form_cursor(
    f: &ConnectionFormState,
    width: usize,
    height: usize,
) -> Option<(usize, usize)> {
    let room = width.saturating_sub(form_label_width() + 2);
    let shown = |s: &str| {
        unicode_width::UnicodeWidthStr::width(field_view(s, value_room(f, f.field, room)).as_str())
    };
    let cols = match f.field {
        FormField::Name => shown(&f.name),
        FormField::Group => shown(&f.group),
        FormField::Path => shown(&f.path),
        FormField::Host => shown(&f.host),
        FormField::Port => shown(&f.port),
        FormField::User => shown(&f.user),
        FormField::Database => shown(&f.database),
        FormField::TlsCa => shown(&f.tls_ca),
        FormField::SshHost => shown(&f.ssh_host),
        FormField::SshUser => shown(&f.ssh_user),
        FormField::SshPort => shown(&f.ssh_port),
        FormField::SshKey => shown(&f.ssh_key),
        FormField::Password => f
            .password
            .as_ref()
            .map_or(0, |s| shown(&"•".repeat(s.char_count()))),
        _ => return None,
    };
    if f.docker_picker.is_some() {
        return None;
    }
    let t = Theme::default();
    let rows = body_rows(f, &t, IconSet::None, width);
    let footer = footer_lines(f, &t, width).len();
    let (first, window) = body_window(f, &rows, footer, height);
    let at = rows.iter().position(|(field, _)| *field == Some(f.field))?;
    let row = at.checked_sub(first).filter(|r| *r < window)?;
    Some((form_label_width() + 2 + cols, row))
}

fn password_mode_msg(m: PasswordMode) -> Msg {
    match m {
        PasswordMode::Keyring => Msg::PasswordModeKeyring,
        PasswordMode::Ask => Msg::PasswordModeAsk,
        PasswordMode::None => Msg::PasswordModeNone,
    }
}

fn ssh_secrets_msg(m: PasswordMode) -> Msg {
    match m {
        PasswordMode::None => Msg::SshSecretsNone,
        m => password_mode_msg(m),
    }
}

fn tx_default_msg(d: TxDefault) -> Msg {
    match d {
        TxDefault::Default => Msg::TxDefaultDefault,
        TxDefault::Auto => Msg::TxDefaultAuto,
        TxDefault::Manual => Msg::TxDefaultManual,
    }
}
