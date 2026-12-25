//! Transactions in the UI: `F7` Commit, `F8` Rollback, the palette's
//! autocommit/manual toggle, the mode a tab's next session starts in, and
//! closing with a transaction open (plan decision 8).
//!
//! Nothing ends a transaction without asking (design §4, "Perder
//! trabalho"): closing a tab (`Ctrl+W`, `:q`, `:wq`), quitting, switching
//! the tab's connection or database, editing or deleting a connection in
//! use, and going back to autocommit first open a [`Modal::TxClose`] for
//! each tab with a transaction (in tab order). Its Commit or Rollback runs
//! in the tab's worker; the action goes on only once the worker answers
//! `TxDone` with success, within [`TX_WAIT`]. Only `:q!` rolls back
//! without asking (vim's "discard").
//!
//! A tab has two transactions to resolve ([`TxTarget`]): its editor's and,
//! in the AI tab's Free mode, its agent's (design §5.3), asked about in
//! that order. Starting a new conversation and going back to Read-only
//! mode involve only the agent's.
//!
//! The action remembers which transactions it is about (`AskedTx`) from
//! its first question on, and watches them. One may end by itself (the
//! server undid it, the connection was lost) while its dialog is open or
//! while it waits for its turn. Then the action is given up, whatever is
//! open by then, and the status bar says again what happened and to which
//! tab, so that a tab never closes as if its work had been saved. The
//! answer to a transaction that is still there holds all the same.
//!
//! A MongoDB tab works the same way where the server has transactions. On a
//! standalone one there is no manual mode: the tab stays in autocommit and
//! says why ([`Msg::MongoStandaloneNoTx`]).

use std::time::{Duration, Instant};

use super::keys::Action;
use super::{App, Control};
use crate::config::connections::ConnectionConfig;
use crate::db::types::{TxMode, TxState};
use crate::db::worker::{SessionCommand, SessionEvent, SessionHandle, SessionId, TxOp};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::ui::modal::Modal;
use crate::ui::statusbar::MessageLevel;

use super::tabs::EditorTab;

/// How long the dialog's Commit or Rollback may take before the action
/// that waits for it is given up.
pub const TX_WAIT: Duration = Duration::from_secs(10);

/// How long a MongoDB transaction stays open when the server did not say:
/// its default.
const MONGO_TX_LIMIT: Duration = Duration::from_secs(60);

/// Whose transaction, of an editor tab, a [`Modal::TxClose`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxTarget {
    /// The editor tab's own session.
    Editor,
    /// The session of the tab's AI agent (Free mode).
    Agent,
}

/// A Commit or Rollback sent by the [`Modal::TxClose`], waiting for its
/// `TxDone`.
#[derive(Debug)]
pub(super) struct TxWait {
    /// The tab whose worker got it.
    pub(super) tab: u64,
    /// Which of the tab's sessions got it.
    pub(super) target: TxTarget,
    /// [`TxOp::Commit`] or [`TxOp::Rollback`]: only its `TxDone` answers.
    pub(super) op: TxOp,
    /// What goes on once it succeeded.
    pub(super) then: AfterTx,
    /// When it was sent (given up after [`TX_WAIT`]).
    pub(super) since: Instant,
}

/// A transaction that must end before an action goes on, watched since the
/// action was asked for ([`App::after_tx`]).
#[derive(Debug)]
pub(super) struct AskedTx {
    /// Its tab.
    tab: u64,
    /// Which of the tab's two it is.
    target: TxTarget,
    /// The session that holds it.
    session: SessionId,
    /// What became of it.
    fate: Fate,
    /// The statement that just ended was a typed `COMMIT` or `ROLLBACK`: the
    /// end reported next is the user's.
    typed_end: bool,
    /// It ended because an operation of a script committed it: nothing of it
    /// can be undone.
    saved: bool,
    /// What its session last put in the status bar: once it ended, why.
    said: Option<(String, MessageLevel)>,
    /// A later statement started since it ended: what the session says now
    /// is about something else.
    said_all: bool,
    /// Since it ended, the session opened another one, still open.
    another: bool,
}

/// What became of an [`AskedTx`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// It is open.
    Open,
    /// A statement that may have opened it has not reported yet.
    Maybe,
    /// Nothing in it is left to lose: committed or rolled back by the user,
    /// or failed already when the action was asked for.
    Settled,
    /// It ended (or failed) by itself. It stays so whatever happens next in
    /// its session.
    Ended,
}

