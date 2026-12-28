//! Modal dialogs: confirmation, text prompt, connection form and picker,
//! help, and the questions of SSH logins.
//!
//! A modal only edits its own state and reports what the user decided through
//! [`ModalOutcome`]; the app performs the action.

use std::cell::{Cell, Ref, RefCell};
use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Widget, Wrap};

use crate::ai::agent::ConversationId;
use crate::app::keys::{
    Action, Bindings, Keymaps, PanelScope, Scope, COMPLETION_HELP, GRID_VIM_HELP,
};
use crate::app::nav::NAV_HELP;
use crate::app::tx::{AfterTx, TxTarget};
use crate::config::connections::{display_order, sections, ConnectionConfig};
use crate::config::settings::{ProviderKind, ProviderSettings};
use crate::db::mongo::barrier::OpClass;
use crate::db::worker::RunKind;
use crate::export::job::{ExportRequest, ExportScope};
use crate::export::{ExportOptions, Format};
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::secrets::Secret;
use crate::sql::safety::DestructiveReason;
use crate::sql::Dialect;
use crate::ssh::HopLabel;
use crate::ui::button_bar::{Button, ButtonBar, ButtonId, Tone};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::theme::{engine_color, Theme};

mod ai_models;
mod confirm_op;
mod connection_form;
mod form_docker;
mod form_ssh;
mod params;
mod run_part;
mod ssh;

pub use ai_models::{AiModelsState, CatalogState, ModelRow};
use ai_models::{AI_MODELS_HEIGHT, AI_MODELS_WIDTH};
pub use confirm_op::{AgentOp, OpNotes, OpWait, CONFIRM_OP_GRACE, CONFIRM_OP_Y_GRACE};
use connection_form::{
    form_cursor, form_field_rows, form_height, form_key, form_view, list_rows, FORM_WIDTH,
};
pub use connection_form::{ConnectionFormState, FormField, TestState};
pub use form_docker::DockerScan;
pub use form_ssh::SshPreview;
pub use params::ParamsState;
use params::PARAMS_WIDTH;
use run_part::RUN_PART_WIDTH;
pub use run_part::{RunPartItem, RunPartState};
use ssh::{
    host_key_lines, ssh_field_shown, ssh_label_width, ssh_prompt_layout, ssh_prompt_lines,
    HostKeyView, SSH_WIDTH,
};

/// What a [`Modal::AiConfirm`] says of the database it names: nothing ran yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiBack {
    /// The session is no longer where the last yes was for.
    Moved,
    /// The server did not say where the session is.
    Unread,
}

/// Why the agent's statement needs the user's consent
/// ([`Modal::AiConfirm`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiConfirmKind {
    /// It commits the open transaction at once (MySQL/MariaDB).
    ImplicitCommit,
    /// It is destructive, on a production connection.
    Destructive(DestructiveReason),
    /// An operation of its MongoDB script waits to be told whether it may
    /// run.
    MongoOp {
        /// What the operation does.
        class: OpClass,
        /// It runs outside the agent's transaction, where no rollback undoes
        /// it.
        leaves_tx: bool,
    },
}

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
        /// What the run does.
        kind: RunKind,
        /// The statements the production or the ANALYZE confirmation
        /// already accepted for this run (the run asks no second time for
        /// exactly these).
        confirmed: Option<Vec<String>>,
        /// The values of the run's parameters, already typed.
        params: Option<crate::sql::params::BoundParams>,
        /// The part of the statement chosen to run (text and byte offset).
        part: Option<(String, usize)>,
    },
    /// Run tab `u64` although it holds destructive statements (the
    /// [`Modal::ConfirmDestructive`] accepted).
    RunDestructive(u64),
    /// Explain and analyze tab `u64` although it holds statements that
    /// write (the [`Modal::ConfirmAnalyze`] accepted).
    RunAnalyze(u64),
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
    ConnectionForm(Box<ConnectionFormState>),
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
        /// Whose transaction: the tab's editor's or its agent's.
        target: TxTarget,
        /// What waits for the transaction to end.
        then: AfterTx,
    },
    /// The AI agent of question `conv` wants to run `sql`, which needs the
    /// user's consent (design §5.3): `Enter` runs it, `Esc` declines (the
    /// agent is told). The agent waits meanwhile. About an operation of its
    /// MongoDB script ([`AiConfirmKind::MongoOp`]) it takes the keys of
    /// [`Modal::ConfirmOp`] instead, by the same rules.
    AiConfirm {
        /// The question whose tool call waits.
        conv: ConversationId,
        /// Why it asks.
        kind: AiConfirmKind,
        /// The connection it would run on (`name` or `name/database`).
        connection: String,
        /// Why the database is not the one of the last question, or not known.
        back: Option<AiBack>,
        /// The statement; on MongoDB, the operation as it will be sent, all
        /// of it.
        sql: String,
        /// The question of the script, with [`AiConfirmKind::MongoOp`].
        op: Option<AgentOp>,
    },
    /// Asks for the AI provider's API key. `Enter` saves it (in the
    /// keyring), `Ctrl+D` deletes the saved one, `Esc` closes.
    AiKey {
        /// The provider the key is for.
        provider: ProviderKind,
        /// The key typed so far; drawn as one `•` per character.
        input: PasswordInput,
        /// The provider's environment variable is set, so it rules over the
        /// saved key.
        from_env: bool,
        /// Why the last `Enter` did nothing, if it did.
        error: Option<String>,
    },
    /// The AI models to choose from; the letters typed search.
    AiModels(AiModelsState),
    /// The first-use notice of the AI agent for tab `conv_tab`'s connection:
    /// `Enter` accepts (and sends the question that waits), `Esc` drops
    /// the question.
    AiNotice {
        /// The editor tab whose question waits.
        conv_tab: u64,
        /// The provider asked.
        cfg: Box<ProviderSettings>,
        /// Whether its Ollama server passes the data on to a cloud.
        cloud: bool,
        /// The provider's label (who receives the data).
        provider_label: String,
    },
    /// The run of tab `tab`, on a production connection, holds destructive
    /// statements (plan decision 9): `Enter` runs the whole run, `Esc`
    /// runs nothing.
    ConfirmDestructive {
        /// Id of the tab.
        tab: u64,
        /// Each destructive statement: its start (see
        /// [`statement_start`]) and why it is destructive. All of them;
        /// the dialog shows the first [`CONFIRM_SHOWN`].
        items: Vec<(String, DestructiveReason)>,
    },
    /// The script of tab `tab`, on a production connection, waits to be
    /// told whether an operation may run. `y` runs it; `n` or `Esc` stops
    /// the script there; `Enter` does nothing. It opens by itself, so the
    /// letters count only after a silence ([`CONFIRM_OP_GRACE`]), and `y`
    /// only a while after the last one ([`CONFIRM_OP_Y_GRACE`]). Made by
    /// [`Modal::confirm_op`].
    ConfirmOp {
        /// Id of the tab.
        tab: u64,
        /// The question this dialog answers.
        question: u64,
        /// The name of the connection the script runs on, for the title.
        connection: String,
        /// The call as it will be sent. All of it is shown, wrapped, and
        /// scrolled when the screen is too short.
        detail: String,
        /// What the operation does.
        class: OpClass,
        /// What else the dialog says of it.
        notes: OpNotes,
        /// When it takes an answer.
        wait: OpWait,
    },
    /// The EXPLAIN ANALYZE of tab `tab` holds statements that write
    /// (design §6.4): they really run and are undone afterwards. `Enter`
    /// explains the whole run, `Esc` sends nothing.
    ConfirmAnalyze {
        /// Id of the tab.
        tab: u64,
        /// The start (see [`statement_start`]) of each statement that
        /// writes. All of them; the dialog shows the first
        /// [`CONFIRM_SHOWN`].
        items: Vec<String>,
        /// The connection is a production one (the dialog says so).
        production: bool,
        /// The connection is MySQL or MariaDB, where the rollback does not
        /// undo non-transactional tables (the dialog says so).
        mysql: bool,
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
    /// The values of the query parameters of a run (`${id}`, `:name`,
    /// `$1`, `?`…), asked before it runs: `Enter` runs with them, `Tab`
    /// moves between the fields, `Esc` runs nothing.
    Params(ParamsState),
    /// Which part of the statement under the cursor to run: a subquery,
    /// a CTE body or the whole statement. `Enter` runs the highlighted
    /// one, `Esc` runs nothing.
    RunPart(RunPartState),
}

/// How many statements the [`Modal::ConfirmDestructive`] and the
/// [`Modal::ConfirmAnalyze`] list; a last line says how many more there
/// are.
pub const CONFIRM_SHOWN: usize = 10;

/// Characters of a statement the [`Modal::ConfirmDestructive`] shows.
const STATEMENT_START_CHARS: usize = 60;

/// Width of the [`Modal::ConfirmDestructive`] and the
/// [`Modal::ConfirmAnalyze`] (the minimum terminal width).
const CONFIRM_WIDTH: u16 = 80;

/// The start of `sql` as the [`Modal::ConfirmDestructive`] shows it: past
/// the comments before the statement (lexed with `dialect`), on one line
/// (each run of whitespace, line breaks included, becomes one space), cut
/// to its first 60 characters, with `…` when cut.
pub fn statement_start(sql: &str, dialect: Dialect) -> String {
    let from = crate::lang::tokenize(sql, crate::lang::Language::Sql(dialect))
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
        .take(CONFIRM_SHOWN)
        .map(|(start, reason)| {
            Line::from(vec![
                Span::styled(start.clone(), Style::default().fg(t.text)),
                Span::styled(" — ", Style::default().fg(t.dim)),
                Span::styled(tr(reason.msg()), Style::default().fg(t.warning)),
            ])
        })
        .collect();
    out.extend(more_line(items.len(), t));
    out
}

/// The last line of a list of `n` statements of which only the first
/// [`CONFIRM_SHOWN`] are shown: how many more there are.
fn more_line(n: usize, t: &Theme) -> Option<Line<'static>> {
    (n > CONFIRM_SHOWN).then(|| {
        Line::styled(
            crate::i18n::trf(Msg::DestructiveMore, &[("n", &(n - CONFIRM_SHOWN))]),
            Style::default().fg(t.dim),
        )
    })
}

/// The lines of the [`Modal::ConfirmAnalyze`]: the production mark, what
/// happens, the statements that write and, on MySQL and MariaDB, what the
/// rollback does not undo.
fn analyze_lines(items: &[String], production: bool, mysql: bool, t: &Theme) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if production {
        out.push(Line::styled(
            format!("● {}", tr(Msg::ProductionTitle)),
            Style::default()
                .fg(t.production)
                .add_modifier(Modifier::BOLD),
        ));
    }
    out.push(Line::styled(
        tr(Msg::AnalyzeConfirm),
        Style::default().fg(t.text),
    ));
    out.extend(
        items
            .iter()
            .take(CONFIRM_SHOWN)
            .map(|start| Line::styled(format!("  {start}"), Style::default().fg(t.text))),
    );
    out.extend(more_line(items.len(), t));
    if mysql {
        out.push(Line::styled(
            tr(Msg::AnalyzeNonTransactional),
            Style::default().fg(t.warning),
        ));
    }
    out
}

/// Rows `lines` take once wrapped at `width` columns.
fn wrapped_rows(lines: &[Line], width: u16) -> u16 {
    lines
        .iter()
        .map(|l| {
            let cols = u16::try_from(l.width()).unwrap_or(u16::MAX);
            cols.div_ceil(width.max(1)).max(1)
        })
        .fold(0, u16::saturating_add)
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
    /// The rows are MongoDB documents ([`ExportOptions::documents`]).
    pub documents: bool,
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
            documents: req.options.documents,
            connecting: Some(id),
        }
    }

    /// A dialog on the format field, exporting the loaded rows to
    /// `~/{stem}.{extension}`; `documents`: the rows are MongoDB documents
    /// ([`ExportOptions::documents`]).
    pub fn new(
        format: Format,
        stem: &str,
        can_export_all: bool,
        table: String,
        headers: bool,
        dialect: Dialect,
        documents: bool,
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
            documents,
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
                documents: self.documents,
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

/// A clickable field of a dialog: what a click on it picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldHit {
    /// Focuses a field of the connection form.
    Form(FormField),
    /// Focuses a field of the export dialog.
    Export(ExportField),
    /// Picks the export format.
    ExportFormat(Format),
    /// Picks which rows to export.
    ExportScope(ExportScope),
    /// Toggles the export's header row.
    ExportHeaders,
    /// Picks the format of "Copy as…".
    CopyFormat(Format),
    /// Toggles the header row of "Copy as…".
    CopyHeaders,
}

/// The format `forward` (or back) of `format`, wrapping around.
fn next_format(format: Format, forward: bool) -> Format {
    let all = Format::ALL;
    let i = all.iter().position(|f| *f == format).unwrap_or(0);
    all[if forward {
        (i + 1) % all.len()
    } else {
        (i + all.len() - 1) % all.len()
    }]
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
        self.format = next_format(self.format, forward);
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
    /// The language of the tab it opened on: an action of another one is not
    /// listed ([`Action::is_for`]).
    lang: Language,
}

impl Default for PaletteState {
    fn default() -> Self {
        Self::new()
    }
}

impl PaletteState {
    /// An empty palette on a tab with no connection.
    pub fn new() -> Self {
        Self::on(Language::GENERIC)
    }

    /// An empty palette on a tab whose language is `lang`, listing every action for it.
    pub fn on(lang: Language) -> Self {
        let mut p = PaletteState {
            query: String::new(),
            selected: 0,
            matches: Vec::new(),
            lang,
        };
        p.refresh();
        p
    }

    /// Recomputes `matches` for the current query and resets the selection.
    pub fn refresh(&mut self) {
        let actions: Vec<Action> = Action::ALL
            .iter()
            .copied()
            .filter(|a| *a != Action::CommandPalette && a.is_for(self.lang))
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
    /// Run the statement of the [`Modal::AiConfirm`] (the app takes it
    /// from the dialog, still open).
    AiApprove,
    /// Save the key typed in the [`Modal::AiKey`] (the app takes it from
    /// the dialog, still open).
    AiKeySave,
    /// Delete the saved API key ([`Modal::AiKey`]).
    AiKeyDelete,
    /// Use the model highlighted in the [`Modal::AiModels`] (the app takes
    /// it from the dialog).
    AiModelPicked,
    /// Accept the [`Modal::AiNotice`] (the app takes it from the dialog).
    AiNoticeAccept,
    /// Whether the operation of the [`Modal::ConfirmOp`] (or of the agent's
    /// [`Modal::AiConfirm`]) may run (the app
    /// answers its question and closes it).
    OpAnswer(bool),
    /// Trust the host key of the [`Modal::SshHostKey`] (the app answers
    /// its question and closes it).
    SshTrust,
    /// Send the answers typed in the [`Modal::SshPrompt`] (the app takes
    /// them from the dialog).
    SshSubmit,
    /// Decline the question of the SSH dialog.
    SshDecline,
    /// Run with the values typed in the [`Modal::Params`] (the app takes
    /// them from the dialog).
    RunWithParams,
    /// Run the part highlighted in the [`Modal::RunPart`] (the app takes
    /// it from the dialog).
    RunPart,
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

/// A line of the connection picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerLine {
    /// A group's name.
    Header(String),
    /// A connection, by its position in [`display_order`].
    Conn(usize),
}

/// The lines of the connection picker: the connections in display order,
/// each group's under its name. Without groups, no headers.
pub fn picker_lines(conns: &[ConnectionConfig]) -> Vec<PickerLine> {
    let mut out = Vec::new();
    let mut pos = 0;
    for section in sections(conns) {
        if let Some(name) = section.name {
            out.push(PickerLine::Header(name));
        }
        for _ in section.members {
            out.push(PickerLine::Conn(pos));
            pos += 1;
        }
    }
    out
}

/// The line of the connection at display position `pos`.
fn picker_line_of(conns: &[ConnectionConfig], pos: usize) -> usize {
    picker_lines(conns)
        .iter()
        .position(|l| *l == PickerLine::Conn(pos))
        .unwrap_or(pos)
}

impl Modal {
    /// Highlights the list row `i` (a click); `false` when the dialog has
    /// no such row.
    pub fn select_item(&mut self, i: usize, conn_count: usize) -> bool {
        match self {
            Modal::ConnectionPicker { selected } if i < conn_count => *selected = i,
            Modal::DatabasePicker {
                items: Some(v),
                selected,
                ..
            } if i < v.len() => *selected = i,
            Modal::Palette(p) if i < p.matches.len() => p.selected = i,
            Modal::RunPart(st) if i < st.items.len() => st.selected = i,
            Modal::AiModels(st) if i < st.len() => st.select(i),
            Modal::ConnectionForm(f) if f.docker_picker.is_some() && i < f.docker.list().len() => {
                f.docker_picker = Some(i);
                f.error = None;
            }
            _ => return false,
        }
        true
    }

