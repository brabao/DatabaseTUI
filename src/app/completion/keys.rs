//! The completion keys in the editor: the list, accepting an item, the
//! snippet session and the auto-open timer.

use std::ops::Range;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::Trigger;
use crate::app::layout::Focus;
use crate::app::tabs::ActiveSnippet;
use crate::app::App;
use crate::config::settings::Keymap;
use crate::editor::completion::CompletionState;
use crate::editor::tokens::TokenCache;
use crate::editor::vim::Mode;
use crate::editor::{Buffer, SessionStep, SnippetSession};
use crate::i18n::{tr, Msg};
use crate::lang::Language;
use crate::metadata::{Catalog, LoadState, MetaKey};
use crate::mongo::complete::{self as mongo_complete, Context as MongoContext, Want};
use crate::mongo::sql::select_at;
use crate::snippets::SnippetStore;
use crate::sql::complete::{
    analyze, complete, path_end, replace_range, sampled_collections, Clause, Completion, Context,
    ContextKind, Insertion, ItemKind, MetaStatus, Request, Source,
};
use crate::sql::{statement_at, tokenize, Dialect, TokenKind};
use crate::ui::statusbar::MessageLevel;

/// A snippet being filled in, as vim's `.` records it: its text, where it
/// starts in the buffer and the cursor's offset in it (chars).
#[derive(Debug, Clone)]
pub(in crate::app) struct SnippetEdit {
    start: usize,
    text: String,
    cursor: usize,
}

impl SnippetEdit {
    fn of(session: &SnippetSession, buf: &Buffer) -> SnippetEdit {
        let (text, cursor) = session.final_text(buf);
        SnippetEdit {
            start: session.text_start(buf),
            text,
            cursor,
        }
    }
}

/// How long `Ctrl+Space` shows "no suggestions" when nothing fits.
const EMPTY_FOR: Duration = Duration::from_millis(1500);

/// The editor before a key, to tell afterwards what the key did.
#[derive(Debug, Clone, Copy)]
pub(in crate::app) struct KeyWatch {
    /// The active tab.
    tab: u64,
    /// Its buffer's version.
    version: u64,
}

/// What the cursor's statement says, per language.
enum Analysis {
    /// SQL, in the tab's dialect; [`Dialect::Mongodb`] in a `SELECT` of a
    /// MongoDB tab.
    Sql { context: Context, dialect: Dialect },
    /// The MongoDB shell (its offsets count from the cursor's statement).
    Mongo(MongoContext),
}

/// The analyzed cursor of a tab: the context, and where accepting an item
/// writes, in chars of the buffer.
struct Analyzed {
    analysis: Analysis,
    /// What `Enter` replaces.
    enter: Range<usize>,
    /// What `Tab` replaces (through the rest of the name).
    tab: Range<usize>,
    /// What `Tab` replaces with a field: in a `SELECT` of a MongoDB tab,
    /// through the rest of the path; elsewhere the same as `tab`.
    tab_field: Range<usize>,
    /// The cursor.
    cursor: usize,
}

impl Analyzed {
    /// Whether some kind of name fits at the cursor.
    fn fits(&self) -> bool {
        match &self.analysis {
            Analysis::Sql { context, .. } => context.kind != ContextKind::None,
            Analysis::Mongo(context) => context.fits(),
        }
    }

    /// Whether the cursor is inside the arguments of a call of the MongoDB
    /// shell.
    fn in_arguments(&self) -> bool {
        matches!(&self.analysis, Analysis::Mongo(context)
            if matches!(context.want, Want::Argument { .. }))
    }

    /// Whether fields that load may join what the list shows, or be the
    /// first to show: in the arguments of a call of the MongoDB shell, and
    /// where a `SELECT` of a MongoDB tab names one.
    fn waits_for_fields(&self) -> bool {
        self.in_arguments()
            || matches!(&self.analysis, Analysis::Sql { context, dialect: Dialect::Mongodb }
                if !sampled_collections(context).is_empty())
    }

    /// Each (database, collection) of a MongoDB tab whose fields the cursor
    /// asks for, when the tab's `db` is `database`.
    fn sampled<'a>(&'a self, database: &'a str) -> Vec<(&'a str, &'a str)> {
        match &self.analysis {
            Analysis::Mongo(context) => {
                let coll = context.collection().into_iter();
                coll.map(|c| (c.database.as_deref().unwrap_or(database), c.name.as_str()))
                    .collect()
            }
            Analysis::Sql {
                context,
                dialect: Dialect::Mongodb,
            } => {
                let names = sampled_collections(context).into_iter();
                names.map(|name| (database, name)).collect()
            }
            Analysis::Sql { .. } => Vec::new(),
        }
    }

    /// The name typed before the cursor.
    fn typed(&self) -> &str {
        match &self.analysis {
            Analysis::Sql { context, .. } => &context.prefix.text,
            Analysis::Mongo(context) => &context.prefix,
        }
    }
}

/// A completion list computed for the cursor of a tab.
struct Computed {
    analyzed: Analyzed,
    completion: Completion,
    /// The metadata key of the tab's connection.
    key: Option<MetaKey>,
    /// The schemas the context names whose metadata did not load.
    schemas: Vec<String>,
}