/// What an event of a session says about its transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TxNews {
    /// Its state.
    State(TxState),
    /// A statement started.
    Started,
    /// A statement failed.
    Failed,
    /// The session is gone.
    Gone,
    /// The session never opened.
    NotConnected,
    /// Nothing.
    None,
}

impl TxNews {
    /// What `ev` says.
    pub(super) fn of(ev: &SessionEvent) -> TxNews {
        match ev {
            SessionEvent::TxState { state, .. } => TxNews::State(*state),
            SessionEvent::Started { .. } => TxNews::Started,
            SessionEvent::Failed { .. } => TxNews::Failed,
            SessionEvent::Disconnected { .. } | SessionEvent::WorkerDied { .. } => TxNews::Gone,
            SessionEvent::ConnectFailed(_) => TxNews::NotConnected,
            _ => TxNews::None,
        }
    }
}

impl AskedTx {
    fn is(&self, tab: u64, target: TxTarget) -> bool {
        self.tab == tab && self.target == target
    }

    /// It has not ended, and nobody answered for it.
    fn unsettled(&self) -> bool {
        matches!(self.fate, Fate::Open | Fate::Maybe)
    }

    /// Takes in `news` of its session, which put `said` in the status bar.
    /// `agreed`: the statement that ran commits it, and the user let it.
    fn hears(&mut self, news: TxNews, said: Option<&(String, MessageLevel)>, agreed: bool) {
        if let TxNews::State(state) = news {
            let open = matches!(state, TxState::Open | TxState::Unknown);
            self.another = self.fate == Fate::Ended && open;
        }
        match news {
            TxNews::Started => {
                self.typed_end = false;
                self.said_all |= self.fate == Fate::Ended;
            }
            TxNews::State(TxState::Idle) if self.fate == Fate::Open => {
                self.fate = if self.typed_end || agreed {
                    Fate::Settled
                } else {
                    Fate::Ended
                };
            }
            // One that never opened: what failed is all there was.
            TxNews::Failed if self.fate == Fate::Maybe => self.fate = Fate::Ended,
            TxNews::State(TxState::Failed) | TxNews::Gone if self.unsettled() => {
                self.fate = Fate::Ended;
            }
            TxNews::NotConnected if self.fate == Fate::Maybe => self.fate = Fate::Settled,
            TxNews::State(TxState::Open | TxState::Unknown) if self.fate != Fate::Ended => {
                self.fate = Fate::Open;
                // Nothing said so far is about its end, nor is what the
                // status bar says of it now that it opened.
                self.said = None;
                return;
            }
            TxNews::State(TxState::Open | TxState::Unknown) => return,
            _ => {}
        }
        if let (Some(said), false) = (said, self.said_all) {
            self.said = Some(said.clone());
        }
    }
}

/// What waits for a tab's transaction to end (plan decision 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterTx {
    /// Close the tab.
    CloseTab,
    /// Quit the app (every tab with a transaction asks, in order).
    Quit,
    /// Use the saved connection with this id for the tab.
    SwitchConnection(String),
    /// Use this database of the tab's connection (`None`: its default).
    SwitchDatabase(Option<String>),
    /// Save this edited connection (tabs using it reconnect).
    EditConnection(Box<ConnectionConfig>),
    /// Delete the saved connection with this id.
    DeleteConnection(String),
    /// Switch the tab from manual transactions to autocommit.
    ToggleMode,
    /// Start the tab's AI conversation over.
    AiNewConversation,
    /// Switch the tab's AI agent back to Read-only mode.
    AiReadOnly,
}

impl AfterTx {
    /// Whether the `target` transaction of tab `t` must end before this
    /// action, which was asked from tab `origin`.
    fn involves(&self, t: &EditorTab, target: TxTarget, origin: u64) -> bool {
        match self {
            AfterTx::ToggleMode => target == TxTarget::Editor && t.id == origin,
            AfterTx::AiNewConversation | AfterTx::AiReadOnly => {
                target == TxTarget::Agent && t.id == origin
            }
            AfterTx::CloseTab | AfterTx::SwitchConnection(_) | AfterTx::SwitchDatabase(_) => {
                t.id == origin
            }
            AfterTx::Quit => true,
            AfterTx::EditConnection(c) => t.connection_id.as_deref() == Some(c.id.as_str()),
            AfterTx::DeleteConnection(id) => t.connection_id.as_deref() == Some(id.as_str()),
        }
    }
}