    /// Applies a click on the field `hit` of the open dialog, the way the
    /// dialog's keys would (`false` when it is not that dialog's, or when
    /// the option is unavailable).
    pub fn click_field(&mut self, hit: FieldHit) -> bool {
        match (self, hit) {
            (Modal::ConnectionForm(f), FieldHit::Form(field)) if f.fields().contains(&field) => {
                f.focus(field);
            }
            (Modal::Export(st), _) if st.connecting.is_some() => return false,
            (Modal::Export(st), FieldHit::Export(field)) if st.fields().contains(&field) => {
                st.field = field;
            }
            (Modal::Export(st), FieldHit::ExportFormat(format)) => {
                st.field = ExportField::Format;
                // The same steps as `→`, so an untouched path follows.
                for _ in 0..Format::ALL.len() {
                    if st.format == format {
                        break;
                    }
                    st.step_format(true);
                }
            }
            (Modal::Export(st), FieldHit::ExportScope(scope)) if st.can_export_all => {
                st.field = ExportField::Scope;
                st.scope = scope;
            }
            (Modal::Export(st), FieldHit::ExportHeaders) => {
                st.field = ExportField::Headers;
                st.headers = !st.headers;
            }
            (Modal::CopyAs(st), FieldHit::CopyFormat(format)) => st.format = format,
            (Modal::CopyAs(st), FieldHit::CopyHeaders) => st.headers = !st.headers,
            _ => return false,
        }
        true
    }

    /// Handles a key pressed now; `conn_count` is the number of saved
    /// connections.
    pub fn handle_key(&mut self, key: KeyEvent, conn_count: usize) -> ModalOutcome {
        self.handle_key_at(key, conn_count, Instant::now())
    }

    /// [`Modal::handle_key`] of a key pressed at `now`.
    pub fn handle_key_at(
        &mut self,
        key: KeyEvent,
        conn_count: usize,
        now: Instant,
    ) -> ModalOutcome {
        if key.kind == KeyEventKind::Release {
            return ModalOutcome::Stay;
        }
        if let Some(outcome) = self.ssh_key(&key) {
            return outcome;
        }
        if let Some(outcome) = self.params_key(&key) {
            return outcome;
        }
        if let Some(outcome) = self.confirm_op_key(&key, now) {
            return outcome;
        }
        if key.code == KeyCode::Esc {
            // Esc during a test stops the test and keeps the form.
            if let Modal::ConnectionForm(f) = self {
                if f.docker_picker.is_some() {
                    // Back to the form, as it was.
                    f.docker_picker = None;
                    f.error = None;
                    return ModalOutcome::Stay;
                }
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
            Modal::ConfirmAnalyze { tab, .. } => match key.code {
                KeyCode::Enter => ModalOutcome::Confirmed(ModalAction::RunAnalyze(*tab)),
                _ => ModalOutcome::Stay,
            },
            Modal::AiConfirm { .. } => match key.code {
                KeyCode::Enter => ModalOutcome::AiApprove,
                _ => ModalOutcome::Stay,
            },
            Modal::AiNotice { .. } => match key.code {
                KeyCode::Enter => ModalOutcome::AiNoticeAccept,
                _ => ModalOutcome::Stay,
            },
            Modal::AiKey { input, error, .. } => match key.code {
                KeyCode::Enter => ModalOutcome::AiKeySave,
                KeyCode::Char('d' | 'D') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    ModalOutcome::AiKeyDelete
                }
                KeyCode::Backspace => {
                    input.pop();
                    *error = None;
                    ModalOutcome::Stay
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    input.push(c);
                    *error = None;
                    ModalOutcome::Stay
                }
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
                    // The Help keys close it too; the app checks them first
                    // (they are remappable).
                    KeyCode::Enter => return ModalOutcome::Close,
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
            // Handled by `params_key`.
            Modal::Params(_) => ModalOutcome::Stay,
            // Handled by `confirm_op_key`.
            Modal::ConfirmOp { .. } => ModalOutcome::Stay,
            Modal::RunPart(st) => st.handle_key(&key),
            Modal::AiModels(st) => st.handle_key(&key),
        }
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
            Modal::AiModels(st) => st.paste(text),
            Modal::ConnectionForm(form) => form.paste(text),
            Modal::Export(st) => st.paste(text),
            Modal::Password { input, .. } | Modal::AiKey { input, .. } => {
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
            Modal::Params(st) => st.paste(text),
            _ => {}
        }
    }
}

/// Widget drawing a modal centered over `area`.
pub struct ModalView<'a> {
    /// The modal to draw.
    pub modal: &'a Modal,
    /// Saved connections (for the picker).
    pub connections: &'a [ConnectionConfig],
    /// Colors.
    pub theme: &'a Theme,
    /// The key bindings (the help and the palette show their keys).
    pub bindings: &'a Bindings,
    /// Draw clickable buttons on the bottom border (in place of the hint)
    /// and a close mark on the top one.
    pub buttons: bool,
    /// The icon set (the connection form's engines and origin).
    pub icons: IconSet,
}

/// A button of a dialog: it does what its key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogButton {
    /// Its text.
    pub label: Msg,
    /// The key it simulates.
    pub key: KeyEvent,
    /// The key as the hint shows it.
    pub key_text: &'static str,
    /// Its color.
    pub tone: Tone,
}

impl DialogButton {
    fn new(label: Msg, code: KeyCode, mods: KeyModifiers, key_text: &'static str) -> Self {
        Self {
            label,
            key: KeyEvent::new(code, mods),
            key_text,
            tone: Tone::Normal,
        }
    }

    fn enter(label: Msg) -> Self {
        Self::new(label, KeyCode::Enter, KeyModifiers::NONE, "Enter")
    }

    fn esc(label: Msg) -> Self {
        Self::new(label, KeyCode::Esc, KeyModifiers::NONE, "Esc")
    }

    fn ctrl(label: Msg, c: char, key_text: &'static str) -> Self {
        Self::new(label, KeyCode::Char(c), KeyModifiers::CONTROL, key_text)
    }

    /// A plain character key, shown as itself.
    fn ch(label: Msg, c: char, key_text: &'static str) -> Self {
        Self::new(label, KeyCode::Char(c), KeyModifiers::NONE, key_text)
    }

    fn danger(mut self) -> Self {
        self.tone = Tone::Danger;
        self
    }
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
    /// The buttons of the dialog, in order (the first is `Enter`'s).
    pub fn buttons(&self) -> Vec<DialogButton> {
        use DialogButton as B;
        let cancel = || B::esc(Msg::BtnCancel);
        match self.modal {
            Modal::Confirm { on_yes, .. } => {
                let danger = matches!(
                    on_yes,
                    ModalAction::DeleteFile(_)
                        | ModalAction::DeleteConnection(_)
                        | ModalAction::AbortTx(_)
                        | ModalAction::RunAbortingTx { .. }
                );
                let yes = B::enter(Msg::BtnConfirm);
                vec![if danger { yes.danger() } else { yes }, cancel()]
            }
            Modal::ConfirmAnalyze { .. } | Modal::AiNotice { .. } => {
                vec![B::enter(Msg::BtnConfirm), cancel()]
            }
            Modal::ConfirmDestructive { .. } => {
                vec![B::enter(Msg::BtnRunAnyway).danger(), cancel()]
            }
            Modal::ConfirmOp { .. } => vec![
                B::ch(Msg::BtnRunAnyway, 'y', "y").danger(),
                B::ch(Msg::BtnRefuse, 'n', "n"),
            ],
            Modal::AiConfirm { op: Some(_), .. } => vec![
                B::ch(Msg::BtnAllow, 'y', "y").danger(),
                B::ch(Msg::BtnDeny, 'n', "n"),
            ],
            Modal::AiConfirm { .. } => vec![B::enter(Msg::BtnAllow), B::esc(Msg::BtnDeny)],
            Modal::Prompt { .. } => vec![B::enter(Msg::BtnOk), cancel()],
            Modal::ConnectionForm(f) if f.docker_picker.is_some() => {
                vec![B::enter(Msg::BtnChoose), B::esc(Msg::BtnBack)]
            }
            Modal::ConnectionForm(_) => vec![
                B::enter(Msg::BtnSave),
                B::ctrl(Msg::BtnTestConnection, 't', "Ctrl+T"),
                cancel(),
            ],
            Modal::Password { .. } => vec![B::enter(Msg::BtnConnect), cancel()],
            Modal::TxClose { .. } => vec![
                B::ch(Msg::BtnCommit, 'C', "C"),
                B::ch(Msg::BtnRollback, 'R', "R").danger(),
                cancel(),
            ],
            Modal::ConnectionPicker { .. } => vec![
                B::enter(Msg::BtnChoose),
                B::ch(Msg::BtnNew, 'a', "a"),
                cancel(),
            ],
            Modal::DatabasePicker { .. } => {
                vec![B::enter(Msg::BtnChoose), B::esc(Msg::BtnBack)]
            }
            Modal::AiModels(_) => vec![B::enter(Msg::BtnChoose), cancel()],
            Modal::CopyAs(_) => vec![B::enter(Msg::BtnCopy), cancel()],
            Modal::Export(st) if st.connecting.is_some() => vec![cancel()],
            Modal::Export(_) => vec![B::enter(Msg::BtnExport), cancel()],
            Modal::AiKey { .. } => vec![
                B::enter(Msg::BtnSave),
                B::ctrl(Msg::BtnDeleteKey, 'd', "Ctrl+D"),
                cancel(),
            ],
            Modal::SshHostKey { .. } => vec![
                B::ch(Msg::BtnTrust, 'y', "y"),
                B::ch(Msg::BtnRefuse, 'n', "n"),
            ],
            Modal::SshPrompt { .. } => vec![B::enter(Msg::BtnSend), cancel()],
            Modal::Params(_) | Modal::RunPart(_) => vec![B::enter(Msg::BtnRun), cancel()],
            Modal::TextView(_) => vec![
                B::ch(Msg::BtnCopy, 'y', "y"),
                B::ch(Msg::BtnWrap, 'w', "w"),
                B::esc(Msg::BtnClose),
            ],
            Modal::Palette(_) => vec![B::enter(Msg::BtnRun), B::esc(Msg::BtnClose)],
            Modal::Help { .. } => vec![B::esc(Msg::BtnClose)],
        }
    }

    /// The buttons as a bar's, for `fit`, drawing and hit rectangles.
    fn bar_buttons(&self) -> Vec<Button> {
        self.buttons()
            .into_iter()
            .map(|b| Button {
                // Only the index matters to a dialog.
                id: ButtonId::Action(Action::Help),
                label: tr(b.label).to_string(),
                icon: None,
                key: Some(b.key_text.to_string()),
                enabled: true,
                active: false,
                tone: b.tone,
                priority: 1,
            })
            .collect()
    }

    /// Marks on the borders of `rect`, near the right corners, that the
    /// contents go on above (`up`) and below (`down`).
    fn scroll_marks(&self, rect: Rect, buf: &mut Buffer, up: bool, down: bool) {
        // The close mark takes the cell two from the corner.
        let x = rect
            .right()
            .saturating_sub(if self.buttons { 5 } else { 3 });
        let mark = Style::default().fg(self.theme.accent);
        if up {
            buf[(x, rect.y)].set_symbol("▲").set_style(mark);
        }
        if down {
            buf[(x, rect.bottom().saturating_sub(1))]
                .set_symbol("▼")
                .set_style(mark);
        }
    }

    /// Where the bar starts (column, row) and how many columns it may take.
    fn bar_span(&self, area: Rect) -> (u16, u16, u16) {
        let rect = self.rect(area);
        (
            rect.x + 2,
            rect.bottom().saturating_sub(1),
            rect.width.saturating_sub(4),
        )
    }

    /// The rectangle of each button shown (index into [`Self::buttons`]);
    /// empty when the buttons are off.
    pub fn button_rects(&self, area: Rect) -> Vec<(usize, Rect)> {
        let rect = self.rect(area);
        if !self.buttons || rect.width < 4 || rect.height < 3 {
            return Vec::new();
        }
        let (x, y, max) = self.bar_span(area);
        let buttons = self.bar_buttons();
        let bar = ButtonBar {
            buttons: &buttons,
            theme: self.theme,
            panel: None,
        };
        bar.rects(x, y, max)
    }

    /// The close mark on the top border, two cells from the right corner;
    /// `None` when the buttons are off.
    pub fn close_rect(&self, area: Rect) -> Option<Rect> {
        let rect = self.rect(area);
        (self.buttons && rect.width >= 8 && rect.height >= 3)
            .then(|| Rect::new(rect.right().saturating_sub(3), rect.y, 1, 1))
    }

    /// The clickable fields of the dialog on screen, back to front: a field
    /// row first, then the options on it. Empty for a dialog without fields
    /// or while the export connects. They draw nothing of their own, so they
    /// exist whatever `buttons` says.
    pub fn field_rects(&self, area: Rect) -> Vec<(FieldHit, Rect)> {
        let rect = self.rect(area);
        if rect.width < 5 || rect.height < 3 {
            return Vec::new();
        }
        // Border, padding and border.
        let inner = Rect::new(rect.x + 2, rect.y + 1, rect.width - 4, rect.height - 2);
        // `width` cells at column `dx` of row `row` of the inside, clipped.
        let cell = |dx: u16, row: u16, width: u16| {
            Rect::new(
                inner.x.saturating_add(dx),
                inner.y.saturating_add(row),
                width,
                1,
            )
            .intersection(inner)
        };
        let mut out = Vec::new();
        match self.modal {
            Modal::ConnectionForm(f) => {
                let rows = form_field_rows(f, usize::from(inner.width), usize::from(inner.height));
                for (field, row) in rows {
                    let row = u16::try_from(row).unwrap_or(u16::MAX);
                    out.push((FieldHit::Form(field), cell(0, row, inner.width)));
                }
            }
            Modal::Export(st) if st.connecting.is_none() => {
                let vx = u16::try_from(export_label_width() + 2).unwrap_or(u16::MAX);
                for (row, field) in st.fields().into_iter().enumerate() {
                    let row = u16::try_from(row).unwrap_or(u16::MAX);
                    out.push((FieldHit::Export(field), cell(0, row, inner.width)));
                    match field {
                        ExportField::Format => {
                            let (prev, next) =
                                (next_format(st.format, false), next_format(st.format, true));
                            let text = text_cols(st.format.label());
                            out.push((FieldHit::ExportFormat(prev), cell(vx, row, 1)));
                            out.push((FieldHit::ExportFormat(next), cell(vx + 1, row, text + 3)));
                        }
                        ExportField::Scope => {
                            let (other, label) = match st.scope {
                                ExportScope::Loaded => (ExportScope::All, Msg::ExportScopeLoaded),
                                ExportScope::All => (ExportScope::Loaded, Msg::ExportScopeAll),
                            };
                            let width = text_cols(tr(label)) + 4;
                            out.push((FieldHit::ExportScope(other), cell(vx, row, width)));
                        }
                        ExportField::Headers => {
                            out.push((FieldHit::ExportHeaders, cell(vx, row, 3)));
                        }
                        ExportField::Path | ExportField::Table => {}
                    }
                }
            }
            Modal::CopyAs(st) => {
                // `Format: ◀ NAME ▶`
                let vx = text_cols(tr(Msg::CopyAsFormat)) + 2;
                let text = text_cols(st.format.label());
                out.push((
                    FieldHit::CopyFormat(next_format(st.format, false)),
                    cell(vx, 0, 1),
                ));
                out.push((
                    FieldHit::CopyFormat(next_format(st.format, true)),
                    cell(vx + 1, 0, text + 3),
                ));
                out.push((FieldHit::CopyHeaders, cell(0, 1, inner.width)));
            }
            _ => {}
        }
        out.retain(|(_, r)| r.width > 0 && r.height > 0);
        out
    }