/// Whether typing `c` asks for the list (a char of a name, or `.`). In the
/// MongoDB shell, see also [`App::typed_argument`].
fn is_trigger(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// Whether `c` starts a name in the arguments of a call of the MongoDB
/// shell: the `$` of an operator or of a field path, or a quote.
fn starts_argument(c: char) -> bool {
    matches!(c, '$' | '"' | '\'')
}

/// What asks for metadata: `Ctrl+Space` (`manual`) is the user's request.
fn trigger_of(manual: bool) -> Trigger {
    if manual {
        Trigger::Explicit
    } else {
        Trigger::Implicit
    }
}

/// How much a status says something is missing (as the core ranks them).
fn severity(s: MetaStatus) -> u8 {
    match s {
        MetaStatus::Ready => 0,
        MetaStatus::Loading => 1,
        MetaStatus::Failed => 2,
        MetaStatus::NeedsLogin => 3,
    }
}

/// The one of `a` and `b` that says more is missing.
fn worst(a: MetaStatus, b: MetaStatus) -> MetaStatus {
    if severity(b) > severity(a) {
        b
    } else {
        a
    }
}

/// The byte range of the statement the cursor at byte `cursor` of `text`
/// (the statement segments around it, see [`App::analyze_at`]) is in. A
/// cursor after the end of a statement, separated from it only by spaces
/// and comments (no `;`, no blank line), continues it; anywhere else
/// between statements it starts a new, empty one.
fn statement_range(text: &str, cursor: usize, dialect: Dialect) -> Range<usize> {
    match statement_at(text, cursor, dialect) {
        Some(r) if r.start <= cursor && cursor <= r.end => r,
        Some(r) if r.end < cursor && continues(&text[r.end..cursor], dialect) => r.start..cursor,
        _ => cursor..cursor,
    }
}

/// The statement segments of `buf` around the byte range `selection`
/// (see [`TokenCache::segments_around`]; `tokens` synced with `buf`), with
/// the selection taken out, and the byte offset in `buf` where they start.
fn statement_window(buf: &Buffer, tokens: &TokenCache, selection: Range<usize>) -> (String, usize) {
    let window = tokens.segments_around(buf, selection.clone());
    let mut text = buf.slice_bytes(window.start..selection.start);
    text.push_str(&buf.slice_bytes(selection.end..window.end));
    (text, window.start)
}

/// Whether `gap`, between a statement and the cursor, keeps the cursor in
/// that statement: no `;` and no blank line.
fn continues(gap: &str, dialect: Dialect) -> bool {
    tokenize(gap, dialect).iter().all(|t| match t.kind {
        TokenKind::Semicolon => false,
        TokenKind::Whitespace => gap[t.start..t.end].matches('\n').count() < 2,
        _ => true,
    })
}

/// The database of a tab's search path (see [`App::completion_catalog`]),
/// which on MongoDB is never empty.
fn path_database(catalog: Option<&(MetaKey, Option<Vec<String>>)>) -> &str {
    catalog
        .and_then(|(_, path)| path.as_deref()?.first().map(String::as_str))
        .unwrap_or(crate::db::mongo::DEFAULT_DATABASE)
}

/// The status the search path of the tab's key adds, for a context that
/// needs names: the path is what the schemas come from.
fn path_status(state: Option<&LoadState>) -> MetaStatus {
    match state {
        Some(LoadState::Pending) => MetaStatus::Loading,
        Some(LoadState::NeedsLogin) => MetaStatus::NeedsLogin,
        Some(LoadState::Failed(_)) => MetaStatus::Failed,
        Some(LoadState::Loaded) | None => MetaStatus::Ready,
    }
}

/// The database `ctx` names (`db.getSiblingDB("x").`) when it did not
/// load in `cat`. Unlike SQL's [`named_schemas`], whether the list of
/// databases has it does not matter: a MongoDB database can exist without
/// being listed (one with no collection yet, or a list the user may not
/// read), the list may not have arrived when the name is typed, and
/// asking for the collections of a database is a quiet, cheap read.
fn named_database(ctx: &MongoContext, cat: &Catalog) -> Vec<String> {
    ctx.named_database()
        .filter(|d| cat.state(d) != LoadState::Loaded)
        .map(str::to_string)
        .into_iter()
        .collect()
}

/// The schemas `ctx` names (as qualifier, or of the tables in scope) that
/// `cat` lists and that did not load. A `SELECT` of a MongoDB tab names
/// none: `app.logs` is a collection, and `app` no database.
fn named_schemas(ctx: &Context, cat: &Catalog, dialect: Dialect) -> Vec<String> {
    if dialect == Dialect::Mongodb {
        return Vec::new();
    }
    let mut names: Vec<&str> = Vec::new();
    match &ctx.kind {
        ContextKind::TableName {
            schema: Some(s), ..
        } => names.push(s),
        ContextKind::ColumnOf { qualifier } if qualifier.len() >= 2 => {
            names.push(&qualifier[qualifier.len() - 2]);
        }
        ContextKind::ColumnOf { qualifier } => names.extend(qualifier.first().map(String::as_str)),
        _ => {}
    }
    names.extend(ctx.scope.tables.iter().filter_map(|t| match &t.source {
        Source::Table(r) => r.schema.as_deref(),
        Source::Cte(_) | Source::Subquery(_) => None,
    }));
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let listed = cat.schemas().iter().any(|s| s.name == n);
        if listed && cat.state(n) != LoadState::Loaded && !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    out
}

impl App {
    /// The palette's "Reload snippets": reads `snippets.toml` again; an
    /// invalid file leaves only the built-ins, with a warning.
    pub(in crate::app) fn reload_snippets(&mut self) {
        let (store, warning) = SnippetStore::load(&self.snippets_path);
        self.snippets = store;
        match warning {
            Some(w) => {
                self.record_notice("", w.clone());
                self.set_status(w, MessageLevel::Warning);
            }
            None => self.set_status(tr(Msg::SnippetsReloaded), MessageLevel::Info),
        }
    }

    /// Whether the editor takes the completion keys now: it has the focus
    /// with no modal and no find bar, with the standard keymap or in vim's
    /// insert mode (command line closed).
    fn completion_keys_active(&self) -> bool {
        let tab = self.tabs.active();
        self.focus == Focus::Editor
            && self.modal.is_none()
            && tab.find.is_none()
            && match self.keymap {
                Keymap::Standard => true,
                Keymap::Vim => tab.vim.mode() == Mode::Insert && tab.vim.cmdline().is_none(),
            }
    }

    /// The editor before a key that may type, for
    /// [`App::completion_after_key`]; `None` when the editor does not take
    /// the completion keys.
    pub(in crate::app) fn completion_watch(&self) -> Option<KeyWatch> {
        self.completion_keys_active().then(|| {
            let tab = self.tabs.active();
            KeyWatch {
                tab: tab.id,
                version: tab.buffer.version(),
            }
        })
    }

    /// Gives `k` to the completion list, the snippet session and the
    /// completion shortcuts, in the order of the module docs; `true` when
    /// one of them used it. A key they leave may still close the list (a
    /// move, any key that does not type a name) or end the snippet (`Esc`)
    /// before it goes on. A key used that leaves the list closed (the
    /// snippet's `Tab` and `Shift+Tab`, a prefix's `Tab`) drops the
    /// auto-open a key typed before it asked for.
    pub(in crate::app) fn completion_key(&mut self, k: &KeyEvent) -> bool {
        self.tabs.active_mut().completion_await = None;
        let used = self.completion_key_used(k);
        let tab = self.tabs.active_mut();
        if used && tab.completion.is_none() {
            tab.completion_due = None;
        }
        used
    }

    /// What [`App::completion_key`] does with `k`, the auto-open aside.
    fn completion_key_used(&mut self, k: &KeyEvent) -> bool {
        if k.kind == KeyEventKind::Release || !self.completion_keys_active() {
            return false;
        }
        let vim = self.keymap == Keymap::Vim;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let plain = !ctrl && !alt;
        // Exactly Ctrl and the lowercase letter: Ctrl+Shift+N and the like
        // are not the list's.
        let chord = |c: char| k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char(c);
        // Ctrl with the char in any case, and any other modifier but Alt.
        let loose = |c: char| {
            ctrl && !alt && matches!(k.code, KeyCode::Char(x) if x.eq_ignore_ascii_case(&c))
        };
        // Vim's insert mode leaves on `Ctrl+C` too (read as vim reads it).
        let escape = (k.code == KeyCode::Esc && plain) || (vim && loose('c'));
        let open_keys = loose(' ') || loose('@');
        let tab_id = self.tabs.active().id;
        if self.tabs.active().completion.is_some() {
            let walk = |app: &mut App, f: &dyn Fn(&mut CompletionState)| {
                if let Some(l) = app.tabs.active_mut().completion.as_mut() {
                    f(l);
                }
                true
            };
            return match k.code {
                KeyCode::Down if plain => walk(self, &|l| l.move_by(1)),
                KeyCode::Up if plain => walk(self, &|l| l.move_by(-1)),
                KeyCode::PageDown if plain => walk(self, &|l| l.page(1)),
                KeyCode::PageUp if plain => walk(self, &|l| l.page(-1)),
                _ if chord('n') => walk(self, &|l| l.move_by(1)),
                _ if chord('p') => walk(self, &|l| l.move_by(-1)),
                KeyCode::Enter if plain => self.accept_item(false),
                _ if chord('y') => self.accept_item(false),
                KeyCode::Tab if plain => self.accept_item(true),
                _ if escape || chord('e') => {
                    self.close_list(tab_id);
                    true
                }
                _ if open_keys => {
                    self.open_list(true);
                    true
                }
                // Typing a name filters the list once typed.
                KeyCode::Char(c) if ctrl == alt && is_trigger(c) => false,
                // Whether the list goes on is known once it is typed.
                KeyCode::Char(c)
                    if ctrl == alt
                        && starts_argument(c)
                        && self.language_of(tab_id) == Language::MongoShell =>
                {
                    false
                }
                KeyCode::Backspace if plain => false,
                // Anything else closes it, then does what it does.
                _ => {
                    self.close_list(tab_id);
                    false
                }
            };
        }
        if self.tabs.active().snippet.is_some() {
            match k.code {
                KeyCode::Tab if plain => {
                    let tab = self.tabs.active_mut();
                    let step = match tab.snippet.as_mut() {
                        Some(s) => s.session.next(&mut tab.buffer),
                        None => SessionStep::Finished,
                    };
                    if step == SessionStep::Finished {
                        self.end_snippet(tab_id);
                    }
                    return true;
                }
                KeyCode::BackTab if !ctrl && !alt => {
                    let tab = self.tabs.active_mut();
                    let step = match tab.snippet.as_mut() {
                        Some(s) => s.session.prev(&mut tab.buffer),
                        None => SessionStep::Finished,
                    };
                    if step == SessionStep::Finished {
                        self.end_snippet(tab_id);
                    }
                    return true;
                }
                // Ended before `Esc` reaches vim, so that `.` records the
                // snippet before the `Esc`.
                _ if escape => self.end_snippet(tab_id),
                _ => {}
            }
        }
        if open_keys || (vim && (chord('n') || chord('p'))) {
            self.open_list(true);
            return true;
        }
        if k.code == KeyCode::Tab && plain {
            return self.expand_typed_snippet(tab_id);
        }
        false
    }

    /// Whether `c`, just typed in tab `tab_id`, starts a name in the
    /// arguments of a call of the MongoDB shell: a `$` where an operator or a
    /// field path fits, or the opening quote of a string where a name does.
    /// Always `false` in SQL.
    fn typed_argument(&mut self, tab_id: u64, c: char) -> bool {
        if !starts_argument(c) || self.language_of(tab_id) != Language::MongoShell {
            return false;
        }
        // A quote that closes its string leaves the cursor where nothing fits.
        self.analyze_at(tab_id).is_some_and(|a| a.in_arguments())
    }

    /// After a key the completion layer left to the editor: a name char or
    /// `.` typed (in the arguments of a call of the MongoDB shell, also a `$`
    /// or an opening quote) filters the open list, or asks for it to open
    /// after the delay; `Backspace` filters the open list. Any other key
    /// closes the list and cancels the auto-open it waited for (a paste, an
    /// undo, a move).
    pub(in crate::app) fn completion_after_key(&mut self, k: &KeyEvent, w: KeyWatch) {
        let tab = self.tabs.active();
        if tab.id != w.tab || !self.completion_keys_active() {
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let changed = tab.buffer.version() != w.version;
        // AltGr arrives as Ctrl+Alt and types.
        let typed = changed
            && matches!(k.code, KeyCode::Char(c)
                if ctrl == alt && (is_trigger(c) || self.typed_argument(w.tab, c)));
        let erased = changed && k.code == KeyCode::Backspace && !ctrl && !alt;
        let open = self.tabs.active().completion.is_some();
        let settings = &self.completion_settings;
        let due = (typed && !open && settings.auto_open)
            .then(|| Instant::now() + settings.auto_open_delay);
        self.tabs.active_mut().completion_due = due;
        if open && (typed || erased) {
            self.refresh_list(true);
        } else if open {
            self.close_list(w.tab);
        }
    }

    /// Text pasted into the active tab's editor: it closes the list and
    /// never opens it.
    pub(in crate::app) fn completion_after_paste(&mut self, tab_id: u64) {
        self.close_list(tab_id);
    }

    /// When [`App::poll_timers`] next has something to do: the list's
    /// auto-open, the end of its "no suggestions" line, or an agent's
    /// statement time limit. The main loop waits no longer than that for
    /// an event.
    pub fn next_wakeup(&self) -> Option<Instant> {
        let tab = self.tabs.active();
        let empty = tab
            .completion
            .as_ref()
            .filter(|l| l.items.is_empty() && l.status != MetaStatus::Loading)
            .and_then(|l| l.empty_until);
        tab.completion_due
            .into_iter()
            .chain(empty)
            .chain(self.ai_next_wakeup())
            .chain(self.hover_wakeup())
            .chain(self.spin_wakeup())
            .min()
    }

    /// Runs what is due at `now`: the "no suggestions" line goes away, the
    /// list opens by itself once the delay after the last key typed is
    /// over (when there is something to show), and the agent's statements
    /// past their time limit are cancelled. The main loop calls it with
    /// every tick; tests pass the instant.
    pub fn poll_timers(&mut self, now: Instant) {
        self.ai_poll_timers(now);
        self.poll_hover(now);
        self.poll_spinner(now);
        let tab = self.tabs.active_mut();
        let empty_over = tab.completion.as_ref().is_some_and(|l| {
            l.items.is_empty()
                && l.status != MetaStatus::Loading
                && l.empty_until.is_none_or(|t| t <= now)
        });
        if empty_over {
            tab.completion = None;
        }
        if tab.completion_due.is_some_and(|d| d <= now) {
            tab.completion_due = None;
            if tab.completion.is_none() && self.completion_keys_active() {
                self.open_list(false);
            }
        }
    }

    /// After every event: the list closes and its auto-open is dropped
    /// where the editor no longer takes the completion keys (another tab,
    /// the focus elsewhere, a modal, out of vim's insert mode); the
    /// snippet of a tab left ends, as does the active one's once vim left
    /// insert mode, the cursor left the snippet or its expansion was undone
    /// ([`SnippetSession::after_edit`], which also copies the active
    /// placeholder to its mirrors).
    pub(in crate::app) fn sync_completion(&mut self) {
        let active = self.tabs.active().id;
        let left: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| {
                t.id != active
                    && (t.completion.is_some()
                        || t.completion_due.is_some()
                        || t.completion_await.is_some()
                        || t.snippet.is_some())
            })
            .map(|t| t.id)
            .collect();
        for id in left {
            self.close_list(id);
            self.end_snippet(id);
        }
        if !self.completion_keys_active() {
            self.close_list(active);
        }
        let out_of_insert =
            self.keymap == Keymap::Vim && self.tabs.active().vim.mode() != Mode::Insert;
        let tab = self.tabs.active_mut();
        let over = match tab.snippet.as_mut() {
            Some(s) => out_of_insert || !s.session.after_edit(&mut tab.buffer),
            None => false,
        };
        if over {
            self.end_snippet(active);
        }
    }

    /// Closes tab `tab_id`'s list and drops its auto-open.
    pub(in crate::app) fn close_list(&mut self, tab_id: u64) {
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.completion = None;
            tab.completion_due = None;
            tab.completion_await = None;
        }
    }

    /// A click on item `idx` of the active tab's open list, the `count`-th
    /// press in a row, the list showing from item `top` (as last drawn):
    /// the item is selected, as the arrows would select it, the rows
    /// staying where they were drawn (so that a second press falls on the
    /// same item even in a list shorter than its window); a double click
    /// then accepts it, as `Enter` does.
    pub(in crate::app) fn completion_click(&mut self, idx: usize, top: Option<usize>, count: u8) {
        let tab = self.tabs.active_mut();
        let Some(list) = tab.completion.as_mut() else {
            return;
        };
        if let Some(top) = top {
            // No clamp: a popup clipped by the screen draws fewer rows than
            // `VISIBLE_ROWS`, and a clamp would move the window under the
            // pointer before the second press. A list that grows later is
            // clamped when drawn (`editor::completion`).
            list.scroll = top;
        }
        list.select(idx);
        if count == 2 {
            tab.completion_await = None;
            self.accept_item(false);
            let tab = self.tabs.active_mut();
            if tab.completion.is_none() {
                tab.completion_due = None;
            }
        }
    }

    /// The wheel over the active tab's open list: the selection moves
    /// `lines` items down (or up), stopping at the ends.
    pub(in crate::app) fn completion_wheel(&mut self, down: bool, lines: usize) {
        if let Some(list) = self.tabs.active_mut().completion.as_mut() {
            let n = isize::try_from(lines).unwrap_or(isize::MAX);
            list.step(if down { n } else { -n });
        }
    }

    /// Metadata arrived: the open list takes it, or the auto-open that
    /// found nothing while it loaded opens the list now, if the buffer and
    /// the cursor did not change since.
    pub(in crate::app) fn completion_metadata_arrived(&mut self) {
        let tab = self.tabs.active();
        if tab.completion.is_some() {
            self.refresh_list(false);
            return;
        }
        let here = (
            tab.buffer.version(),
            tab.buffer.char_index(tab.buffer.cursor()),
        );
        if tab.completion_await != Some(here) || !self.completion_keys_active() {
            return;
        }
        self.tabs.active_mut().completion_await = None;
        self.open_list(false);
    }

    /// Ends the snippet being filled in on tab `tab_id`, if any. With the
    /// vim keymap, the insert's recording resumes and records the snippet's
    /// final text as the edit `.` repeats.
    pub(in crate::app) fn end_snippet(&mut self, tab_id: u64) {
        self.finish_snippet(tab_id, None);
    }

    /// The snippet being filled in on the active tab in vim's insert mode,
    /// as `.` would record it now; taken before each key vim gets, for
    /// [`App::snippet_after_vim_key`].
    pub(in crate::app) fn snippet_before_vim_key(&self) -> Option<SnippetEdit> {
        let tab = self.tabs.active();
        if self.keymap != Keymap::Vim || tab.vim.mode() != Mode::Insert {
            return None;
        }
        let s = tab.snippet.as_ref()?;
        Some(SnippetEdit::of(&s.session, &tab.buffer))
    }

    /// After vim took `key` on tab `tab_id`, its snippet being filled in
    /// as `edit` before it: when the key took the cursor out of the
    /// snippet (an arrow, `Backspace`…), the snippet ends, and `.` records
    /// the snippet as it was, then the key, as they happened (the key was
    /// typed while recording was paused).
    pub(in crate::app) fn snippet_after_vim_key(
        &mut self,
        tab_id: u64,
        key: KeyEvent,
        edit: SnippetEdit,
    ) {
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        let insert = tab.vim.mode() == Mode::Insert;
        let over = match tab.snippet.as_mut() {
            Some(s) => !insert || !s.session.after_edit(&mut tab.buffer),
            None => return,
        };
        if over {
            self.finish_snippet(tab_id, Some((edit, key)));
        }
    }

    /// Ends the snippet of tab `tab_id`, if any. With the vim keymap, the
    /// insert's recording resumes and records the snippet as the edit `.`
    /// repeats: as it is now, or as `before_key` gives it, followed by
    /// that key.
    fn finish_snippet(&mut self, tab_id: u64, before_key: Option<(SnippetEdit, KeyEvent)>) {
        let vim = self.keymap == Keymap::Vim;
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        let Some(active) = tab.snippet.take() else {
            return;
        };
        if vim {
            let (edit, key) = match before_key {
                Some((edit, key)) => (edit, Some(key)),
                None => (SnippetEdit::of(&active.session, &tab.buffer), None),
            };
            let (before, after) = active.replaced;
            tab.vim.set_recording_paused(false);
            tab.vim
                .record_edit(edit.start, before, after, &edit.text, edit.cursor);
            if let Some(key) = key {
                tab.vim.record_key(key);
            }
        }
        active.session.end(&mut tab.buffer);
    }

    /// The context at the cursor of tab `tab_id`, as if the selection (a
    /// snippet placeholder) were already typed over, and what `Enter` and
    /// `Tab` would replace, in chars of the buffer (the selection
    /// included).
    ///
    /// Only the statement segments around the cursor and the selection are
    /// copied (found with the tab's token cache, synced here), never the
    /// whole buffer: with the selection taken out they split into the same
    /// statements as the whole text would, unless taking it out changes
    /// how the text after it lexes (it held half of a quote or comment),
    /// when the statement may be cut where the buffer's segment ends. In
    /// the MongoDB shell the cache gives the whole buffer, and
    /// [`mongo_complete::analyze`] reads it from the cursor's statement,
    /// found by the tab's [`StatementStarts`](crate::mongo::StatementStarts);
    /// a statement that is a `SELECT` is analyzed as SQL, to its end (see
    /// [`select_at`]).
    fn analyze_at(&mut self, tab_id: u64) -> Option<Analyzed> {
        let lang = self.language_of(tab_id);
        let tab = self.tabs.get_mut(tab_id)?;
        tab.sync_tokens(lang);
        let buf = &tab.buffer;
        let cursor = buf.char_index(buf.cursor());
        let (sel_start, sel_end) = match buf.selection() {
            Some((a, b)) => (buf.char_index(a), buf.char_index(b)),
            None => (cursor, cursor),
        };
        // Byte offsets of char positions: on char boundaries of the buffer.
        let cut_at = buf.byte_offset(buf.pos_at_char(sel_start));
        let cut_end = buf.byte_offset(buf.pos_at_char(sel_end));
        let (text, start) = statement_window(buf, &tab.tokens, cut_at..cut_end);
        // From here on, bytes are in `text`, which starts at `start`. The
        // window starts at a char boundary at or before the cut and copies
        // the buffer up to it unchanged, so `cut` is a char boundary of
        // `text` too (what `mongo_complete::analyze` slices at), as is the
        // statement start it is given text from (a token's start).
        let cut = cut_at - start;
        // The context, the byte of `text` its ranges count from, and those
        // ranges (`Enter`'s, `Tab`'s) from there.
        let sql = |stmt: Range<usize>, dialect| {
            let statement = &text[stmt.clone()];
            let context = analyze(statement, cut - stmt.start, dialect);
            let enter = replace_range(&context, false);
            let tab_range = replace_range(&context, true);
            let field_end = match dialect {
                Dialect::Mongodb => path_end(statement, tab_range.end),
                _ => tab_range.end,
            };
            let analysis = Analysis::Sql { context, dialect };
            (analysis, stmt.start, enter, tab_range, field_end)
        };
        let (analysis, base, enter, tab_range, field_end) = match lang {
            Language::Sql(dialect) => sql(statement_range(&text, cut, dialect), dialect),
            Language::MongoShell => {
                // Only from the cursor's statement (decision 24): its
                // offsets count from `from`.
                let from = tab.mongo_starts.window_start(&text, cut);
                if let Some(select) = select_at(&text[from..], cut - from) {
                    sql(from + select.start..from + select.end, Dialect::Mongodb)
                } else {
                    let context = mongo_complete::analyze(&text[from..], cut - from);
                    let enter = mongo_complete::replace_range(&context, false);
                    let tab_range = mongo_complete::replace_range(&context, true);
                    let end = tab_range.end;
                    (Analysis::Mongo(context), from, enter, tab_range, end)
                }
            }
        };
        // Bytes from `base` → chars of the buffer: the same before the
        // selection, shifted past it after (an end at the cursor takes the
        // selection in). `base` is at or before the cut.
        let base_char = buf.char_index(buf.pos_at_byte(start + base));
        let selected = sel_end - sel_start;
        let to_char = |b: usize, end: bool| {
            let b = (base + b).min(text.len());
            let mut c = base_char + text.get(base..b).map_or(0, |s| s.chars().count());
            if c > sel_start || (end && c == sel_start) {
                c += selected;
            }
            c
        };
        let range = |r: Range<usize>| to_char(r.start, false)..to_char(r.end, true);
        Some(Analyzed {
            enter: range(enter),
            tab_field: range(tab_range.start..field_end),
            tab: range(tab_range),
            analysis,
            cursor,
        })
    }

    /// The completion list at the cursor of tab `tab_id` (`manual`: asked
    /// for with `Ctrl+Space`), with the state of the metadata behind it:
    /// the worst of the schemas it needs and, for a SQL context that needs
    /// names, of the search path they come from. The fields of the MongoDB
    /// collections the cursor needs are asked for as `trigger` says, once
    /// each (see [`App::ensure_fields`]).
    fn compute_completion(
        &mut self,
        tab_id: u64,
        manual: bool,
        trigger: Trigger,
    ) -> Option<Computed> {
        let analyzed = self.analyze_at(tab_id)?;
        let catalog = self.completion_catalog(tab_id);
        let database = path_database(catalog.as_ref());
        let mut unsampled = MetaStatus::Ready;
        if let Some((key, _)) = &catalog {
            for sample in analyzed.sampled(database) {
                self.ensure_fields(tab_id, key, sample, trigger);
                let status = self.unsampled_status(tab_id, key, sample);
                unsampled = worst(unsampled, status.unwrap_or(MetaStatus::Ready));
            }
        }
        let view = catalog
            .as_ref()
            .map(|(key, path)| Catalog::new(&self.cache, key, path.as_deref()));
        let (mut completion, schemas) = match &analyzed.analysis {
            Analysis::Sql { context, dialect } => {
                let mut completion = complete(&Request {
                    context,
                    catalog: view.as_ref(),
                    snippets: &self.snippets,
                    dialect: *dialect,
                    keyword_case: self.completion_settings.keyword_case,
                    manual,
                });
                let names = !matches!(
                    context.kind,
                    ContextKind::None | ContextKind::Keyword { .. }
                );
                if let (Some((key, _)), true) = (&catalog, names) {
                    let path = path_status(self.completion_search_path_state(key));
                    completion.status = worst(completion.status, path);
                }
                let schemas = view
                    .as_ref()
                    .map_or_else(Vec::new, |c| named_schemas(context, c, *dialect));
                (completion, schemas)
            }
            Analysis::Mongo(context) => {
                let completion = mongo_complete::complete(&mongo_complete::Request {
                    context,
                    catalog: view.as_ref(),
                    database,
                    manual,
                });
                let schemas = view
                    .as_ref()
                    .map_or_else(Vec::new, |c| named_database(context, c));
                (completion, schemas)
            }
        };
        // A collection never sampled counts as loaded as far as its list.
        completion.status = worst(completion.status, unsampled);
        Some(Computed {
            completion,
            schemas,
            key: catalog.map(|(key, _)| key),
            analyzed,
        })
    }

    /// Loads the schemas `c` names that did not load: quietly, or as the
    /// user's own request after `Ctrl+Space` (`manual`).
    fn ensure_named_schemas(&mut self, c: &Computed, manual: bool) {
        let Some(key) = &c.key else {
            return;
        };
        let trigger = trigger_of(manual);
        for s in &c.schemas {
            self.ensure_schema(key, s, trigger);
        }
    }

    /// Nothing to show yet in tab `tab_id` while the metadata of `c` loads:
    /// the list opens when it arrives (see
    /// [`App::completion_metadata_arrived`]).
    fn await_metadata(&mut self, tab_id: u64, c: &Computed) {
        let loading = c.completion.status == MetaStatus::Loading;
        if !c.analyzed.fits() || !c.completion.items.is_empty() || !loading {
            return;
        }
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.completion_await = Some((tab.buffer.version(), c.analyzed.cursor));
        }
    }

    /// Opens the active tab's list at its cursor: by itself after typing
    /// (only with something to offer, and never when the one item is what
    /// was typed), or asked for (`manual`), when an empty list shows "no
    /// suggestions" for a moment and metadata that needed a login or
    /// failed is loaded again, explicitly (dialogs may come up). Either
    /// way, the schemas the text names that did not load are asked for
    /// (quietly, unless `manual`), even when nothing opens.
    fn open_list(&mut self, manual: bool) {
        let tab_id = self.tabs.active().id;
        self.close_list(tab_id);
        let Some(c) = self.compute_completion(tab_id, manual, trigger_of(manual)) else {
            return;
        };
        // A schema the text names loads even when nothing shows yet.
        self.ensure_named_schemas(&c, manual);
        let items = &c.completion.items;
        if !manual {
            let fits = c.analyzed.fits();
            let typed = c.analyzed.typed();
            let nothing_to_add =
                matches!(items.as_slice(), [only] if only.label.eq_ignore_ascii_case(typed));
            if !fits || items.is_empty() || nothing_to_add {
                self.await_metadata(tab_id, &c);
                return;
            }
        }
        let status = c.completion.status;
        let never_asked = c
            .key
            .as_ref()
            .is_some_and(|k| self.completion_search_path_state(k).is_none());
        if manual && (never_asked || matches!(status, MetaStatus::NeedsLogin | MetaStatus::Failed))
        {
            self.ensure_completion_metadata(tab_id, Trigger::Explicit);
        }
        let empty = c.completion.items.is_empty();
        let state = CompletionState {
            items: c.completion.items,
            status,
            replace_start: c.analyzed.enter.start,
            manual,
            empty_until: empty.then(|| Instant::now() + EMPTY_FOR),
            ..CompletionState::default()
        };
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.completion = Some(state);
        }
    }

    /// Computes the active tab's open list again: after a key typed in it
    /// (`typed`: the best item is selected again, and the list closes once
    /// the cursor went back past where the name started or, unless asked
    /// for, nothing is left), or once metadata arrived (an item the user
    /// moved to stays selected, else the best one is; where the fields of a
    /// MongoDB collection fit the selected item always stays; an empty
    /// list asked for keeps its "no suggestions").
    pub(in crate::app) fn refresh_list(&mut self, typed: bool) {
        let tab_id = self.tabs.active().id;
        let Some((manual, start)) = self
            .tabs
            .active()
            .completion
            .as_ref()
            .map(|l| (l.manual, l.replace_start))
        else {
            return;
        };
        let Some(c) = self.compute_completion(tab_id, manual, Trigger::Implicit) else {
            self.close_list(tab_id);
            return;
        };
        let fits = c.analyzed.fits();
        let gone_back = typed && c.analyzed.cursor < start;
        if gone_back || (!manual && (!fits || c.completion.items.is_empty())) {
            self.close_list(tab_id);
            // The fields still loading may have what was typed.
            if typed && !gone_back && c.analyzed.waits_for_fields() {
                self.await_metadata(tab_id, &c);
            }
            return;
        }
        if typed {
            self.ensure_named_schemas(&c, false);
        }
        let Some(list) = self
            .tabs
            .get_mut(tab_id)
            .and_then(|t| t.completion.as_mut())
        else {
            return;
        };
        let empty = c.completion.items.is_empty();
        let was_loading = list.status == MetaStatus::Loading;
        if typed {
            list.items = Vec::new();
            list.selected = 0;
            list.moved = false;
            list.scroll = 0;
        } else if c.analyzed.waits_for_fields() {
            // The fields join the operators or words already on the screen.
            list.hold_selection();
        }
        list.replace_items(c.completion.items, c.completion.status);
        list.replace_start = c.analyzed.enter.start;
        if !empty {
            list.empty_until = None;
        } else if typed || was_loading || list.empty_until.is_none() {
            list.empty_until = Some(Instant::now() + EMPTY_FOR);
        }
    }

    /// `Enter` (`tab` false) or `Tab` on the open list: the selected item
    /// replaces the typed prefix (with `Tab`, or a quoted name, the rest of the name
    /// too).
    /// With the standard keymap this is an undo step of its own; with vim
    /// it is part of the insert, recorded for `.`. A snippet item expands.
    /// `false` (the list closed, the key going on) when nothing is
    /// selected.
    fn accept_item(&mut self, tab: bool) -> bool {
        let tab_id = self.tabs.active().id;
        let item = self
            .tabs
            .active()
            .completion
            .as_ref()
            .and_then(CompletionState::selected_item)
            .cloned();
        self.close_list(tab_id);
        let (Some(item), Some(a)) = (item, self.analyze_at(tab_id)) else {
            return false;
        };
        // MongoDB: a quoted name written over a bare one takes the rest of it.
        let whole = tab
            || matches!(&a.analysis, Analysis::Mongo(context)
                if mongo_complete::brings_quotes(context, &item.insertion));
        let range = match (whole, item.kind) {
            (true, ItemKind::Column) => a.tab_field,
            (true, _) => a.tab,
            (false, _) => a.enter,
        };
        match item.insertion {
            Insertion::Text { text, cursor } => {
                let vim = self.keymap == Keymap::Vim;
                let Some(t) = self.tabs.get_mut(tab_id) else {
                    return true;
                };
                t.buffer
                    .replace_chars(range.start, range.end, &text, range.start + cursor);
                if vim {
                    let before = a.cursor.saturating_sub(range.start);
                    let after = range.end.saturating_sub(a.cursor);
                    t.vim.record_edit(range.start, before, after, &text, cursor);
                }
            }
            Insertion::Snippet(prefix) => {
                self.expand_snippet(tab_id, range, a.cursor, &prefix);
            }
        }
        true
    }

    /// `Tab` with the list closed and no snippet being filled in: when the
    /// name right before the cursor (with none after it) is a snippet's
    /// prefix, where the list offers snippets, the snippet expands; `false`
    /// otherwise (the `Tab` indents).
    fn expand_typed_snippet(&mut self, tab_id: u64) -> bool {
        // MongoDB has no snippets, nor has a `SELECT` there: its `Tab`
        // analyzes nothing.
        if self.sql_dialect_of(tab_id).is_none() {
            return false;
        }
        let Some(tab) = self.tabs.get(tab_id) else {
            return false;
        };
        if tab.buffer.selection().is_some() {
            return false;
        }
        let Some(Analyzed {
            analysis: Analysis::Sql { context, dialect },
            enter,
            tab,
            cursor,
            ..
        }) = self.analyze_at(tab_id)
        else {
            return false;
        };
        let p = &context.prefix;
        let offered = matches!(
            context.kind,
            ContextKind::Keyword { .. }
                | ContextKind::Expression {
                    clause: Clause::Other,
                    ..
                }
        );
        if !offered || p.text.is_empty() || p.quote.is_some() || !p.qualifier.is_empty() {
            return false;
        }
        if enter != tab || self.snippets.get(&p.text, dialect).is_none() {
            return false;
        }
        let prefix = p.text.clone();
        self.expand_snippet(tab_id, enter, cursor, &prefix)
    }

    /// Expands the snippet `prefix` over the chars `range` of tab
    /// `tab_id` (the cursor at `cursor`), ending the snippet being filled
    /// in first: its lines after the first take the indentation of the line
    /// it starts on, and `\t` the tab's indent unit. With vim, the insert's
    /// recording pauses until the snippet ends (see
    /// [`App::end_snippet`]). `false` when no such snippet exists, and in a
    /// language other than SQL, which has no snippets.
    fn expand_snippet(
        &mut self,
        tab_id: u64,
        range: Range<usize>,
        cursor: usize,
        prefix: &str,
    ) -> bool {
        let Language::Sql(dialect) = self.language_of(tab_id) else {
            return false;
        };
        let Some(body) = self.snippets.get(prefix, dialect).map(|s| s.body.clone()) else {
            return false;
        };
        self.end_snippet(tab_id);
        let vim = self.keymap == Keymap::Vim;
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return false;
        };
        let line = tab.buffer.pos_at_char(range.start).line;
        let indent: String = tab
            .buffer
            .line(line)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let unit = if tab.settings.indent_tabs {
            "\t".to_string()
        } else {
            " ".repeat(tab.settings.indent_size.max(1))
        };
        let body = body.instantiate(&indent, &unit);
        let replaced = (
            cursor.saturating_sub(range.start),
            range.end.saturating_sub(cursor),
        );
        let session = SnippetSession::start(&mut tab.buffer, range, &body);
        let finished = session.finished();
        tab.snippet = Some(ActiveSnippet { session, replaced });
        if vim {
            tab.vim.set_recording_paused(true);
        }
        // No placeholder: over at once.
        if finished {
            self.end_snippet(tab_id);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Language;

    /// The statement the old code found in the whole text with the
    /// selection taken out, as text, and the cut's offset in it.
    fn whole(text: &str, sel: Range<usize>, d: Dialect) -> (String, usize) {
        let mut t = text.to_string();
        t.replace_range(sel.clone(), "");
        let r = statement_range(&t, sel.start, d);
        (t[r.clone()].to_string(), sel.start - r.start)
    }

    fn windowed(
        buf: &Buffer,
        cache: &TokenCache,
        sel: Range<usize>,
        d: Dialect,
    ) -> (String, usize) {
        let (text, start) = statement_window(buf, cache, sel.clone());
        let cut = sel.start - start;
        let r = statement_range(&text, cut, d);
        (text[r.clone()].to_string(), cut - r.start)
    }

    #[test]
    fn statement_window_finds_the_whole_text_statement() {
        let texts = [
            "select 1;\nselect a, b\n  from t where x = 'y;z' -- c;\n\n\nselect 2",
            "-- lead\nselect a\n\n  \nfrom t; /* x;\n\n */ select 'q\n\nr' ;; select",
            "select 1\n\nselect 2\n\n\n\nupdate t set a = $1 where b = $$x;\n\n$$;",
            "insert into t values (1, 'a''b', `c;`)\n# mysql comment;\nselect 1;\n",
            "\n\n  select\n\n",
            "",
        ];
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
        ] {
            for text in texts {
                let buf = Buffer::from_text(text);
                let mut cache = TokenCache::new();
                cache.sync(&buf, Language::Sql(d));
                let cuts: Vec<usize> = (0..=text.len())
                    .filter(|&i| text.is_char_boundary(i))
                    .collect();
                for &a in &cuts {
                    let want = whole(text, a..a, d);
                    assert_eq!(
                        windowed(&buf, &cache, a..a, d),
                        want,
                        "{d:?} {text:?} at {a}"
                    );
                    // Selections that hold no half of a quote or comment.
                    for &b in cuts.iter().filter(|&&b| b > a && b <= a + 12) {
                        let sel = &text[a..b];
                        if sel.contains(['\'', '"', '`', '$', '-', '#', '/', '*', '\\']) {
                            continue;
                        }
                        let want = whole(text, a..b, d);
                        assert_eq!(
                            windowed(&buf, &cache, a..b, d),
                            want,
                            "{d:?} {text:?} at {a}..{b}"
                        );
                    }
                }
            }
        }
    }
}