impl App {
    /// `F7` / `F8`: commits or rolls back the active tab's transaction (its
    /// agent's when the AI tab has the focus). The worker answers `TxDone`
    /// (and the new `TxState`).
    pub(super) fn tx_command(&mut self, commit: bool) {
        if self.ai_focused() {
            return self.ai_tx_command(commit);
        }
        let tab = self.tabs.active();
        // Conservative (see `EditorTab::has_open_tx`): during a manual
        // session's statement the worker has not reported its BEGIN yet.
        match &tab.session {
            Some(s) if tab.has_open_tx() => s.send(if commit {
                SessionCommand::Commit
            } else {
                SessionCommand::Rollback
            }),
            _ => self.set_status(tr(Msg::NoTransaction), MessageLevel::Warning),
        }
    }

    /// The mode tab `tab`'s next session starts in, as far as the tab
    /// knows: the one asked for ([`App::wanted_tx_mode`]), or autocommit
    /// where there is no manual mode.
    pub(super) fn next_session_mode(&self, tab: &EditorTab) -> TxMode {
        if tab.manual_tx == Some(false) {
            return TxMode::Auto;
        }
        self.wanted_tx_mode(tab)
    }

    /// Whether tab `tab` asked for the manual mode on a server that has
    /// none, and so runs in autocommit.
    pub(super) fn lacks_manual_mode(&self, tab: &EditorTab) -> bool {
        tab.manual_tx == Some(false) && self.wanted_tx_mode(tab) == TxMode::Manual
    }

    /// The mode tab `tab`'s next session is asked to start in (the session
    /// finds out by itself whether the server has it): the one the user
    /// chose for its connection, else the connection's initial mode (manual
    /// on production by default), else autocommit.
    pub(super) fn wanted_tx_mode(&self, tab: &EditorTab) -> TxMode {
        let Some(conn) = tab.connection_id.as_deref() else {
            return TxMode::Auto;
        };
        match &tab.chosen_mode {
            Some((c, m)) if c == conn => *m,
            _ => self
                .store
                .get(conn)
                .map_or(TxMode::Auto, ConnectionConfig::initial_tx_mode),
        }
    }

    /// Shows, on tabs without a session, the mode their next session
    /// starts in (the `MANUAL` indicator), and forgets a mode chosen for a
    /// connection the tab no longer uses (coming back to it starts in its
    /// initial mode again). Run after every event.
    pub(super) fn sync_idle_tx_modes(&mut self) {
        for t in self.tabs.iter_mut() {
            if t.chosen_mode
                .as_ref()
                .is_some_and(|(c, _)| t.connection_id.as_deref() != Some(c.as_str()))
            {
                t.chosen_mode = None;
            }
        }
        let modes: Vec<(u64, TxMode)> = self
            .tabs
            .iter()
            .filter(|t| t.session.is_none())
            .map(|t| (t.id, self.next_session_mode(t)))
            .collect();
        for (id, mode) in modes {
            if let Some(t) = self.tabs.get_mut(id) {
                t.tx_mode = mode;
            }
        }
    }

    /// The palette's "Toggle autocommit/manual" on the active tab. Going
    /// back to autocommit with a transaction open asks first. Where there
    /// is no manual mode it only says so.
    pub(super) fn toggle_tx_mode(&mut self) {
        let tab = self.tabs.active();
        if tab.manual_tx == Some(false) {
            self.set_status(tr(Msg::MongoStandaloneNoTx), MessageLevel::Warning);
            return;
        }
        if tab.tx_mode == TxMode::Manual && tab.has_open_tx() {
            let id = tab.id;
            let _ = self.after_tx(id, AfterTx::ToggleMode);
            return;
        }
        self.toggle_tx_mode_now();
    }

    /// Switches the active tab's mode: in its session, or for the next one
    /// on its connection.
    fn toggle_tx_mode_now(&mut self) {
        let mongo = self.language_of(self.tabs.active().id) == Language::MongoShell;
        let tab = self.tabs.active_mut();
        let next = match tab.tx_mode {
            TxMode::Auto => TxMode::Manual,
            TxMode::Manual => TxMode::Auto,
        };
        match &tab.session {
            // The tab follows the session's `TxState`.
            Some(s) => {
                s.send(SessionCommand::SetTxMode(next));
                if mongo && next == TxMode::Manual && tab.manual_tx.is_none() {
                    // The server may have none: its answer says which.
                    tab.manual_asked = true;
                    return;
                }
            }
            None => {
                let Some(conn) = tab.connection_id.clone() else {
                    // Nothing to remember it for: the picker comes first.
                    self.open_picker(None);
                    return;
                };
                tab.chosen_mode = Some((conn, next));
                tab.tx_mode = next;
            }
        }
        let name = match next {
            TxMode::Auto => Msg::TxModeAutoName,
            TxMode::Manual => Msg::TxModeManualName,
        };
        self.set_status(
            trf(Msg::TxModeNow, &[("name", &tr(name))]),
            MessageLevel::Info,
        );
    }

