//! Modal dialogs: confirmation, text prompt, connection form and picker,
//! help, and the questions of SSH logins.
//!
//! A modal only edits its own state and reports what the user decided through
//! [`ModalOutcome`]; the app performs the action.

use std::cell::{Cell, Ref, RefCell};
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Widget, Wrap};

use crate::app::keys::{keys_label, Action, Chord, Keymaps, PanelScope, Scope, BINDINGS, VIM_HELP};
use crate::app::nav::NAV_HELP;
use crate::app::tx::AfterTx;
use crate::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, SshParams, TlsMode, TxDefault,
};
use crate::db::types::DriverKind;
use crate::export::job::{ExportRequest, ExportScope};
use crate::export::{ExportOptions, Format};
use crate::i18n::{tr, Msg};
use crate::secrets::Secret;
use crate::sql::safety::DestructiveReason;
use crate::sql::Dialect;
use crate::ssh::HopLabel;
use crate::ui::theme::Theme;

/// What a confirmation does when accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalAction {
    /// Close this tab, discarding its changes.
    CloseTab(u64),
    /// Quit the application.
    Quit,
    /// Delete this workspace path.
    DeleteFile(PathBuf),
    /// Delete the saved connection with this id.
    DeleteConnection(String),
    /// Run this export, replacing the existing destination file.
    Export(ExportRequest),
    /// Cancel the result tab `u64` is draining, aborting its open
    /// transaction (`ConfirmAbortTx`).
    AbortTx(u64),
    /// Run tab `tab` again, cancelling its running statement and aborting
    /// its open transaction.
    RunAbortingTx {
        /// Id of the tab.
        tab: u64,
        /// The statements the production confirmation already accepted
        /// for this run (the run asks no second time for exactly these).
        confirmed: Option<Vec<String>>,
    },
    /// Run tab `u64` although it holds destructive statements (the
    /// [`Modal::ConfirmDestructive`] accepted).
    RunDestructive(u64),
}

/// What a text prompt does with its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptAction {
    /// Save tab `id` as a new workspace file.
    SaveAs(u64),
    /// Create a file in this directory.
    NewFile(PathBuf),
    /// Create a directory in this directory.
    NewDir(PathBuf),
    /// Rename this path.
    Rename(PathBuf),
}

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
    fn is_choice(self) -> bool {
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
    fn test_line(&self) -> Option<String> {
        match &self.test {
            TestState::Idle => None,
            TestState::Running => Some(tr(Msg::FormTesting).to_string()),
            TestState::Ok(s) | TestState::Failed(s) => Some(s.clone()),
        }
    }
}

/// An open modal dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    /// Yes/no question.
    Confirm {
        /// Dialog title.
        title: String,
        /// Question.
        message: String,
        /// Action on `Enter`.
        on_yes: ModalAction,
    },
    /// Single-line text input.
    Prompt {
        /// Dialog title.
        title: String,
        /// Current text.
        input: String,
        /// Action on `Enter`.
        on_submit: PromptAction,
    },
    /// New or edit connection form.
    ConnectionForm(ConnectionFormState),
    /// Chooses the active tab's connection.
    ConnectionPicker {
        /// Highlighted connection index.
        selected: usize,
    },
    /// The picker's second step for engines with databases (PostgreSQL,
    /// MySQL, MariaDB): chooses the database of the connection picked in
    /// step 1. `Enter` chooses, `Esc` goes back to step 1.
    DatabasePicker {
        /// Id of the connection picked in step 1.
        conn_id: String,
        /// Its databases; `None` while they load.
        items: Option<Vec<String>>,
        /// Highlighted database index.
        selected: usize,
    },
    /// Key bindings: global ones, then one section per panel.
    Help {
        /// First line shown (the list is taller than small terminals).
        scroll: usize,
        /// Whether the vim keymap is on: the help then lists the vim keys
        /// and leaves out the standard-only bindings.
        vim: bool,
    },
    /// Command palette: fuzzy search over every action.
    Palette(PaletteState),
    /// Chooses the format the grid selection is copied in.
    CopyAs(CopyAsState),
    /// Exports the result shown to a file.
    Export(ExportFormState),
    /// Scrollable viewer of a long text (a cell value, an Output entry's SQL).
    TextView(TextViewState),
    /// Asks for the password of a connection that needs one (none known,
    /// or the server rejected it). `Enter` connects, `Esc` gives up.
    Password {
        /// Id of the connection.
        conn_id: String,
        /// Its name (for the title).
        conn_name: String,
        /// Why the last attempt failed (the server's message), if it did.
        error: Option<String>,
        /// The password typed so far; drawn as one `•` per character.
        input: PasswordInput,
    },
    /// Tab `tab` has an open (failed, unknown) transaction and `then`
    /// would end it (plan decision 8): `C` commits, `R` rolls back, and
    /// `then` goes on once that succeeded; `Esc` gives `then` up.
    TxClose {
        /// Id of the tab with the transaction.
        tab: u64,
        /// Its title, for the question.
        tab_title: String,
        /// What waits for the transaction to end.
        then: AfterTx,
    },
    /// The run of tab `tab`, on a production connection, holds destructive
    /// statements (plan decision 9): `Enter` runs the whole run, `Esc`
    /// runs nothing.
    ConfirmDestructive {
        /// Id of the tab.
        tab: u64,
        /// Each destructive statement: its start (see
        /// [`statement_start`]) and why it is destructive. All of them;
        /// the dialog shows the first [`DESTRUCTIVE_SHOWN`].
        items: Vec<(String, DestructiveReason)>,
    },
    /// An SSH hop's host key is not in `known_hosts` (design §6.10): `y`
    /// trusts it, `n` or `Esc` refuses; `Enter` does nothing, so a reflex
    /// `Enter` never trusts a host.
    SshHostKey {
        /// The SSH question this dialog answers.
        prompt_id: u64,
        /// The hop.
        hop: HopLabel,
        /// The name the key is filed under (`[host]:port`).
        name: String,
        /// The key's algorithm.
        algorithm: String,
        /// The key's fingerprint (`SHA256:…`).
        fingerprint: String,
        /// The `known_hosts` file the key goes to (empty: none).
        save_to: PathBuf,
    },
    /// A passphrase, password or keyboard-interactive round of an SSH
    /// login: one line per question, hidden answers drawn as `•`. `Tab`
    /// moves between the fields, `Enter` sends, `Esc` gives up.
    SshPrompt {
        /// The SSH question this dialog answers.
        prompt_id: u64,
        /// Dialog title.
        title: String,
        /// Shown above the fields (from the server; may be empty).
        instruction: String,
        /// Each question: its label, whether the answer may be shown
        /// (`echo`) and the answer typed so far.
        fields: Vec<(String, bool, PasswordInput)>,
        /// Index of the field being typed in.
        focus: usize,
        /// The previous answer was refused (the dialog says so).
        retry: bool,
    },
}

/// How many destructive statements the [`Modal::ConfirmDestructive`]
/// lists; a last line says how many more there are.
pub const DESTRUCTIVE_SHOWN: usize = 10;

/// Characters of a statement the [`Modal::ConfirmDestructive`] shows.
const STATEMENT_START_CHARS: usize = 60;

/// Width of the [`Modal::ConfirmDestructive`] (the minimum terminal width).
const DESTRUCTIVE_WIDTH: u16 = 80;

/// The start of `sql` as the [`Modal::ConfirmDestructive`] shows it: past
/// the comments before the statement (lexed with `dialect`), on one line
/// (each run of whitespace, line breaks included, becomes one space), cut
/// to its first 60 characters, with `…` when cut.
pub fn statement_start(sql: &str, dialect: Dialect) -> String {
    let from = crate::sql::tokenize(sql, dialect)
        .into_iter()
        .find(|t| {
            !matches!(
                t.kind,
                crate::sql::TokenKind::Whitespace | crate::sql::TokenKind::Comment
            )
        })
        .map_or(sql.len(), |t| t.start);
    let line = sql[from..].split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let mut out: String = chars.by_ref().take(STATEMENT_START_CHARS).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// The lines of the [`Modal::ConfirmDestructive`] listing `items`.
fn destructive_lines(items: &[(String, DestructiveReason)], t: &Theme) -> Vec<Line<'static>> {
    let mut out: Vec<Line> = items
        .iter()
        .take(DESTRUCTIVE_SHOWN)
        .map(|(start, reason)| {
            Line::from(vec![
                Span::styled(start.clone(), Style::default().fg(t.text)),
                Span::styled(" — ", Style::default().fg(t.dim)),
                Span::styled(tr(reason.msg()), Style::default().fg(t.warning)),
            ])
        })
        .collect();
    if items.len() > DESTRUCTIVE_SHOWN {
        out.push(Line::styled(
            crate::i18n::trf(
                Msg::DestructiveMore,
                &[("n", &(items.len() - DESTRUCTIVE_SHOWN))],
            ),
            Style::default().fg(t.dim),
        ));
    }
    out
}

/// The masked text of the password dialog. `Debug` prints `***`, and the
/// text is wiped from memory when dropped (it is a [`Secret`]).
pub struct PasswordInput(Secret);

impl PasswordInput {
    /// Appends a character.
    pub fn push(&mut self, c: char) {
        self.0.push(c);
    }

    /// Removes the last character.
    pub fn pop(&mut self) {
        self.0.pop();
    }

    /// Number of characters typed (for the mask).
    pub fn char_count(&self) -> usize {
        self.0.char_count()
    }

    /// Takes the password out, leaving the input empty.
    pub fn take(&mut self) -> Secret {
        std::mem::replace(&mut self.0, Secret::new(String::new()))
    }
}

impl Default for PasswordInput {
    fn default() -> Self {
        PasswordInput(Secret::new(String::new()))
    }
}

impl Clone for PasswordInput {
    fn clone(&self) -> Self {
        // An explicit copy: `Secret` has no `Clone` on purpose.
        PasswordInput(Secret::new(self.0.expose().to_owned()))
    }
}

impl PartialEq for PasswordInput {
    fn eq(&self, other: &Self) -> bool {
        self.0.expose() == other.0.expose()
    }
}

impl Eq for PasswordInput {}

impl std::fmt::Debug for PasswordInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

/// State of the text viewer.
#[derive(Debug, Clone)]
pub struct TextViewState {
    /// Dialog title.
    pub title: String,
    /// The text shown (and copied) as is. Set once: the display lines are
    /// cached from it.
    pub text: String,
    /// First line shown (of the wrapped text when `wrap` is on).
    pub scroll: usize,
    /// First column shown (only without wrapping).
    pub hscroll: usize,
    /// Whether long lines wrap instead of scrolling sideways.
    pub wrap: bool,
    /// Inner size `(width, height)` of the last frame drawn, so keys clamp
    /// the scroll to what the screen can show.
    view: Cell<(usize, usize)>,
    /// Display lines of the last layout asked for, so a frame (layout,
    /// cursor, render) and a key never split a large text again.
    cache: RefCell<ViewLines>,
    /// How many times the text was split into display lines.
    wraps: Cell<usize>,
}

impl PartialEq for TextViewState {
    fn eq(&self, other: &Self) -> bool {
        // The cache and its counter are derived data.
        self.title == other.title
            && self.text == other.text
            && self.scroll == other.scroll
            && self.hscroll == other.hscroll
            && self.wrap == other.wrap
            && self.view == other.view
    }
}

impl Eq for TextViewState {}

impl TextViewState {
    /// A viewer at the top of `text`, wrapping long lines.
    pub fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        TextViewState {
            title: title.into(),
            text: text.into(),
            scroll: 0,
            hscroll: 0,
            wrap: true,
            view: Cell::new((0, 0)),
            cache: RefCell::new(ViewLines::default()),
            wraps: Cell::new(0),
        }
    }

    /// Lines as displayed in a viewport `width` columns wide, split again
    /// only when the width (with wrapping on) or the wrap mode changed.
    fn lines(&self, width: usize) -> Ref<'_, ViewLines> {
        let layout = Some(self.wrap.then_some(width.max(1)));
        if self.cache.borrow().layout != layout {
            self.wraps.set(self.wraps.get() + 1);
            *self.cache.borrow_mut() =
                ViewLines::build(&self.text, self.wrap.then_some(width.max(1)));
        }
        self.cache.borrow()
    }

    /// Clamps the scrolls to the content of the last frame drawn.
    fn clamp(&mut self) {
        let (w, h) = self.view.get();
        if w == 0 {
            // Not drawn yet: the render clamps instead of splitting the text
            // for a zero-width viewport.
            return;
        }
        let (len, widest) = {
            let lines = self.lines(w);
            (lines.len(), lines.widest)
        };
        let rows = if h == 0 { 1 } else { h };
        self.scroll = self.scroll.min(len.saturating_sub(rows));
        self.hscroll = if self.wrap {
            0
        } else {
            self.hscroll.min(widest.saturating_sub(w))
        };
    }

    fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        let page = self.view.get().1.max(2) - 1;
        match key.code {
            KeyCode::Enter | KeyCode::Char('q') => return ModalOutcome::Close,
            KeyCode::Char('y') => return ModalOutcome::Copy(self.text.clone()),
            KeyCode::Char('w') => {
                self.wrap = !self.wrap;
                self.scroll = 0;
            }
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(page),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = usize::MAX,
            KeyCode::Left if !self.wrap => self.hscroll = self.hscroll.saturating_sub(4),
            KeyCode::Right if !self.wrap => self.hscroll = self.hscroll.saturating_add(4),
            _ => {}
        }
        self.clamp();
        ModalOutcome::Stay
    }

    /// The rows visible in a `width`×`height` viewport at the current
    /// scroll: only that window is built, however long the text is.
    fn window(&self, width: usize, height: usize) -> Vec<String> {
        let lines = self.lines(width);
        let first = self.scroll.min(lines.len().saturating_sub(height));
        let hscroll = if self.wrap { 0 } else { self.hscroll };
        (first..lines.len())
            .take(height)
            .map(|i| cols_window(lines.line(i), hscroll, width))
            .collect()
    }
}

