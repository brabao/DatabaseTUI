//! Connecting from the UI: the connection form's "Test connection" and the
//! passwords saved with a connection. Every connection attempt and keyring
//! call runs in a tokio task; the UI thread only touches the in-memory
//! password layer.

use std::sync::Arc;
use std::time::Duration;

use super::event::AppEvent;
use super::App;
use crate::config::connections::{ConnectionConfig, ConnectionParams, PasswordMode};
use crate::db::types::ServerVersion;
use crate::db::{open_session, DbError};
use crate::i18n::{trf, Msg};
use crate::secrets::{MemorySecretStore, Secret, Secrets};
use crate::ui::modal::{Modal, TestState};

/// The password mode of a network connection; `None` for SQLite.
fn password_mode(c: &ConnectionConfig) -> Option<PasswordMode> {
    match &c.params {
        ConnectionParams::Network { password, .. } => Some(*password),
        ConnectionParams::Sqlite { .. } => None,
    }
}

impl App {
    /// Starts testing `cfg` (from the open connection form) in the
    /// background, with the password typed in the form or, when editing
    /// with the field empty, the saved one. The answer arrives as
    /// [`AppEvent::ConnectTest`].
    pub(super) fn test_connection(&mut self, cfg: ConnectionConfig) {
        let Some(Modal::ConnectionForm(form)) = &self.modal else {
            return;
        };
        let typed = form.typed_password();
        let use_saved = form.keeps_saved_password();
        if let Some((_, task)) = self.connect_test.take() {
            task.abort();
        }
        self.next_connect_test += 1;
        let form_id = self.next_connect_test;
        let secrets = self.secrets.clone();
        let events = self.events.clone();
        let timeout = self.connect_timeout;
        let task = self.rt.spawn(async move {
            let result = run_test(cfg, typed, use_saved, secrets, timeout).await;
            let _ = events.send(AppEvent::ConnectTest { form_id, result });
        });
        self.connect_test = Some((form_id, task.abort_handle()));
    }

    /// Shows a test result in the form that asked for it; answers for a
    /// test that was cancelled or replaced, or whose form closed, are
    /// dropped.
    pub(super) fn on_connect_test(&mut self, form_id: u64, result: Result<ServerVersion, DbError>) {
        if self.connect_test.as_ref().map(|(id, _)| *id) != Some(form_id) {
            return;
        }
        self.connect_test = None;
        if let Some(Modal::ConnectionForm(f)) = &mut self.modal {
            if f.test == TestState::Running {
                f.test = match result {
                    Ok(v) => TestState::Ok(trf(
                        Msg::FormTestOk,
                        &[("product", &v.product.name()), ("version", &v.version)],
                    )),
                    Err(e) => TestState::Failed(e.localized()),
                };
            }
        }
    }

    /// Aborts the running test once its form no longer waits for it
    /// (`Esc` during the test, the form saved or closed).
    pub(super) fn drop_stale_connect_test(&mut self) {
        if self.connect_test.is_none() {
            return;
        }
        let waiting = matches!(
            &self.modal,
            Some(Modal::ConnectionForm(f)) if f.test == TestState::Running
        );
        if !waiting {
            if let Some((_, task)) = self.connect_test.take() {
                task.abort();
            }
        }
    }

    /// Brings the saved password in line with a connection just saved:
    /// `previous` is the connection as it was (`None` when new), `password`
    /// what was typed in the form. A new engine, or a mode that keeps no
    /// keyring copy, drops the old password; a typed password goes to the
    /// keyring (`keyring` mode, in the background, falling back to memory
    /// with a warning) or to memory only (`ask`, or when the connection
    /// could not be written to disk).
    pub(super) fn update_saved_password(
        &mut self,
        previous: Option<&ConnectionConfig>,
        c: &ConnectionConfig,
        password: Option<Secret>,
        persisted: bool,
    ) {
        let mode = password_mode(c);
        let old_mode = previous.and_then(password_mode);
        let invalidate = previous.is_some_and(|p| {
            p.kind != c.kind
                || matches!(mode, Some(PasswordMode::None))
                || (old_mode == Some(PasswordMode::Keyring) && mode != old_mode)
        });
        let forget = if invalidate {
            self.forget_password(&c.id, old_mode)
        } else {
            None
        };
        match (mode, password) {
            (Some(PasswordMode::Keyring), Some(p)) if persisted => {
                let store = self.secrets.store(&c.id, p);
                let events = self.events.clone();
                // One task, so the old entry is deleted before the new
                // one is written.
                self.rt.spawn(async move {
                    if let Some(forget) = forget {
                        forget.await;
                    }
                    if store.await.is_err() {
                        let _ = events.send(AppEvent::KeyringStoreFailed);
                    }
                });
                return;
            }
            (Some(PasswordMode::Keyring | PasswordMode::Ask), Some(p)) => {
                self.secrets.remember(&c.id, p);
            }
            _ => {}
        }
        if let Some(forget) = forget {
            self.rt.spawn(forget);
        }
    }

    /// Drops the password of connection `id` from memory at once and
    /// returns the keyring deletion to run, for connections whose mode
    /// (`mode`) keeps it in the keyring. Other modes never touch the
    /// keyring.
    pub(super) fn forget_password(
        &self,
        id: &str,
        mode: Option<PasswordMode>,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        if mode == Some(PasswordMode::Keyring) {
            Some(self.secrets.forget(id))
        } else {
            self.secrets.forget_in_memory(id);
            None
        }
    }

    /// Forgets the password of a connection being deleted (in the
    /// background for the keyring).
    pub(super) fn forget_deleted_password(&mut self, c: &ConnectionConfig) {
        if let Some(forget) = self.forget_password(&c.id, password_mode(c)) {
            self.rt.spawn(forget);
        }
    }
}

/// Connects once with `cfg` and reports the server reached. The password
/// is the typed one, else (when `use_saved`) the saved one: from memory or
/// the keyring in `keyring` mode, from memory only in `ask` mode.
async fn run_test(
    cfg: ConnectionConfig,
    typed: Option<Secret>,
    use_saved: bool,
    secrets: Secrets,
    timeout: Duration,
) -> Result<ServerVersion, DbError> {
    let password = match (typed, password_mode(&cfg)) {
        (Some(p), _) => Some(p),
        (None, Some(PasswordMode::Keyring)) if use_saved => {
            secrets.lookup(&cfg.id).await.ok().flatten()
        }
        (None, Some(PasswordMode::Ask)) if use_saved => secrets.recall(&cfg.id),
        _ => None,
    };
    // A scratch store holding just this password: the test never changes
    // what is saved, and never asks the keyring again.
    let scratch = Secrets::new(Arc::new(MemorySecretStore::new()));
    if let Some(p) = password {
        scratch.remember(&cfg.id, p);
    }
    let session = open_session(&cfg, None, &scratch, timeout).await?;
    Ok(session.server_version().clone())
}