    /// Whether the `target` transaction of tab `t` is (or may be) open.
    fn tx_open(&self, t: &EditorTab, target: TxTarget) -> bool {
        match target {
            TxTarget::Editor => t.has_open_tx(),
            TxTarget::Agent => self.ai_tx_open(t.id),
        }
    }

    /// Whether tab `id` has a transaction open, its editor's or its
    /// agent's.
    pub(super) fn tab_in_tx(&self, id: u64) -> bool {
        self.tabs
            .get(id)
            .is_some_and(|t| self.tx_open(t, TxTarget::Editor) || self.tx_open(t, TxTarget::Agent))
    }

    /// The transactions `then`, asked from tab `origin`, must see ended: in
    /// tab order, a tab's editor's before its agent's.
    fn txs_before(&self, then: &AfterTx, origin: u64) -> Vec<(u64, TxTarget)> {
        self.tabs
            .iter()
            .flat_map(|t| [(t, TxTarget::Editor), (t, TxTarget::Agent)])
            .filter(|&(t, target)| then.involves(t, target, origin) && self.tx_open(t, target))
            .map(|(t, target)| (t.id, target))
            .collect()
    }

    /// Does `then` (asked from tab `origin`) once no transaction it
    /// involves is open: the first one (in tab order, a tab's editor
    /// before its agent) opens the [`Modal::TxClose`], and all of them are
    /// watched from now on. While another Commit/Rollback is awaited (or its
    /// action is deferred), an action that needs to ask is refused instead.
    pub(super) fn after_tx(&mut self, origin: u64, then: AfterTx) -> Control {
        let open = self.txs_before(&then, origin);
        let Some(&first) = open.first() else {
            return self.finish_after_tx(origin, then);
        };
        if self.tx_busy() {
            self.refuse_while_busy();
            self.run_after_pick = None;
            return Control::Continue;
        }
        let watched = open.iter().filter_map(|&(t, target)| self.watch(t, target));
        self.tx_asked = watched.collect();
        self.ask_about(first, then);
        Control::Continue
    }

    /// Goes on with `then` after a transaction it waited for was answered:
    /// asks about the next one, or does it when there is none. Gives it up
    /// when one that waited for its turn ended by itself.
    fn go_on_after_tx(&mut self, origin: u64, then: AfterTx) -> Control {
        if let Some((msg, level)) = self.ended_txs(None) {
            // Before what became of the one just answered.
            self.prepend_status(msg, level);
            self.tx_given_up();
            return Control::Continue;
        }
        match self.txs_before(&then, origin).first() {
            Some(&next) => self.ask_about(next, then),
            None => {
                self.tx_asked.clear();
                return self.finish_after_tx(origin, then);
            }
        }
        Control::Continue
    }

    /// Opens the [`Modal::TxClose`] of `then` about the `target` transaction
    /// of tab `tab`, as it is now.
    fn ask_about(&mut self, (tab, target): (u64, TxTarget), then: AfterTx) {
        self.tx_asked.retain(|a| !a.is(tab, target));
        self.tx_asked.extend(self.watch(tab, target));
        let tab_title = self.tabs.get(tab).map(|t| t.title.clone());
        self.modal = Some(Modal::TxClose {
            tab,
            tab_title: tab_title.unwrap_or_default(),
            target,
            then,
        });
    }

    /// The `target` transaction of tab `tab`, to watch from now on.
    fn watch(&self, tab: u64, target: TxTarget) -> Option<AskedTx> {
        let state = match target {
            TxTarget::Editor => self.tabs.get(tab)?.tx,
            TxTarget::Agent => self.ai_tx_state(tab)?,
        };
        Some(AskedTx {
            tab,
            target,
            session: self.tx_session(tab, target)?.id,
            fate: match state {
                TxState::Idle => Fate::Maybe,
                TxState::Failed => Fate::Settled,
                TxState::Open | TxState::Unknown => Fate::Open,
            },
            typed_end: false,
            saved: false,
            said: None,
            said_all: false,
            another: false,
        })
    }

    /// Tells the transactions of session `id` the open question is about
    /// the `news` of an event, which put `said` in the status bar.
    pub(super) fn tell_asked_txs(
        &mut self,
        id: SessionId,
        news: TxNews,
        said: Option<&(String, MessageLevel)>,
        agreed: bool,
    ) {
        for a in self.tx_asked.iter_mut().filter(|a| a.session == id) {
            a.hears(news, said, agreed);
        }
    }