    /// Rectangle the modal occupies within `area`.
    pub fn rect(&self, area: Rect) -> Rect {
        if let Some(op) = self.modal.asked_op() {
            return op.rect(area);
        }
        let (w, h) = match self.modal {
            Modal::Confirm { message, .. } => {
                // Border and padding take 4 columns; one blank row below.
                let lines = text_cols(message).div_ceil(56).clamp(1, 12);
                (60, lines + 3)
            }
            Modal::TxClose {
                tab_title, target, ..
            } => {
                let lines = text_cols(&tx_close_message(tab_title, *target))
                    .div_ceil(56)
                    .clamp(1, 12);
                (60, lines + 3)
            }
            Modal::AiConfirm {
                kind,
                connection,
                back,
                sql,
                ..
            } => {
                let inner = CONFIRM_WIDTH.min(area.width).saturating_sub(4);
                let lines = ai_confirm_lines(*kind, connection, *back, sql, self.theme);
                let rows = wrapped_rows(&lines, inner);
                (CONFIRM_WIDTH, rows.saturating_add(3))
            }
            Modal::ConfirmDestructive { items, .. } => {
                let inner = CONFIRM_WIDTH.min(area.width).saturating_sub(4);
                // Each line as it wraps; one blank row below.
                let rows = wrapped_rows(&destructive_lines(items, self.theme), inner);
                (CONFIRM_WIDTH, rows.saturating_add(3))
            }
            // Above.
            Modal::ConfirmOp { .. } => (CONFIRM_WIDTH, 3),
            Modal::ConfirmAnalyze {
                items,
                production,
                mysql,
                ..
            } => {
                let inner = CONFIRM_WIDTH.min(area.width).saturating_sub(4);
                let lines = analyze_lines(items, *production, *mysql, self.theme);
                (CONFIRM_WIDTH, wrapped_rows(&lines, inner).saturating_add(3))
            }
            Modal::Prompt { .. } => (60, 5),
            Modal::ConnectionForm(f) => (FORM_WIDTH, form_height(f)),
            Modal::ConnectionPicker { .. } => {
                let rows = picker_lines(self.connections).len().max(1);
                (
                    50,
                    u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(3),
                )
            }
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
            Modal::Help { vim, .. } => {
                (HELP_WIDTH, help_len(*vim, self.bindings).saturating_add(2))
            }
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
            Modal::AiModels(_) => (AI_MODELS_WIDTH, AI_MODELS_HEIGHT),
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
            Modal::AiKey {
                provider,
                input,
                from_env,
                error,
            } => {
                let inner = AI_KEY_WIDTH.min(area.width).saturating_sub(4);
                let rows = wrapped_rows(
                    &ai_key_lines(
                        *provider,
                        input,
                        *from_env,
                        error.as_deref(),
                        self.theme,
                        usize::from(inner),
                    ),
                    inner,
                );
                (AI_KEY_WIDTH, rows.saturating_add(2))
            }
            Modal::AiNotice {
                cfg,
                cloud,
                provider_label,
                ..
            } => {
                let inner = CONFIRM_WIDTH.min(area.width).saturating_sub(4);
                let rows = wrapped_rows(
                    &ai_notice_lines(cfg, *cloud, provider_label, self.theme),
                    inner,
                );
                (CONFIRM_WIDTH, rows.saturating_add(3))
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
            Modal::Params(st) => (
                PARAMS_WIDTH,
                u16::try_from(st.rows())
                    .unwrap_or(u16::MAX)
                    .saturating_add(2),
            ),
            Modal::RunPart(st) => (
                RUN_PART_WIDTH,
                u16::try_from(st.items.len())
                    .unwrap_or(u16::MAX)
                    .saturating_add(3),
            ),
        };
        centered(area, w, h)
    }

    /// The rows of the dialog's list (the palette's matches, the pickers'
    /// choices) that are on screen in `area`, as `(index in the list,
    /// rectangle)`; empty for a dialog without a list.
    pub fn items(&self, area: Rect) -> Vec<(usize, Rect)> {
        let rect = self.rect(area);
        if rect.width < 5 || rect.height < 3 {
            return Vec::new();
        }
        // Border, padding and border.
        let inner = Rect::new(rect.x + 2, rect.y + 1, rect.width - 4, rect.height - 2);
        let h = usize::from(inner.height);
        if let Modal::ConnectionPicker { selected } = self.modal {
            // Header lines sit between the connections: the same window as
            // the drawing, and only connection lines are items.
            let lines = picker_lines(self.connections);
            let at = picker_line_of(self.connections, *selected);
            let first = (at + 1)
                .saturating_sub(h)
                .min(lines.len().saturating_sub(h));
            return lines
                .iter()
                .enumerate()
                .skip(first)
                .take(h)
                .enumerate()
                .filter_map(|(row, (_, l))| match l {
                    PickerLine::Conn(i) => {
                        let y = inner.y + u16::try_from(row).unwrap_or(0);
                        Some((*i, Rect::new(inner.x, y, inner.width, 1)))
                    }
                    PickerLine::Header(_) => None,
                })
                .collect();
        }
        if let Modal::ConnectionForm(f) = self.modal {
            return list_rows(f, h)
                .into_iter()
                .map(|(i, row)| {
                    let y = inner.y + u16::try_from(row).unwrap_or(0);
                    (i, Rect::new(inner.x, y, inner.width, 1))
                })
                .collect();
        }
        if let Modal::AiModels(st) = self.modal {
            let (first, shown, skip) = st.window(h);
            return (0..shown)
                .map(|row| {
                    let y = inner.y + u16::try_from(skip + row).unwrap_or(0);
                    (first + row, Rect::new(inner.x, y, inner.width, 1))
                })
                .collect();
        }
        let (len, selected, skip, shown) = match self.modal {
            Modal::RunPart(st) => (st.items.len(), st.selected, 0, h),
            Modal::DatabasePicker {
                items: Some(v),
                selected,
                ..
            } => (v.len(), *selected, 0, h),
            // The first line is the query.
            Modal::Palette(p) if !p.matches.is_empty() => (
                p.matches.len(),
                p.selected,
                1,
                PALETTE_ITEMS.min(h.saturating_sub(1)),
            ),
            _ => return Vec::new(),
        };
        // The same first row the drawing starts at.
        let first = if skip == 0 {
            let max = len.saturating_sub(h);
            (selected + 1).saturating_sub(h).min(max)
        } else {
            (selected + 1).saturating_sub(PALETTE_ITEMS)
        };
        (first..len)
            .take(shown)
            .enumerate()
            .map(|(row, i)| {
                let y = inner.y + u16::try_from(skip + row).unwrap_or(0);
                (i, Rect::new(inner.x, y, inner.width, 1))
            })
            .collect()
    }

    /// Screen position of the text cursor of the modal's input, if any.
    pub fn cursor(&self, area: Rect) -> Option<(u16, u16)> {
        let r = self.rect(area);
        // Border plus one column of padding.
        let (x0, y0) = (r.x.saturating_add(2), r.y.saturating_add(1));
        let (dx, dy) = match self.modal {
            Modal::Prompt { input, .. } => (text_cols(input), 0),
            Modal::Palette(p) => (2 + text_cols(&p.query), 0),
            Modal::AiModels(st) => (2 + text_cols(&st.query), 0),
            Modal::AiKey {
                provider,
                input,
                from_env,
                ..
            } => {
                let inner = r.width.saturating_sub(4);
                let head = wrapped_rows(&ai_key_head(*provider, *from_env, self.theme), inner);
                let shown = password_shown_with(&ai_key_label(), input, usize::from(inner));
                (
                    text_cols(&ai_key_label()).saturating_add(text_cols(&shown)),
                    head,
                )
            }
            Modal::Password { input, .. } => {
                let shown = password_shown(input, usize::from(r.width.saturating_sub(4)));
                (
                    text_cols(&password_label()).saturating_add(text_cols(&shown)),
                    0,
                )
            }
            Modal::ConnectionForm(f) => {
                let (col, row) = form_cursor(
                    f,
                    usize::from(r.width.saturating_sub(4)),
                    usize::from(r.height.saturating_sub(2)),
                )?;
                (
                    u16::try_from(col).unwrap_or(u16::MAX),
                    u16::try_from(row).unwrap_or(u16::MAX),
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
            Modal::Params(st) => {
                let (col, row) = st.cursor(usize::from(r.width.saturating_sub(4)))?;
                (
                    u16::try_from(col).unwrap_or(u16::MAX),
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

impl Widget for ModalView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let rect = self.rect(area);
        if rect.width < 4 || rect.height < 3 {
            return;
        }
        let op = self.modal.asked_op();
        let title = match self.modal {
            Modal::Confirm { title, .. } | Modal::Prompt { title, .. } => title.clone(),
            Modal::ConnectionForm(f) if f.docker_picker.is_some() => {
                tr(Msg::FormDockerTitle).into()
            }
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
            Modal::AiConfirm { .. } => {
                op.map_or_else(|| tr(Msg::AiConfirmTitle).into(), |op| op.title(area))
            }
            Modal::AiKey { provider, .. } => {
                crate::i18n::trf(Msg::AiKeyTitle, &[("provider", &provider.name())])
            }
            Modal::AiModels(_) => tr(Msg::AiModelsTitle).into(),
            Modal::AiNotice { .. } => tr(Msg::AiNoticeTitle).into(),
            Modal::ConfirmDestructive { .. } => tr(Msg::ProductionTitle).into(),
            Modal::ConfirmOp { .. } => op.map_or_else(String::new, |op| op.title(area)),
            Modal::ConfirmAnalyze { .. } => tr(Msg::AnalyzeTitle).into(),
            Modal::SshHostKey { .. } => tr(Msg::SshHostKeyTitle).into(),
            Modal::SshPrompt { title, .. } => title.clone(),
            Modal::Params(_) => tr(Msg::ParamsTitle).into(),
            Modal::RunPart(st) => match st.kind {
                RunKind::Query => tr(Msg::RunPartTitle),
                RunKind::Explain { analyze: false } => tr(Msg::RunPartExplainTitle),
                RunKind::Explain { analyze: true } => tr(Msg::RunPartAnalyzeTitle),
            }
            .into(),
        };
        let hint = match self.modal {
            Modal::Confirm { .. } => tr(Msg::ConfirmHint),
            Modal::Prompt { .. } => tr(Msg::PromptHint),
            Modal::ConnectionForm(f) if f.docker_picker.is_some() => tr(Msg::DatabasePickerHint),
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
            Modal::ConfirmDestructive { .. }
            | Modal::ConfirmAnalyze { .. }
            | Modal::AiNotice { .. }
            | Modal::ConfirmOp { .. }
            | Modal::AiConfirm { .. } => {
                op.map_or_else(|| tr(Msg::ConfirmHint), |op| op.hint(area))
            }
            Modal::AiKey { .. } => tr(Msg::AiKeyHint),
            Modal::AiModels(_) => tr(Msg::AiModelsHint),
            Modal::SshHostKey { .. } => tr(Msg::SshHostKeyHint),
            Modal::SshPrompt { fields, .. } if fields.len() > 1 => tr(Msg::SshPromptFieldsHint),
            Modal::SshPrompt { .. } => tr(Msg::SshPromptHint),
            Modal::Params(st) if st.fields.len() > 1 => tr(Msg::ParamsFieldsHint),
            Modal::Params(_) => tr(Msg::ParamsHint),
            Modal::RunPart(_) => tr(Msg::RunPartHint),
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
            ));
        let block = if self.buttons {
            block
        } else {
            block.title_bottom(Span::styled(
                format!(" {hint} "),
                Style::default().fg(t.dim),
            ))
        };
        let inner = block.inner(rect);
        block.render(rect, buf);
        if self.buttons {
            let (x, y, max) = self.bar_span(area);
            let buttons = self.bar_buttons();
            ButtonBar {
                buttons: &buttons,
                theme: t,
                panel: None,
            }
            .draw(buf, x, y, max, None);
            if let Some(c) = self.close_rect(area) {
                // A button that can act: the usual button color.
                buf[(c.x, c.y)]
                    .set_symbol("×")
                    .set_style(Style::default().fg(t.text));
            }
        }
        let text = Style::default().fg(t.text);
        let lines: Vec<Line> = match self.modal {
            Modal::ConfirmOp { .. } | Modal::AiConfirm { op: Some(_), .. } => {
                let view = op.map(|op| op.view(area, t));
                view.map_or_else(Vec::new, |view| {
                    self.scroll_marks(rect, buf, view.up, view.down);
                    view.lines
                })
            }
            Modal::Confirm { message, .. } => vec![Line::styled(message.clone(), text)],
            Modal::TxClose {
                tab_title, target, ..
            } => {
                vec![Line::styled(tx_close_message(tab_title, *target), text)]
            }
            Modal::AiConfirm {
                kind,
                connection,
                back,
                sql,
                ..
            } => ai_confirm_lines(*kind, connection, *back, sql, t),
            Modal::AiKey {
                provider,
                input,
                from_env,
                error,
            } => ai_key_lines(
                *provider,
                input,
                *from_env,
                error.as_deref(),
                t,
                usize::from(inner.width),
            ),
            Modal::AiNotice {
                cfg,
                cloud,
                provider_label,
                ..
            } => ai_notice_lines(cfg, *cloud, provider_label, t),
            Modal::ConfirmDestructive { items, .. } => destructive_lines(items, t),
            Modal::ConfirmAnalyze {
                items,
                production,
                mysql,
                ..
            } => analyze_lines(items, *production, *mysql, t),
            Modal::Prompt { input, .. } => vec![Line::styled(input.clone(), text)],
            Modal::ConnectionForm(f) => {
                let view = form_view(
                    f,
                    t,
                    self.icons,
                    usize::from(inner.width),
                    usize::from(inner.height),
                );
                self.scroll_marks(rect, buf, view.up, view.down);
                view.lines
            }
            Modal::ConnectionPicker { selected } => {
                if self.connections.is_empty() {
                    vec![Line::styled(
                        tr(Msg::PickerEmpty),
                        Style::default().fg(t.dim),
                    )]
                } else {
                    let order = display_order(self.connections);
                    let grouped = self.connections.iter().any(|c| c.group.is_some());
                    picker_lines(self.connections)
                        .into_iter()
                        .map(|l| match l {
                            PickerLine::Header(name) => {
                                Line::styled(name, Style::default().fg(t.dim))
                            }
                            PickerLine::Conn(i) => {
                                let c = &self.connections[order[i]];
                                let mut st = text;
                                if i == *selected {
                                    st = st.bg(t.selection_bg).add_modifier(Modifier::BOLD);
                                }
                                let indent = if grouped && c.group.is_some() {
                                    "  "
                                } else {
                                    ""
                                };
                                let mut spans = vec![Span::raw(indent), Span::styled(" ", st)];
                                if let Some(g) = glyph(self.icons, Icon::Engine(c.kind)) {
                                    let fg = match self.icons {
                                        IconSet::Nerd => engine_color(c.kind),
                                        IconSet::Emoji | IconSet::None => None,
                                    };
                                    let style = fg.map_or(st, |color| st.fg(color));
                                    spans.push(Span::styled(format!("{g} "), style));
                                }
                                spans.push(Span::styled(format!("{} ", c.name), st));
                                if let Some(g) =
                                    glyph(self.icons, Icon::Docker).filter(|_| c.docker().is_some())
                                {
                                    spans.push(Span::styled(format!("{g} "), st.fg(t.dim)));
                                }
                                if c.production {
                                    spans
                                        .push(Span::styled("●", Style::default().fg(t.production)));
                                }
                                Line::from(spans)
                            }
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
            Modal::Help { vim, .. } => help_lines(t, *vim, self.bindings),
            Modal::TextView(st) => {
                st.view.set((inner.width as usize, inner.height as usize));
                st.window(inner.width as usize, inner.height as usize)
                    .into_iter()
                    .map(|l| Line::styled(l, text))
                    .collect()
            }
            Modal::Export(st) => export_lines(st, t, usize::from(inner.width)),
            Modal::Palette(p) => palette_lines(p, t, inner.width as usize, self.bindings),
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
            Modal::Params(st) => st.lines(t, usize::from(inner.width)),
            Modal::RunPart(st) => st.lines(t, usize::from(inner.width)),
            Modal::AiModels(st) => st.lines(t, usize::from(inner.width), usize::from(inner.height)),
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
            Modal::ConnectionPicker { selected } => {
                let max = lines.len().saturating_sub(inner.height as usize);
                let at = picker_line_of(self.connections, *selected);
                let first = (at + 1).saturating_sub(inner.height as usize);
                u16::try_from(first.min(max)).unwrap_or(u16::MAX)
            }
            Modal::DatabasePicker { selected, .. }
            | Modal::RunPart(RunPartState { selected, .. }) => {
                let max = lines.len().saturating_sub(inner.height as usize);
                let first = (*selected + 1).saturating_sub(inner.height as usize);
                u16::try_from(first.min(max)).unwrap_or(u16::MAX)
            }
            _ => 0,
        };
        if op.is_some() || matches!(self.modal, Modal::TextView(_)) {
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

/// The question of the [`Modal::TxClose`] about the `target` transaction
/// of the tab titled `tab`.
fn tx_close_message(tab: &str, target: TxTarget) -> String {
    let msg = match target {
        TxTarget::Editor => Msg::TxCloseMessage,
        TxTarget::Agent => Msg::TxCloseAgentMessage,
    };
    crate::i18n::trf(msg, &[("tab", &tab)])
}

/// Lines of the statement the [`Modal::AiConfirm`] shows at most.
const AI_CONFIRM_SQL_LINES: usize = 8;

/// The lines of the [`Modal::AiConfirm`]: the connection, why the question
/// is `back`, why it asks, a blank line and the statement (its first
/// [`AI_CONFIRM_SQL_LINES`] lines).
fn ai_confirm_lines(
    kind: AiConfirmKind,
    connection: &str,
    back: Option<AiBack>,
    sql: &str,
    t: &Theme,
) -> Vec<Line<'static>> {
    let why = match kind {
        AiConfirmKind::ImplicitCommit => tr(Msg::AiConfirmImplicitCommit).to_string(),
        AiConfirmKind::Destructive(reason) => {
            crate::i18n::trf(Msg::AiConfirmDestructive, &[("reason", &tr(reason.msg()))])
        }
        AiConfirmKind::MongoOp { class, .. } => class.localized().to_string(),
    };
    let color = match kind {
        AiConfirmKind::ImplicitCommit | AiConfirmKind::MongoOp { .. } => t.warning,
        AiConfirmKind::Destructive(_) => t.production,
    };
    let mut out = vec![Line::styled(
        crate::i18n::trf(Msg::AiConfirmConnection, &[("name", &connection)]),
        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
    )];
    if let Some(back) = back {
        let back = tr(match back {
            AiBack::Moved => Msg::AiConfirmMoved,
            AiBack::Unread => Msg::AiConfirmUnread,
        });
        out.push(Line::styled(back, Style::default().fg(t.warning)));
    }
    out.push(Line::styled(why, Style::default().fg(color)));
    out.push(Line::default());
    let lines: Vec<&str> = sql.trim().lines().collect();
    out.extend(
        lines
            .iter()
            .take(AI_CONFIRM_SQL_LINES)
            .map(|l| Line::styled(l.to_string(), Style::default().fg(t.text))),
    );
    if lines.len() > AI_CONFIRM_SQL_LINES {
        out.push(Line::styled("…", Style::default().fg(t.dim)));
    }
    out
}

/// Width of the API key dialog.
const AI_KEY_WIDTH: u16 = 70;

/// The label before the API key dialog's masked field.
fn ai_key_label() -> String {
    format!("{}: ", tr(Msg::AiKeyLabel))
}

/// The API key dialog's mask in a line `width` columns wide (see
/// [`password_shown`]), after `label`.
fn password_shown_with(label: &str, input: &PasswordInput, width: usize) -> String {
    let room = width.saturating_sub(usize::from(text_cols(label)));
    field_view(&"•".repeat(input.char_count()), room)
}

/// The lines above the API key dialog's field: what it asks and, when the
/// environment variable is set, that it rules.
fn ai_key_head(provider: ProviderKind, from_env: bool, t: &Theme) -> Vec<Line<'static>> {
    let mut out = vec![Line::styled(
        trf(Msg::AiKeyIntro, &[("provider", &provider.name())]),
        Style::default().fg(t.text),
    )];
    if from_env {
        out.push(Line::styled(
            trf(
                Msg::AiKeyEnvWins,
                &[("var", &provider.key_var().unwrap_or_default())],
            ),
            Style::default().fg(t.warning),
        ));
    }
    out.push(Line::default());
    out
}

/// The lines of the [`Modal::AiKey`]: the head, the masked field and the
/// error.
fn ai_key_lines(
    provider: ProviderKind,
    input: &PasswordInput,
    from_env: bool,
    error: Option<&str>,
    t: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let mut out = ai_key_head(provider, from_env, t);
    let label = ai_key_label();
    let shown = password_shown_with(&label, input, width);
    out.push(Line::styled(
        format!("{label}{shown}"),
        Style::default().fg(t.text),
    ));
    if let Some(e) = error {
        out.push(Line::default());
        out.push(Line::styled(e.to_string(), Style::default().fg(t.error)));
    }
    out
}

/// The lines of the [`Modal::AiNotice`].
fn ai_notice_lines(
    cfg: &ProviderSettings,
    cloud: bool,
    provider: &str,
    t: &Theme,
) -> Vec<Line<'static>> {
    let text = Style::default().fg(t.text);
    let mut out = vec![Line::styled(
        trf(Msg::AiNoticeBody, &[("provider", &provider)]),
        text,
    )];
    // Where else the data goes, or that it goes nowhere.
    let url = [("url", &cfg.base_url as &dyn std::fmt::Display)];
    let mut more = Vec::new();
    match cfg.kind {
        ProviderKind::OpenRouter => more.push(tr(Msg::AiNoticeRouter).to_string()),
        ProviderKind::Ollama => {
            if !cfg.on_this_machine() {
                more.push(trf(Msg::AiNoticeServer, &url));
            }
            if cloud {
                more.push(tr(Msg::AiNoticeCloud).to_string());
            }
            if more.is_empty() {
                more.push(trf(Msg::AiNoticeLocal, &url));
            }
        }
        ProviderKind::Anthropic | ProviderKind::OpenAi | ProviderKind::XAi => {}
    }
    for line in more {
        out.push(Line::default());
        out.push(Line::styled(line, text));
    }
    out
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

/// Most commands the palette lists at once.
const PALETTE_ITEMS: usize = 12;

/// The palette's query line and the visible window of matches.
fn palette_lines(
    p: &PaletteState,
    t: &Theme,
    width: usize,
    bindings: &Bindings,
) -> Vec<Line<'static>> {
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
        let keys = bindings.keys_label(*a).unwrap_or_default();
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
/// navigation keys, all from the effective [`Bindings`] and [`NAV_HELP`].
fn help_lines(t: &Theme, vim: bool, bindings: &Bindings) -> Vec<Line<'static>> {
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
    let note_text = |s: String| Line::styled(format!("  {s}"), Style::default().fg(t.dim));
    let note = |m: Msg| note_text(tr(m).to_string());
    let mut out = vec![heading(Msg::HelpGlobal)];
    out.extend(
        help_entries(bindings, |s| !matches!(s, Scope::Panel(_)), vim).map(|(k, m)| entry(&k, m)),
    );
    // A typing key (marked `*`) works outside the editor only.
    if out
        .iter()
        .any(|l| l.spans.iter().any(|s| s.content.contains('*')))
    {
        out.push(note(Msg::HelpTextKeysNote));
    }
    for (title, panel) in [
        (Msg::FilesTitle, PanelScope::Files),
        (Msg::DbTreeTitle, PanelScope::Databases),
        (Msg::ResultTitleEmpty, PanelScope::Result),
        (Msg::PlanTitle, PanelScope::Plan),
        (Msg::OutputTitle, PanelScope::Output),
        (Msg::AiTitle, PanelScope::Ai),
    ] {
        out.push(Line::raw(""));
        out.push(heading(title));
        out.extend(
            help_entries(bindings, |s| s == Scope::Panel(panel), vim).map(|(k, m)| entry(&k, m)),
        );
        if vim && panel == PanelScope::Result {
            out.extend(GRID_VIM_HELP.iter().map(|(k, m)| entry(k, *m)));
        }
    }
    out.push(Line::raw(""));
    out.push(heading(Msg::HelpNavigation));
    out.extend(NAV_HELP.iter().map(|(nav, standard, vim_keys)| {
        entry(if vim { vim_keys } else { standard }, nav.title())
    }));
    out.push(Line::raw(""));
    out.push(heading(Msg::HelpCompletion));
    out.extend(COMPLETION_HELP.iter().map(|(k, m)| entry(k, *m)));
    // The notes name the palette's key; without one they have nothing to say.
    let palette = Some(bindings.key_hint(Action::CommandPalette)).filter(|k| !k.is_empty());
    if let Some(key) = &palette {
        out.push(note_text(trf(
            Msg::CompletionHelpPaletteNote,
            &[("key", key)],
        )));
    }
    if vim {
        if let Some(key) = &palette {
            out.push(note_text(trf(Msg::CompletionHelpVimNote, &[("key", key)])));
        }
        out.push(Line::raw(""));
        out.push(heading(Msg::HelpVim));
        out.extend(bindings.vim_help().iter().map(|(k, m)| entry(k, *m)));
    }
    out
}

/// Help rows `(key label, description)` for the actions bound in a scope
/// accepted by `scope`. Actions sharing a [`Action::help_title`] (focus
/// cycle, focus move) collapse into one row, their labels joined by
/// `" / "`.
fn help_entries(
    bindings: &Bindings,
    scope: impl Fn(Scope) -> bool,
    vim: bool,
) -> impl Iterator<Item = (String, Msg)> {
    let mut rows: Vec<(Vec<String>, Msg)> = Vec::new();
    for a in Action::ALL {
        let labels: Vec<String> = bindings
            .entries()
            .iter()
            .filter(|b| b.action == *a && scope(b.scope) && (!vim || b.keymaps == Keymaps::Both))
            .flat_map(|b| {
                b.chords.iter().map(|c| {
                    let mut l = c.label();
                    // Typing keys in the OutsideEditor scope are not
                    // active in the editor: marked, with a note.
                    if b.scope == Scope::OutsideEditor && c.is_text_key() {
                        l.push('*');
                    }
                    l
                })
            })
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
fn help_len(vim: bool, bindings: &Bindings) -> u16 {
    u16::try_from(help_lines(&Theme::default(), vim, bindings).len()).unwrap_or(u16::MAX)
}

/// Largest useful [`Modal::Help`] scroll in a frame of `area`.
pub fn help_max_scroll(area: Rect, vim: bool, bindings: &Bindings) -> usize {
    let len = help_len(vim, bindings);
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::connection_form::*;
    use super::*;
    use crate::config::connections::{ConnectionParams, PasswordMode, TlsMode, TxDefault};
    use crate::db::types::DriverKind;
    use crate::i18n::{init, Locale};
    use crate::secrets::Secret;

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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
            false,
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
                        documents: false,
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
    fn group_field_follows_name() {
        let f = ConnectionFormState::default();
        assert_eq!(
            &f.fields()[..3],
            [FormField::Name, FormField::Group, FormField::Kind]
        );
        let f = ConnectionFormState::edit(&net_conn(TxDefault::Default));
        assert_eq!(
            &f.fields()[..3],
            [FormField::Name, FormField::Group, FormField::Kind]
        );
    }

    #[test]
    fn group_is_saved_trimmed() {
        let mut f = ConnectionFormState {
            name: "d".into(),
            path: "/tmp/x.db".into(),
            group: "  Vebi ".into(),
            ..Default::default()
        };
        let (c, _) = f.validate(|| "id".into()).unwrap();
        assert_eq!(c.group.as_deref(), Some("Vebi"));
        f.group = "   ".into();
        let (c, _) = f.validate(|| "id".into()).unwrap();
        assert_eq!(c.group, None);
    }

    #[test]
    fn suggestion_completes_an_existing_group() {
        let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::new_in(
            None,
            vec!["Gestcom".into(), "Vebi".into()],
        )));
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(form_of(&m).field, FormField::Group);
        assert_eq!(form_of(&m).suggestion(), None);
        m.handle_key(key(KeyCode::Char('v')), 0);
        m.handle_key(key(KeyCode::Char('e')), 0);
        assert_eq!(form_of(&m).suggestion(), Some("bi"));
        let text = render(&m, &[]);
        assert!(text.contains("vebi"), "{text}");
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(form_of(&m).group, "Vebi");
        assert_eq!(form_of(&m).suggestion(), None);
        let mut f = ConnectionFormState::new_in(None, vec!["Vebi".into()]);
        f.group = "vebi".into();
        assert_eq!(f.suggestion(), None);
    }

    #[test]
    fn group_comes_with_the_form() {
        let mut c = net_conn(TxDefault::Default);
        c.group = Some("Vebi".into());
        assert_eq!(ConnectionFormState::edit(&c).group, "Vebi");
        let f = ConnectionFormState::new_in(Some("Gestcom".into()), vec![]);
        assert_eq!(f.group, "Gestcom");
        assert_eq!(f.field, FormField::Name);
    }

    #[test]
    fn form_tabs_validates_and_saves() {
        init(Locale::PtBr);
        let mut m = Modal::ConnectionForm(Box::default());
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        let Modal::ConnectionForm(f) = &m else {
            unreachable!()
        };
        assert_eq!(f.error, Some(Msg::FormNameRequired));
        m.handle_key(key(KeyCode::Char('d')), 0);
        m.handle_key(key(KeyCode::Tab), 0); // Group: left empty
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
            group: None,
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Sqlite { path: "/p".into() },
        };
        let f = ConnectionFormState::edit(&c);
        let (saved, password) = f.validate(|| "new".into()).unwrap();
        assert_eq!(saved, c);
        assert!(password.is_none());
    }

    #[test]
    fn edit_form_keeps_the_mongo_options() {
        let mongo = crate::config::connections::MongoParams {
            srv: true,
            auth_source: Some("admin".into()),
            replica_set: Some("rs0".into()),
            options: "w=majority".into(),
        };
        let mut c = net_conn(TxDefault::Default);
        c.kind = DriverKind::Mongodb;
        if let ConnectionParams::Network { mongo: m, port, .. } = &mut c.params {
            *m = Some(mongo);
            *port = 27017;
        }
        let f = ConnectionFormState::edit(&c);
        let (saved, _) = f.validate(|| "new".into()).unwrap();
        assert_eq!(saved, c);
        // Another engine has no MongoDB options.
        let mut f = ConnectionFormState::edit(&c);
        f.kind = DriverKind::Postgres;
        let (saved, _) = f.validate(|| "new".into()).unwrap();
        assert!(
            matches!(saved.params, ConnectionParams::Network { mongo: None, .. }),
            "{saved:?}"
        );
    }

    fn net_conn(transactions: TxDefault) -> ConnectionConfig {
        ConnectionConfig {
            id: "pg1".into(),
            name: "app".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: true,
            transactions,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "db.example.com".into(),
                port: 5433,
                user: "app".into(),
                database: Some("appdb".into()),
                password: PasswordMode::Keyring,
                tls: TlsMode::VerifyFull,
                tls_ca: Some("/etc/ca.pem".into()),
                ssh: None,
                docker: None,
                mongo: None,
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
            let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::edit(&c)));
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
        // A full SSH tunnel goes through its fields unchanged.
        let tunnel = tunnel_conn();
        let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::edit(&tunnel)));
        assert!(form_of(&m).ssh_on);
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
                group: None,
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Sqlite { path: "/p".into() },
            }
        };
        let f = ConnectionFormState::edit(&sqlite);
        assert_eq!(
            f.validate(|| "new".into()).unwrap().0.transactions,
            TxDefault::Manual
        );
    }

    /// `net_conn` through an SSH tunnel with every field set.
    fn tunnel_conn() -> ConnectionConfig {
        let mut c = net_conn(TxDefault::Default);
        if let ConnectionParams::Network { ssh, .. } = &mut c.params {
            *ssh = Some(crate::config::connections::SshParams {
                host: "bastion".into(),
                user: Some("srvmgf".into()),
                port: Some(22222),
                identity_file: Some("/k/id_ed25519".into()),
                secrets: PasswordMode::Ask,
            });
        }
        c
    }

    fn ssh_params(f: &ConnectionFormState) -> Option<crate::config::connections::SshParams> {
        f.validate(|| "new".into()).unwrap().0.ssh().cloned()
    }

    #[test]
    fn ssh_host_required() {
        init(Locale::PtBr);
        let mut f = ConnectionFormState::edit(&net_conn(TxDefault::Default));
        assert!(!f.ssh_on);
        assert_eq!(ssh_params(&f), None);
        f.ssh_on = true;
        assert_eq!(
            f.validate(|| "new".into()).unwrap_err(),
            Msg::FormSshHostRequired
        );
        f.ssh_host = "  ".into();
        assert_eq!(
            f.validate(|| "new".into()).unwrap_err(),
            Msg::FormSshHostRequired
        );
        f.ssh_host = " tunel ".into();
        for bad in ["x", "0", "70000"] {
            f.ssh_port = bad.into();
            assert_eq!(
                f.validate(|| "new".into()).unwrap_err(),
                Msg::FormPortInvalid,
                "{bad}"
            );
        }
        // Empty fields are left to `ssh_config`.
        f.ssh_port = String::new();
        f.ssh_user = " ".into();
        assert_eq!(
            ssh_params(&f),
            Some(crate::config::connections::SshParams {
                host: "tunel".into(),
                user: None,
                port: None,
                identity_file: None,
                secrets: PasswordMode::Keyring,
            })
        );
        f.ssh_port = "2222".into();
        f.ssh_user = "root".into();
        f.ssh_key = "~/.ssh/id_x".into();
        f.ssh_secrets = PasswordMode::None;
        assert_eq!(
            ssh_params(&f),
            Some(crate::config::connections::SshParams {
                host: "tunel".into(),
                user: Some("root".into()),
                port: Some(2222),
                identity_file: Some("~/.ssh/id_x".into()),
                secrets: PasswordMode::None,
            })
        );
        // Off again: no tunnel, whatever the fields hold.
        f.ssh_on = false;
        assert_eq!(ssh_params(&f), None);
    }

    #[test]
    fn tested_ssh_secrets_follow_the_ssh_fields() {
        use crate::secrets::{SshKept, SshSecretKind};
        let kept = |kind, owner: &str, secret: &str, in_keyring| SshKept {
            kind,
            owner: owner.into(),
            secret: Secret::new(secret.into()),
            in_keyring,
        };
        let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::edit(&tunnel_conn())));
        if let Modal::ConnectionForm(f) = &mut m {
            // The last hop's (stored in the keyring) wins over another hop's.
            f.take_tested_ssh_secrets(vec![
                kept(SshSecretKind::Password, "a@jump:22", "j", false),
                kept(SshSecretKind::Password, "u@bastion:22", "b", true),
                kept(SshSecretKind::Passphrase, "/k/id", "p", false),
            ]);
            // A test that kept no password keeps the one the form had.
            f.take_tested_ssh_secrets(Vec::new());
        }
        let f = form_of(&m);
        assert_eq!(
            f.ssh_password.as_ref().map(|k| k.owner.as_str()),
            Some("u@bastion:22")
        );
        assert_eq!(f.tested_ssh_secrets().len(), 2);
        assert!(!format!("{m:?}").contains("\"b\""), "Debug hides them");
        // Another SSH host: they belonged to the old one.
        focus(&mut m, FormField::SshHost);
        type_in(&mut m, "2");
        assert!(form_of(&m).ssh_password.is_none());
        assert!(form_of(&m).tested_ssh_secrets().is_empty());
    }

    /// A resolution of the design's alias, through a jump host and with a
    /// warning.
    fn design_preview() -> SshPreview {
        SshPreview {
            line: "→ srvmgf@177.128.224.191:22222 · agent".into(),
            via: Some("via bastion1 → bastion2".into()),
            user: "srvmgf".into(),
            user_from_config: true,
            port: 22222,
            port_from_config: true,
            key: None,
            warnings: vec!["~/.ssh/config:7: ControlMaster is not supported".into()],
            local_forward: Some(("db".into(), 3306)),
        }
    }

    #[test]
    fn ssh_fields_visibility_and_scroll() {
        init(Locale::PtBr);
        let ssh_fields = [
            FormField::Ssh,
            FormField::SshHost,
            FormField::SshUser,
            FormField::SshPort,
            FormField::SshKey,
            FormField::SshSecrets,
        ];
        let shown = |m: &Modal| {
            form_of(m)
                .fields()
                .into_iter()
                .filter(|f| ssh_fields.contains(f))
                .count()
        };
        let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::edit(&net_conn(
            TxDefault::Manual,
        ))));
        // Off: only the switch.
        assert_eq!(shown(&m), 1);
        focus(&mut m, FormField::Ssh);
        m.handle_key(key(KeyCode::Right), 0);
        assert!(form_of(&m).ssh_on);
        assert_eq!(shown(&m), 6);
        focus(&mut m, FormField::SshHost);
        type_in(&mut m, "tunel-7lagoas-db");
        if let Modal::ConnectionForm(f) = &mut m {
            f.ssh_preview = Some(Ok(design_preview()));
            f.ssh_preview_for = f.ssh_preview_text().unwrap_or_default();
            f.test = TestState::Failed("connection refused (os error 111)".into());
            f.error = Some(Msg::FormUserRequired);
        }
        focus(&mut m, FormField::SshSecrets);
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        // The focused field is in view, with the test result and the error
        // below; the fields above scrolled out.
        assert!(text.contains(tr(Msg::FormSshSecrets)), "{text}");
        assert!(
            text.contains(tr(Msg::FormSshFromConfig).split('{').next().unwrap()),
            "{text}"
        );
        assert!(text.contains("srvmgf@177.128.224.191:22222"), "{text}");
        assert!(text.contains("connection refused"), "{text}");
        assert!(text.contains(tr(Msg::FormUserRequired)), "{text}");
        assert!(text.contains(tr(Msg::FormHint)), "{text}");
        assert!(text.contains('▲'), "{text}");
        assert!(!text.contains('▼'), "{text}");
        assert!(!text.contains(tr(Msg::FormName)), "{text}");
        insta::assert_snapshot!("ssh_form_scrolled_80x24", term.backend());
        // Back at the top: the end is out of view.
        focus(&mut m, FormField::Name);
        let text = screen_text(&render_term(&m, 80, 24));
        assert!(text.contains(tr(Msg::FormName)), "{text}");
        assert!(text.contains('▼'), "{text}");
        assert!(!text.contains('▲'), "{text}");
        // The cursor follows a field in a scrolled window.
        focus(&mut m, FormField::SshKey);
        type_in(&mut m, "~/.ssh/k");
        let term = render_term(&m, 80, 24);
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        };
        let (x, y) = v.cursor(Rect::new(0, 0, 80, 24)).expect("cursor");
        let buf = term.backend().buffer();
        assert_eq!(buf[(x - 1, y)].symbol(), "k");
        let row: String = (0..80).map(|c| buf[(c, y)].symbol()).collect();
        assert!(row.contains(tr(Msg::FormSshKey)), "{row}");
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
        let mut m = Modal::ConnectionForm(Box::default());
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
                docker: None,
                mongo: None,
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
        let mut m = Modal::ConnectionForm(Box::default());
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
        let mut m = Modal::ConnectionForm(Box::default());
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
                    bindings: &Bindings::defaults(),
                    buttons: false,
                    icons: IconSet::default(),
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
        let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::edit(&net_conn(
            TxDefault::Manual,
        ))));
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
        assert_eq!(f.fields().len(), 14);
        let mut m = Modal::ConnectionForm(Box::new(f));
        let term = render_term(&m, 80, 24);
        let text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains(tr(Msg::FormTransactions)), "{text}");
        assert!(text.contains(tr(Msg::FormSsh)), "{text}");
        assert!(text.contains(tr(Msg::FormUserRequired)), "{text}");
        assert!(text.contains(tr(Msg::FormHint)), "{text}");
        assert!(!text.contains('▲') && !text.contains('▼'), "{text}");
        insta::assert_snapshot!("network_form_80x24", term.backend());

        // With the tunnel on, the form scrolls and the focused field shows.
        if let Modal::ConnectionForm(f) = &mut m {
            f.ssh_on = true;
            f.ssh_host = "tunel-7lagoas-db".into();
            f.ssh_preview = Some(Ok(design_preview()));
            f.ssh_preview_for = f.ssh_preview_text().unwrap_or_default();
        }
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(text.contains(tr(Msg::FormHostViaSsh)), "{text}");
        assert!(text.contains("db.example.com"), "{text}");
        assert!(text.contains(tr(Msg::FormUserRequired)), "{text}");
        assert!(text.contains(tr(Msg::FormHint)), "{text}");
        assert!(text.contains('▼'), "{text}");
        insta::assert_snapshot!("network_form_tunnel_80x24", term.backend());
    }

    /// A MongoDB form as typed by hand, focused on the URI field.
    fn mongo_modal() -> Modal {
        let f = ConnectionFormState {
            name: "loja".into(),
            kind: DriverKind::Mongodb,
            host: "db.example.com".into(),
            port: "27017".into(),
            user: "app".into(),
            password: Some(Secret::new("abc".into())),
            database: "loja".into(),
            auth_source: "admin".into(),
            replica_set: "rs0".into(),
            mongo_options: "w=majority".into(),
            field: FormField::Uri,
            ..Default::default()
        };
        Modal::ConnectionForm(Box::new(f))
    }

    #[test]
    fn mongo_form_snapshots() {
        init(Locale::PtBr);
        let mut m = mongo_modal();
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(text.contains(tr(Msg::FormUriHint)), "{text}");
        assert!(text.contains(tr(Msg::FormTlsMongoDefault)), "{text}");
        assert!(!text.contains("verify-ca"), "{text}");
        assert!(text.contains(tr(Msg::FormTransactions)), "{text}");
        assert!(text.contains(tr(Msg::FormPort)), "{text}");
        assert!(text.contains(tr(Msg::FormSsh)), "{text}");
        insta::assert_snapshot!("mongo_form_80x24", term.backend());

        let term = crate::i18n::with_locale(Locale::En, || render_term(&m, 80, 24));
        let text = screen_text(&term);
        assert!(
            text.contains("Paste URI") && text.contains("Auth source"),
            "{text}"
        );
        insta::assert_snapshot!("mongo_form_en_80x24", term.backend());

        focus(&mut m, FormField::Srv);
        m.handle_key(key(KeyCode::Right), 0);
        assert!(form_of(&m).mongo_srv);
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(!text.contains(tr(Msg::FormPort)), "{text}");
        assert!(!text.contains(tr(Msg::FormSsh)), "{text}");
        insta::assert_snapshot!("mongo_form_srv_80x24", term.backend());
    }

    #[test]
    fn pasted_uri_note_shows_until_the_next_key() {
        init(Locale::PtBr);
        let mut m = mongo_modal();
        m.paste("mongodb://h1:27018,h2,h3/?replicaSet=rs1");
        let f = form_of(&m);
        assert_eq!(
            (
                f.host.as_str(),
                f.port.as_str(),
                f.replica_set.as_str(),
                f.uri.as_str()
            ),
            ("h1", "27018", "rs1", "")
        );
        let note = trf(Msg::FormUriFirstHost, &[("n", &3)]);
        assert_eq!(f.uri_note, Some((note.clone(), false)));
        // Wrapped under the fields, in the form's width.
        let text = screen_text(&render_term(&m, 80, 24));
        let head: String = note.chars().take(30).collect();
        assert!(text.contains(&head), "{text}");
        m.handle_key(key(KeyCode::Tab), 0);
        assert_eq!(form_of(&m).uri_note, None);

        // A URI typed by hand is read when the focus leaves the field.
        focus(&mut m, FormField::Uri);
        type_in(&mut m, "mongodb://x/?authMechanism=PLAIN");
        assert_eq!(form_of(&m).host, "h1");
        m.handle_key(key(KeyCode::Tab), 0);
        let f = form_of(&m);
        assert!(
            matches!(&f.uri_note, Some((t, true)) if t.contains("PLAIN")),
            "{f:?}"
        );
        assert_eq!(f.uri, "mongodb://x/?authMechanism=PLAIN");
        // And before saving: Enter on the field with a bad URI saves nothing.
        focus(&mut m, FormField::Uri);
        assert!(matches!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::Stay
        ));
        assert!(matches!(&form_of(&m).uri_note, Some((_, true))));
    }

    #[test]
    fn a_refused_uri_shows_without_its_password() {
        init(Locale::PtBr);
        let mut m = mongo_modal();
        m.paste("mongodb://u:hunter2@h/?authMechanism=GSSAPI");
        assert_eq!(
            form_of(&m).uri,
            "mongodb://u:hunter2@h/?authMechanism=GSSAPI"
        );
        let term = render_term(&m, 80, 24);
        let text = screen_text(&term);
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("mongodb://u:•••••••@h/"), "{text}");
        // The cursor stays after the whole (masked) value.
        focus(&mut m, FormField::Uri);
        let area = Rect::new(0, 0, 80, 24);
        let theme = Theme::default();
        let v = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        };
        let (x, y) = v.cursor(area).expect("cursor");
        let term = render_term(&m, 80, 24);
        let buf = term.backend().buffer();
        assert_eq!(buf[(x - 1, y)].symbol(), "I");
        assert_eq!(buf[(x, y)].symbol(), " ");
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
        let m = Modal::ConnectionForm(Box::new(f));
        let screen = render(&m, &[]);
        assert!(screen.contains(tr(Msg::FormTesting)));
        assert!(screen.contains("fixture.db"));
        // The cursor sits right after the visible end of the path.
        let area = Rect::new(0, 0, 100, 30);
        let view = ModalView {
            modal: &m,
            connections: &[],
            theme: &Theme::default(),
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
            false,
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
        let mut m = Modal::ConnectionForm(Box::default());
        assert_eq!(m.handle_key(ctrl_t, 0), ModalOutcome::Stay);
        assert_eq!(form_of(&m).error, Some(Msg::FormNameRequired));
        assert_eq!(form_of(&m).test, TestState::Idle);
        let mut m = Modal::ConnectionForm(Box::new(ConnectionFormState::edit(&net_conn(
            TxDefault::Default,
        ))));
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
        let mut m = Modal::ConnectionForm(Box::new(f));
        type_in(&mut m, "x");
        assert_eq!(form_of(&m).test, TestState::Idle);
    }

    #[test]
    fn picker_scrolls_to_selection() {
        let conns: Vec<ConnectionConfig> = (0..30)
            .map(|i| ConnectionConfig {
                id: format!("id{i}"),
                name: format!("conn-{i:02}"),
                group: None,
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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

    fn run_part_modal() -> Modal {
        Modal::RunPart(RunPartState {
            tab: 1,
            kind: RunKind::Query,
            items: vec![
                RunPartItem::new("select max(x)\n  from t", 40, None),
                RunPartItem::new(
                    "select a.id, a.name, b.total from a join b on b.id = a.id where b.total > 100",
                    20,
                    Some("big"),
                ),
                RunPartItem::new("with big as (select …) select * from big", 0, None),
            ],
            selected: 0,
        })
    }

    #[test]
    fn run_part_item_labels() {
        assert_eq!(
            RunPartItem::new("select max(x)\n\t from t", 4, None).label,
            "select max(x) from t"
        );
        assert_eq!(
            RunPartItem::new("select 1", 4, Some("b")).label,
            "b: select 1"
        );
    }

    #[test]
    fn run_part_keys() {
        let mut m = run_part_modal();
        let selected = |m: &Modal| match m {
            Modal::RunPart(st) => st.selected,
            _ => unreachable!(),
        };
        for _ in 0..3 {
            assert_eq!(m.handle_key(key(KeyCode::Down), 0), ModalOutcome::Stay);
        }
        assert_eq!(selected(&m), 2);
        m.handle_key(key(KeyCode::Up), 0);
        assert_eq!(selected(&m), 1);
        m.handle_key(key(KeyCode::Char('k')), 0);
        m.handle_key(key(KeyCode::Char('k')), 0);
        assert_eq!(selected(&m), 0);
        m.handle_key(key(KeyCode::Char('j')), 0);
        assert_eq!(selected(&m), 1);
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::RunPart);
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
        assert!(m.select_item(2, 0));
        assert_eq!(selected(&m), 2);
        assert!(!m.select_item(3, 0));
    }

    #[test]
    fn run_part_dialog_80x12() {
        init(Locale::PtBr);
        let m = run_part_modal();
        let term = render_term(&m, 80, 12);
        let text = screen_text(&term);
        assert!(text.contains(tr(Msg::RunPartTitle)), "{text}");
        assert!(text.contains("select max(x) from t"), "{text}");
        assert!(text.contains("big: select a.id"), "{text}");
        assert!(text.contains('…'), "{text}");
        insta::assert_snapshot!("run_part_80x12", term.backend());
        let theme = Theme::default();
        let view = ModalView {
            modal: &m,
            connections: &[],
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        };
        let rows = view.items(Rect::new(0, 0, 80, 12));
        assert_eq!(rows.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 1, 2]);
    }

    fn grouped_conns() -> Vec<ConnectionConfig> {
        // File order: b (Vebi), c (loose), a (gestcom).
        [("b", Some("Vebi")), ("c", None), ("a", Some("gestcom"))]
            .into_iter()
            .map(|(n, g)| ConnectionConfig {
                id: n.into(),
                name: format!("conn-{n}"),
                group: g.map(str::to_owned),
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Sqlite { path: "/p".into() },
            })
            .collect()
    }

    #[test]
    fn picker_shows_engine_and_docker() {
        init(Locale::PtBr);
        let mut conns = grouped_conns();
        conns[0] = net_conn(TxDefault::Default);
        if let ConnectionParams::Network { docker, .. } = &mut conns[0].params {
            *docker = Some(DockerLink {
                target: DockerTarget::Container {
                    container: "x".into(),
                },
                container_port: None,
            });
        }
        let m = Modal::ConnectionPicker { selected: 0 };
        let text = render(&m, &conns);
        assert_eq!(text.matches('🐳').count(), 1, "{text}");
        assert!(text.contains('🐘'), "{text}");
        assert!(text.contains('🪶'), "{text}");
    }

    #[test]
    fn picker_groups_connections() {
        init(Locale::PtBr);
        let conns = grouped_conns();
        assert_eq!(
            picker_lines(&conns),
            [
                PickerLine::Header("gestcom".into()),
                PickerLine::Conn(0),
                PickerLine::Header("Vebi".into()),
                PickerLine::Conn(1),
                PickerLine::Conn(2),
            ]
        );
        let area = Rect::new(0, 0, 60, 12);
        let mut buf = Buffer::empty(area);
        let theme = Theme::default();
        let m = Modal::ConnectionPicker { selected: 1 };
        let view = ModalView {
            modal: &m,
            connections: &conns,
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        };
        // A click lands on connections only, by display position.
        let items = view.items(area);
        view.render(area, &mut buf);
        let text: Vec<String> = (0..area.height)
            .map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        insta::assert_snapshot!(text.join("\n"));
        assert_eq!(items.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(items[1].1.y, items[0].1.y + 2, "a header line sits between");
    }

    #[test]
    fn picker_without_groups_has_no_headers() {
        let mut conns = grouped_conns();
        for c in &mut conns {
            c.group = None;
        }
        assert_eq!(
            picker_lines(&conns),
            [
                PickerLine::Conn(0),
                PickerLine::Conn(1),
                PickerLine::Conn(2)
            ]
        );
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
                bindings: &Bindings::defaults(),
                buttons: false,
                icons: IconSet::default(),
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
        check(&Modal::ConnectionForm(Box::new(f.clone())), "m");
        f.field = FormField::Path;
        check(&Modal::ConnectionForm(Box::new(f.clone())), "x");
        f.field = FormField::Production;
        let v = ModalView {
            modal: &Modal::ConnectionForm(Box::new(f)),
            connections: &[],
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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

    /// A [`Modal::ConfirmOp`] about `detail`, seen since `now`.
    fn confirm_op_at(detail: &str, now: Instant) -> Modal {
        let mut m = Modal::confirm_op(
            7,
            1,
            "p".into(),
            detail.into(),
            OpClass::Destructive,
            OpNotes::default(),
        );
        m.set_confirm_op_seen(true, now, None);
        m
    }

    fn confirm_op_modal(detail: &str) -> Modal {
        confirm_op_at(detail, Instant::now())
    }

    #[test]
    fn confirm_op_takes_only_a_letter_after_a_silence() {
        init(Locale::PtBr);
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut m = confirm_op_at("loja.c.drop()", start);
        // The app reads a held key's repeats as presses: every key counts.
        let ignored = [
            key(KeyCode::Char('y')),
            key(KeyCode::Char('N')),
            key(KeyCode::Enter),
            key(KeyCode::Down),
            key(KeyCode::Char('x')),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT),
        ];
        for (i, k) in ignored.into_iter().enumerate() {
            let at = ms(399 * (i as u64 + 1));
            assert_eq!(m.handle_key_at(k, 0, at), ModalOutcome::Stay, "{k:?}");
        }
        let last = 399 * ignored.len() as u64;
        assert!(m.is_silent(ms(last + 399)));
        assert!(!m.is_silent(ms(last + 400)));
        for (c, allow) in [('y', true), ('Y', true), ('n', false), ('N', false)] {
            let k = key(KeyCode::Char(c));
            let got = m.clone().handle_key_at(k, 0, ms(last + 400));
            assert_eq!(got, ModalOutcome::OpAnswer(allow));
        }
        // So does one it has no use for long after the dialog opened, and a
        // repeat where the terminal tells it from a press.
        let late = ms(60_000);
        let held =
            KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat);
        for k in [key(KeyCode::Char('b')), held] {
            let mut m = m.clone();
            assert_eq!(m.handle_key_at(k, 0, late), ModalOutcome::Stay);
            assert!(m.is_silent(late + Duration::from_millis(399)));
        }
        // `Esc` never waits.
        let mut m = confirm_op_at("loja.c.drop()", start);
        assert_eq!(
            m.handle_key_at(key(KeyCode::Esc), 0, start),
            ModalOutcome::OpAnswer(false)
        );
    }

    #[test]
    fn confirm_op_is_silent_until_seen() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut m = Modal::confirm_op(
            7,
            1,
            "p".into(),
            "x".into(),
            OpClass::Admin,
            OpNotes::default(),
        );
        assert!(m.is_silent(ms(60_000)));
        m.set_confirm_op_seen(true, ms(100), None);
        assert!(m.is_silent(ms(499)) && !m.is_silent(ms(500)));
        // Still in view: it goes on.
        m.set_confirm_op_seen(true, ms(200), None);
        assert!(m.is_silent(ms(499)) && !m.is_silent(ms(500)));
        m.restart_silence(ms(900));
        assert!(m.is_silent(ms(1299)) && !m.is_silent(ms(1300)));
        // Out of view nothing ends it; back in view it starts again.
        m.set_confirm_op_seen(false, ms(2000), None);
        m.restart_silence(ms(2000));
        assert!(m.is_silent(ms(60_000)));
        m.set_confirm_op_seen(true, ms(3000), None);
        assert!(m.is_silent(ms(3399)) && !m.is_silent(ms(3400)));
    }

    #[test]
    fn confirm_op_takes_a_y_only_a_second_after_the_last_one() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut m = Modal::confirm_op(
            7,
            1,
            "p".into(),
            "x".into(),
            OpClass::Admin,
            OpNotes::default(),
        );
        m.set_confirm_op_seen(true, ms(100), Some(start));
        let press = |m: &Modal, c, at| m.clone().handle_key_at(key(KeyCode::Char(c)), 0, at);
        for c in ['y', 'Y'] {
            assert_eq!(press(&m, c, ms(999)), ModalOutcome::Stay);
            assert_eq!(press(&m, c, ms(1000)), ModalOutcome::OpAnswer(true));
        }
        // A no needs only the silence.
        assert_eq!(press(&m, 'n', ms(499)), ModalOutcome::Stay);
        assert_eq!(press(&m, 'n', ms(500)), ModalOutcome::OpAnswer(false));
        // The `y` that came too early starts the silence again.
        m.handle_key_at(key(KeyCode::Char('y')), 0, ms(999));
        assert!(m.is_silent(ms(1398)) && !m.is_silent(ms(1399)));
    }

    /// The rows inside the dialog of `m` on a `w` by `h` screen, and whether
    /// its borders say that it goes on above and below.
    fn confirm_op_rows(m: &Modal, w: u16, h: u16, buttons: bool) -> (Vec<String>, bool, bool) {
        let area = Rect::new(0, 0, w, h);
        let v = view_of(m, buttons);
        let r = v.rect(area);
        let mut buf = Buffer::empty(area);
        v.render(area, &mut buf);
        let row = |y: u16, from: u16, to: u16| -> String {
            (from..to).map(|x| buf[(x, y)].symbol()).collect()
        };
        (
            (r.y + 1..r.bottom() - 1)
                .map(|y| row(y, r.x + 2, r.right() - 2))
                .collect(),
            row(r.y, r.x, r.right()).contains('▲'),
            row(r.bottom() - 1, r.x, r.right()).contains('▼'),
        )
    }

    #[test]
    fn confirm_op_wraps_a_long_operation_whole() {
        init(Locale::PtBr);
        // One word of 280 characters, then runs of spaces: nothing is
        // dropped where a row ends.
        let detail = format!(
            "loja.{}.deleteMany({{\"a\": \"{}x\"}}) {}",
            "c".repeat(280),
            " ".repeat(90),
            "palavra ".repeat(12)
        );
        assert!(detail.chars().count() > 450);
        let m = confirm_op_modal(&detail);
        let (rows, up, down) = confirm_op_rows(&m, 80, 24, false);
        assert!(!up && !down);
        let (shown, foot) = rows.split_at(rows.len() - 3);
        assert_eq!(shown.concat().trim_end(), detail.trim_end());
        assert_eq!(foot[0].trim_end(), tr(Msg::MongoClassDestructive));
        assert_eq!(foot[1].trim_end(), "");
        assert_eq!(foot[2].trim_end(), tr(Msg::MongoConfirmOp));
    }

    /// A note takes a row of its own, not one of the operation's, whether or
    /// not that one scrolls.
    #[test]
    fn confirm_op_shows_its_notes() {
        init(Locale::PtBr);
        let (no_tx, capped) = (true, true);
        let none = OpNotes::default();
        for (notes, says) in [
            (OpNotes { no_tx, ..none }, vec![Msg::MongoStandaloneNoTx]),
            (OpNotes { capped, ..none }, vec![Msg::MongoConfirmCapped]),
            (
                OpNotes {
                    no_tx,
                    capped,
                    ..OpNotes::default()
                },
                vec![Msg::MongoStandaloneNoTx, Msg::MongoConfirmCapped],
            ),
            (
                OpNotes {
                    capped,
                    leaves_tx: true,
                    saves_earlier: true,
                    ..none
                },
                vec![
                    Msg::MongoConfirmCapped,
                    Msg::MongoConfirmLeavesTx,
                    Msg::MongoConfirmSavesEarlier,
                ],
            ),
        ] {
            for detail in ["loja.c.drop()".to_string(), "abcdefghij".repeat(300)] {
                confirm_op_shows(&detail, notes, &says);
            }
        }
    }

    fn confirm_op_shows(detail: &str, notes: OpNotes, says: &[Msg]) {
        let class = OpClass::Destructive;
        let mut m = Modal::confirm_op(7, 1, "p".into(), detail.into(), class, notes);
        let mut seen = String::new();
        for step in 0.. {
            let (rows, up, down) = confirm_op_rows(&m, 80, 24, false);
            assert_eq!(up, step > 0);
            let (shown, foot) = rows.split_at(rows.len() - 3 - says.len());
            let foot: Vec<&str> = foot.iter().map(|r| r.trim_end()).collect();
            let class = class.localized();
            let mut want = vec![class.as_str()];
            want.extend(says.iter().map(|msg| tr(*msg)));
            want.extend(["", tr(Msg::MongoConfirmOp)]);
            assert_eq!(foot, want);
            if !down {
                seen.push_str(shown.concat().trim_end());
                break;
            }
            seen.push_str(&shown[0]);
            m.handle_key(key(KeyCode::Down), 0);
            m.clamp_confirm_op(Rect::new(0, 0, 80, 24));
        }
        assert_eq!(seen, detail);
    }

    #[test]
    fn confirm_op_scrolls_what_does_not_fit() {
        init(Locale::PtBr);
        // Wide characters: 38 to a row.
        let detail: String = (0..38 * 30)
            .map(|i| char::from_u32(0x4e00 + i).unwrap())
            .collect();
        let area = Rect::new(0, 0, 80, 24);
        for buttons in [false, true] {
            let mut m = confirm_op_modal(&detail);
            let mut seen = String::new();
            for step in 0.. {
                let (rows, up, down) = confirm_op_rows(&m, 80, 24, buttons);
                // The question never scrolls away.
                assert_eq!(rows[rows.len() - 1].trim_end(), tr(Msg::MongoConfirmOp));
                assert_eq!(up, step > 0);
                // A wide character leaves a blank cell after it.
                let text = |r: &String| r.replace(' ', "");
                if !down {
                    seen.extend(rows[..rows.len() - 3].iter().map(text));
                    break;
                }
                seen.push_str(&text(&rows[0]));
                assert_eq!(m.handle_key(key(KeyCode::Down), 0), ModalOutcome::Stay);
                m.clamp_confirm_op(area);
            }
            assert_eq!(seen, detail);
            // Past the end is the end: one step back moves.
            m.handle_key(key(KeyCode::End), 0);
            m.clamp_confirm_op(area);
            let last = confirm_op_rows(&m, 80, 24, buttons).0;
            m.handle_key(key(KeyCode::Up), 0);
            assert_ne!(confirm_op_rows(&m, 80, 24, buttons).0, last);
            m.handle_key(key(KeyCode::Home), 0);
            assert!(!confirm_op_rows(&m, 80, 24, buttons).1);
        }
        let text = screen_text(&render_term(&confirm_op_modal(&detail), 80, 24));
        assert!(text.contains(tr(Msg::MongoConfirmOpScrollHint)), "{text}");
    }

    #[test]
    fn confirm_analyze_says_what_happens() {
        init(Locale::PtBr);
        let theme = Theme::default();
        let rows = |m: &Modal| {
            ModalView {
                modal: m,
                connections: &[],
                theme: &theme,
                bindings: &Bindings::defaults(),
                buttons: false,
                icons: IconSet::default(),
            }
            .rect(Rect::new(0, 0, 80, 24))
            .height
        };
        let mut m = Modal::ConfirmAnalyze {
            tab: 3,
            items: vec!["delete from t".into()],
            production: false,
            mysql: false,
        };
        let text = render(&m, &[]);
        for s in [
            tr(Msg::AnalyzeTitle),
            tr(Msg::AnalyzeConfirm),
            "  delete from t",
            tr(Msg::ConfirmHint),
        ] {
            assert!(text.contains(s), "{s}: {text}");
        }
        assert!(!text.contains(tr(Msg::ProductionTitle)), "{text}");
        assert!(!text.contains("MyISAM"), "{text}");
        assert_eq!(rows(&m), 2 + 3);
        assert_eq!(m.handle_key(key(KeyCode::Char('y')), 0), ModalOutcome::Stay);
        assert_eq!(
            m.handle_key(key(KeyCode::Enter), 0),
            ModalOutcome::Confirmed(ModalAction::RunAnalyze(3))
        );
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
        // Production and MySQL: both said; ten statements, then the rest.
        let m = Modal::ConfirmAnalyze {
            tab: 3,
            items: (0..12).map(|i| format!("update t{i} set x = 1")).collect(),
            production: true,
            mysql: true,
        };
        let text = render(&m, &[]);
        for s in [
            format!("● {}", tr(Msg::ProductionTitle)),
            tr(Msg::AnalyzeNonTransactional).to_string(),
            "update t9 set x = 1".to_string(),
            crate::i18n::trf(Msg::DestructiveMore, &[("n", &2)]),
        ] {
            assert!(text.contains(&s), "{s}: {text}");
        }
        assert!(!text.contains("update t10"), "{text}");
        assert_eq!(rows(&m), 1 + 1 + 10 + 1 + 1 + 3);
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
        let area = Rect::new(0, 0, 100, 100);
        let mut buf = Buffer::empty(area);
        let theme = Theme::default();
        ModalView {
            modal: &help,
            connections: &[],
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        }
        .render(area, &mut buf);
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        // Palette-only actions have no keys to show.
        for a in Action::ALL
            .iter()
            .filter(|a| !Action::PALETTE_ONLY.contains(a))
        {
            assert!(text.contains(tr(a.help_title())), "{a:?}");
            let label = Bindings::defaults().keys_label(*a).unwrap_or_default();
            assert!(text.contains(&label), "{a:?} {label}");
        }
        assert!(text.contains(tr(Msg::HelpGlobal)));
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 2));
        ModalView {
            modal: &help,
            connections: &[],
            theme: &theme,
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        }
        .render(Rect::new(0, 0, 3, 2), &mut buf);
    }

    fn help_text(vim: bool) -> Vec<String> {
        help_lines(&Theme::default(), vim, &Bindings::defaults())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn help_marks_the_typing_keys_that_work_outside_the_editor() {
        let lines = help_text(false);
        // One row for Help, the `?` marked, and the note.
        let row = lines.iter().find(|l| l.contains(tr(Msg::KeyHelp))).unwrap();
        assert!(row.contains("F12 / ?*"), "{row}");
        assert!(lines.iter().any(|l| l.contains(tr(Msg::HelpTextKeysNote))));
        // A key with Ctrl/Alt is not marked.
        let row = lines.iter().find(|l| l.contains(tr(Msg::KeyQuit))).unwrap();
        assert!(!row.contains('*'), "{row}");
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
            for (keys, m) in crate::app::keys::VIM_HELP.iter().chain(GRID_VIM_HELP) {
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
    fn completion_notes_name_the_palette_key() {
        init(Locale::En);
        let text = |b: &Bindings| -> Vec<String> {
            help_lines(&Theme::default(), true, b)
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let keys = |toml: &str| {
            let t: toml::Table = toml.parse().unwrap();
            crate::config::keys::KeySettings::from_value(&t["keys"])
        };
        let note = |m: Msg, key: &str| format!("  {}", trf(m, &[("key", &key)]));
        let lines = text(&Bindings::defaults());
        assert!(lines.contains(&note(Msg::CompletionHelpPaletteNote, "Ctrl+P")));
        assert!(lines.contains(&note(Msg::CompletionHelpVimNote, "Ctrl+P")));
        let (b, _) = Bindings::build(
            &keys("[keys]\ncommand_palette = \"Ctrl+K\""),
            crate::config::settings::Keymap::Vim,
        );
        let lines = text(&b);
        assert!(lines.contains(&note(Msg::CompletionHelpPaletteNote, "Ctrl+K")));
        assert!(lines.contains(&note(Msg::CompletionHelpVimNote, "Ctrl+K")));
        // Without a palette key the notes have nothing to say.
        let (b, _) = Bindings::build(
            &keys("[keys]\ncommand_palette = []"),
            crate::config::settings::Keymap::Vim,
        );
        let lines = text(&b);
        let palette = tr(Msg::CompletionHelpPaletteNote).replace("{key}", "");
        assert!(
            !lines.iter().any(|l| l.contains(palette.trim())),
            "{lines:?}"
        );
    }

    #[test]
    fn help_has_panel_and_navigation_sections() {
        init(Locale::PtBr);
        let lines: Vec<String> = help_lines(&Theme::default(), false, &Bindings::defaults())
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
                bindings: &Bindings::defaults(),
                buttons: false,
                icons: IconSet::default(),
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
        assert!(help_max_scroll(area, false, &Bindings::defaults()) > 0);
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
        let tall = help_len(false, &Bindings::defaults()) + 2;
        assert_eq!(
            help_max_scroll(Rect::new(0, 0, 100, tall), false, &Bindings::defaults()),
            0
        );
        assert!(help_max_scroll(Rect::new(0, 0, 100, tall - 1), false, &Bindings::defaults()) > 0);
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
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
            bindings: &Bindings::defaults(),
            buttons: false,
            icons: IconSet::default(),
        };
        let r = v.rect(area);
        let (x, y) = v.cursor(area).expect("cursor");
        assert!(x < r.x + r.width - 2, "cursor {x} past the field of {r:?}");
        assert_eq!(term.backend().buffer()[(x - 1, y)].symbol(), "•");
    }

    fn with_buttons(m: &Modal) -> ratatui::Terminal<ratatui::backend::TestBackend> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let theme = Theme::default();
        term.draw(|f| {
            f.render_widget(
                ModalView {
                    modal: m,
                    connections: &[],
                    theme: &theme,
                    bindings: &Bindings::defaults(),
                    buttons: true,
                    icons: IconSet::default(),
                },
                f.area(),
            )
        })
        .unwrap();
        term
    }

    fn view_of(m: &Modal, buttons: bool) -> ModalView<'_> {
        // Leaked: a theme and bindings that live as long as the test.
        let theme: &'static Theme = Box::leak(Box::default());
        let bindings: &'static Bindings = Box::leak(Box::new(Bindings::defaults()));
        ModalView {
            modal: m,
            connections: &[],
            theme,
            bindings,
            buttons,
            icons: IconSet::default(),
        }
    }

    fn confirm(on_yes: ModalAction) -> Modal {
        Modal::Confirm {
            title: "Excluir conexão".into(),
            message: "Excluir a conexão \"local\"?".into(),
            on_yes,
        }
    }

    fn tx_close_modal() -> Modal {
        Modal::TxClose {
            tab: 1,
            tab_title: "console-1".into(),
            target: TxTarget::Editor,
            then: AfterTx::CloseTab,
        }
    }

    /// `(label, key text, danger)` of each button of `m`.
    fn summary(m: &Modal) -> Vec<(Msg, &'static str, bool)> {
        view_of(m, true)
            .buttons()
            .iter()
            .map(|b| (b.label, b.key_text, b.tone == Tone::Danger))
            .collect()
    }

    #[test]
    fn dialog_buttons_follow_the_hint_table() {
        use Msg::*;
        let host_key = host_key_modal(None, "");
        let form = Modal::ConnectionForm(Box::default());
        let prompt = Modal::Prompt {
            title: "t".into(),
            input: String::new(),
            on_submit: PromptAction::NewFile(PathBuf::new()),
        };
        assert_eq!(
            summary(&confirm(ModalAction::Quit)),
            [(BtnConfirm, "Enter", false), (BtnCancel, "Esc", false)]
        );
        assert_eq!(
            summary(&prompt),
            [(BtnOk, "Enter", false), (BtnCancel, "Esc", false)]
        );
        assert_eq!(
            summary(&form),
            [
                (BtnSave, "Enter", false),
                (BtnTestConnection, "Ctrl+T", false),
                (BtnCancel, "Esc", false)
            ]
        );
        assert_eq!(
            summary(&tx_close_modal()),
            [
                (BtnCommit, "C", false),
                (BtnRollback, "R", true),
                (BtnCancel, "Esc", false)
            ]
        );
        assert_eq!(
            summary(&Modal::ConnectionPicker { selected: 0 }),
            [
                (BtnChoose, "Enter", false),
                (BtnNew, "a", false),
                (BtnCancel, "Esc", false)
            ]
        );
        assert_eq!(
            summary(&Modal::DatabasePicker {
                conn_id: "c".into(),
                items: None,
                selected: 0
            }),
            [(BtnChoose, "Enter", false), (BtnBack, "Esc", false)]
        );
        assert_eq!(
            summary(&export_form(true)),
            [(BtnExport, "Enter", false), (BtnCancel, "Esc", false)]
        );
        assert_eq!(
            summary(&Modal::AiKey {
                provider: ProviderKind::Anthropic,
                input: PasswordInput::default(),
                from_env: false,
                error: None
            }),
            [
                (BtnSave, "Enter", false),
                (BtnDeleteKey, "Ctrl+D", false),
                (BtnCancel, "Esc", false)
            ]
        );
        assert_eq!(
            summary(&host_key),
            [(BtnTrust, "y", false), (BtnRefuse, "n", false)]
        );
        assert_eq!(
            summary(&kbd_modal()),
            [(BtnSend, "Enter", false), (BtnCancel, "Esc", false)]
        );
        assert_eq!(
            summary(&Modal::Palette(PaletteState::new())),
            [(BtnRun, "Enter", false), (BtnClose, "Esc", false)]
        );
        assert_eq!(
            summary(&Modal::Help {
                scroll: 0,
                vim: false
            }),
            [(BtnClose, "Esc", false)]
        );
        assert_eq!(
            summary(&Modal::AiNotice {
                conv_tab: 1,
                cfg: Box::default(),
                cloud: false,
                provider_label: "p".into()
            }),
            [(BtnConfirm, "Enter", false), (BtnCancel, "Esc", false)]
        );
        assert_eq!(
            summary(&Modal::ConfirmDestructive {
                tab: 1,
                items: Vec::new()
            }),
            [(BtnRunAnyway, "Enter", true), (BtnCancel, "Esc", false)]
        );
        assert_eq!(
            summary(&confirm_op_modal("x")),
            [(BtnRunAnyway, "y", true), (BtnRefuse, "n", false)]
        );
    }

    #[test]
    fn confirm_is_danger_only_for_the_destructive_actions() {
        let danger = |a| summary(&confirm(a))[0].2;
        assert!(danger(ModalAction::DeleteFile(PathBuf::new())));
        assert!(danger(ModalAction::DeleteConnection("c".into())));
        assert!(danger(ModalAction::AbortTx(1)));
        assert!(danger(ModalAction::RunAbortingTx {
            tab: 1,
            kind: RunKind::Query,
            confirmed: None,
            params: None,
            part: None,
        }));
        assert!(!danger(ModalAction::Quit));
        assert!(!danger(ModalAction::CloseTab(1)));
    }

    #[test]
    fn text_view_buttons() {
        use Msg::*;
        let tv = Modal::TextView(TextViewState::new("t", "x"));
        assert_eq!(
            summary(&tv),
            [
                (BtnCopy, "y", false),
                (BtnWrap, "w", false),
                (BtnClose, "Esc", false)
            ]
        );
    }

    #[test]
    fn every_button_key_acts_like_the_typed_key() {
        // The key of a button is the key the hint names.
        let m = tx_close_modal();
        let keys: Vec<KeyEvent> = view_of(&m, true).buttons().iter().map(|b| b.key).collect();
        let mut a = m.clone();
        assert_eq!(a.handle_key(keys[0], 0), ModalOutcome::TxCommit);
        let mut a = m.clone();
        assert_eq!(a.handle_key(keys[1], 0), ModalOutcome::TxRollback);
        let mut a = m;
        assert_eq!(a.handle_key(keys[2], 0), ModalOutcome::Close);
        let mut c = confirm(ModalAction::Quit);
        assert_eq!(
            c.handle_key(view_of(&c, true).buttons()[0].key, 0),
            ModalOutcome::Confirmed(ModalAction::Quit)
        );
    }

    #[test]
    fn rects_and_close_are_empty_without_buttons() {
        let m = confirm(ModalAction::Quit);
        let area = Rect::new(0, 0, 80, 24);
        assert!(view_of(&m, false).button_rects(area).is_empty());
        assert!(view_of(&m, false).close_rect(area).is_none());
        let v = view_of(&m, true);
        let rect = v.rect(area);
        let rects = v.button_rects(area);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].1.x, rect.x + 2);
        assert_eq!(rects[0].1.y, rect.bottom() - 1);
        let close = v.close_rect(area).unwrap();
        assert_eq!((close.x, close.y), (rect.right() - 3, rect.y));
    }

    /// The text of the cells of `rect` on the screen drawn for `m`.
    fn cells_at(m: &Modal, area: Rect, rect: Rect) -> String {
        let mut buf = Buffer::empty(area);
        view_of(m, false).render(area, &mut buf);
        (rect.x..rect.right())
            .map(|x| buf[(x, rect.y)].symbol().to_string())
            .collect()
    }

    #[test]
    fn form_field_rects_follow_the_visible_rows() {
        init(Locale::PtBr);
        let area = Rect::new(0, 0, 80, 24);
        let f = ConnectionFormState {
            kind: DriverKind::Postgres,
            ..Default::default()
        };
        let m = Modal::ConnectionForm(Box::new(f));
        let rects = view_of(&m, false).field_rects(area);
        let Modal::ConnectionForm(f) = &m else {
            panic!()
        };
        assert_eq!(
            rects.iter().map(|(h, _)| *h).collect::<Vec<_>>(),
            f.fields()
                .into_iter()
                .map(FieldHit::Form)
                .collect::<Vec<_>>()
        );
        let port = rects
            .iter()
            .find(|(h, _)| *h == FieldHit::Form(FormField::Port))
            .unwrap()
            .1;
        assert!(cells_at(&m, area, port).starts_with(tr(Msg::FormPort)));
    }

    #[test]
    fn form_field_rects_only_cover_fields_on_screen() {
        init(Locale::PtBr);
        // A short terminal scrolls the form down to the focused field.
        let area = Rect::new(0, 0, 80, 12);
        let f = ConnectionFormState {
            kind: DriverKind::Postgres,
            ssh_on: true,
            field: FormField::SshKey,
            ..Default::default()
        };
        let m = Modal::ConnectionForm(Box::new(f));
        let rects = view_of(&m, false).field_rects(area);
        let rect = view_of(&m, false).rect(area);
        assert!(rects.len() < 12, "{rects:?}");
        assert!(rects
            .iter()
            .any(|(h, _)| *h == FieldHit::Form(FormField::SshKey)));
        assert!(!rects
            .iter()
            .any(|(h, _)| *h == FieldHit::Form(FormField::Name)));
        for (_, r) in &rects {
            assert!(r.y > rect.y && r.bottom() < rect.bottom(), "{r:?}");
        }
        let key = rects
            .iter()
            .find(|(h, _)| *h == FieldHit::Form(FormField::SshKey))
            .unwrap()
            .1;
        assert!(cells_at(&m, area, key).starts_with(tr(Msg::FormSshKey)));
    }

    #[test]
    fn export_field_rects_cover_the_options() {
        init(Locale::PtBr);
        let area = Rect::new(0, 0, 80, 24);
        let m = export_form(true);
        let rects = view_of(&m, false).field_rects(area);
        let at = |h: FieldHit| rects.iter().find(|(x, _)| *x == h).map(|(_, r)| *r);
        let prev = at(FieldHit::ExportFormat(Format::Csv)).unwrap();
        let next = at(FieldHit::ExportFormat(Format::Json)).unwrap();
        assert_eq!(cells_at(&m, area, prev), "◀");
        assert!(cells_at(&m, area, next).ends_with('▶'));
        let scope = at(FieldHit::ExportScope(ExportScope::All)).unwrap();
        assert_eq!(scope.y, prev.y + 1);
        assert!(at(FieldHit::ExportHeaders).is_some());
        assert!(at(FieldHit::Export(ExportField::Path)).is_some());
        // No scope field, no scope option.
        let m = export_form(false);
        assert!(!view_of(&m, false)
            .field_rects(area)
            .iter()
            .any(|(h, _)| matches!(h, FieldHit::ExportScope(_))));
        // Nothing while connecting.
        let mut st = export_state(&m).clone();
        st.connecting = Some(1);
        assert!(view_of(&Modal::Export(st), false)
            .field_rects(area)
            .is_empty());
    }

    #[test]
    fn click_field_steps_like_the_keys() {
        init(Locale::PtBr);
        let mut m = export_form(true);
        assert!(m.click_field(FieldHit::ExportFormat(Format::Json)));
        let st = export_state(&m);
        assert_eq!(st.format, Format::Json);
        assert_eq!(st.path, "~/console-1.json");
        assert!(m.click_field(FieldHit::ExportScope(ExportScope::All)));
        assert_eq!(export_state(&m).scope, ExportScope::All);
        let mut m = export_form(false);
        assert!(!m.click_field(FieldHit::ExportScope(ExportScope::All)));
        assert_eq!(export_state(&m).scope, ExportScope::Loaded);
        let Modal::Export(st) = &mut m else { panic!() };
        st.connecting = Some(1);
        assert!(!m.click_field(FieldHit::ExportHeaders));
        let mut m = Modal::CopyAs(CopyAsState {
            format: Format::Csv,
            headers: true,
        });
        assert!(m.click_field(FieldHit::CopyFormat(Format::Json)));
        assert!(m.click_field(FieldHit::CopyHeaders));
        assert!(matches!(&m, Modal::CopyAs(s) if s.format == Format::Json && !s.headers));
    }

    #[test]
    fn buttons_false_keeps_the_hint() {
        init(Locale::PtBr);
        let m = confirm(ModalAction::Quit);
        let text = screen_text(&render_term(&m, 80, 24));
        assert!(text.contains(tr(Msg::ConfirmHint)), "{text}");
        assert!(!text.contains('×'), "{text}");
        let term = with_buttons(&m);
        let text = screen_text(&term);
        assert!(!text.contains(tr(Msg::ConfirmHint)), "{text}");
        assert!(text.contains('×'), "{text}");
        // The close mark can act: it is drawn as a button, not dim.
        let cell = term
            .backend()
            .buffer()
            .content()
            .iter()
            .find(|c| c.symbol() == "×")
            .expect("the close mark");
        assert_eq!(cell.fg, Theme::default().text);
    }

    #[test]
    fn confirm_with_buttons_80x24() {
        init(Locale::PtBr);
        let m = confirm(ModalAction::DeleteConnection("c".into()));
        insta::assert_snapshot!("confirm_buttons_80x24", with_buttons(&m).backend());
    }

    #[test]
    fn tx_close_with_buttons_80x24() {
        init(Locale::PtBr);
        insta::assert_snapshot!(
            "tx_close_buttons_80x24",
            with_buttons(&tx_close_modal()).backend()
        );
    }

    #[test]
    fn export_with_buttons_80x24() {
        init(Locale::PtBr);
        insta::assert_snapshot!(
            "export_buttons_80x24",
            with_buttons(&export_form(true)).backend()
        );
    }

    #[test]
    fn connection_form_with_buttons_80x24() {
        init(Locale::PtBr);
        let mut f = ConnectionFormState::edit(&net_conn(TxDefault::Manual));
        f.field = FormField::Host;
        let m = Modal::ConnectionForm(Box::new(f));
        insta::assert_snapshot!("connection_form_buttons_80x24", with_buttons(&m).backend());
    }

    // --- Docker origin (design 2026-12-11-conexoes-docker §8) ---

    use crate::config::connections::{DockerLink, DockerTarget};
    use crate::docker::Candidate;

    fn cand(label: &str, kind: DriverKind, running: bool, port: Option<u16>) -> Candidate {
        let (project, service) = label.split_once(" · ").unwrap_or((label, ""));
        let target = if service.is_empty() {
            DockerTarget::Container {
                container: label.into(),
            }
        } else {
            DockerTarget::Compose {
                project: project.into(),
                service: service.into(),
            }
        };
        Candidate {
            kind,
            label: label.into(),
            suggested_name: label.replace(" · ", "-"),
            image: match kind {
                DriverKind::Postgres => "postgres:16".into(),
                DriverKind::Mariadb => "mariadb:11.4".into(),
                _ => "mysql:8.0".into(),
            },
            running,
            host: "127.0.0.1".into(),
            port,
            selectable: !running || port.is_some(),
            user: Some("app".into()),
            user_from: Some("POSTGRES_USER"),
            password: Some(Secret::new("segredo".into())),
            password_from: Some("POSTGRES_PASSWORD"),
            database: Some("app".into()),
            database_from: Some("POSTGRES_DB"),
            auth_source: None,
            link: DockerLink {
                target,
                container_port: None,
            },
        }
    }

    /// The four containers of the design's sketch.
    fn sketch() -> Vec<Candidate> {
        vec![
            cand("meuprojeto · db", DriverKind::Postgres, true, Some(55432)),
            cand("loja · mariadb", DriverKind::Mariadb, true, Some(3307)),
            cand("legado-mysql", DriverKind::Mysql, false, Some(3308)),
            cand("api-cache", DriverKind::Postgres, true, None),
        ]
    }

    fn found_form() -> ConnectionFormState {
        ConnectionFormState {
            docker: DockerScan::Found(sketch()),
            ..Default::default()
        }
    }

    #[test]
    fn origin_hidden_without_docker() {
        for scan in [
            DockerScan::Pending,
            DockerScan::Unavailable,
            DockerScan::Found(vec![]),
        ] {
            let f = ConnectionFormState {
                docker: scan,
                ..Default::default()
            };
            assert!(!f.origin_shown());
            assert!(!f.fields().contains(&FormField::Origin));
        }
    }

    #[test]
    fn origin_shown_when_found() {
        let f = found_form();
        assert!(f.origin_shown());
        assert_eq!(f.fields()[0], FormField::Origin);
        assert!(!f.fields().contains(&FormField::Container));
        assert_eq!(f.field, FormField::Name);
    }

    #[test]
    fn origin_shown_when_editing_a_link_without_docker() {
        let mut c = net_conn(TxDefault::Default);
        if let ConnectionParams::Network {
            docker,
            tls_ca,
            tls,
            ..
        } = &mut c.params
        {
            *tls = TlsMode::Prefer;
            *tls_ca = None;
            *docker = Some(sketch()[0].link.clone());
        }
        let mut f = ConnectionFormState::edit(&c);
        f.docker = DockerScan::Unavailable;
        assert!(f.origin_shown());
        assert_eq!(
            &f.fields()[..3],
            &[FormField::Origin, FormField::Container, FormField::Name]
        );
        assert!(!f.fields().contains(&FormField::Ssh));
        assert!(f.docker_hints.iter().any(|(fl, _)| *fl == FormField::Port));
        // Manual drops the link.
        f.field = FormField::Origin;
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Right), 0);
        let f = form_of(&m);
        assert_eq!(f.docker_link, None);
        assert!(f.fields().contains(&FormField::Ssh));
        let (saved, _) = f.validate(|| "x".into()).unwrap();
        assert_eq!(saved.docker(), None);
    }

    #[test]
    fn choosing_docker_opens_the_list() {
        let mut f = found_form();
        f.field = FormField::Origin;
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Right), 0);
        let f = form_of(&m);
        assert_eq!(f.docker_picker, Some(0));
        assert!(f.docker_rescan);
        assert_eq!(f.docker_link, None);
    }

    #[test]
    fn picking_fills_the_form() {
        init(Locale::PtBr);
        let mut f = found_form();
        f.field = FormField::Origin;
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Char(' ')), 0);
        assert_eq!(m.handle_key(key(KeyCode::Enter), 0), ModalOutcome::Stay);
        let f = form_of(&m);
        assert_eq!(f.docker_picker, None);
        assert_eq!(f.field, FormField::Name);
        assert_eq!(f.kind, DriverKind::Postgres);
        assert_eq!((f.host.as_str(), f.port.as_str()), ("127.0.0.1", "55432"));
        assert_eq!(f.user, "app");
        assert_eq!(f.password.as_ref().map(Secret::expose), Some("segredo"));
        assert_eq!(f.database, "app");
        assert_eq!(f.name, "meuprojeto-db");
        assert_eq!(f.docker_link, Some(sketch()[0].link.clone()));
        assert!(!f.fields().contains(&FormField::Ssh));
        assert_eq!(f.fields()[1], FormField::Container);
        let hint = |field| {
            f.docker_hints
                .iter()
                .find(|(fl, _)| *fl == field)
                .map(|(_, h)| h.clone())
        };
        assert_eq!(hint(FormField::User).as_deref(), Some("de POSTGRES_USER"));
        assert_eq!(
            hint(FormField::Port).as_deref(),
            Some(tr(Msg::FormDockerPortLive))
        );
        // A name already typed is kept.
        let mut f = found_form();
        f.name = "minha".into();
        f.apply_candidate(&sketch()[1]);
        assert_eq!(f.name, "minha");
        assert_eq!(f.kind, DriverKind::Mariadb);
        let (saved, password) = f.validate(|| "x".into()).unwrap();
        assert_eq!(saved.docker(), Some(&sketch()[1].link));
        assert_eq!(password.as_ref().map(Secret::expose), Some("segredo"));
    }

    #[test]
    fn esc_in_list_keeps_manual() {
        let mut f = found_form();
        f.field = FormField::Origin;
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Right), 0);
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Stay);
        let f = form_of(&m);
        assert_eq!(f.docker_picker, None);
        assert_eq!(f.docker_link, None);
        // A second Esc closes the form.
        assert_eq!(m.handle_key(key(KeyCode::Esc), 0), ModalOutcome::Close);
    }

    #[test]
    fn container_row_reopens_the_list() {
        let mut f = found_form();
        f.apply_candidate(&sketch()[0]);
        f.field = FormField::Container;
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Enter), 0);
        assert_eq!(form_of(&m).docker_picker, Some(0));
        m.handle_key(key(KeyCode::Down), 0);
        m.handle_key(key(KeyCode::Enter), 0);
        assert_eq!(form_of(&m).kind, DriverKind::Mariadb);
        assert_eq!(form_of(&m).port, "3307");
    }

    #[test]
    fn kind_skips_sqlite_when_linked() {
        let mut f = found_form();
        f.apply_candidate(&sketch()[0]);
        f.field = FormField::Kind;
        let mut m = Modal::ConnectionForm(Box::new(f));
        for _ in 0..6 {
            m.handle_key(key(KeyCode::Right), 0);
            assert_ne!(form_of(&m).kind, DriverKind::Sqlite);
        }
    }

    #[test]
    fn editing_a_field_drops_its_hint() {
        let mut f = found_form();
        f.apply_candidate(&sketch()[0]);
        f.field = FormField::User;
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Char('x')), 0);
        let f = form_of(&m);
        assert!(!f.docker_hints.iter().any(|(fl, _)| *fl == FormField::User));
        assert!(f.docker_hints.iter().any(|(fl, _)| *fl == FormField::Port));
    }

    #[test]
    fn unpublished_row_is_refused() {
        let mut f = found_form();
        f.docker_picker = Some(3);
        let mut m = Modal::ConnectionForm(Box::new(f));
        m.handle_key(key(KeyCode::Enter), 0);
        let f = form_of(&m);
        assert_eq!(f.docker_picker, Some(3));
        assert_eq!(f.docker_link, None);
        assert_eq!(f.error, Some(Msg::FormDockerUnpublished));
    }

    #[test]
    fn list_rows_are_clickable() {
        let mut f = found_form();
        f.docker_picker = Some(0);
        let mut m = Modal::ConnectionForm(Box::new(f));
        let area = Rect::new(0, 0, 80, 24);
        let items = view_of(&m, false).items(area);
        assert_eq!(items.len(), 4);
        assert!(m.select_item(2, 0));
        assert_eq!(form_of(&m).docker_picker, Some(2));
    }

    fn render_icons(m: &Modal, icons: IconSet) -> ratatui::Terminal<ratatui::backend::TestBackend> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let theme = Theme::default();
        term.draw(|f| {
            f.render_widget(
                ModalView {
                    modal: m,
                    connections: &[],
                    theme: &theme,
                    bindings: &Bindings::defaults(),
                    buttons: true,
                    icons,
                },
                f.area(),
            )
        })
        .unwrap();
        term
    }

    #[test]
    fn docker_form_snapshots() {
        init(Locale::PtBr);
        let mut f = found_form();
        f.apply_candidate(&sketch()[0]);
        f.field = FormField::Container;
        let mut m = Modal::ConnectionForm(Box::new(f));
        let term = render_icons(&m, IconSet::Emoji);
        let text = screen_text(&term);
        assert!(text.contains("🐳"), "{text}");
        assert!(text.contains("de POSTGRES_USER"), "{text}");
        assert!(text.contains(tr(Msg::FormDockerPortLive)), "{text}");
        insta::assert_snapshot!("connection_form_docker_80x24", term.backend());

        if let Modal::ConnectionForm(f) = &mut m {
            f.docker_picker = Some(0);
        }
        let term = render_icons(&m, IconSet::Emoji);
        let text = screen_text(&term);
        assert!(text.contains(tr(Msg::FormDockerTitle)), "{text}");
        assert!(text.contains("127.0.0.1:55432"), "{text}");
        assert!(text.contains(tr(Msg::FormDockerStopped)), "{text}");
        assert!(text.contains(tr(Msg::FormDockerNoPort)), "{text}");
        insta::assert_snapshot!("docker_list_80x24", term.backend());

        let m = Modal::ConnectionForm(Box::new(found_form()));
        let term = render_icons(&m, IconSet::Emoji);
        let text = screen_text(&term);
        // An emoji takes two cells: the hidden one reads as a space.
        assert!(text.contains("🐘  postgres"), "{text}");
        insta::assert_snapshot!("connection_form_kind_icons_80x24", term.backend());
        let term = render_icons(&m, IconSet::None);
        let text = screen_text(&term);
        assert!(!text.contains("🐘"), "{text}");
        assert!(text.contains("docker"), "{text}");
    }
}
