//! The new/edit connection form: its state, keys and lines.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{field_view, ModalOutcome};
use crate::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, SshParams, TlsMode, TxDefault,
};
use crate::db::types::DriverKind;
use crate::i18n::{tr, Msg};
use crate::secrets::Secret;
use crate::ui::theme::Theme;

/// A field of the connection form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormField {
    /// Display name.
    Name,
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
}

impl FormField {
    /// Fields cycled with `←`/`→`/`Space` instead of typed into.
    pub(super) fn is_choice(self) -> bool {
        matches!(
            self,
            FormField::Kind
                | FormField::PasswordMode
                | FormField::Tls
                | FormField::Production
                | FormField::Transactions
        )
    }
}

/// Engines offered by the form.
const KINDS: [(DriverKind, &str); 4] = [
    (DriverKind::Sqlite, "sqlite"),
    (DriverKind::Postgres, "postgres"),
    (DriverKind::Mysql, "mysql"),
    (DriverKind::Mariadb, "mariadb"),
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

/// The port the form suggests for an engine.
fn default_port(kind: DriverKind) -> Option<u16> {
    match kind {
        DriverKind::Sqlite => None,
        DriverKind::Postgres => Some(5432),
        DriverKind::Mysql | DriverKind::Mariadb => Some(3306),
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
    /// Focused field.
    pub field: FormField,
    /// Validation message shown under the fields.
    pub error: Option<Msg>,
    /// "Test connection" progress, shown under the fields.
    pub test: TestState,
    /// SSH tunnel of a network connection, kept as saved: the form has no
    /// SSH fields yet, and saving writes it back unchanged.
    pub ssh: Option<SshParams>,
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
            field: self.field,
            error: self.error,
            test: self.test.clone(),
            ssh: self.ssh.clone(),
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
            && self.field == other.field
            && self.error == other.error
            && self.test == other.test
            && self.ssh == other.ssh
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
            field: FormField::Name,
            error: None,
            test: TestState::Idle,
            ssh: None,
        }
    }
}