    /// The agent's transaction of tab `tab` ended by itself, as the status
    /// bar says (`said`), or said when the transactions asked about could
    /// hear it: maybe with its session, closed outside its own events.
    pub(super) fn asked_agent_tx_lost(&mut self, tab: u64, said: bool) {
        let said = self.status.as_ref().filter(|_| said);
        let asked = self.tx_asked.iter_mut();
        for a in asked.filter(|a| a.is(tab, TxTarget::Agent)) {
            a.hears(TxNews::Gone, said, false);
        }
    }

    /// The statement that just ended in the editor's session of tab `tab`
    /// was a typed `COMMIT` or `ROLLBACK`.
    pub(super) fn asked_tx_ends_typed(&mut self, tab: u64) {
        let asked = self.tx_asked.iter_mut();
        for a in asked.filter(|a| a.is(tab, TxTarget::Editor)) {
            a.typed_end = true;
        }
    }

    /// An operation of a script committed the editor's transaction of tab
    /// `tab` by itself, as `text` says.
    pub(super) fn asked_tx_saved(&mut self, tab: u64, text: &str) {
        let asked = self.tx_asked.iter_mut();
        for a in asked.filter(|a| a.is(tab, TxTarget::Editor) && a.unsettled()) {
            a.fate = Fate::Ended;
            a.saved = true;
            a.said = Some((text.to_owned(), MessageLevel::Warning));
        }
    }

    /// What to say of the transactions of the action that ended by
    /// themselves, each with its tab's name; `None` when none did. The one
    /// just `asked` about needs no name when its tab is the active one.
    fn ended_txs(&mut self, asked: Option<(u64, TxTarget)>) -> Option<(String, MessageLevel)> {
        // A session closed outside its own events (an agent's, on a statement
        // that took too long).
        let gone: Vec<SessionId> = self
            .tx_asked
            .iter()
            .filter(|a| self.tx_session(a.tab, a.target).map(|s| s.id) != Some(a.session))
            .map(|a| a.session)
            .collect();
        for id in gone {
            self.tell_asked_txs(id, TxNews::Gone, None, false);
        }
        let active = self.tabs.active().id;
        let mut all: Option<(String, MessageLevel)> = None;
        for a in self.tx_asked.iter().filter(|a| a.fate == Fate::Ended) {
            // The user closed the tab meanwhile.
            let Some(tab) = self.tabs.get(a.tab) else {
                continue;
            };
            // Never "none is open" about a session that shows one.
            let over = if self.tx_open(tab, a.target) {
                Msg::TxAskedOver
            } else {
                Msg::NoTransaction
            };
            let over = || (tr(over).to_string(), MessageLevel::Warning);
            let (mut msg, level) = a.said.clone().unwrap_or_else(over);
            if a.tab != active || asked != Some((a.tab, a.target)) {
                msg = about_tab(&tab.title, &msg);
            }
            all = Some(match all {
                Some((before, l)) => (format!("{before} · {msg}"), l.max(level)),
                None => (msg, level),
            });
        }
        all
    }

    /// The session of tab `tab` that holds its `target` transaction.
    fn tx_session(&self, tab: u64, target: TxTarget) -> Option<SessionHandle> {
        match target {
            TxTarget::Editor => self.tabs.get(tab).and_then(|t| t.session.clone()),
            TxTarget::Agent => self.ai_session_handle(tab),
        }
    }

    /// The [`Modal::TxClose`] chose Commit (or Rollback): sends it to the
    /// session that holds the transaction and waits for its `TxDone`. When
    /// the transaction it asked about is over, whether or not another one is
    /// open now, there is nothing to send: says how it ended and gives the
    /// action up.
    pub(super) fn tx_close_chosen(&mut self, commit: bool) -> Control {
        let Some(Modal::TxClose {
            tab, target, then, ..
        }) = self.modal.take()
        else {
            return Control::Continue;
        };
        let open = self.tabs.get(tab).is_some_and(|t| self.tx_open(t, target));
        let session = self.tx_session(tab, target).filter(|_| open);
        let asked = self.tx_asked.iter_mut().find(|a| a.is(tab, target));
        let ended = asked.is_some_and(|a| {
            if session.is_none() {
                a.fate = Fate::Ended;
            }
            a.fate == Fate::Ended
        });
        let Some(s) = session.filter(|_| !ended) else {
            let none = || (tr(Msg::NoTransaction).into(), MessageLevel::Warning);
            let (msg, level) = self.ended_txs(Some((tab, target))).unwrap_or_else(none);
            self.set_status(msg, level);
            self.tx_given_up();
            return Control::Continue;
        };
        match target {
            TxTarget::Agent => self.ai_user_ends_tx(tab, commit),
            TxTarget::Editor => s.send(if commit {
                SessionCommand::Commit
            } else {
                SessionCommand::Rollback
            }),
        }
        let op = if commit { TxOp::Commit } else { TxOp::Rollback };
        self.tx_wait = Some(TxWait {
            tab,
            target,
            op,
            then,
            since: Instant::now(),
        });
        self.set_status(tr(Msg::TxBusy), MessageLevel::Info);
        Control::Continue
    }