/// The text viewer's display lines for one layout: tabs become 4 spaces,
/// other control characters spaces; with a wrap width, lines are cut at that
/// many columns. Stored as one string plus line ends, so a text of millions
/// of lines costs two allocations.
#[derive(Debug, Clone, Default)]
struct ViewLines {
    /// The layout built: `Some(wrap width)` (`None` inside without
    /// wrapping); `None` before the first build.
    layout: Option<Option<usize>>,
    /// Every display line, back to back.
    text: String,
    /// Byte offset in `text` where each line ends.
    ends: Vec<usize>,
    /// Width in columns of the widest line.
    widest: usize,
}

impl ViewLines {
    fn build(text: &str, wrap: Option<usize>) -> Self {
        use unicode_width::UnicodeWidthChar;
        let mut out = ViewLines {
            layout: Some(wrap),
            text: String::with_capacity(text.len()),
            ends: Vec::new(),
            widest: 0,
        };
        for raw in text.split('\n') {
            let raw = raw.strip_suffix('\r').unwrap_or(raw);
            let mut cols = 0;
            for c in raw.chars() {
                let (c, times) = match c {
                    '\t' => (' ', 4),
                    c if c.is_control() => (' ', 1),
                    c => (c, 1),
                };
                let w = c.width().unwrap_or(0);
                for _ in 0..times {
                    if let Some(max) = wrap {
                        if cols + w > max && cols > 0 {
                            out.ends.push(out.text.len());
                            out.widest = out.widest.max(cols);
                            cols = 0;
                        }
                    }
                    out.text.push(c);
                    cols += w;
                }
            }
            out.ends.push(out.text.len());
            out.widest = out.widest.max(cols);
        }
        out
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    /// Line `i` (`i < len()`).
    fn line(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        self.text.get(start..self.ends[i]).unwrap_or("")
    }
}

/// The part of `line` from column `skip`, at most `width` columns wide. A
/// wide character cut by either edge becomes a space.
fn cols_window(line: &str, skip: usize, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut out = String::new();
    let (mut col, mut used) = (0, 0);
    for c in line.chars() {
        let w = c.width().unwrap_or(0);
        if col < skip {
            col += w;
            if col > skip && used < width {
                out.push(' ');
                used += 1;
            }
            continue;
        }
        if used + w > width {
            if used < width {
                out.push(' ');
            }
            break;
        }
        out.push(c);
        used += w;
    }
    out
}

/// A field of the export dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportField {
    /// Output format.
    Format,
    /// Loaded rows or all rows (only when the result is incomplete).
    Scope,
    /// Destination file.
    Path,
    /// Target table (only for SQL INSERT).
    Table,
    /// Header row toggle.
    Headers,
}

/// State of the export dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFormState {
    /// Output format.
    pub format: Format,
    /// Which rows to export.
    pub scope: ExportScope,
    /// Whether "all rows" can be chosen (the result is not complete).
    pub can_export_all: bool,
    /// Destination path as typed (`~` allowed).
    pub path: String,
    /// The user edited the path: changing the format keeps it as is.
    pub path_edited: bool,
    /// Target table of SQL INSERT statements.
    pub table: String,
    /// Whether to write the header row.
    pub headers: bool,
    /// Focused field.
    pub field: ExportField,
    /// Validation message shown under the fields.
    pub error: Option<Msg>,
    /// Dialect used to quote SQL INSERT output.
    pub dialect: Dialect,
    /// The export job (its id) this dialog shows connecting: the fields
    /// are read-only, the dialog says `Connecting…` and `Esc` cancels the
    /// export. `None` while the form is being filled.
    pub connecting: Option<u64>,
}

impl ExportFormState {
    /// The dialog showing export job `id` (started from `req`) while its
    /// connection opens.
    pub fn connecting(req: &ExportRequest, id: u64) -> Self {
        ExportFormState {
            format: req.format,
            scope: req.scope,
            can_export_all: req.scope == ExportScope::All,
            path: req.path.display().to_string(),
            path_edited: true,
            table: req.options.table.clone(),
            headers: req.options.headers,
            field: ExportField::Format,
            error: None,
            dialect: req.options.dialect,
            connecting: Some(id),
        }
    }

    /// A dialog on the format field, exporting the loaded rows to
    /// `~/{stem}.{extension}`.
    pub fn new(
        format: Format,
        stem: &str,
        can_export_all: bool,
        table: String,
        headers: bool,
        dialect: Dialect,
    ) -> Self {
        ExportFormState {
            format,
            scope: ExportScope::Loaded,
            can_export_all,
            path: format!("~/{stem}.{}", format.extension()),
            path_edited: false,
            table,
            headers,
            field: ExportField::Format,
            error: None,
            dialect,
            connecting: None,
        }
    }

    /// The fields shown, in order: `Scope` only when "all rows" can be
    /// chosen, `Table` only for SQL INSERT.
    pub fn fields(&self) -> Vec<ExportField> {
        let mut v = vec![ExportField::Format];
        if self.can_export_all {
            v.push(ExportField::Scope);
        }
        v.push(ExportField::Path);
        if self.format == Format::SqlInsert {
            v.push(ExportField::Table);
        }
        v.push(ExportField::Headers);
        v
    }

    /// Inserts pasted text into the focused text field.
    pub fn paste(&mut self, text: &str) {
        if self.connecting.is_some() {
            return;
        }
        let field = self.field;
        if let Some(f) = self.text_field() {
            f.extend(text.chars().filter(|c| !c.is_control()));
            self.edited(field);
        }
    }

    fn text_field(&mut self) -> Option<&mut String> {
        match self.field {
            ExportField::Path => Some(&mut self.path),
            ExportField::Table => Some(&mut self.table),
            ExportField::Format | ExportField::Scope | ExportField::Headers => None,
        }
    }

    /// After typing in `field`: clears the error, and an edited path stops
    /// following the format.
    fn edited(&mut self, field: ExportField) {
        self.error = None;
        if field == ExportField::Path {
            self.path_edited = true;
        }
    }

    /// Moves focus to the next (or previous) field shown, wrapping around.
    fn step_field(&mut self, forward: bool) {
        let fields = self.fields();
        let n = fields.len();
        let i = fields.iter().position(|f| *f == self.field).unwrap_or(0);
        self.field = fields[if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        }];
    }

    /// Moves to the next (or previous) format; an untouched path follows
    /// with the new extension.
    fn step_format(&mut self, forward: bool) {
        let all = Format::ALL;
        let old = self.format;
        let i = all.iter().position(|f| *f == old).unwrap_or(0);
        self.format = all[if forward {
            (i + 1) % all.len()
        } else {
            (i + all.len() - 1) % all.len()
        }];
        if !self.path_edited {
            if let Some(base) = self.path.strip_suffix(old.extension()) {
                self.path = format!("{base}{}", self.format.extension());
            }
        }
    }

    /// Checks the fields; on success returns the export to run.
    pub fn validate(&self) -> Result<ExportRequest, Msg> {
        let path = self.path.trim();
        if path.is_empty() {
            return Err(Msg::FormPathRequired);
        }
        let table = self.table.trim();
        if self.format == Format::SqlInsert && table.is_empty() {
            return Err(Msg::ExportTableRequired);
        }
        Ok(ExportRequest {
            format: self.format,
            scope: if self.can_export_all {
                self.scope
            } else {
                ExportScope::Loaded
            },
            path: crate::paths::resolve_user_path(path),
            options: ExportOptions {
                headers: self.headers,
                table: table.to_string(),
                dialect: self.dialect,
            },
            source: None,
        })
    }

    fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if self.connecting.is_some() {
            // Only `Esc` (handled by the modal) acts while connecting.
            return ModalOutcome::Stay;
        }
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.step_field(true),
            KeyCode::BackTab | KeyCode::Up => self.step_field(false),
            KeyCode::Enter => match self.validate() {
                Ok(req) => return ModalOutcome::Export(req),
                Err(m) => self.error = Some(m),
            },
            KeyCode::Left | KeyCode::Right => {
                let forward = key.code == KeyCode::Right;
                match self.field {
                    ExportField::Format => self.step_format(forward),
                    ExportField::Scope if self.can_export_all => {
                        self.scope = match self.scope {
                            ExportScope::Loaded => ExportScope::All,
                            ExportScope::All => ExportScope::Loaded,
                        };
                    }
                    ExportField::Headers => self.headers = !self.headers,
                    _ => {}
                }
            }
            _ => {
                let field = self.field;
                match self.text_field() {
                    Some(f) => {
                        if edit_text(f, &key) {
                            self.edited(field);
                        }
                    }
                    None if key.code == KeyCode::Char(' ') => self.headers = !self.headers,
                    None => {}
                }
            }
        }
        ModalOutcome::Stay
    }
}

/// State of the "Copy as…" dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyAsState {
    /// Format to copy in.
    pub format: Format,
    /// Whether to include the header row (formats that have one).
    pub headers: bool,
}

impl CopyAsState {
    /// Moves to the next (or previous) format, wrapping around.
    fn step(&mut self, forward: bool) {
        let all = Format::ALL;
        let i = all.iter().position(|f| *f == self.format).unwrap_or(0);
        self.format = all[if forward {
            (i + 1) % all.len()
        } else {
            (i + all.len() - 1) % all.len()
        }];
    }
}

/// State of the command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteState {
    /// Text typed so far.
    pub query: String,
    /// Highlighted index within `matches`.
    pub selected: usize,
    /// Actions matching `query`, best first.
    pub matches: Vec<Action>,
}

impl Default for PaletteState {
    fn default() -> Self {
        Self::new()
    }
}

impl PaletteState {
    /// An empty palette listing every action.
    pub fn new() -> Self {
        let mut p = PaletteState {
            query: String::new(),
            selected: 0,
            matches: Vec::new(),
        };
        p.refresh();
        p
    }

    /// Recomputes `matches` for the current query and resets the selection.
    pub fn refresh(&mut self) {
        let actions: Vec<Action> = Action::ALL
            .iter()
            .copied()
            .filter(|a| *a != Action::CommandPalette)
            .collect();
        let titles: Vec<&str> = actions.iter().map(|a| tr(a.title())).collect();
        self.matches = crate::fuzzy::rank(&self.query, titles)
            .into_iter()
            .map(|i| actions[i])
            .collect();
        self.selected = 0;
    }

    fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        match key.code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.matches.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                return match self.matches.get(self.selected) {
                    Some(a) => ModalOutcome::RunAction(*a),
                    None => ModalOutcome::Stay,
                };
            }
            _ => {
                if edit_text(&mut self.query, &key) {
                    self.refresh();
                }
            }
        }
        ModalOutcome::Stay
    }
}

/// What the app should do after a modal handled a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalOutcome {
    /// Keep the modal open.
    Stay,
    /// Close the modal without doing anything.
    Close,
    /// Close the modal and perform this action.
    Confirmed(ModalAction),
    /// Close the modal and run this action with the text.
    Submitted(PromptAction, String),
    /// The form is valid: save this connection (the app takes the typed
    /// password from the form, which is still open).
    SaveConnection(ConnectionConfig),
    /// The form is valid: test connecting with these settings (the form
    /// stays open, marked [`TestState::Running`]).
    TestConnection(ConnectionConfig),
    /// Use the connection at this index for the active tab.
    Picked(usize),
    /// Use this database (of the [`Modal::DatabasePicker`]'s connection)
    /// for the active tab; `None` when the list was not there to choose
    /// from (still loading, or empty).
    PickedDatabase(Option<String>),
    /// Open the new-connection form.
    NewConnection,
    /// Close the modal and run this action.
    RunAction(Action),
    /// Close the modal and copy the selection with these settings.
    CopyAs(CopyAsState),
    /// Close the modal and run this export.
    Export(ExportRequest),
    /// Copy this text (the modal stays open).
    Copy(String),
    /// Connect with the password typed in the password dialog (the app
    /// takes it from the dialog, which is still open).
    SubmitPassword,
    /// Commit the transaction of the [`Modal::TxClose`] (the app takes the
    /// dialog's tab and action from it, still open).
    TxCommit,
    /// Roll back the transaction of the [`Modal::TxClose`] (as
    /// [`ModalOutcome::TxCommit`]).
    TxRollback,
    /// Trust the host key of the [`Modal::SshHostKey`] (the app answers
    /// its question and closes it).
    SshTrust,
    /// Send the answers typed in the [`Modal::SshPrompt`] (the app takes
    /// them from the dialog).
    SshSubmit,
    /// Decline the question of the SSH dialog.
    SshDecline,
}

fn edit_text(s: &mut String, key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            s.push(c);
            true
        }
        KeyCode::Backspace => {
            s.pop();
            true
        }
        _ => false,
    }
}

