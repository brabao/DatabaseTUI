//! The AI provider's API key and the first-use notice.
//!
//! The key comes from `ANTHROPIC_API_KEY` when that is set (it rules),
//! else from the system keyring under [`AI_KEY_ID`]. The keyring is only
//! asked when a question needs the key, in a task (never on the UI
//! thread); the lookup leaves the key in the memory layer of
//! [`Secrets`](crate::secrets::Secrets), where [`App::ai_key`] reads it
//! without blocking. A key typed in the [`Modal::AiKey`] dialog goes to
//! memory at once and to the keyring from a task; when the keyring is not
//! available the key stays in memory only and the status line says so.
//!
//! The notice ([`Modal::AiNotice`]) is asked once per connection, before
//! its first question; accepting it is saved in `connections.toml`.

use super::App;
use crate::app::event::AppEvent;
use crate::i18n::{tr, trf, Msg};
use crate::secrets::{Secret, SecretError};
use crate::ui::modal::{Modal, PasswordInput};
use crate::ui::statusbar::MessageLevel;

/// The keyring id of the Anthropic API key.
pub const AI_KEY_ID: &str = "ai-provider:anthropic";

/// Where the keyring lookup of the key stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyLookup {
    /// Not asked yet.
    Idle,
    /// Running; the question of this editor tab waits for it (`None`:
    /// started by showing the AI tab, no question waits).
    Running(Option<u64>),
    /// Done: what there is (if anything) is in memory.
    Done,
}

impl App {
    /// The key to use: the environment's, else the one from the keyring
    /// or the dialog (a copy; it never blocks).
    pub(super) fn ai_key(&self) -> Option<Secret> {
        match &self.ai.env_key {
            Some(k) => Some(Secret::new(k.expose().to_string())),
            None => self.secrets.recall(AI_KEY_ID),
        }
    }

    /// Whether there is a key to use.
    pub(super) fn ai_has_key(&self) -> bool {
        self.ai.env_key.is_some() || self.secrets.recall(AI_KEY_ID).is_some()
    }

    /// A question found no key: asks the keyring (once; in a task) and
    /// then either goes on with it or opens the dialog.
    pub(super) fn ai_need_key(&mut self) {
        let tab = self.tabs.active().id;
        match self.ai.key_lookup {
            KeyLookup::Idle => self.ai_start_lookup(Some(tab)),
            // The answer is on its way; the question is asked again then.
            KeyLookup::Running(_) => {
                self.ai.key_lookup = KeyLookup::Running(Some(tab));
                self.set_status(tr(Msg::AiKeyChecking), MessageLevel::Info);
            }
            KeyLookup::Done => self.ai_open_key_dialog(true),
        }
    }