    /// What the status bar says of transaction event `ev` of tab `id`, a
    /// MongoDB one, where it is not what it says on every engine: the answer
    /// about the manual mode that a server had not given (kept in
    /// [`EditorTab::manual_tx`]), and a Commit or Rollback that found nothing
    /// open, which must not say that something was saved.
    pub(super) fn mongo_tx_status(
        &mut self,
        id: u64,
        ev: &SessionEvent,
    ) -> Option<(String, MessageLevel)> {
        let tab = self.tabs.get_mut(id)?;
        if let SessionEvent::TxState {
            mode: TxMode::Manual,
            ..
        } = ev
        {
            tab.manual_tx = Some(true);
        }
        match ev {
            SessionEvent::TxState {
                mode: TxMode::Manual,
                ..
            } if tab.manual_asked => {
                tab.manual_asked = false;
                let name = tr(Msg::TxModeManualName);
                let msg = trf(Msg::TxModeNow, &[("name", &name)]);
                Some((msg, MessageLevel::Info))
            }
            SessionEvent::TxDone {
                op: TxOp::SetMode,
                result: Err(e),
            } => {
                tab.manual_asked = false;
                matches!(e, DbError::Unsupported(_)).then(|| {
                    tab.manual_tx = Some(false);
                    (tr(Msg::MongoStandaloneNoTx).into(), MessageLevel::Warning)
                })
            }
            // The worker reports what a statement opened before it serves
            // the command: only a page of a read was waiting.
            SessionEvent::TxDone {
                op: TxOp::Commit | TxOp::Rollback,
                result: Ok(()),
            } if tab.tx == TxState::Idle => Some(self.nothing_to_end()),
            _ => None,
        }
    }

    /// What the status bar says when a Commit or Rollback found nothing open.
    /// The key pressed twice: the first one's outcome stays, whether it
    /// worked or says why there is nothing open.
    pub(super) fn nothing_to_end(&self) -> (String, MessageLevel) {
        let ended = [tr(Msg::TxCommitted), tr(Msg::TxRolledBack)];
        let first = self
            .status
            .clone()
            .filter(|(said, level)| *level > MessageLevel::Info || ended.contains(&said.as_str()));
        first.unwrap_or_else(|| (tr(Msg::NoTransaction).into(), MessageLevel::Warning))
    }

    /// Says that tab `id`, a MongoDB one, opened a transaction, with the
    /// keys that end it and how long the server keeps it. Not when the keys
    /// are another tab's, nor when its end is already awaited.
    pub(super) fn say_mongo_tx_opened(&mut self, id: u64) {
        let tab = self.tabs.active();
        if tab.id != id || self.tx_waits_on(id, TxTarget::Editor) {
            return;
        }
        // What the statement that opened it had to say stays.
        self.prepend_status(self.mongo_tx_opened(tab), MessageLevel::Info);
    }

    /// What the status bar says when tab `tab`, a MongoDB one, opens a
    /// transaction.
    fn mongo_tx_opened(&self, tab: &EditorTab) -> String {
        let secs = tab.tx_limit.unwrap_or(MONGO_TX_LIMIT).as_secs();
        trf(
            Msg::MongoTxOpened,
            &[
                ("commit", &self.bindings.key_hint(Action::Commit)),
                ("rollback", &self.bindings.key_hint(Action::Rollback)),
                ("secs", &secs),
            ],
        )
    }

    /// Tab `id`'s transaction is no longer open: takes back what
    /// [`App::say_mongo_tx_opened`] said of it, if it still shows.
    pub(super) fn unsay_mongo_tx_opened(&mut self, id: u64) {
        let tab = self.tabs.active();
        let Some((said, level)) = self.status.as_ref().filter(|_| tab.id == id) else {
            return;
        };
        if let Some(rest) = said.strip_prefix(&self.mongo_tx_opened(tab)) {
            let rest = rest.strip_prefix(" · ").map(|r| (r.to_string(), *level));
            self.status = rest;
        }
    }