impl Modal {
    /// Handles a key; `conn_count` is the number of saved connections.
    pub fn handle_key(&mut self, key: KeyEvent, conn_count: usize) -> ModalOutcome {
        if key.kind == KeyEventKind::Release {
            return ModalOutcome::Stay;
        }
        if let Some(outcome) = self.ssh_key(&key) {
            return outcome;
        }
        if key.code == KeyCode::Esc {
            // Esc during a test stops the test and keeps the form.
            if let Modal::ConnectionForm(f) = self {
                if f.test == TestState::Running {
                    f.test = TestState::Idle;
                    return ModalOutcome::Stay;
                }
            }
            return ModalOutcome::Close;
        }
        match self {
            Modal::Confirm { on_yes, .. } => match key.code {
                KeyCode::Enter => ModalOutcome::Confirmed(on_yes.clone()),
                _ => ModalOutcome::Stay,
            },
            Modal::ConfirmDestructive { tab, .. } => match key.code {
                KeyCode::Enter => ModalOutcome::Confirmed(ModalAction::RunDestructive(*tab)),
                _ => ModalOutcome::Stay,
            },
            Modal::TxClose { .. } => match key.code {
                KeyCode::Char('c' | 'C') => ModalOutcome::TxCommit,
                KeyCode::Char('r' | 'R') => ModalOutcome::TxRollback,
                _ => ModalOutcome::Stay,
            },
            Modal::Prompt {
                input, on_submit, ..
            } => match key.code {
                KeyCode::Enter => ModalOutcome::Submitted(on_submit.clone(), input.clone()),
                _ => {
                    edit_text(input, &key);
                    ModalOutcome::Stay
                }
            },
            Modal::ConnectionPicker { selected } => match key.code {
                KeyCode::Up => {
                    *selected = selected.saturating_sub(1);
                    ModalOutcome::Stay
                }
                KeyCode::Down => {
                    *selected = (*selected + 1).min(conn_count.saturating_sub(1));
                    ModalOutcome::Stay
                }
                KeyCode::Enter if conn_count > 0 => {
                    ModalOutcome::Picked((*selected).min(conn_count - 1))
                }
                KeyCode::Char('a') => ModalOutcome::NewConnection,
                _ => ModalOutcome::Stay,
            },
            Modal::DatabasePicker {
                items, selected, ..
            } => {
                let n = items.as_ref().map_or(0, Vec::len);
                match key.code {
                    KeyCode::Up => {
                        *selected = selected.saturating_sub(1);
                        ModalOutcome::Stay
                    }
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(n.saturating_sub(1));
                        ModalOutcome::Stay
                    }
                    KeyCode::Enter => ModalOutcome::PickedDatabase(
                        items.as_ref().and_then(|v| v.get(*selected)).cloned(),
                    ),
                    _ => ModalOutcome::Stay,
                }
            }
            Modal::ConnectionForm(form) => form_key(form, key),
            Modal::Palette(p) => p.key(key),
            Modal::Export(st) => st.key(key),
            Modal::CopyAs(st) => match key.code {
                KeyCode::Left => {
                    st.step(false);
                    ModalOutcome::Stay
                }
                KeyCode::Right => {
                    st.step(true);
                    ModalOutcome::Stay
                }
                KeyCode::Char(' ') => {
                    st.headers = !st.headers;
                    ModalOutcome::Stay
                }
                KeyCode::Enter => ModalOutcome::CopyAs(*st),
                _ => ModalOutcome::Stay,
            },
            Modal::TextView(st) => st.key(key),
            Modal::Password { input, .. } => match key.code {
                KeyCode::Enter => ModalOutcome::SubmitPassword,
                KeyCode::Backspace => {
                    input.pop();
                    ModalOutcome::Stay
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    input.push(c);
                    ModalOutcome::Stay
                }
                _ => ModalOutcome::Stay,
            },
            Modal::Help { scroll, .. } => {
                *scroll = match key.code {
                    KeyCode::Enter | KeyCode::F(12) | KeyCode::Char('?') => {
                        return ModalOutcome::Close
                    }
                    KeyCode::Up => scroll.saturating_sub(1),
                    KeyCode::Down => scroll.saturating_add(1),
                    KeyCode::PageUp => scroll.saturating_sub(HELP_PAGE),
                    KeyCode::PageDown => scroll.saturating_add(HELP_PAGE),
                    KeyCode::Home => 0,
                    KeyCode::End => usize::MAX,
                    _ => *scroll,
                };
                ModalOutcome::Stay
            }
            // Handled by `ssh_key`.
            Modal::SshHostKey { .. } | Modal::SshPrompt { .. } => ModalOutcome::Stay,
        }
    }

    /// The keys of the SSH dialogs; `None` for other dialogs.
    fn ssh_key(&mut self, key: &KeyEvent) -> Option<ModalOutcome> {
        let typing = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let outcome = match self {
            Modal::SshHostKey { .. } => match key.code {
                KeyCode::Char('y' | 'Y') if typing => ModalOutcome::SshTrust,
                KeyCode::Char('n' | 'N') if typing => ModalOutcome::SshDecline,
                KeyCode::Esc => ModalOutcome::SshDecline,
                _ => ModalOutcome::Stay,
            },
            Modal::SshPrompt { fields, focus, .. } => {
                let n = fields.len().max(1);
                match key.code {
                    KeyCode::Esc => return Some(ModalOutcome::SshDecline),
                    KeyCode::Enter => return Some(ModalOutcome::SshSubmit),
                    KeyCode::Tab => *focus = (*focus + 1) % n,
                    KeyCode::BackTab => *focus = (*focus + n - 1) % n,
                    KeyCode::Backspace => {
                        if let Some((_, _, input)) = fields.get_mut(*focus) {
                            input.pop();
                        }
                    }
                    KeyCode::Char(c) if typing => {
                        if let Some((_, _, input)) = fields.get_mut(*focus) {
                            input.push(c);
                        }
                    }
                    _ => {}
                }
                ModalOutcome::Stay
            }
            _ => return None,
        };
        Some(outcome)
    }

    /// Inserts pasted text into the modal's text input, if it has one.
    pub fn paste(&mut self, text: &str) {
        match self {
            Modal::Prompt { input, .. } => {
                input.extend(text.chars().filter(|c| !c.is_control()));
            }
            Modal::Palette(p) => {
                p.query.extend(text.chars().filter(|c| !c.is_control()));
                p.refresh();
            }
            Modal::ConnectionForm(form) => form.paste(text),
            Modal::Export(st) => st.paste(text),
            Modal::Password { input, .. } => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    input.push(c);
                }
            }
            Modal::SshPrompt { fields, focus, .. } => {
                if let Some((_, _, input)) = fields.get_mut(*focus) {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        input.push(c);
                    }
                }
            }
            _ => {}
        }
    }
}

fn form_key(form: &mut ConnectionFormState, key: KeyEvent) -> ModalOutcome {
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

/// Widget drawing a modal centered over `area`.
pub struct ModalView<'a> {
    /// The modal to draw.
    pub modal: &'a Modal,
    /// Saved connections (for the picker).
    pub connections: &'a [ConnectionConfig],
    /// Colors.
    pub theme: &'a Theme,
}

/// A `w` x `h` rectangle centered in `area`, clamped to it.
pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

impl ModalView<'_> {
    /// Rectangle the modal occupies within `area`.
    pub fn rect(&self, area: Rect) -> Rect {
        let (w, h) = match self.modal {
            Modal::Confirm { message, .. } => {
                // Border and padding take 4 columns; one blank row below.
                let lines = text_cols(message).div_ceil(56).clamp(1, 12);
                (60, lines + 3)
            }
            Modal::TxClose { tab_title, .. } => {
                let lines = text_cols(&tx_close_message(tab_title))
                    .div_ceil(56)
                    .clamp(1, 12);
                (60, lines + 3)
            }
            Modal::ConfirmDestructive { items, .. } => {
                let inner = DESTRUCTIVE_WIDTH.min(area.width).saturating_sub(4).max(1);
                // Each line as it wraps; one blank row below.
                let rows: u16 = destructive_lines(items, self.theme)
                    .iter()
                    .map(|l| {
                        let cols = u16::try_from(l.width()).unwrap_or(u16::MAX);
                        cols.div_ceil(inner).max(1)
                    })
                    .fold(0, u16::saturating_add);
                (DESTRUCTIVE_WIDTH, rows.saturating_add(3))
            }
            Modal::Prompt { .. } => (60, 5),
            Modal::ConnectionForm(f) => (FORM_WIDTH, form_height(f)),
            Modal::ConnectionPicker { .. } => (50, (self.connections.len() as u16).max(1) + 3),
            Modal::DatabasePicker { items, .. } => {
                let rows = items.as_ref().map_or(1, |v| v.len().max(1));
                (
                    50,
                    u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(3),
                )
            }
            Modal::CopyAs(_) => (
                // The hint sits on the bottom border: borders, padding, spaces.
                text_cols(tr(Msg::CopyAsHint)).saturating_add(6).max(50),
                5,
            ),
            Modal::Export(st) => (
                text_cols(tr(Msg::ExportHint)).saturating_add(6).max(70),
                // Fields, borders, and a blank line plus the error or the
                // connecting line.
                st.fields().len() as u16
                    + 2
                    + if st.error.is_some() || st.connecting.is_some() {
                        2
                    } else {
                        0
                    },
            ),
            Modal::Help { vim, .. } => (HELP_WIDTH, help_len(*vim).saturating_add(2)),
            Modal::TextView(st) => {
                let w = (u32::from(area.width) * 9 / 10) as u16;
                let cap = (u32::from(area.height) * 9 / 10) as u16;
                let inner = usize::from(w.saturating_sub(4));
                let rows = u16::try_from(st.lines(inner).len()).unwrap_or(u16::MAX);
                (w, rows.saturating_add(2).clamp(3, cap.max(3)))
            }
            Modal::Palette(_) => (
                area.width.saturating_sub(4).min(70),
                PALETTE_ITEMS as u16 + 3,
            ),
            Modal::Password { error, .. } => {
                // The field, then a blank line and the error; borders.
                let error_rows = error.as_deref().map_or(0, |e| {
                    text_cols(e)
                        .div_ceil(PASSWORD_WIDTH - 4)
                        .clamp(1, 4)
                        .saturating_add(1)
                });
                (PASSWORD_WIDTH, 3 + error_rows)
            }
            Modal::SshHostKey { hop, .. } => (
                SSH_WIDTH,
                // Host, (via), algorithm, fingerprint, file, a blank line,
                // the question; borders.
                if hop.via.is_some() { 9 } else { 8 },
            ),
            Modal::SshPrompt {
                instruction,
                fields,
                retry,
                ..
            } => {
                let rows = ssh_prompt_layout(instruction, fields.len(), *retry).rows;
                (
                    SSH_WIDTH,
                    u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2),
                )
            }
        };
        centered(area, w, h)
    }

    /// Screen position of the text cursor of the modal's input, if any.
    pub fn cursor(&self, area: Rect) -> Option<(u16, u16)> {
        let r = self.rect(area);
        // Border plus one column of padding.
        let (x0, y0) = (r.x.saturating_add(2), r.y.saturating_add(1));
        let label_w = u16::try_from(form_label_width() + 2).unwrap_or(u16::MAX);
        let (dx, dy) = match self.modal {
            Modal::Prompt { input, .. } => (text_cols(input), 0),
            Modal::Palette(p) => (2 + text_cols(&p.query), 0),
            Modal::Password { input, .. } => {
                let shown = password_shown(input, usize::from(r.width.saturating_sub(4)));
                (
                    text_cols(&password_label()).saturating_add(text_cols(&shown)),
                    0,
                )
            }
            Modal::ConnectionForm(f) => {
                let room =
                    usize::from(r.width.saturating_sub(4)).saturating_sub(form_label_width() + 2);
                let shown = |s: &str| text_cols(&field_view(s, room));
                let cols = match f.field {
                    FormField::Name => shown(&f.name),
                    FormField::Path => shown(&f.path),
                    FormField::Host => shown(&f.host),
                    FormField::Port => shown(&f.port),
                    FormField::User => shown(&f.user),
                    FormField::Database => shown(&f.database),
                    FormField::TlsCa => shown(&f.tls_ca),
                    FormField::Password => f
                        .password
                        .as_ref()
                        .map_or(0, |s| shown(&"•".repeat(s.char_count()))),
                    _ => return None,
                };
                let row = f.fields().iter().position(|x| *x == f.field).unwrap_or(0);
                (
                    label_w.saturating_add(cols),
                    u16::try_from(row).unwrap_or(0),
                )
            }
            Modal::SshPrompt {
                instruction,
                fields,
                focus,
                retry,
                ..
            } => {
                let (_, echo, input) = fields.get(*focus)?;
                let width = usize::from(r.width.saturating_sub(4));
                let label_w = ssh_label_width(fields);
                let shown = ssh_field_shown(input, *echo, width.saturating_sub(label_w + 1));
                let row = ssh_prompt_layout(instruction, fields.len(), *retry).first_field + focus;
                (
                    u16::try_from(label_w + 1)
                        .unwrap_or(u16::MAX)
                        .saturating_add(text_cols(&shown)),
                    u16::try_from(row).unwrap_or(u16::MAX),
                )
            }
            Modal::Export(st) if st.connecting.is_some() => return None,
            Modal::Export(st) => {
                let text = match st.field {
                    ExportField::Path => &st.path,
                    ExportField::Table => &st.table,
                    _ => return None,
                };
                let row = st.fields().iter().position(|f| *f == st.field).unwrap_or(0);
                let lw = u16::try_from(export_label_width() + 2).unwrap_or(u16::MAX);
                let room =
                    usize::from(r.width.saturating_sub(4)).saturating_sub(export_label_width() + 2);
                (
                    lw.saturating_add(text_cols(&field_view(text, room))),
                    u16::try_from(row).unwrap_or(0),
                )
            }
            _ => return None,
        };
        let x = x0.saturating_add(dx);
        // Hidden once the text reaches the right border.
        (x < r.right().saturating_sub(2)).then_some((x, y0 + dy))
    }
}

fn text_cols(s: &str) -> u16 {
    u16::try_from(unicode_width::UnicodeWidthStr::width(s)).unwrap_or(u16::MAX)
}

/// A one-line text field `room` columns wide: the value as is when it fits
/// with a column left for the cursor, else `…` and its end (where the cursor
/// is), so a long value never wraps and pushes the dialog's other lines out.
fn field_view(s: &str, room: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if room == 0 {
        return String::new();
    }
    if unicode_width::UnicodeWidthStr::width(s) < room {
        return s.to_string();
    }
    // `…` plus the tail, leaving the last column for the cursor.
    let budget = room.saturating_sub(2);
    let mut used = 0;
    let mut start = s.len();
    for (i, c) in s.char_indices().rev() {
        let w = c.width().unwrap_or(0);
        if used + w > budget {
            break;
        }
        used += w;
        start = i;
    }
    format!("…{}", &s[start..])
}

fn export_label_width() -> usize {
    [
        Msg::CopyAsFormat,
        Msg::ExportScopeLabel,
        Msg::FormPath,
        Msg::ExportTable,
        Msg::CopyAsHeaders,
    ]
    .iter()
    .map(|m| unicode_width::UnicodeWidthStr::width(tr(*m)))
    .max()
    .unwrap_or(0)
}

/// Width of the connection form.
const FORM_WIDTH: u16 = 70;

