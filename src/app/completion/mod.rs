//! The autocompletion's metadata (design §6.2): each tab's search-path
//! schemas load in the background, one schema at a time, through the
//! metadata workers of the Databases tree (`dbpanel`).
//!
//! A load nobody asked for ([`Trigger::Implicit`]: a tab activated or
//! restored, its session connected) is quiet: its worker never asks for a
//! password or an SSH answer and never opens a tunnel, and what it cannot
//! reach stays [`LoadState::NeedsLogin`](crate::metadata::LoadState::NeedsLogin) until an explicit load
//! ([`Trigger::Explicit`]: a connection or database picked, `Ctrl+Space`
//! without metadata, the palette's reload) goes through the usual dialogs.
//! A failed request is noted in the Output once per schema and generation,
//! never in the status bar. A worker that cannot connect (or loses its
//! connection) is noted only for an explicit load, once per generation: a
//! quiet load leaves the reporting to the tab's own session, and loads
//! again when that session connects. A worker only completion uses closes
//! once no open tab is on its key (`dbpanel`).
//!
//! In the editor (design §6.6 and §6.7), with the standard keymap and in
//! vim's insert mode, keys reach the completion list and the snippet being
//! filled in before the action table and the keymap, in this order:
//!
//! 1. the open list's keys (`↓` `↑` `Ctrl+N` `Ctrl+P` `PageDown` `PageUp`,
//!    `Enter`/`Ctrl+Y` and `Tab` accept, `Esc`/`Ctrl+E` close);
//! 2. the snippet session's `Tab` and `Shift+Tab`;
//! 3. `Ctrl+Space` (`Ctrl+@`) opens the list, as `Ctrl+N`/`Ctrl+P` do in
//!    vim's insert mode;
//! 4. `Tab` right after a snippet's prefix expands it;
//! 5. the keymap.
//!
//! A name char or `.` typed (not pasted) asks for the list to open by itself
//! once no other key came for `[completion] auto_open_delay_ms`
//! ([`App::next_wakeup`](super::App::next_wakeup),
//! [`App::poll_timers`](super::App::poll_timers)); while it is open, typing
//! filters it at once. Vim's `.` repeats an accepted item, and a snippet
//! once filled in, as [`RecKey::Edit`](crate::editor::vim::RecKey::Edit)s
//! of the insert: the keys typed in a snippet are not recorded, except the
//! one that takes the cursor out of it, recorded after the snippet's text
//! so that `.` makes both again in the order they happened.
//!
//! `meta` holds the metadata half (loads, workers, `ensure_*`); `keys` the
//! key, accept, snippet and timer half.

mod keys;
mod meta;

use crate::db::DbError;
use crate::ssh::SshError;

pub(super) use meta::KeyLoad;

/// What started a completion metadata load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The user asked (a connection or database picked, `Ctrl+Space`
    /// without metadata, the palette's reload): the usual dialogs may
    /// come up, and what failed or needed a login is loaded again.
    Explicit,
    /// Nobody asked (a tab activated or restored): never asks anything,
    /// never opens an SSH tunnel, and never retries what already failed.
    Implicit,
}

/// Whether a quiet load stopped for want of something only the user can
/// give: a password, or an SSH tunnel that is not open.
pub fn needs_login(e: &DbError) -> bool {
    super::connect::needs_password(e)
        || matches!(e, DbError::Ssh(s) if matches!(**s, SshError::NotEstablished))
}