    /// Puts the name of tab `id` before what the status bar says, unless it
    /// is the active one.
    pub(super) fn name_tab_in_status(&mut self, id: u64) {
        if self.tabs.active().id == id {
            return;
        }
        if let (Some((msg, _)), Some(tab)) = (&mut self.status, self.tabs.get(id)) {
            *msg = about_tab(&tab.title, msg);
        }
    }

    /// `Esc` on the [`Modal::TxClose`]: the action is given up.
    pub(super) fn tx_close_cancelled(&mut self) {
        if let Some(Modal::TxClose { .. }) = self.modal.take() {
            self.tx_given_up();
        }
    }

    /// Whether a Commit/Rollback of the [`Modal::TxClose`] is awaited, or
    /// the action after it waits for a modal to close.
    pub(super) fn tx_busy(&self) -> bool {
        self.tx_wait.is_some() || self.tx_resume.is_some()
    }

    /// Whether the `target` session of tab `id` waits for the dialog's
    /// Commit/Rollback (it must not run anything meanwhile).
    pub(super) fn tx_waits_on(&self, id: u64, target: TxTarget) -> bool {
        self.tx_wait
            .as_ref()
            .is_some_and(|w| w.tab == id && w.target == target)
    }

    /// Says an action was not done because a Commit/Rollback is awaited.
    pub(super) fn refuse_while_busy(&mut self) {
        self.set_status(tr(Msg::TxBusyRefused), MessageLevel::Warning);
    }

    /// After every event: gives up a Commit/Rollback that took too long
    /// (or whose tab or session is gone), goes on with an action deferred
    /// while a modal was open, and brings back the connection form of an
    /// edit that was given up. May end the app (a deferred quit).
    pub(super) fn tx_after_event(&mut self) -> Control {
        self.check_tx_wait();
        if self.modal.is_some() || self.tx_wait.is_some() {
            return Control::Continue;
        }
        if let Some((origin, then)) = self.tx_resume.take() {
            return self.go_on_after_tx(origin, then);
        }
        // An edit's form still held when nothing waits: the save was given
        // up; the form comes back as it was typed.
        if let Some(f) = self.tx_form.take() {
            self.modal = Some(Modal::ConnectionForm(Box::new(f)));
        }
        Control::Continue
    }

    /// The `target` session of tab `tab_id` answered a transaction command:
    /// the action waiting for it goes on (success) or is given up (the
    /// status shows the error). A `UseDatabase` that worked names the tab's
    /// database; one that found the connection lost still waits, for the
    /// [`SessionEvent::Disconnected`](crate::db::worker::SessionEvent::Disconnected)
    /// that follows.
    pub(super) fn tx_done(
        &mut self,
        tab_id: u64,
        target: TxTarget,
        op: TxOp,
        result: &Result<(), DbError>,
    ) -> Control {
        if op == TxOp::UseDatabase && target == TxTarget::Editor {
            let Some(tab) = self.tabs.get_mut(tab_id) else {
                return Control::Continue;
            };
            // The session is gone, and the event that says so finds the database chosen.
            if matches!(result, Err(DbError::ConnectionLost(_))) {
                return Control::Continue;
            }
            let db = tab.uses_pending.pop_front();
            if result.is_ok() && db.is_some() {
                tab.database = db.clone();
                if let (Some(path), Some(conn)) = (tab.path.clone(), tab.connection_id.clone()) {
                    self.remember_file_connection(&path, &conn, db);
                }
            }
            return Control::Continue;
        }
        // The transaction asked about ended while the command waited for a
        // statement: a Commit saved nothing of it, but maybe another one, and
        // a Rollback undid nothing of one that the statement had saved.
        let (mut lost, mut committed) = (false, false);
        if let (TxOp::Commit | TxOp::Rollback, Ok(())) = (op, result) {
            for a in self.tx_asked.iter_mut().filter(|a| a.is(tab_id, target)) {
                if a.fate == Fate::Ended {
                    lost = op == TxOp::Commit || a.saved;
                    committed = op == TxOp::Commit && a.another;
                    a.another = false;
                } else {
                    a.fate = Fate::Settled;
                }
            }
        }
        let waited = self
            .tx_wait
            .as_ref()
            .is_some_and(|w| w.tab == tab_id && w.target == target && w.op == op);
        if !waited {
            return Control::Continue;
        }
        let Some(TxWait { then, .. }) = self.tx_wait.take() else {
            return Control::Continue;
        };
        if result.is_ok() {
            // The worker's `TxState` (Idle) follows; the next question must
            // not find this transaction again.
            match target {
                TxTarget::Editor => {
                    if let Some(tab) = self.tabs.get_mut(tab_id) {
                        tab.tx = TxState::Idle;
                    }
                }
                TxTarget::Agent => self.ai_tx_ended(tab_id),
            }
        }
        if lost {
            match self.ended_txs(Some((tab_id, target))) {
                // After what the bar says of the commit that did happen.
                Some((msg, level)) if committed => self.append_status(msg, level),
                Some((msg, level)) => self.set_status(msg, level),
                None => {}
            }
        }
        if lost || result.is_err() {
            self.tx_given_up();
            return Control::Continue;
        }
        // Answered, also when it ended before its Rollback, of which nobody
        // expects more. Watched on, for one opened before the action goes on.
        for a in self.tx_asked.iter_mut().filter(|a| a.is(tab_id, target)) {
            a.fate = Fate::Settled;
            a.said = None;
            a.said_all = false;
        }
        if self.modal.is_some() {
            // Opened by the user while waiting: never replaced. The action
            // goes on once it closes.
            self.tx_resume = Some((tab_id, then));
            return Control::Continue;
        }
        self.go_on_after_tx(tab_id, then)
    }