/// Rows of the connection form: its fields, then a blank line and the
/// test result and validation error when there are any, plus the borders.
fn form_height(f: &ConnectionFormState) -> u16 {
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

fn form_label_width() -> usize {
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

impl Widget for ModalView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let rect = self.rect(area);
        if rect.width < 4 || rect.height < 3 {
            return;
        }
        let title = match self.modal {
            Modal::Confirm { title, .. } | Modal::Prompt { title, .. } => title.clone(),
            Modal::ConnectionForm(f) if f.editing.is_some() => tr(Msg::FormEditTitle).into(),
            Modal::ConnectionForm(_) => tr(Msg::FormNewTitle).into(),
            Modal::ConnectionPicker { .. } => tr(Msg::PickerTitle).into(),
            Modal::DatabasePicker { conn_id, .. } => {
                let name = self
                    .connections
                    .iter()
                    .find(|c| &c.id == conn_id)
                    .map_or(conn_id.as_str(), |c| c.name.as_str());
                crate::i18n::trf(Msg::DatabasePickerTitle, &[("name", &name)])
            }
            Modal::Help { .. } => tr(Msg::HelpTitle).into(),
            Modal::Palette(_) => tr(Msg::PaletteTitle).into(),
            Modal::CopyAs(_) => tr(Msg::CopyAsTitle).into(),
            Modal::Export(_) => tr(Msg::ExportTitle).into(),
            Modal::TextView(st) => st.title.clone(),
            Modal::Password { conn_name, .. } => {
                crate::i18n::trf(Msg::PasswordTitle, &[("name", conn_name)])
            }
            Modal::TxClose { .. } => tr(Msg::TxCloseTitle).into(),
            Modal::ConfirmDestructive { .. } => tr(Msg::ProductionTitle).into(),
            Modal::SshHostKey { .. } => tr(Msg::SshHostKeyTitle).into(),
            Modal::SshPrompt { title, .. } => title.clone(),
        };
        let hint = match self.modal {
            Modal::Confirm { .. } => tr(Msg::ConfirmHint),
            Modal::Prompt { .. } => tr(Msg::PromptHint),
            Modal::ConnectionForm(_) => tr(Msg::FormHint),
            Modal::ConnectionPicker { .. } => tr(Msg::PickerHint),
            Modal::DatabasePicker { .. } => tr(Msg::DatabasePickerHint),
            Modal::Help { .. } => tr(Msg::HelpHint),
            Modal::Palette(_) => tr(Msg::PaletteHint),
            Modal::CopyAs(_) => tr(Msg::CopyAsHint),
            Modal::Export(st) if st.connecting.is_some() => tr(Msg::ExportConnectingHint),
            Modal::Export(_) => tr(Msg::ExportHint),
            Modal::TextView(_) => tr(Msg::TextViewHint),
            Modal::Password { .. } => tr(Msg::PasswordHint),
            Modal::TxClose { .. } => tr(Msg::TxCloseHint),
            Modal::ConfirmDestructive { .. } => tr(Msg::ConfirmHint),
            Modal::SshHostKey { .. } => tr(Msg::SshHostKeyHint),
            Modal::SshPrompt { fields, .. } if fields.len() > 1 => tr(Msg::SshPromptFieldsHint),
            Modal::SshPrompt { .. } => tr(Msg::SshPromptHint),
        };
        Clear.render(rect, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(t.border_focused))
            .padding(Padding::horizontal(1))
            .title(Span::styled(
                format!(" {title} "),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ))
            .title_bottom(Span::styled(
                format!(" {hint} "),
                Style::default().fg(t.dim),
            ));
        let inner = block.inner(rect);
        block.render(rect, buf);
        let text = Style::default().fg(t.text);
        let lines: Vec<Line> = match self.modal {
            Modal::Confirm { message, .. } => vec![Line::styled(message.clone(), text)],
            Modal::TxClose { tab_title, .. } => {
                vec![Line::styled(tx_close_message(tab_title), text)]
            }
            Modal::ConfirmDestructive { items, .. } => destructive_lines(items, t),
            Modal::Prompt { input, .. } => vec![Line::styled(input.clone(), text)],
            Modal::ConnectionForm(f) => form_lines(f, t, usize::from(inner.width)),
            Modal::ConnectionPicker { selected } => {
                if self.connections.is_empty() {
                    vec![Line::styled(
                        tr(Msg::PickerEmpty),
                        Style::default().fg(t.dim),
                    )]
                } else {
                    self.connections
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let mut st = text;
                            if i == *selected {
                                st = st.bg(t.selection_bg).add_modifier(Modifier::BOLD);
                            }
                            let mut spans = vec![Span::styled(format!(" {} ", c.name), st)];
                            if c.production {
                                spans.push(Span::styled("●", Style::default().fg(t.production)));
                            }
                            Line::from(spans)
                        })
                        .collect()
                }
            }
            Modal::DatabasePicker {
                items, selected, ..
            } => match items {
                None => vec![Line::styled(
                    tr(Msg::DbTreeLoading),
                    Style::default().fg(t.dim),
                )],
                Some(v) if v.is_empty() => vec![Line::styled(
                    tr(Msg::DatabasePickerEmpty),
                    Style::default().fg(t.dim),
                )],
                Some(v) => v
                    .iter()
                    .enumerate()
                    .map(|(i, db)| {
                        let mut st = text;
                        if i == *selected {
                            st = st.bg(t.selection_bg).add_modifier(Modifier::BOLD);
                        }
                        Line::styled(format!(" {db} "), st)
                    })
                    .collect(),
            },
            Modal::Help { vim, .. } => help_lines(t, *vim),
            Modal::TextView(st) => {
                st.view.set((inner.width as usize, inner.height as usize));
                st.window(inner.width as usize, inner.height as usize)
                    .into_iter()
                    .map(|l| Line::styled(l, text))
                    .collect()
            }
            Modal::Export(st) => export_lines(st, t, usize::from(inner.width)),
            Modal::Palette(p) => palette_lines(p, t, inner.width as usize),
            Modal::Password { error, input, .. } => {
                let shown = password_shown(input, usize::from(inner.width));
                let mut out = vec![Line::styled(format!("{}{shown}", password_label()), text)];
                if let Some(e) = error {
                    out.push(Line::default());
                    out.push(Line::styled(e.clone(), Style::default().fg(t.error)));
                }
                out
            }
            Modal::SshHostKey {
                hop,
                name,
                algorithm,
                fingerprint,
                save_to,
                ..
            } => host_key_lines(
                HostKeyView {
                    hop,
                    name,
                    algorithm,
                    fingerprint,
                    save_to,
                },
                t,
                usize::from(inner.width),
            ),
            Modal::SshPrompt {
                instruction,
                fields,
                focus,
                retry,
                ..
            } => ssh_prompt_lines(
                instruction,
                fields,
                *focus,
                *retry,
                t,
                usize::from(inner.width),
            ),
            Modal::CopyAs(st) => {
                let check = if st.headers { "[x]" } else { "[ ]" };
                vec![
                    Line::styled(
                        format!("{}: ◀ {} ▶", tr(Msg::CopyAsFormat), st.format.label()),
                        text,
                    ),
                    Line::styled(format!("{}: {check}", tr(Msg::CopyAsHeaders)), text),
                ]
            }
        };
        let scroll = match self.modal {
            Modal::Help { scroll, .. } => {
                let max = lines.len().saturating_sub(inner.height as usize);
                u16::try_from((*scroll).min(max)).unwrap_or(u16::MAX)
            }
            // The pickers keep the highlighted row in view.
            Modal::ConnectionPicker { selected } | Modal::DatabasePicker { selected, .. } => {
                let max = lines.len().saturating_sub(inner.height as usize);
                let first = (*selected + 1).saturating_sub(inner.height as usize);
                u16::try_from(first.min(max)).unwrap_or(u16::MAX)
            }
            _ => 0,
        };
        if let Modal::TextView(_) = self.modal {
            // Already the visible window, cut to the width.
            Paragraph::new(lines).render(inner, buf);
            return;
        }
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .render(inner, buf);
    }
}

/// The question of the [`Modal::TxClose`] about the tab titled `tab`.
fn tx_close_message(tab: &str) -> String {
    crate::i18n::trf(Msg::TxCloseMessage, &[("tab", &tab)])
}

/// Width of the password dialog.
const PASSWORD_WIDTH: u16 = 60;

/// The label before the password dialog's masked field.
fn password_label() -> String {
    format!("{}: ", tr(Msg::FormPassword))
}

/// The password dialog's mask as shown after its label in a line `width`
/// columns wide: its end, behind a `…`, once it no longer fits with a
/// column left for the cursor (see [`field_view`]).
fn password_shown(input: &PasswordInput, width: usize) -> String {
    let room = width.saturating_sub(usize::from(text_cols(&password_label())));
    field_view(&"•".repeat(input.char_count()), room)
}

/// Width of the SSH dialogs.
const SSH_WIDTH: u16 = 70;

/// Most rows an SSH question's instruction takes.
const SSH_INSTRUCTION_ROWS: usize = 6;

/// Where the parts of a [`Modal::SshPrompt`] go, in rows of its inside.
struct SshPromptLayout {
    /// The first field's row.
    first_field: usize,
    /// All the rows.
    rows: usize,
}

/// The rows of an SSH question's instruction, cut at [`SSH_WIDTH`] (hard
/// wraps, so the rows are known before drawing) and at
/// [`SSH_INSTRUCTION_ROWS`].
fn instruction_rows(instruction: &str) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let width = usize::from(SSH_WIDTH - 4);
    let mut rows = Vec::new();
    for line in instruction.lines() {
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
    if rows.len() > SSH_INSTRUCTION_ROWS {
        rows.truncate(SSH_INSTRUCTION_ROWS);
        if let Some(last) = rows.last_mut() {
            last.push('…');
        }
    }
    rows
}

/// The layout of a [`Modal::SshPrompt`]: the instruction and a blank line
/// (when there is one), the fields, then a blank line and the refused
/// answer's notice (`retry`).
fn ssh_prompt_layout(instruction: &str, fields: usize, retry: bool) -> SshPromptLayout {
    let instruction = instruction_rows(instruction).len();
    let first_field = if instruction == 0 { 0 } else { instruction + 1 };
    SshPromptLayout {
        first_field,
        rows: first_field + fields.max(1) + if retry { 2 } else { 0 },
    }
}

/// The width of the widest label of an SSH question's fields (at most
/// half the dialog).
fn ssh_label_width(fields: &[(String, bool, PasswordInput)]) -> usize {
    fields
        .iter()
        .map(|(label, _, _)| unicode_width::UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0)
        .min(usize::from(SSH_WIDTH / 2))
}

/// The answer of an SSH question's field as shown in `room` columns: the
/// text when it may be shown (`echo`), else one `•` per character.
fn ssh_field_shown(input: &PasswordInput, echo: bool, room: usize) -> String {
    if echo {
        field_view(input.0.expose(), room)
    } else {
        field_view(&"•".repeat(input.char_count()), room)
    }
}

/// `text` cut to `width` columns, `…` at the end when cut.
fn cut(text: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.width() <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push('…');
    out
}

/// The lines of a [`Modal::SshPrompt`] `width` columns wide.
fn ssh_prompt_lines(
    instruction: &str,
    fields: &[(String, bool, PasswordInput)],
    focus: usize,
    retry: bool,
    t: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let text = Style::default().fg(t.text);
    let mut out: Vec<Line> = instruction_rows(instruction)
        .into_iter()
        .map(|row| Line::styled(row, text))
        .collect();
    if !out.is_empty() {
        out.push(Line::default());
    }
    let label_w = ssh_label_width(fields);
    let room = width.saturating_sub(label_w + 1);
    for (i, (label, echo, input)) in fields.iter().enumerate() {
        let label_style = if i == focus && fields.len() > 1 {
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
        } else {
            text
        };
        let label = cut(label, label_w);
        let pad = label_w.saturating_sub(unicode_width::UnicodeWidthStr::width(label.as_str()));
        out.push(Line::from(vec![
            Span::styled(format!("{label}{} ", " ".repeat(pad)), label_style),
            Span::styled(ssh_field_shown(input, *echo, room), text),
        ]));
    }
    if retry {
        out.push(Line::default());
        out.push(Line::styled(
            tr(Msg::SshAnswerRefused),
            Style::default().fg(t.warning),
        ));
    }
    out
}

/// What the [`Modal::SshHostKey`] shows.
struct HostKeyView<'a> {
    hop: &'a HopLabel,
    name: &'a str,
    algorithm: &'a str,
    fingerprint: &'a str,
    save_to: &'a std::path::Path,
}

/// The lines of a [`Modal::SshHostKey`] `width` columns wide: one per
/// detail (values cut to fit; a path keeps its end), a blank line and the
/// question.
fn host_key_lines(v: HostKeyView<'_>, t: &Theme, width: usize) -> Vec<Line<'static>> {
    let labels = [
        Msg::SshHostKeyHost,
        Msg::SshHostKeyAlgorithm,
        Msg::SshHostKeyFingerprint,
        Msg::SshHostKeySaveTo,
    ];
    let label_w = labels
        .iter()
        .map(|m| unicode_width::UnicodeWidthStr::width(tr(*m)))
        .max()
        .unwrap_or(0);
    let room = width.saturating_sub(label_w + 1);
    let row = |label: &str, value: String, style: Style| {
        let pad = label_w.saturating_sub(unicode_width::UnicodeWidthStr::width(label));
        Line::from(vec![
            Span::styled(
                format!("{label}{} ", " ".repeat(pad)),
                Style::default().fg(t.dim),
            ),
            Span::styled(value, style),
        ])
    };
    let text = Style::default().fg(t.text);
    let mut out = vec![row(tr(Msg::SshHostKeyHost), cut(v.name, room), text)];
    if let Some(via) = &v.hop.via {
        let via = crate::i18n::trf(Msg::SshHostKeyVia, &[("via", via)]);
        out.push(row("", cut(&via, room), text));
    }
    out.push(row(
        tr(Msg::SshHostKeyAlgorithm),
        cut(v.algorithm, room),
        text,
    ));
    out.push(row(
        tr(Msg::SshHostKeyFingerprint),
        cut(v.fingerprint, room),
        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
    ));
    let file = if v.save_to.as_os_str().is_empty() {
        cut(tr(Msg::SshHostKeyNoFile), room)
    } else {
        field_view(&v.save_to.display().to_string(), room + 1)
    };
    out.push(row(tr(Msg::SshHostKeySaveTo), file, text));
    out.push(Line::default());
    out.push(Line::styled(
        tr(Msg::SshHostKeyQuestion),
        Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
    ));
    out
}

/// Most commands the palette lists at once.
const PALETTE_ITEMS: usize = 12;

/// The palette's query line and the visible window of matches.
fn palette_lines(p: &PaletteState, t: &Theme, width: usize) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthStr;
    let mut out = vec![Line::styled(
        format!("> {}", p.query),
        Style::default().fg(t.text),
    )];
    if p.matches.is_empty() {
        out.push(Line::styled(
            tr(Msg::PaletteNoMatch),
            Style::default().fg(t.dim),
        ));
        return out;
    }
    let first = (p.selected + 1).saturating_sub(PALETTE_ITEMS);
    for (i, a) in p.matches.iter().enumerate().skip(first).take(PALETTE_ITEMS) {
        let title = tr(a.title());
        let keys = keys_label(*a).unwrap_or_default();
        let pad = width.saturating_sub(title.width() + keys.width()).max(1);
        let mut st = Style::default().fg(t.text);
        if i == p.selected {
            st = st.bg(t.selection_bg).add_modifier(Modifier::BOLD);
        }
        let key_st = if i == p.selected {
            st
        } else {
            Style::default().fg(t.dim)
        };
        out.push(Line::from(vec![
            Span::styled(title.to_string(), st),
            Span::styled(" ".repeat(pad), st),
            Span::styled(keys, key_st),
        ]));
    }
    out
}