    /// Starts the keyring lookup in a task.
    fn ai_start_lookup(&mut self, waiting: Option<u64>) {
        self.ai.key_lookup = KeyLookup::Running(waiting);
        let secrets = self.secrets.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            let found = secrets.lookup(AI_KEY_ID).await;
            let _ = events.send(AppEvent::AiKeyLoaded(found.map(|k| k.is_some())));
        });
    }

    /// After every event: with the AI tab shown and no key from the
    /// environment, asks the keyring (once) so the tab knows whether it
    /// has a key before the first question.
    pub(in crate::app) fn ai_prefetch_key(&mut self) {
        if self.ai.key_lookup == KeyLookup::Idle
            && self.ai.env_key.is_none()
            && !self.ai_is_acp()
            && self.vis.bottom == Some(crate::app::layout::BottomTab::Ai)
        {
            self.ai_start_lookup(None);
        }
    }

    /// The keyring lookup of the key ended (`found`: the key is in memory
    /// now). The question that waited for it goes on, or the dialog asks
    /// for the key; nothing happens when the user moved elsewhere
    /// meanwhile (the question stays in the input line).
    pub(in crate::app) fn on_ai_key_loaded(&mut self, found: Result<bool, SecretError>) {
        let KeyLookup::Running(waiting) = self.ai.key_lookup else {
            return;
        };
        self.ai.key_lookup = KeyLookup::Done;
        if found.is_err() {
            self.keyring_notice();
        }
        let Some(tab) = waiting else {
            return;
        };
        if self.tabs.active().id != tab || self.modal.is_some() || !self.ai_focused() {
            return;
        }
        if self.ai_has_key() {
            self.ai_send();
        } else {
            self.ai_open_key_dialog(true);
        }
    }

    /// Opens the key dialog; `send_after`: the question waiting in the
    /// input line is sent once a key is saved.
    fn ai_open_key_dialog(&mut self, send_after: bool) {
        if self.modal.is_some() {
            return;
        }
        self.ai.send_after_key = send_after;
        self.modal = Some(Modal::AiKey {
            input: PasswordInput::default(),
            from_env: self.ai.env_key.is_some(),
            error: None,
        });
    }

    /// The palette's "set the API key": opens the dialog.
    pub(in crate::app) fn ai_set_key(&mut self) {
        self.focus_ai();
        self.ai_open_key_dialog(false);
    }

    /// The dialog's `Enter`: keeps the key (memory now, keyring from a
    /// task) and sends the question that waited for it.
    pub(in crate::app) fn ai_key_save(&mut self) {
        let Some(Modal::AiKey { input, error, .. }) = &mut self.modal else {
            return;
        };
        let key = input.take();
        let key = Secret::new(key.expose().trim().to_string());
        if key.is_empty() {
            *error = Some(tr(Msg::AiKeyEmpty).to_string());
            return;
        }
        self.modal = None;
        self.ai.provider = None;
        self.ai.key_lookup = KeyLookup::Done;
        let keyring_off = self.secrets.keyring_unavailable();
        let write = self.secrets.store(AI_KEY_ID, key);
        if keyring_off {
            self.set_status(tr(Msg::AiKeyMemoryOnly), MessageLevel::Warning);
        } else {
            let events = self.events.clone();
            self.rt.spawn(async move {
                if let Err(e) = write.await {
                    let _ = events.send(AppEvent::AiKeyNotSaved(e));
                }
            });
        }
        if std::mem::take(&mut self.ai.send_after_key) {
            self.ai_send();
        }
    }

    /// The key could not go to the keyring: it stays in memory.
    pub(in crate::app) fn on_ai_key_not_saved(&mut self, _e: &SecretError) {
        // Its reason is the keyring notice's, shown once.
        let _ = self.secrets.take_unavailable_notice();
        self.set_status(tr(Msg::AiKeyMemoryOnly), MessageLevel::Warning);
    }

    /// The dialog's `Ctrl+D`: forgets the saved key (memory and keyring).
    pub(in crate::app) fn ai_key_delete(&mut self) {
        self.modal = None;
        self.ai.provider = None;
        self.ai.key_lookup = KeyLookup::Done;
        self.rt.spawn(self.secrets.forget_password(AI_KEY_ID));
        self.set_status(tr(Msg::AiKeyDeleted), MessageLevel::Info);
    }

    /// Whether the active tab's connection still has to accept the notice.
    /// Never for an agent with tools of its own: its statements do not go
    /// through the app, so there are no rows of ours to warn about.
    pub(super) fn ai_notice_pending(&self) -> bool {
        !self.ai_is_acp()
            && self
                .tabs
                .active()
                .connection_id
                .as_deref()
                .and_then(|id| self.store.get(id))
                .is_some_and(|c| !c.ai_notice_accepted)
    }

    /// Asks for the notice before the question waiting in the input line
    /// (it stays there whatever the answer).
    pub(super) fn ai_ask_notice(&mut self, provider_label: String) {
        self.modal = Some(Modal::AiNotice {
            conv_tab: self.tabs.active().id,
            provider_label,
        });
    }

    /// The notice's `Enter`: the connection is marked as accepted (and
    /// saved, even when it came from a workspace file binding), then the
    /// waiting question is sent.
    pub(in crate::app) fn ai_notice_accepted(&mut self) {
        let Some(Modal::AiNotice { conv_tab, .. }) = self.modal.take() else {
            return;
        };
        let conn = self
            .tabs
            .get(conv_tab)
            .and_then(|t| t.connection_id.as_deref())
            .and_then(|id| self.store.get(id))
            .cloned();
        if let Some(mut c) = conn {
            c.ai_notice_accepted = true;
            self.store.upsert(c);
            self.persist_connections();
        }
        if self.tabs.active().id == conv_tab {
            self.ai_send();
        }
    }

    /// The notice's `Esc`: the question is not sent (its text stays in the
    /// input line).
    pub(in crate::app) fn ai_notice_declined(&mut self) {
        self.modal = None;
        self.set_status(tr(Msg::AiNoticeDeclined), MessageLevel::Warning);
    }

    /// The status text for a provider that rejected the key.
    pub(super) fn ai_auth_hint(&self) -> String {
        let key = self.bindings.key_hint(crate::app::keys::Action::AiSetKey);
        trf(Msg::AiAuthHint, &[("key", &key)])
    }
}
