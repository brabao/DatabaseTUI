//! The AI providers' API keys and the first-use notice.
//!
//! Each provider has its own key. It comes from the environment
//! ([`ProviderKind::key_var`]) when that is set (it rules), else from the
//! system keyring ([`ProviderKind::key_id`]). The keyring is only
//! asked when a question needs the key, in a task (never on the UI
//! thread); the lookup leaves the key in the memory layer of
//! [`Secrets`](crate::secrets::Secrets), where [`App::ai_key`] reads it
//! without blocking. A key typed in the [`Modal::AiKey`] dialog goes to
//! memory at once and to the keyring from a task; when the keyring is not
//! available the key stays in memory only and the status line says so.
//!
//! The notice ([`Modal::AiNotice`]) is asked once per connection and
//! provider, before its first question; accepting it is saved in `connections.toml`.

use super::App;
use crate::app::event::AppEvent;
use crate::config::settings::{ProviderKind, ProviderSettings};
use crate::i18n::{tr, trf, Msg};
use crate::secrets::{Secret, SecretError};
use crate::ui::modal::{Modal, PasswordInput};
use crate::ui::statusbar::MessageLevel;

/// Where the keyring lookup of a key stands.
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
    /// The key of `kind` to use: the environment's, else the one from the
    /// keyring or the dialog (a copy; it never blocks).
    /// Empty for a provider that takes none.
    pub(super) fn ai_key(&self, kind: ProviderKind) -> Option<Secret> {
        if !kind.needs_key() {
            return Some(Secret::new(String::new()));
        }
        match self.ai.env_keys.get(&kind) {
            Some(k) => Some(Secret::new(k.expose().to_string())),
            None => self.secrets.recall(&kind.key_id()),
        }
    }

    /// Whether there is a key of `kind` to use, or none is needed.
    pub(super) fn ai_has_key(&self, kind: ProviderKind) -> bool {
        !kind.needs_key()
            || self.ai.env_keys.contains_key(&kind)
            || self.secrets.recall(&kind.key_id()).is_some()
    }

    /// Where the keyring lookup of `kind`'s key stands.
    pub(super) fn ai_lookup(&self, kind: ProviderKind) -> KeyLookup {
        self.ai
            .key_lookups
            .get(&kind)
            .copied()
            .unwrap_or(KeyLookup::Idle)
    }

    /// A question found no key: asks the keyring (once; in a task) and
    /// then either goes on with it or opens the dialog.
    pub(super) fn ai_need_key(&mut self) {
        let tab = self.tabs.active().id;
        let kind = self.ai_kind();
        match self.ai_lookup(kind) {
            KeyLookup::Idle => self.ai_start_lookup(kind, Some(tab)),
            // The answer is on its way; the question is asked again then.
            KeyLookup::Running(_) => {
                self.ai
                    .key_lookups
                    .insert(kind, KeyLookup::Running(Some(tab)));
                self.set_status(tr(Msg::AiKeyChecking), MessageLevel::Info);
            }
            KeyLookup::Done => self.ai_open_key_dialog(true),
        }
    }

    /// Starts the keyring lookup of `kind`'s key in a task.
    fn ai_start_lookup(&mut self, kind: ProviderKind, waiting: Option<u64>) {
        self.ai
            .key_lookups
            .insert(kind, KeyLookup::Running(waiting));
        let secrets = self.secrets.clone();
        let events = self.events.clone();
        self.rt.spawn(async move {
            let found = secrets.lookup(&kind.key_id()).await;
            let _ = events.send(AppEvent::AiKeyLoaded(kind, found.map(|k| k.is_some())));
        });
    }

    /// After every event: with the AI tab shown and no key from the
    /// environment, asks the keyring (once) so the tab knows whether it
    /// has a key before the first question.
    pub(in crate::app) fn ai_prefetch_key(&mut self) {
        if !self.ai_shown() {
            return;
        }
        self.ai_prefetch_local();
        let kind = self.ai_kind();
        if kind.needs_key()
            && self.ai_lookup(kind) == KeyLookup::Idle
            && !self.ai.env_keys.contains_key(&kind)
        {
            self.ai_start_lookup(kind, None);
        }
    }

    /// The keyring lookup of `kind`'s key ended (`found`: the key is in
    /// memory now). The question that waited for it goes on, or the dialog
    /// asks for the key (also for a provider just picked in the model
    /// list); nothing happens when the user moved elsewhere meanwhile (the
    /// question stays in the input line).
    pub(in crate::app) fn on_ai_key_loaded(
        &mut self,
        kind: ProviderKind,
        found: Result<bool, SecretError>,
    ) {
        let KeyLookup::Running(waiting) = self.ai_lookup(kind) else {
            return;
        };
        self.ai.key_lookups.insert(kind, KeyLookup::Done);
        if found.is_err() {
            self.keyring_notice();
        }
        let picked = self.ai.ask_key.take_if(|k| *k == kind).is_some();
        if self.modal.is_some() || !self.ai_focused() || self.ai_kind() != kind {
            return;
        }
        if waiting != Some(self.tabs.active().id) {
            if picked && !self.ai_has_key(kind) {
                self.ai_open_key_dialog(false);
            }
            return;
        }
        if self.ai_has_key(kind) {
            self.ai_send();
        } else {
            self.ai_open_key_dialog(true);
        }
    }

    /// Opens the key dialog; `send_after`: the question waiting in the
    /// input line is sent once a key is saved.
    pub(super) fn ai_open_key_dialog(&mut self, send_after: bool) {
        if self.modal.is_some() {
            return;
        }
        self.ai.send_after_key = send_after;
        let provider = self.ai_kind();
        self.modal = Some(Modal::AiKey {
            provider,
            input: PasswordInput::default(),
            from_env: self.ai.env_keys.contains_key(&provider),
            error: None,
        });
    }

    /// The palette's "set the API key": opens the dialog.
    pub(in crate::app) fn ai_set_key(&mut self) {
        self.focus_ai();
        let kind = self.ai_kind();
        if !kind.needs_key() {
            let text = trf(Msg::AiKeyNotNeeded, &[("provider", &kind.name())]);
            self.set_status(text, MessageLevel::Info);
            return;
        }
        self.ai_open_key_dialog(false);
    }

    /// The dialog's `Enter`: keeps the key (memory now, keyring from a
    /// task) and sends the question that waited for it.
    pub(in crate::app) fn ai_key_save(&mut self) {
        let Some(Modal::AiKey {
            provider,
            input,
            error,
            ..
        }) = &mut self.modal
        else {
            return;
        };
        let kind = *provider;
        let key = input.take();
        let key = Secret::new(key.expose().trim().to_string());
        if key.is_empty() {
            *error = Some(tr(Msg::AiKeyEmpty).to_string());
            return;
        }
        self.modal = None;
        self.ai.provider = None;
        self.ai.key_lookups.insert(kind, KeyLookup::Done);
        let keyring_off = self.secrets.keyring_unavailable();
        let write = self.secrets.store(&kind.key_id(), key);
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
        let Some(Modal::AiKey { provider: kind, .. }) = self.modal.take() else {
            return;
        };
        self.ai.provider = None;
        self.ai.key_lookups.insert(kind, KeyLookup::Done);
        self.rt.spawn(self.secrets.forget_password(&kind.key_id()));
        self.set_status(tr(Msg::AiKeyDeleted), MessageLevel::Info);
    }

    /// Whether the active tab's connection still has to accept the notice
    /// for the provider its question goes to.
    pub(super) fn ai_notice_pending(&self, cfg: &ProviderSettings, cloud: bool) -> bool {
        self.tabs
            .active()
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id))
            .is_some_and(|c| !c.ai_notice_accepted_by(&cfg.notice_id(cloud)))
    }

    /// Asks for the notice before the question waiting in the input line
    /// (it stays there whatever the answer).
    pub(super) fn ai_ask_notice(
        &mut self,
        cfg: ProviderSettings,
        cloud: bool,
        provider_label: String,
    ) {
        self.modal = Some(Modal::AiNotice {
            cfg: Box::new(cfg),
            cloud,
            conv_tab: self.tabs.active().id,
            provider_label,
        });
    }

    /// The notice's `Enter`: the connection is marked as accepted (and
    /// saved, even when it came from a workspace file binding), then the
    /// waiting question is sent.
    pub(in crate::app) fn ai_notice_accepted(&mut self) {
        let Some(Modal::AiNotice {
            conv_tab,
            cfg,
            cloud,
            ..
        }) = self.modal.take()
        else {
            return;
        };
        let conn = self
            .tabs
            .get(conv_tab)
            .and_then(|t| t.connection_id.as_deref())
            .and_then(|id| self.store.get(id))
            .cloned();
        if let Some(mut c) = conn {
            c.accept_ai_notice(&cfg.notice_id(cloud));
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