/// Width of the help dialog (fits an 80-column terminal).
const HELP_WIDTH: u16 = 72;

/// Lines scrolled by PageUp/PageDown in the help.
const HELP_PAGE: usize = 10;

/// The help text: global keys, a section per panel and the panels'
/// navigation keys, all from [`BINDINGS`] and [`NAV_HELP`].
fn help_lines(t: &Theme, vim: bool) -> Vec<Line<'static>> {
    let heading = |m: Msg| {
        Line::styled(
            tr(m),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )
    };
    let entry = |k: &str, m: Msg| {
        Line::from(vec![
            Span::styled(format!("  {k:<15} "), Style::default().fg(t.accent)),
            Span::styled(tr(m), Style::default().fg(t.text)),
        ])
    };
    let mut out = vec![heading(Msg::HelpGlobal)];
    out.extend(help_entries(|s| !matches!(s, Scope::Panel(_)), vim).map(|(k, m)| entry(&k, m)));
    for (title, panel) in [
        (Msg::FilesTitle, PanelScope::Files),
        (Msg::DbTreeTitle, PanelScope::Databases),
        (Msg::ResultTitleEmpty, PanelScope::Result),
        (Msg::OutputTitle, PanelScope::Output),
    ] {
        out.push(Line::raw(""));
        out.push(heading(title));
        out.extend(help_entries(|s| s == Scope::Panel(panel), vim).map(|(k, m)| entry(&k, m)));
    }
    out.push(Line::raw(""));
    out.push(heading(Msg::HelpNavigation));
    out.extend(NAV_HELP.iter().map(|(nav, standard, vim_keys)| {
        entry(if vim { vim_keys } else { standard }, nav.title())
    }));
    if vim {
        out.push(Line::raw(""));
        out.push(heading(Msg::HelpVim));
        out.extend(VIM_HELP.iter().map(|(k, m)| entry(k, *m)));
    }
    out
}

/// Help rows `(key label, description)` for the actions bound in a scope
/// accepted by `scope`. Actions sharing a [`Action::help_title`] (focus
/// cycle, focus move) collapse into one row, their labels joined by
/// `" / "`.
fn help_entries(scope: impl Fn(Scope) -> bool, vim: bool) -> impl Iterator<Item = (String, Msg)> {
    let mut rows: Vec<(Vec<String>, Msg)> = Vec::new();
    for a in Action::ALL {
        let labels: Vec<String> = BINDINGS
            .iter()
            .filter(|b| b.action == *a && scope(b.scope) && (!vim || b.keymaps == Keymaps::Both))
            .flat_map(|b| b.chords.iter().map(Chord::label))
            .collect();
        if labels.is_empty() {
            continue;
        }
        match rows.iter_mut().find(|(_, m)| *m == a.help_title()) {
            Some((keys, _)) => keys.extend(labels),
            None => rows.push((labels, a.help_title())),
        }
    }
    rows.into_iter().map(|(keys, m)| (keys.join(" / "), m))
}

/// Number of lines of the help text.
fn help_len(vim: bool) -> u16 {
    u16::try_from(help_lines(&Theme::default(), vim).len()).unwrap_or(u16::MAX)
}

/// Largest useful [`Modal::Help`] scroll in a frame of `area`.
pub fn help_max_scroll(area: Rect, vim: bool) -> usize {
    let len = help_len(vim);
    let h = centered(area, HELP_WIDTH, len.saturating_add(2)).height;
    usize::from(len).saturating_sub(usize::from(h.saturating_sub(2)))
}

fn export_lines(st: &ExportFormState, t: &Theme, width: usize) -> Vec<Line<'static>> {
    let lw = export_label_width();
    let room = width.saturating_sub(lw + 2);
    let value = Style::default().fg(t.text);
    let mut out: Vec<Line> = st
        .fields()
        .into_iter()
        .map(|field| {
            let (label, text) = match field {
                ExportField::Format => (Msg::CopyAsFormat, format!("◀ {} ▶", st.format.label())),
                ExportField::Scope => {
                    let scope = match st.scope {
                        ExportScope::Loaded => tr(Msg::ExportScopeLoaded),
                        ExportScope::All => tr(Msg::ExportScopeAll),
                    };
                    (Msg::ExportScopeLabel, format!("◀ {scope} ▶"))
                }
                ExportField::Path => (Msg::FormPath, field_view(&st.path, room)),
                ExportField::Table => (Msg::ExportTable, field_view(&st.table, room)),
                ExportField::Headers => (
                    Msg::CopyAsHeaders,
                    if st.headers { "[x]" } else { "[ ]" }.to_string(),
                ),
            };
            let style = if st.field == field {
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.dim)
            };
            Line::from(vec![
                Span::styled(format!("{:<lw$}  ", tr(label)), style),
                Span::styled(text, value),
            ])
        })
        .collect();
    if let Some(e) = st.error {
        out.push(Line::raw(""));
        out.push(Line::styled(tr(e), Style::default().fg(t.error)));
    } else if st.connecting.is_some() {
        out.push(Line::raw(""));
        out.push(Line::styled(
            tr(Msg::ExportConnecting),
            Style::default().fg(t.accent),
        ));
    }
    out
}