    /// Gives up the action waiting for a Commit/Rollback that took longer
    /// than [`TX_WAIT`], or whose tab or session is gone.
    fn check_tx_wait(&mut self) {
        let Some(w) = &self.tx_wait else {
            return;
        };
        let gone = self.tx_session(w.tab, w.target).is_none();
        let late = w.since.elapsed() >= TX_WAIT;
        if !gone && !late {
            return;
        }
        self.tx_wait = None;
        if late && !gone {
            self.set_status(tr(Msg::TxWaitTimeout), MessageLevel::Error);
        }
        self.tx_given_up();
    }

    /// `:q!`: rolls back tab `id`'s transactions (its editor's and its
    /// agent's) without asking. The workers are closed right after, so a
    /// rollback that fails changes nothing: the connection ends and the
    /// server undoes the transaction.
    pub(super) fn rollback_quietly(&mut self, id: u64) {
        let Some(t) = self.tabs.get(id) else {
            return;
        };
        for target in [TxTarget::Editor, TxTarget::Agent] {
            if self.tx_open(t, target) {
                if let Some(s) = self.tx_session(id, target) {
                    s.send(SessionCommand::Rollback);
                }
            }
        }
    }

    /// The action waiting for a transaction will not happen. An edited
    /// connection's form stays in `tx_form` and comes back as it was typed
    /// once no modal is open ([`App::tx_after_event`]).
    fn tx_given_up(&mut self) {
        self.tx_asked.clear();
        self.run_after_pick = None;
    }

    /// Does `then`, asked from tab `origin`, now that no transaction is in
    /// the way.
    fn finish_after_tx(&mut self, origin: u64, then: AfterTx) -> Control {
        match then {
            AfterTx::CloseTab => self.close_tab_asking(origin),
            AfterTx::Quit => return self.quit_asking(),
            AfterTx::SwitchConnection(id) => {
                let index = self.store.connections.iter().position(|c| c.id == id);
                match index {
                    Some(i) if self.activate(origin) => self.pick_connection(i),
                    _ => self.run_after_pick = None,
                }
            }
            AfterTx::SwitchDatabase(db) => {
                if self.activate(origin) {
                    if let Some(conn) = self.tabs.active().connection_id.clone() {
                        self.use_connection(&conn, db);
                    }
                }
            }
            AfterTx::EditConnection(c) => {
                let typed = self
                    .tx_form
                    .take()
                    .as_ref()
                    .map(super::connect::FormSecrets::of)
                    .unwrap_or_default();
                self.save_edited_connection(*c, typed);
            }
            AfterTx::DeleteConnection(id) => self.delete_connection(&id),
            AfterTx::ToggleMode => {
                if self.activate(origin) {
                    self.toggle_tx_mode_now();
                }
            }
            AfterTx::AiNewConversation => self.ai_drop_conversation(origin),
            AfterTx::AiReadOnly => self.ai_read_only(origin),
        }
        Control::Continue
    }

    /// Makes tab `id` the active one; false when it is gone.
    fn activate(&mut self, id: u64) -> bool {
        let index = self.tabs.iter().position(|t| t.id == id);
        match index {
            Some(i) => {
                self.tabs.set_active(i);
                true
            }
            None => {
                self.run_after_pick = None;
                false
            }
        }
    }
}

/// `msg`, about the tab titled `title`.
fn about_tab(title: &str, msg: &str) -> String {
    format!("{title}: {msg}")
}