impl ConnectionFormState {
    /// A form pre-filled with `c`, for editing. The password field starts
    /// empty (it keeps the saved password).
    pub fn edit(c: &ConnectionConfig) -> Self {
        let mut f = ConnectionFormState {
            editing: Some(c.id.clone()),
            original_kind: Some(c.kind),
            name: c.name.clone(),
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
            } => {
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
                f.ssh = ssh.clone();
            }
        }
        f
    }

    /// The fields shown for the chosen engine, in order.
    pub fn fields(&self) -> Vec<FormField> {
        use FormField as F;
        if self.kind == DriverKind::Sqlite {
            return vec![F::Name, F::Kind, F::Path, F::Production, F::Transactions];
        }
        let mut out = vec![
            F::Name,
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
        out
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
                ssh: self.ssh.clone(),
            }
        };
        let config = ConnectionConfig {
            id: self.editing.clone().unwrap_or_else(new_id),
            name: name.to_string(),
            kind: self.kind,
            production: self.production,
            transactions: self.transactions,
            params,
        };
        Ok((config, self.typed_password()))
    }

    fn text_field(&mut self) -> Option<&mut String> {
        match self.field {
            FormField::Name => Some(&mut self.name),
            FormField::Path => Some(&mut self.path),
            FormField::Host => Some(&mut self.host),
            FormField::Port => Some(&mut self.port),
            FormField::User => Some(&mut self.user),
            FormField::Database => Some(&mut self.database),
            FormField::TlsCa => Some(&mut self.tls_ca),
            FormField::Password
            | FormField::Kind
            | FormField::PasswordMode
            | FormField::Tls
            | FormField::Production
            | FormField::Transactions => None,
        }
    }

    /// Typing changed the fields: the old validation and test results no
    /// longer apply (a test still running keeps going).
    fn changed(&mut self) {
        self.error = None;
        if self.test != TestState::Running {
            self.test = TestState::Idle;
        }
        if self.field == FormField::Port {
            // An emptied port is no choice: the engine's default comes back.
            self.port_edited = !self.port.trim().is_empty();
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
            FormField::Kind => {
                let kinds: Vec<DriverKind> = KINDS.iter().map(|(k, _)| *k).collect();
                self.kind = cycle(&kinds, self.kind, forward);
                if let Some(p) = default_port(self.kind).filter(|_| !self.port_edited) {
                    self.port = p.to_string();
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
                self.transactions = cycle(&TX_DEFAULTS, self.transactions, forward);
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
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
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

/// Rows of the connection form: its fields, then a blank line and the
/// test result and validation error when there are any, plus the borders.
pub(super) fn form_height(f: &ConnectionFormState) -> u16 {
    let inner = usize::from(FORM_WIDTH - 4);
    let mut rows = f.fields().len();
    let test = f.test_line();
    if test.is_some() || f.error.is_some() {
        rows += 1;
    }
    if let Some(line) = test {
        rows += unicode_width::UnicodeWidthStr::width(line.as_str())
            .div_ceil(inner)
            .clamp(1, 4);
    }
    if f.error.is_some() {
        rows += 1;
    }
    u16::try_from(rows + 2).unwrap_or(u16::MAX)
}

pub(super) fn form_label_width() -> usize {
    [
        Msg::FormName,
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
    ]
    .iter()
    .map(|m| unicode_width::UnicodeWidthStr::width(tr(*m)))
    .max()
    .unwrap_or(0)
}

pub(super) fn form_lines(f: &ConnectionFormState, t: &Theme, width: usize) -> Vec<Line<'static>> {
    let lw = form_label_width();
    let room = width.saturating_sub(lw + 2);
    let value = Style::default().fg(t.text);
    // One row per field: a long value shows its end, where the cursor is.
    let text_field = |s: &str| vec![Span::styled(field_view(s, room), value)];
    let dim = Style::default().fg(t.dim);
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
    let mut out: Vec<Line> = f
        .fields()
        .into_iter()
        .map(|field| {
            let (label, rest): (Msg, Vec<Span>) = match field {
                FormField::Name => (Msg::FormName, text_field(&f.name)),
                FormField::Kind => (
                    Msg::FormKind,
                    choices(
                        KINDS
                            .iter()
                            .map(|(k, name)| (name.to_string(), *k == f.kind))
                            .collect(),
                    ),
                ),
                FormField::Path => (Msg::FormPath, text_field(&f.path)),
                FormField::Host => (Msg::FormHost, text_field(&f.host)),
                FormField::Port => (Msg::FormPort, text_field(&f.port)),
                FormField::User => (Msg::FormUser, text_field(&f.user)),
                FormField::Password => {
                    let span = match &f.password {
                        Some(s) if !s.is_empty() => {
                            Span::styled(field_view(&"•".repeat(s.char_count()), room), value)
                        }
                        _ if f.keeps_saved_password() => {
                            Span::styled(tr(Msg::FormPasswordKeep), dim)
                        }
                        _ => Span::raw(""),
                    };
                    (Msg::FormPassword, vec![span])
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
                FormField::Database => (Msg::FormDatabase, text_field(&f.database)),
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
                        TX_DEFAULTS
                            .iter()
                            .map(|d| (tr(tx_default_msg(*d)).to_string(), *d == f.transactions))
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
            Line::from(spans)
        })
        .collect();
    let test = f.test_line();
    if test.is_some() || f.error.is_some() {
        out.push(Line::raw(""));
    }
    if let Some(line) = test {
        let color = match f.test {
            TestState::Ok(_) => t.ok,
            TestState::Failed(_) => t.error,
            _ => t.dim,
        };
        out.push(Line::styled(line, Style::default().fg(color)));
    }
    if let Some(e) = f.error {
        out.push(Line::styled(tr(e), Style::default().fg(t.error)));
    }
    out
}

fn password_mode_msg(m: PasswordMode) -> Msg {
    match m {
        PasswordMode::Keyring => Msg::PasswordModeKeyring,
        PasswordMode::Ask => Msg::PasswordModeAsk,
        PasswordMode::None => Msg::PasswordModeNone,
    }
}

fn tx_default_msg(d: TxDefault) -> Msg {
    match d {
        TxDefault::Default => Msg::TxDefaultDefault,
        TxDefault::Auto => Msg::TxDefaultAuto,
        TxDefault::Manual => Msg::TxDefaultManual,
    }
}