fn form_lines(f: &ConnectionFormState, t: &Theme, width: usize) -> Vec<Line<'static>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{init, Locale};

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn render(m: &Modal, conns: &[ConnectionConfig]) -> String {
        let area = Rect::new(0, 0, 100, 30);
        let mut buf = Buffer::empty(area);
        let theme = Theme::default();
        ModalView {
            modal: m,
            connections: conns,
            theme: &theme,
        }
        .render(area, &mut buf);
        buf.content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn copy_as_cycles_formats_and_headers() {
        use crate::export::Format;
        let mut m = Modal::CopyAs(CopyAsState {
            format: Format::Tsv,
            headers: true,
        });
        m.handle_key(key(KeyCode::Right), 0);
        assert!(matches!(&m, Modal::CopyAs(s) if s.format == Format::Json));
        m.handle_key(key(KeyCode::Left), 0);
        m.handle_key(key(KeyCode::Left), 0);
        assert!(matches!(&m, Modal::CopyAs(s) if s.format == Format::Csv));
        // Circular both ways.
        m.handle_key(key(KeyCode::Left), 0);
        assert!(matches!(&m, Modal::CopyAs(s) if s.format == Format::Text));
        m.handle_key(key(KeyCode::Right), 0);
        assert!(matches!(&m, Modal::CopyAs(s) if s.format == Format::Csv));
        assert_eq!(m.handle_key(key(KeyCode::Char(' ')), 0), ModalOutcome::Stay);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::CopyAs(CopyAsState {
                format: Format::Csv,
                headers: false
            })
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
        init(Locale::PtBr);
        let text = render(&m, &[]);
        assert!(text.contains(tr(Msg::CopyAsTitle)));
        assert!(text.contains("CSV"));
        assert!(text.contains(tr(Msg::CopyAsHint)), "{text}");
    }

    fn export_form(can_export_all: bool) -> Modal {
        Modal::Export(ExportFormState::new(
            Format::Tsv,
            "console-1",
            can_export_all,
            "t".into(),
            true,
            Dialect::Sqlite,
        ))
    }

    fn export_state(m: &Modal) -> &ExportFormState {
        match m {
            Modal::Export(st) => st,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn export_format_change_updates_extension_until_edited() {
        let mut m = export_form(true);
        assert_eq!(export_state(&m).path, "~/console-1.tsv");
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(export_state(&m).format, Format::Json);
        assert_eq!(export_state(&m).path, "~/console-1.json");
        m.handle_key(key(KeyCode::Left), 0);
        assert_eq!(export_state(&m).path, "~/console-1.tsv");
        // Format -> Scope -> Path.
        m.handle_key(key(KeyCode::Tab), 0);
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(export_state(&m).field, ExportField::Path);
        m.handle_key(key(KeyCode::Char('x')), 0);
        assert_eq!(export_state(&m).path, "~/console-1.tsvx");
        assert!(export_state(&m).path_edited);
        m.handle_key(key(KeyCode::Up), 0);
        m.handle_key(key(KeyCode::Up), 0);
        assert_eq!(export_state(&m).field, ExportField::Format);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(export_state(&m).format, Format::Json);
        assert_eq!(export_state(&m).path, "~/console-1.tsvx");
    }

    #[test]
    fn export_scope_only_when_incomplete() {
        let mut m = export_form(false);
        let mut seen = Vec::new();
        for _ in 0..10 {
            m.handle_key(key(KeyCode::Tab), 0);
            seen.push(export_state(&m).field);
        }
        assert!(!seen.contains(&ExportField::Scope), "{seen:?}");
        // Table only exists for SQL INSERT.
        assert!(!seen.contains(&ExportField::Table), "{seen:?}");
        assert!(seen.contains(&ExportField::Path) && seen.contains(&ExportField::Headers));
        let mut m = export_form(true);
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(export_state(&m).field, ExportField::Scope);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(export_state(&m).scope, ExportScope::All);
        m.handle_key(key(KeyCode::Left), 0);
        assert_eq!(export_state(&m).scope, ExportScope::Loaded);
        // Without the choice the scope cannot change.
        let mut m = export_form(false);
        m.handle_key(key(KeyCode::Tab), 0);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(export_state(&m).scope, ExportScope::Loaded);
    }

    #[test]
    fn export_table_field_for_sql_insert_and_submit() {
        init(Locale::PtBr);
        let mut m = export_form(false);
        while export_state(&m).format != Format::SqlInsert {
            m.handle_key(key(KeyCode::Right), 0);
        }
        // Format -> Path -> Table.
        m.handle_key(key(KeyCode::Tab), 0);
        m.handle_key(key(KeyCode::Down), 0);
        assert_eq!(export_state(&m).field, ExportField::Table);
        m.handle_key(key(KeyCode::Backspace), 0);
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        assert_eq!(export_state(&m).error, Some(Msg::ExportTableRequired));
        m.paste("people");
        assert_eq!(export_state(&m).error, None);
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(export_state(&m).field, ExportField::Headers);
        m.handle_key(key(KeyCode::Char(' ')), 0);
        let text = render(&m, &[]);
        assert!(text.contains(tr(Msg::ExportTitle)), "{text}");
        assert!(text.contains("SQL INSERT"), "{text}");
        assert!(text.contains("~/console-1.sql"), "{text}");
        match m.handle_key(key(KeyCode::Enter), 0) {
            ModalOutcome::Export(req) => {
                assert_eq!(req.format, Format::SqlInsert);
                assert_eq!(req.scope, ExportScope::Loaded);
                assert_eq!(req.path, crate::paths::resolve_user_path("~/console-1.sql"));
                assert_eq!(
                    req.options,
                    ExportOptions {
                        headers: false,
                        table: "people".into(),
                        dialect: Dialect::Sqlite,
                    }
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn export_requires_a_path() {
        let mut m = export_form(false);
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(export_state(&m).field, ExportField::Path);
        for _ in 0..40 {
            m.handle_key(key(KeyCode::Backspace), 0);
        }
        m.handle_key(key(KeyCode::Char(' ')), 0);
        assert_eq!(export_state(&m).path, " ");
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        assert_eq!(export_state(&m).error, Some(Msg::FormPathRequired));
        // The cursor sits after the path text.
        let theme = Theme::default();
        let area = Rect::new(0, 0, 100, 30);
        m.paste("/tmp/a.csv");
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        let (x, y) = v.cursor(area).expect("cursor");
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf);
        assert_eq!(buf[(x - 1, y)].symbol(), "v");
    }

    #[test]
    fn confirm_enter_yes_esc_no() {
        let mut m = Modal::Confirm {
            title: "t".into(),
            message: "m".into(),
            on_yes: ModalAction::Quit,
        };
        assert_eq!(m.handle_key(key(KeyCode::Char('x')), 0), ModalOutcome::Stay);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::Confirmed(ModalAction::Quit)
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
    }

    #[test]
    fn palette_filters_and_runs() {
        init(Locale::PtBr);
        let mut m = Modal::Palette(PaletteState::new());
        for c in tr(Msg::KeySave).chars() {
            m.handle_key(key(KeyCode::Char(c)), 0);
        }
        match &m {
            Modal::Palette(p) => assert_eq!(p.matches[0], Action::Save),
            _ => unreachable!(),
        }
        assert!(render(&m, &[]).contains("Ctrl+S"));
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::RunAction(Action::Save)
        );
        for _ in 0..200 {
            m.handle_key(key(KeyCode::Down), 0);
        }
        match &m {
            Modal::Palette(p) => assert_eq!(p.selected, p.matches.len() - 1),
            _ => unreachable!(),
        }
        for c in "zzzz".chars() {
            m.handle_key(key(KeyCode::Char(c)), 0);
        }
        match &m {
            Modal::Palette(p) => assert!(p.matches.is_empty()),
            _ => unreachable!(),
        }
        assert!(render(&m, &[]).contains(tr(Msg::PaletteNoMatch)));
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
    }

    #[test]
    fn palette_window_scrolls_past_12_matches() {
        init(Locale::PtBr);
        let mut m = Modal::Palette(PaletteState::new());
        for _ in 0..15 {
            m.handle_key(key(KeyCode::Down), 0);
        }
        let Modal::Palette(p) = &m else {
            unreachable!()
        };
        assert_eq!(p.selected, 15);
        let selected = tr(p.matches[15].title());
        let first = tr(p.matches[0].title());
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        let theme = Theme::default();
        ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        }
        .render(area, &mut buf);
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains(selected), "{selected} not shown");
        assert!(!text.contains(first), "{first} still shown");
    }

    #[test]
    fn prompt_edits_and_submits() {
        let mut m = Modal::Prompt {
            title: "t".into(),
            input: String::new(),
            on_submit: PromptAction::SaveAs(1),
        };
        for c in ['a', 'b', 'c'] {
            m.handle_key(key(KeyCode::Char(c)), 0);
        }
        m.handle_key(key(KeyCode::Backspace), 0);
        m.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 0);
        m.paste("d\ne");
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::Submitted(PromptAction::SaveAs(1), "abde".into())
        );
    }

    #[test]
    fn form_tabs_validates_and_saves() {
        init(Locale::PtBr);
        let mut m = Modal::ConnectionForm(ConnectionFormState::default());
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        let Modal::ConnectionForm(f) = &m else {
            unreachable!()
        };
        assert_eq!(f.error, Some(Msg::FormNameRequired));
        m.handle_key(key(KeyCode::Char('d')), 0);
        m.handle_key(key(KeyCode::Tab), 0);
        m.handle_key(key(KeyCode::Char('x')), 0); // Kind: ignored
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        let Modal::ConnectionForm(f) = &m else {
            unreachable!()
        };
        assert_eq!(f.error, Some(Msg::FormPathRequired));
        m.paste("/tmp/x.db");
        m.handle_key(key(KeyCode::Tab), 0);
        m.handle_key(key(KeyCode::Char(' ')), 0);
        let text = render(&m, &[]);
        assert!(text.contains(tr(Msg::FormNewTitle)));
        for name in ["sqlite", "postgres", "mysql", "mariadb"] {
            assert!(text.contains(name), "{text}");
        }
        match m.handle_key(key(KeyCode::Enter), 0) {
            ModalOutcome::SaveConnection(c) => {
                assert_eq!(c.name, "d");
                assert!(c.production);
                assert_eq!(
                    c.params,
                    ConnectionParams::Sqlite {
                        path: "/tmp/x.db".into()
                    }
                );
                assert!(!c.id.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn form_resolves_home_and_relative_paths() {
        let mut f = ConnectionFormState {
            name: "d".into(),
            path: " ~/x.db ".into(),
            ..Default::default()
        };
        let path = |f: &ConnectionFormState| match f.validate(|| "id".into()).unwrap().0.params {
            ConnectionParams::Sqlite { path } => path,
            other => panic!("{other:?}"),
        };
        let home = directories::BaseDirs::new()
            .unwrap()
            .home_dir()
            .to_path_buf();
        assert_eq!(path(&f), home.join("x.db"));
        f.path = "rel/x.db".into();
        assert_eq!(path(&f), std::env::current_dir().unwrap().join("rel/x.db"));
    }

    #[test]
    fn edit_form_keeps_id() {
        let c = ConnectionConfig {
            id: "keep".into(),
            name: "n".into(),
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            params: ConnectionParams::Sqlite { path: "/p".into() },
        };
        let f = ConnectionFormState::edit(&c);
        let (saved, password) = f.validate(|| "new".into()).unwrap();
        assert_eq!(saved, c);
        assert!(password.is_none());
    }

    fn net_conn(transactions: TxDefault) -> ConnectionConfig {
        ConnectionConfig {
            id: "pg1".into(),
            name: "app".into(),
            kind: DriverKind::Postgres,
            production: true,
            transactions,
            params: ConnectionParams::Network {
                host: "db.example.com".into(),
                port: 5433,
                user: "app".into(),
                database: Some("appdb".into()),
                password: PasswordMode::Keyring,
                tls: TlsMode::VerifyFull,
                tls_ca: Some("/etc/ca.pem".into()),
                ssh: None,
            },
        }
    }

    fn form_of(m: &Modal) -> &ConnectionFormState {
        match m {
            Modal::ConnectionForm(f) => f,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn edit_only_the_name_keeps_every_other_field() {
        for tx in [TxDefault::Manual, TxDefault::Auto, TxDefault::Default] {
            let c = net_conn(tx);
            let mut m = Modal::ConnectionForm(ConnectionFormState::edit(&c));
            m.handle_key(key(KeyCode::Char('2')), 0);
            let (saved, password) = form_of(&m).validate(|| "new".into()).unwrap();
            assert_eq!(saved.name, "app2");
            assert_eq!(saved.transactions, tx);
            assert_eq!(
                ConnectionConfig {
                    name: "app".into(),
                    ..saved
                },
                c
            );
            assert!(password.is_none(), "an empty field keeps the saved one");
        }
        // The SSH tunnel is kept as saved (the form has no SSH fields yet).
        let mut tunnel = net_conn(TxDefault::Default);
        if let ConnectionParams::Network { ssh, .. } = &mut tunnel.params {
            *ssh = Some(crate::config::connections::SshParams {
                host: "bastion".into(),
                user: Some("srvmgf".into()),
                port: Some(22222),
                identity_file: Some("/k/id_ed25519".into()),
                secrets: PasswordMode::Ask,
            });
        }
        let mut m = Modal::ConnectionForm(ConnectionFormState::edit(&tunnel));
        m.handle_key(key(KeyCode::Char('2')), 0);
        let (saved, _) = form_of(&m).validate(|| "new".into()).unwrap();
        assert_eq!(
            ConnectionConfig {
                name: "app".into(),
                ..saved
            },
            tunnel
        );
        let sqlite = ConnectionConfig {
            transactions: TxDefault::Manual,
            ..ConnectionConfig {
                id: "s".into(),
                name: "n".into(),
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                params: ConnectionParams::Sqlite { path: "/p".into() },
            }
        };
        let f = ConnectionFormState::edit(&sqlite);
        assert_eq!(
            f.validate(|| "new".into()).unwrap().0.transactions,
            TxDefault::Manual
        );
    }

    /// Focuses `field` with Tab presses.
    fn focus(m: &mut Modal, field: FormField) {
        for _ in 0..20 {
            if form_of(m).field == field {
                return;
            }
            m.handle_key(key(KeyCode::Tab), 0);
        }
        panic!("{field:?} not reachable");
    }

    fn type_in(m: &mut Modal, text: &str) {
        for c in text.chars() {
            m.handle_key(key(KeyCode::Char(c)), 0);
        }
    }

    #[test]
    fn network_form_validates() {
        init(Locale::PtBr);
        let mut m = Modal::ConnectionForm(ConnectionFormState::default());
        type_in(&mut m, "pg");
        focus(&mut m, FormField::Kind);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Postgres);
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        assert_eq!(form_of(&m).error, Some(Msg::FormHostRequired));

        focus(&mut m, FormField::Host);
        type_in(&mut m, "localhost");
        focus(&mut m, FormField::Port);
        for _ in 0..4 {
            m.handle_key(key(KeyCode::Backspace), 0);
        }
        type_in(&mut m, "70000");
        m.handle_key(key(KeyCode::Enter), 0);
        assert_eq!(form_of(&m).error, Some(Msg::FormPortInvalid));
        for _ in 0..5 {
            m.handle_key(key(KeyCode::Backspace), 0);
        }
        m.handle_key(key(KeyCode::Enter), 0);
        assert_eq!(form_of(&m).error, Some(Msg::FormPortInvalid), "empty port");
        type_in(&mut m, "0");
        m.handle_key(key(KeyCode::Enter), 0);
        assert_eq!(form_of(&m).error, Some(Msg::FormPortInvalid), "port 0");
        m.handle_key(key(KeyCode::Backspace), 0);
        type_in(&mut m, "6543");
        m.handle_key(key(KeyCode::Enter), 0);
        assert_eq!(form_of(&m).error, Some(Msg::FormUserRequired));

        focus(&mut m, FormField::User);
        type_in(&mut m, "app");
        focus(&mut m, FormField::Password);
        type_in(&mut m, "s3cret");
        focus(&mut m, FormField::Database);
        type_in(&mut m, "appdb");
        focus(&mut m, FormField::Tls);
        m.handle_key(key(KeyCode::Right), 0);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).tls, TlsMode::VerifyCa);
        assert!(form_of(&m).fields().contains(&FormField::TlsCa));
        focus(&mut m, FormField::Transactions);
        m.handle_key(key(KeyCode::Char(' ')), 0);
        m.handle_key(key(KeyCode::Char(' ')), 0);

        let (c, password) = form_of(&m).validate(|| "new".into()).unwrap();
        assert_eq!(c.id, "new");
        assert_eq!(c.kind, DriverKind::Postgres);
        assert_eq!(c.transactions, TxDefault::Manual);
        assert_eq!(
            c.params,
            ConnectionParams::Network {
                host: "localhost".into(),
                port: 6543,
                user: "app".into(),
                database: Some("appdb".into()),
                password: PasswordMode::Keyring,
                tls: TlsMode::VerifyCa,
                tls_ca: None,
                ssh: None,
            }
        );
        assert_eq!(password.as_ref().map(Secret::expose), Some("s3cret"));
        match m.handle_key(key(KeyCode::Enter), 0) {
            ModalOutcome::SaveConnection(saved) => assert_eq!(saved.params, c.params),
            other => panic!("{other:?}"),
        }

        // Mode `none` sends no password, whatever was typed.
        let mut f = form_of(&m).clone();
        f.password_mode = PasswordMode::None;
        assert!(f.validate(|| "x".into()).unwrap().1.is_none());
    }

    #[test]
    fn kind_switch_sets_default_port() {
        let mut m = Modal::ConnectionForm(ConnectionFormState::default());
        focus(&mut m, FormField::Kind);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Postgres);
        assert_eq!(form_of(&m).port, "5432");
        m.handle_key(key(KeyCode::Char(' ')), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Mysql);
        assert_eq!(form_of(&m).port, "3306");
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Mariadb);
        assert_eq!(form_of(&m).port, "3306");
        m.handle_key(key(KeyCode::Left), 0);
        m.handle_key(key(KeyCode::Left), 0);
        assert_eq!(form_of(&m).port, "5432");

        focus(&mut m, FormField::Port);
        for _ in 0..4 {
            m.handle_key(key(KeyCode::Backspace), 0);
        }
        type_in(&mut m, "6000");
        focus(&mut m, FormField::Kind);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Mysql);
        assert_eq!(form_of(&m).port, "6000", "a typed port is kept");

        // A saved non-default port counts as typed.
        let f = ConnectionFormState::edit(&net_conn(TxDefault::Default));
        assert!(f.port_edited);
        let mut c = net_conn(TxDefault::Default);
        if let ConnectionParams::Network { port, .. } = &mut c.params {
            *port = 5432;
        }
        assert!(!ConnectionFormState::edit(&c).port_edited);
    }

    #[test]
    fn emptied_port_takes_the_engine_default_again() {
        let mut m = Modal::ConnectionForm(ConnectionFormState::default());
        focus(&mut m, FormField::Kind);
        m.handle_key(key(KeyCode::Right), 0);
        focus(&mut m, FormField::Port);
        for _ in 0..4 {
            m.handle_key(key(KeyCode::Backspace), 0);
        }
        assert_eq!(form_of(&m).port, "");
        assert!(!form_of(&m).port_edited);
        focus(&mut m, FormField::Kind);
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Mysql);
        assert_eq!(form_of(&m).port, "3306");
    }

    fn password_modal(error: Option<&str>) -> Modal {
        Modal::Password {
            conn_id: "c".into(),
            conn_name: "prod db".into(),
            error: error.map(str::to_owned),
            input: PasswordInput::default(),
        }
    }

    #[test]
    fn password_dialog_masks_and_submits() {
        init(Locale::PtBr);
        let mut m = password_modal(None);
        type_in(&mut m, "hunter2");
        m.handle_key(key(KeyCode::Backspace), 0);
        m.paste("x\ny");
        let Modal::Password { input, .. } = &m else {
            unreachable!()
        };
        assert_eq!(input.char_count(), 8);
        let shown = render(&m, &[]);
        assert!(shown.contains(&"•".repeat(8)), "{shown}");
        assert!(!shown.contains("hunter"), "{shown}");
        assert!(shown.contains(&crate::i18n::trf(
            Msg::PasswordTitle,
            &[("name", &"prod db")]
        )));
        assert!(!format!("{m:?}").contains("hunter"));
        assert!(!format!("{:?}", m.clone()).contains("hunter"));
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::SubmitPassword
        );
        let Modal::Password { mut input, .. } = m else {
            unreachable!()
        };
        assert_eq!(input.take().expose(), "hunterxy");
        assert_eq!(input.char_count(), 0);

        // The server's message is shown; Esc gives up.
        let mut m = password_modal(Some("password authentication failed"));
        assert!(render(&m, &[]).contains("password authentication failed"));
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
    }

    /// Renders `m` on a `w` x `h` test terminal.
    fn render_term(m: &Modal, w: u16, h: u16) -> ratatui::Terminal<ratatui::backend::TestBackend> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        let theme = Theme::default();
        term.draw(|f| {
            f.render_widget(
                ModalView {
                    modal: m,
                    connections: &[],
                    theme: &theme,
                },
                f.area(),
            )
        })
        .unwrap();
        term
    }

    #[test]
    fn password_masked_in_render() {
        init(Locale::PtBr);
        let mut m = Modal::ConnectionForm(ConnectionFormState::edit(&net_conn(TxDefault::Manual)));
        let text = render(&m, &[]);
        assert!(text.contains(tr(Msg::FormPasswordKeep)), "{text}");
        focus(&mut m, FormField::Password);
        type_in(&mut m, "abc");
        let text = render(&m, &[]);
        assert!(text.contains("•••"), "{text}");
        assert!(!text.contains("abc"), "{text}");
        assert!(!text.contains(tr(Msg::FormPasswordKeep)), "{text}");
        assert!(!format!("{m:?}").contains("abc"), "Debug never shows it");
        // The cursor sits after the dots.
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        let area = Rect::new(0, 0, 100, 30);
        let (x, y) = v.cursor(area).expect("cursor");
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf);
        assert_eq!(buf[(x - 1, y)].symbol(), "•");
        assert_eq!(buf[(x, y)].symbol(), " ");
        // Backspace removes one.
        m.handle_key(key(KeyCode::Backspace), 0);
        assert_eq!(
            form_of(&m).password.as_ref().map(Secret::expose),
            Some("ab")
        );
    }

    #[test]
    fn network_form_fits_80x24() {
        init(Locale::PtBr);
        let mut f = ConnectionFormState::edit(&net_conn(TxDefault::Manual));
        f.password = Some(Secret::new("abc".into()));
        f.field = FormField::Host;
        f.test = TestState::Failed("connection refused (os error 111)".into());
        f.error = Some(Msg::FormUserRequired);
        assert_eq!(f.fields().len(), 12);
        let m = Modal::ConnectionForm(f);
        let term = render_term(&m, 80, 24);
        let text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains(tr(Msg::FormTransactions)), "{text}");
        assert!(text.contains(tr(Msg::FormUserRequired)), "{text}");
        assert!(text.contains(tr(Msg::FormHint)), "{text}");
        insta::assert_snapshot!("network_form_80x24", term.backend());
    }

    #[test]
    fn password_input_scrolls_past_width() {
        init(Locale::PtBr);
        let mut m = password_modal(None);
        type_in(&mut m, &"x".repeat(80));
        let term = render_term(&m, 80, 12);
        let area = Rect::new(0, 0, 80, 12);
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        let r = v.rect(area);
        // The field holds 56 columns between the borders and the padding.
        assert_eq!(r.width - 4, 56);
        let (x, y) = v.cursor(area).expect("cursor");
        assert!(x < r.x + r.width - 2, "cursor {x} past the field of {r:?}");
        let buf = term.backend().buffer();
        assert_eq!(buf[(x - 1, y)].symbol(), "•");
        assert_eq!(buf[(x, y)].symbol(), " ");
        insta::assert_snapshot!("password_input_scrolled", term.backend());
    }

    #[test]
    fn field_view_keeps_the_end_of_long_values() {
        assert_eq!(field_view("abc", 10), "abc");
        assert_eq!(field_view("abc", 0), "");
        // Exactly the room: no column left for the cursor, so it is cut.
        assert_eq!(field_view("abcdefghij", 10), "…cdefghij");
        assert_eq!(field_view("/a/very/long/path/x.db", 8), "…h/x.db");
        // Wide characters never overflow the room.
        let v = field_view("東京東京東京", 6);
        assert!(
            unicode_width::UnicodeWidthStr::width(v.as_str()) <= 5,
            "{v}"
        );
        assert!(v.starts_with('…') && v.ends_with('京'));
    }

    #[test]
    fn long_path_never_hides_the_test_line() {
        init(Locale::PtBr);
        let long = format!("/var/folders/{}/T/.tmpAbCdEf/fixture.db", "x".repeat(120));
        let mut f = ConnectionFormState {
            name: "long".into(),
            path: long.clone(),
            field: FormField::Path,
            ..Default::default()
        };
        f.test = TestState::Running;
        let m = Modal::ConnectionForm(f);
        let screen = render(&m, &[]);
        assert!(screen.contains(tr(Msg::FormTesting)));
        assert!(screen.contains("fixture.db"));
        // The cursor sits right after the visible end of the path.
        let area = Rect::new(0, 0, 100, 30);
        let view = ModalView {
            modal: &m,
            connections: &[],
            theme: &Theme::default(),
        };
        let (x, _) = view.cursor(area).expect("cursor shown");
        assert!(x < view.rect(area).right().saturating_sub(1));
    }

    #[test]
    fn long_export_path_never_hides_connecting() {
        init(Locale::PtBr);
        let mut st = ExportFormState::new(
            crate::export::Format::Csv,
            "x",
            true,
            "t".into(),
            true,
            Dialect::Generic,
        );
        st.path = format!("/var/folders/{}/T/big.csv", "y".repeat(150));
        st.connecting = Some(1);
        let screen = render(&Modal::Export(st), &[]);
        assert!(screen.contains(tr(Msg::ExportConnecting)));
        assert!(screen.contains("big.csv"));
    }

    #[test]
    fn ctrl_t_tests_and_esc_stops_the_test() {
        init(Locale::PtBr);
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        let mut m = Modal::ConnectionForm(ConnectionFormState::default());
        assert_eq!(m.handle_key(ctrl_t, 0), ModalOutcome::Stay);
        assert_eq!(form_of(&m).error, Some(Msg::FormNameRequired));
        assert_eq!(form_of(&m).test, TestState::Idle);
        let mut m = Modal::ConnectionForm(ConnectionFormState::edit(&net_conn(TxDefault::Default)));
        match m.handle_key(ctrl_t, 0) {
            ModalOutcome::TestConnection(c) => assert_eq!(c, net_conn(TxDefault::Default)),
            other => panic!("{other:?}"),
        }
        assert_eq!(form_of(&m).test, TestState::Running);
        assert!(render(&m, &[]).contains(tr(Msg::FormTesting)));
        // A second Ctrl+T while running does nothing.
        assert_eq!(m.handle_key(ctrl_t, 0), ModalOutcome::Stay);
        // Esc stops the test and keeps the form.
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Stay);
        assert_eq!(form_of(&m).test, TestState::Idle);
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);

        // Editing a field clears an old result.
        let mut f = ConnectionFormState::edit(&net_conn(TxDefault::Default));
        f.test = TestState::Ok("OK".into());
        let mut m = Modal::ConnectionForm(f);
        type_in(&mut m, "x");
        assert_eq!(form_of(&m).test, TestState::Idle);
    }

    #[test]
    fn picker_scrolls_to_selection() {
        let conns: Vec<ConnectionConfig> = (0..30)
            .map(|i| ConnectionConfig {
                id: format!("id{i}"),
                name: format!("conn-{i:02}"),
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                params: ConnectionParams::Sqlite { path: "/p".into() },
            })
            .collect();
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        let theme = Theme::default();
        let m = Modal::ConnectionPicker { selected: 25 };
        ModalView {
            modal: &m,
            connections: &conns,
            theme: &theme,
        }
        .render(area, &mut buf);
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("conn-25"), "{text}");
        assert!(!text.contains("conn-00"), "{text}");
    }

    #[test]
    fn database_picker_moves_and_picks() {
        let mut m = Modal::DatabasePicker {
            conn_id: "c".into(),
            items: None,
            selected: 0,
        };
        // Still loading: Enter leaves the choice to the app.
        m.handle_key(key(KeyCode::Down), 0);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::PickedDatabase(None)
        );
        if let Modal::DatabasePicker { items, .. } = &mut m {
            *items = Some(vec!["a".into(), "b".into()]);
        }
        for _ in 0..3 {
            m.handle_key(key(KeyCode::Down), 0);
        }
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::PickedDatabase(Some("b".into()))
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
    }

    #[test]
    fn picker_moves_picks_and_offers_new() {
        let mut m = Modal::ConnectionPicker { selected: 0 };
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        m.handle_key(key(KeyCode::Down), 3);
        m.handle_key(key(KeyCode::Down), 3);
        m.handle_key(key(KeyCode::Down), 3);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 3),
            ModalOutcome::Picked(2)
        );
        assert_eq!(
            m.handle_key(key(KeyCode::Char('a')), 3),
            ModalOutcome::NewConnection
        );
    }

    #[test]
    fn cursor_follows_prompt_and_form_text() {
        let theme = Theme::default();
        let area = Rect::new(0, 0, 100, 30);
        let check = |m: &Modal, last: &str| {
            let v = ModalView {
                modal: m,
                connections: &[],
                theme: &theme,
            };
            let (x, y) = v.cursor(area).expect("cursor");
            let mut buf = Buffer::empty(area);
            v.render(area, &mut buf);
            assert_eq!(buf[(x - 1, y)].symbol(), last);
            assert_eq!(buf[(x, y)].symbol(), " ");
        };
        check(
            &Modal::Prompt {
                title: "t".into(),
                input: "abc".into(),
                on_submit: PromptAction::SaveAs(1),
            },
            "c",
        );
        let mut f = ConnectionFormState {
            name: "nm".into(),
            path: "/p/x".into(),
            ..Default::default()
        };
        check(&Modal::ConnectionForm(f.clone()), "m");
        f.field = FormField::Path;
        check(&Modal::ConnectionForm(f.clone()), "x");
        f.field = FormField::Production;
        let v = ModalView {
            modal: &Modal::ConnectionForm(f),
            connections: &[],
            theme: &theme,
        };
        assert!(v.cursor(area).is_none());
    }

    #[test]
    fn statement_start_is_one_line_and_char_safe() {
        let pg = Dialect::Postgres;
        assert_eq!(
            statement_start("delete\n  from\tcustomers\r\n", pg),
            "delete from customers"
        );
        let long = format!("update t set name = '{}'", "ç".repeat(80));
        let start = statement_start(&long, pg);
        assert_eq!(start.chars().count(), 61);
        assert!(start.starts_with("update t set name = 'ççç"));
        assert!(start.ends_with("ç…"));
        let exact = "a".repeat(60);
        assert_eq!(statement_start(&exact, pg), exact);
        // Leading comments are skipped, later ones kept.
        let commented = format!(
            "-- {}\n/* clean up */ drop table t /* old */",
            "x".repeat(70)
        );
        assert_eq!(statement_start(&commented, pg), "drop table t /* old */");
        assert_eq!(
            statement_start("# note\ntruncate t", Dialect::Mysql),
            "truncate t"
        );
        assert_eq!(statement_start("-- only a comment", pg), "");
    }

    #[test]
    fn confirm_destructive_lists_ten_and_counts_the_rest() {
        init(Locale::PtBr);
        let items: Vec<(String, DestructiveReason)> = (0..13)
            .map(|i| (format!("drop table t{i}"), DestructiveReason::Drop))
            .chain([(
                "delete from customers".to_string(),
                DestructiveReason::DeleteWithoutWhere,
            )])
            .collect();
        let mut m = Modal::ConfirmDestructive { tab: 7, items };
        let text = render(&m, &[]);
        assert!(text.contains(tr(Msg::ProductionTitle)), "{text}");
        assert!(text.contains(tr(Msg::ConfirmHint)), "{text}");
        let drop = tr(DestructiveReason::Drop.msg());
        assert!(text.contains(&format!("drop table t9 — {drop}")), "{text}");
        assert!(!text.contains("drop table t10"), "{text}");
        assert!(!text.contains("delete from customers"), "{text}");
        assert!(
            text.contains(&crate::i18n::trf(Msg::DestructiveMore, &[("n", &4)])),
            "{text}"
        );
        // Fits the minimum terminal.
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        let area = Rect::new(0, 0, 80, 24);
        let r = v.rect(area);
        assert!(r.width <= 80 && r.height <= 24, "{r:?}");
        assert_eq!(r.height, 10 + 1 + 3);
        assert_eq!(m.handle_key(key(KeyCode::Char('y')), 0), ModalOutcome::Stay);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::Confirmed(ModalAction::RunDestructive(7))
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
    }

    #[test]
    fn long_confirmation_grows_and_wraps() {
        let m = Modal::Confirm {
            title: "t".into(),
            message: "word ".repeat(40),
            on_yes: ModalAction::Quit,
        };
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        assert!(v.rect(Rect::new(0, 0, 100, 30)).height >= 6);
    }

    #[test]
    fn help_lists_every_key_and_tiny_areas_are_safe() {
        init(Locale::PtBr);
        let help = Modal::Help {
            scroll: 0,
            vim: false,
        };
        let area = Rect::new(0, 0, 100, 90);
        let mut buf = Buffer::empty(area);
        let theme = Theme::default();
        ModalView {
            modal: &help,
            connections: &[],
            theme: &theme,
        }
        .render(area, &mut buf);
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        // Palette-only actions have no keys to show.
        for a in Action::ALL
            .iter()
            .filter(|a| !Action::PALETTE_ONLY.contains(a))
        {
            assert!(text.contains(tr(a.help_title())), "{a:?}");
            let label = keys_label(*a).unwrap_or_default();
            assert!(text.contains(&label), "{a:?} {label}");
        }
        assert!(text.contains(tr(Msg::HelpGlobal)));
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 2));
        ModalView {
            modal: &help,
            connections: &[],
            theme: &theme,
        }
        .render(Rect::new(0, 0, 3, 2), &mut buf);
    }

    fn help_text(vim: bool) -> Vec<String> {
        help_lines(&Theme::default(), vim)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn help_vim_section_only_with_vim() {
        {
            init(Locale::PtBr);
            let on = help_text(true);
            let off = help_text(false);
            let has = |lines: &[String], s: &str| lines.iter().any(|l| l.contains(s));
            assert!(on.iter().any(|l| l == tr(Msg::HelpVim)));
            assert!(!off.iter().any(|l| l == tr(Msg::HelpVim)));
            for (keys, m) in VIM_HELP {
                assert!(has(&on, keys) && has(&on, tr(*m)), "{keys}");
                assert!(!has(&off, tr(*m)), "{keys}");
            }
            // The navigation rows switch columns.
            for (nav, standard, vim_keys) in NAV_HELP {
                let row = |lines: &[String]| {
                    lines
                        .iter()
                        .find(|l| l.trim_end().ends_with(tr(nav.title())) && l.starts_with("  "))
                        .cloned()
                        .unwrap()
                };
                assert!(row(&on).contains(vim_keys), "{nav:?}");
                assert!(row(&off).contains(standard), "{nav:?}");
            }
            // `Esc` back to the editor is inactive with vim.
            assert!(has(&off, tr(Msg::KeyBackToEditor)));
            assert!(!has(&on, tr(Msg::KeyBackToEditor)));
            for line in &on {
                assert!(
                    line.chars().count() <= usize::from(HELP_WIDTH) - 4,
                    "{line}"
                );
            }
        }
    }

    #[test]
    fn help_has_panel_and_navigation_sections() {
        init(Locale::PtBr);
        let lines: Vec<String> = help_lines(&Theme::default(), false)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let has = |s: &str| lines.iter().any(|l| l.contains(s));
        for m in [
            Msg::HelpGlobal,
            Msg::FilesTitle,
            Msg::DbTreeTitle,
            Msg::ResultTitleEmpty,
            Msg::OutputTitle,
            Msg::HelpNavigation,
        ] {
            assert!(lines.iter().any(|l| l == tr(m)), "{}", tr(m));
        }
        for (nav, standard, _) in NAV_HELP {
            assert!(has(tr(nav.title())), "{nav:?}");
            assert!(has(standard), "{standard}");
        }
        for a in [
            Action::FilesNewFile,
            Action::DbReload,
            Action::ResultSelectAll,
        ] {
            assert!(has(tr(a.title())), "{a:?}");
        }
        // Actions sharing a help title share one line, keys joined.
        let focus = tr(Msg::KeyFocusMove);
        let rows: Vec<&String> = lines.iter().filter(|l| l.contains(focus)).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].contains("Alt+← / Alt+→ / Alt+↑ / Alt+↓"),
            "{}",
            rows[0]
        );
        // Every line fits the dialog (borders and padding aside).
        for l in &lines {
            assert!(
                l.chars().count() <= usize::from(HELP_WIDTH) - 4,
                "too wide: {l}"
            );
        }
        // The panel sections follow the global one in order.
        let pos = |m: Msg| lines.iter().position(|l| l == tr(m)).unwrap();
        assert!(pos(Msg::HelpGlobal) < pos(Msg::FilesTitle));
        assert!(pos(Msg::FilesTitle) < pos(Msg::DbTreeTitle));
        assert!(pos(Msg::DbTreeTitle) < pos(Msg::ResultTitleEmpty));
        assert!(pos(Msg::ResultTitleEmpty) < pos(Msg::OutputTitle));
        assert!(pos(Msg::OutputTitle) < pos(Msg::HelpNavigation));
    }

    #[test]
    fn help_scrolls_to_the_panel_sections_on_small_terminals() {
        init(Locale::PtBr);
        let area = Rect::new(0, 0, 80, 24);
        let theme = Theme::default();
        let draw = |m: &Modal| {
            let mut buf = Buffer::empty(area);
            ModalView {
                modal: m,
                connections: &[],
                theme: &theme,
            }
            .render(area, &mut buf);
            buf.content().iter().map(|c| c.symbol()).collect::<String>()
        };
        let last = tr(Msg::NavBottom);
        let mut m = Modal::Help {
            scroll: 0,
            vim: false,
        };
        assert!(!draw(&m).contains(last));
        assert!(help_max_scroll(area, false) > 0);
        assert_eq!(m.handle_key(key(KeyCode::Down), 0), ModalOutcome::Stay);
        assert_eq!(
            m,
            Modal::Help {
                scroll: 1,
                vim: false
            }
        );
        m.handle_key(key(KeyCode::End), 0);
        assert!(draw(&m).contains(last));
        m.handle_key(key(KeyCode::Home), 0);
        assert_eq!(
            m,
            Modal::Help {
                scroll: 0,
                vim: false
            }
        );
        assert!(draw(&m).contains(tr(Msg::HelpGlobal)));
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Close);
        // A tall frame shows everything: nothing to scroll.
        assert_eq!(help_max_scroll(Rect::new(0, 0, 100, 90), false), 0);
    }

    #[test]
    fn text_view_scroll_wrap_copy() {
        init(Locale::PtBr);
        let text = (0..100)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut m = Modal::TextView(TextViewState::new("T", text.clone()));
        let drawn = render(&m, &[]);
        assert!(drawn.contains("line 0") && !drawn.contains("line 99"));
        assert!(drawn.contains(tr(Msg::TextViewHint)));
        let Modal::TextView(st) = &m else { panic!() };
        let h = st.view.get().1;
        assert!(h > 0 && h < 100);
        m.handle_key(key(KeyCode::End), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.scroll, 100 - h);
        assert!(render(&m, &[]).contains("line 99"));
        // Up works from the real end, not from "infinity".
        m.handle_key(key(KeyCode::Up), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.scroll, 100 - h - 1);
        m.handle_key(key(KeyCode::Home), 0);
        m.handle_key(key(KeyCode::PageDown), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.scroll, h - 1);
        // Wrap toggles; sideways scrolling only without it.
        m.handle_key(key(KeyCode::Right), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert!(st.wrap && st.hscroll == 0);
        m.handle_key(key(KeyCode::Char('w')), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert!(!st.wrap);
        assert_eq!(
            m.handle_key(key(KeyCode::Char('y')), 0),
            ModalOutcome::Copy(text)
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
        assert_eq!(
            m.handle_key(key(KeyCode::Char('q')), 0),
            ModalOutcome::Close
        );
    }

    #[test]
    fn text_view_sanitizes_and_scrolls_sideways() {
        init(Locale::PtBr);
        let lines = |text: &str, wrap| {
            let v = ViewLines::build(text, wrap);
            (0..v.len())
                .map(|i| v.line(i).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(lines("a\tb\r\nc\u{7}d", None), ["a    b", "c d"]);
        assert_eq!(lines("abcdef", Some(4)), ["abcd", "ef"]);
        assert_eq!(lines("", Some(4)), [""]);
        assert_eq!(cols_window("abcdef", 2, 3), "cde");
        assert_eq!(cols_window("a界b", 2, 5), " b");
        assert_eq!(cols_window("ab界", 0, 3), "ab ");
        let mut m = Modal::TextView(TextViewState::new("T", "x".repeat(300)));
        m.handle_key(key(KeyCode::Char('w')), 0);
        render(&m, &[]);
        m.handle_key(key(KeyCode::Right), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.hscroll, 4);
        m.handle_key(key(KeyCode::Left), 0);
        m.handle_key(key(KeyCode::Left), 0);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.hscroll, 0);
    }

    #[test]
    fn text_view_huge_value_wraps_once_and_scrolls_past_u16() {
        init(Locale::PtBr);
        let text = (0..200_000)
            .map(|i| format!("row {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut m = Modal::TextView(TextViewState::new("T", text));
        render(&m, &[]);
        m.handle_key(key(KeyCode::End), 0);
        let drawn = render(&m, &[]);
        assert!(drawn.contains("row 199999"), "End shows the real last line");
        let Modal::TextView(st) = &m else { panic!() };
        assert!(st.scroll > usize::from(u16::MAX));
        // Two draws, a key and the cursor query share one wrap pass.
        assert_eq!(st.wraps.get(), 1);
        m.handle_key(key(KeyCode::Up), 0);
        render(&m, &[]);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.wraps.get(), 1);
        // Toggling wrap is a new layout: one more pass, then cached again.
        m.handle_key(key(KeyCode::Char('w')), 0);
        render(&m, &[]);
        render(&m, &[]);
        let Modal::TextView(st) = &m else { panic!() };
        assert_eq!(st.wraps.get(), 2);
    }

    #[test]
    fn text_view_scrolls_sideways_past_u16_without_wrap() {
        init(Locale::PtBr);
        let text = format!("{}TAIL", "x".repeat(100_000));
        let mut m = Modal::TextView(TextViewState::new("T", text));
        m.handle_key(key(KeyCode::Char('w')), 0);
        render(&m, &[]);
        if let Modal::TextView(st) = &mut m {
            st.hscroll = usize::MAX;
        }
        m.handle_key(key(KeyCode::Right), 0);
        let drawn = render(&m, &[]);
        assert!(drawn.contains("xTAIL"));
        let Modal::TextView(st) = &m else { panic!() };
        assert!(st.hscroll > usize::from(u16::MAX));
    }

    fn hop(via: Option<&str>) -> HopLabel {
        HopLabel {
            user: "srvmgf".into(),
            host: "177.128.224.191".into(),
            port: 22222,
            via: via.map(str::to_owned),
        }
    }

    fn host_key_modal(via: Option<&str>, save_to: &str) -> Modal {
        Modal::SshHostKey {
            prompt_id: 1,
            hop: hop(via),
            name: "[177.128.224.191]:22222".into(),
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s".into(),
            save_to: PathBuf::from(save_to),
        }
    }

    fn screen_text(term: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn ssh_host_key_only_y_trusts() {
        init(Locale::PtBr);
        let mut m = host_key_modal(None, "/h/.ssh/known_hosts");
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        assert_eq!(
            m.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL), 0),
            ModalOutcome::Stay
        );
        assert_eq!(m.handle_key(key(KeyCode::Char('x')), 0), ModalOutcome::Stay);
        assert_eq!(
            m.handle_key(key(KeyCode::Char('y')), 0),
            ModalOutcome::SshTrust
        );
        assert_eq!(
            m.handle_key(key(KeyCode::Char('n')), 0),
            ModalOutcome::SshDecline
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::SshDecline);
    }

    #[test]
    fn ssh_host_key_dialog_80x24() {
        init(Locale::PtBr);
        let m = host_key_modal(Some("bastion1"), "/home/srvmgf/.ssh/known_hosts");
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(text.contains(tr(Msg::SshHostKeyTitle)), "{text}");
        assert!(text.contains("via bastion1"), "{text}");
        assert!(text.contains(tr(Msg::SshHostKeyHint)), "{text}");
        insta::assert_snapshot!("ssh_host_key_80x24", term.backend());
        // `UserKnownHostsFile none`: says the key will not be written.
        let m = host_key_modal(None, "");
        let text = screen_text(&render_term(&m, 80, 24));
        assert!(text.contains(tr(Msg::SshHostKeyNoFile)), "{text}");
        assert!(!text.contains("via "), "{text}");
        // A long path keeps its end.
        let long = format!("/{}/known_hosts", "d".repeat(100));
        let text = screen_text(&render_term(&host_key_modal(None, &long), 80, 24));
        assert!(text.contains("…dddd"), "{text}");
        assert!(text.contains("d/known_hosts │"), "{text}");
    }

    fn kbd_modal() -> Modal {
        Modal::SshPrompt {
            prompt_id: 2,
            title: "Two-factor login".into(),
            instruction: "Answer both questions.".into(),
            fields: vec![
                ("Login:".into(), true, PasswordInput::default()),
                ("Verification code:".into(), false, PasswordInput::default()),
            ],
            focus: 0,
            retry: true,
        }
    }

    fn ssh_fields(m: &Modal) -> Vec<String> {
        let Modal::SshPrompt { fields, .. } = m else {
            panic!("{m:?}")
        };
        fields
            .iter()
            .map(|(_, _, input)| input.0.expose().to_owned())
            .collect()
    }

    #[test]
    fn ssh_prompt_keys_and_paste() {
        init(Locale::PtBr);
        let mut m = kbd_modal();
        type_in(&mut m, "ana");
        assert_eq!(m.handle_key(key(KeyCode::Tab), 0), ModalOutcome::Stay);
        type_in(&mut m, "1234");
        m.handle_key(key(KeyCode::Backspace), 0);
        m.paste("9\n");
        assert_eq!(ssh_fields(&m), ["ana", "1239"]);
        // Tab wraps around, BackTab goes back.
        m.handle_key(key(KeyCode::Tab), 0);
        type_in(&mut m, "!");
        m.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), 0);
        type_in(&mut m, "0");
        assert_eq!(ssh_fields(&m), ["ana!", "12390"]);
        assert!(!format!("{m:?}").contains("12390"), "Debug never shows it");
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::SshSubmit
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::SshDecline);
    }

    #[test]
    fn ssh_prompt_dialog_80x24() {
        init(Locale::PtBr);
        let mut m = kbd_modal();
        type_in(&mut m, "ana");
        m.handle_key(key(KeyCode::Tab), 0);
        type_in(&mut m, "123456");
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(text.contains("Login:             ana"), "{text}");
        assert!(text.contains("Verification code: ••••••"), "{text}");
        assert!(!text.contains("123456"), "{text}");
        assert!(text.contains(tr(Msg::SshAnswerRefused)), "{text}");
        assert!(text.contains(tr(Msg::SshPromptFieldsHint)), "{text}");
        // The cursor sits after the focused field's dots.
        let area = Rect::new(0, 0, 80, 24);
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        let (x, y) = v.cursor(area).expect("cursor");
        let buf = term.backend().buffer();
        assert_eq!(buf[(x - 1, y)].symbol(), "•");
        assert_eq!(buf[(x, y)].symbol(), " ");
        insta::assert_snapshot!("ssh_prompt_80x24", term.backend());
    }

    #[test]
    fn ssh_passphrase_scrolls_past_width() {
        init(Locale::PtBr);
        let mut m = Modal::SshPrompt {
            prompt_id: 3,
            title: "Passphrase de /k/id".into(),
            instruction: String::new(),
            fields: vec![("Passphrase:".into(), false, PasswordInput::default())],
            focus: 0,
            retry: false,
        };
        type_in(&mut m, &"x".repeat(100));
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(text.contains("Passphrase: …••"), "{text}");
        assert!(text.contains(tr(Msg::SshPromptHint)), "{text}");
        let area = Rect::new(0, 0, 80, 24);
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
        };
        let r = v.rect(area);
        let (x, y) = v.cursor(area).expect("cursor");
        assert!(x < r.x + r.width - 2, "cursor {x} past the field of {r:?}");
        assert_eq!(term.backend().buffer()[(x - 1, y)].symbol(), "•");
    }
}
