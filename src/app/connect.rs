//! Connecting from the UI: the connection form's "Test connection", the
//! passwords saved with a connection, and the password dialog that opens
//! when a connection needs a password it does not have (then redoes the
//! action that needed it). Every connection attempt and keyring call runs
//! in a tokio task; the UI thread only touches the in-memory password
//! layer.

use std::time::Duration;

use super::event::AppEvent;
use super::App;
use crate::config::connections::{ConnectionConfig, ConnectionParams, PasswordMode, SshParams};
use crate::db::types::ServerVersion;
use crate::db::worker::{MetadataRequest, RunKind};
use crate::db::{open_session, ConnectContext, DbError};
use crate::export::job::ExportRequest;
use crate::i18n::{tr, trf, Msg};
use crate::metadata::MetaKey;
use crate::secrets::{Secret, SecretError, SshKept};
use crate::ssh::tunnel::{LeaseRequest, TunnelSummary};
use crate::ui::modal::{ConnectionFormState, Modal, PasswordInput, TestState};
use crate::ui::statusbar::MessageLevel;

/// An action that needed a connection and waits, while the password
/// dialog is open, to be done again with the password typed there.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingConnect {
    /// Run the statements of this editor tab again (`F5` on it), or
    /// explain them again.
    Execute {
        /// Id of the editor tab.
        tab: u64,
        /// What the run does.
        kind: RunKind,
    },
    /// Send this metadata request again (expanding the Databases tree).
    Metadata {
        /// Connection id.
        conn: String,
        /// The database the request is about (`None`: the default).
        database: Option<String>,
        /// The request.
        request: MetadataRequest,
    },
    /// Start this export again.
    Export(ExportRequest),
    /// Test the connection of this form again; the form comes back with
    /// the typed password in its password field.
    Test(Box<ConnectionFormState>),
    /// List the databases of this editor tab's connection again.
    Databases {
        /// Id of the editor tab.
        tab: u64,
    },
    /// Load the completion metadata of this key again (asked for
    /// explicitly, so the dialog came up).
    Completion {
        /// The connection and database the metadata is about.
        key: MetaKey,
        /// The collections whose fields were asked for and that the worker
        /// did not sample, by (database, collection).
        samples: Vec<(String, String)>,
    },
}

/// Whether `e` means "ask the user for the password".
pub(super) fn needs_password(e: &DbError) -> bool {
    matches!(e, DbError::PasswordRequired | DbError::AuthFailed(_))
}

/// Whether a failed test of `f` asks for a password: the test runs, and the
/// connection uses one (a MongoDB form without a user does not).
fn asks_password(f: &ConnectionFormState) -> bool {
    f.test == TestState::Running
        && !f.kind.caps().file_based
        && f.saved_password_mode() != PasswordMode::None
}

/// The password mode of a network connection; `None` for SQLite.
fn password_mode(c: &ConnectionConfig) -> Option<PasswordMode> {
    match &c.params {
        ConnectionParams::Network { password, .. } => Some(*password),
        ConnectionParams::Sqlite { .. } => None,
    }
}

/// Whether the SSH secrets saved for `previous` no longer belong to the
/// tunnel of `current`: the tunnel was turned off, or its host, user or
/// key changed (a secret is tied to those), or its secrets mode no longer
/// keeps them in the keyring.
fn ssh_secrets_invalidated(previous: Option<&SshParams>, current: Option<&SshParams>) -> bool {
    match (previous, current) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(p), Some(c)) => {
            p.host != c.host
                || p.user != c.user
                || p.identity_file != c.identity_file
                || (p.secrets == PasswordMode::Keyring && c.secrets != PasswordMode::Keyring)
        }
    }
}

impl App {
    /// Starts testing `cfg` (from the open connection form) in the
    /// background, with the password typed in the form or, when editing
    /// with the field empty, the saved one, and the SSH secrets the form
    /// kept from an earlier test. The answer arrives as
    /// [`AppEvent::ConnectTest`].
    pub(super) fn test_connection(&mut self, cfg: ConnectionConfig) {
        let Some(Modal::ConnectionForm(form)) = &self.modal else {
            return;
        };
        let typed = form.typed_password();
        let use_saved = form.keeps_saved_password();
        let tested = form.tested_ssh_secrets();
        let ssh_at_start = form.ssh_preview_text();
        if let Some((_, task)) = self.connect_test.take() {
            task.abort();
        }
        self.next_connect_test += 1;
        let form_id = self.next_connect_test;
        let ctx = self.unattended_ctx();
        let events = self.events.clone();
        let timeout = self.connect_timeout;
        let task = self.rt.spawn(async move {
            let trial = Trial {
                typed,
                use_saved,
                tested,
            };
            let outcome = run_test(cfg, trial, ctx, timeout).await;
            let _ = events.send(AppEvent::ConnectTest {
                form_id,
                result: outcome.result,
                tunnel: outcome.tunnel,
                ssh_secrets: outcome.ssh_secrets,
            });
        });
        self.connect_test = Some((form_id, task.abort_handle()));
        self.connect_test_ssh = ssh_at_start;
    }

    /// Shows a test result in the form that asked for it; answers for a
    /// test that was cancelled or replaced, or whose form closed, are
    /// dropped. A missing or rejected password opens the password dialog
    /// instead (for a connection that uses one), which tests again; a
    /// declined SSH question puts the form back without a result. The SSH
    /// secrets the test typed go to the form, which keeps them until it is
    /// saved.
    pub(super) fn on_connect_test(
        &mut self,
        form_id: u64,
        result: Result<ServerVersion, DbError>,
        tunnel: Option<TunnelSummary>,
        ssh_secrets: Vec<SshKept>,
    ) {
        if self.connect_test.as_ref().map(|(id, _)| *id) != Some(form_id) {
            return;
        }
        self.connect_test = None;
        let ssh_at_start = self.connect_test_ssh.take();
        if let Some(Modal::ConnectionForm(f)) = &mut self.modal {
            // Secrets tied to SSH fields that changed meanwhile are stale.
            if f.ssh_preview_text() == ssh_at_start {
                f.take_tested_ssh_secrets(ssh_secrets);
            }
        }
        if result == Err(DbError::Cancelled) {
            // An SSH question declined: like `Esc` on the password dialog,
            // the form is back as it was, with no result.
            if let Some(Modal::ConnectionForm(f)) = &mut self.modal {
                f.test = TestState::Idle;
            }
            self.set_status(tr(Msg::ConnectAborted), MessageLevel::Warning);
            return;
        }
        if let Err(e) = &result {
            if needs_password(e) {
                match self.modal.take() {
                    Some(Modal::ConnectionForm(mut form)) if asks_password(&form) => {
                        form.test = TestState::Idle;
                        let id = form.editing.clone().unwrap_or_default();
                        let name = form.name.trim().to_string();
                        self.ask_password(&id, &name, e, PendingConnect::Test(form));
                        return;
                    }
                    other => self.modal = other,
                }
            }
        }
        if let Some(Modal::ConnectionForm(f)) = &mut self.modal {
            if f.test == TestState::Running {
                f.test = match result {
                    Ok(v) => TestState::Ok(test_ok_text(&v, tunnel.as_ref())),
                    Err(e) => TestState::Failed(e.localized()),
                };
            }
        }
    }

    /// Aborts the running test once its form no longer waits for it
    /// (`Esc` during the test, the form saved or closed). A form put aside
    /// by an SSH question (the test's own, often) still waits.
    pub(super) fn drop_stale_connect_test(&mut self) {
        if self.connect_test.is_none() {
            return;
        }
        let waiting = matches!(
            self.base_modal(),
            Some(Modal::ConnectionForm(f)) if f.test == TestState::Running
        );
        if !waiting {
            if let Some((_, task)) = self.connect_test.take() {
                task.abort();
            }
        }
    }

    /// Brings the saved secrets in line with a connection just saved:
    /// `previous` is the connection as it was (`None` when new), `password`
    /// what was typed in the form. A new engine, or a mode that keeps no
    /// keyring copy, drops the old password, and a changed SSH tunnel (see
    /// [`ssh_secrets_invalidated`]) drops the SSH secrets, but only once
    /// the connection was written to disk (`persisted`): until then the
    /// file still describes the old connection. A typed password goes to
    /// the keyring (`keyring` mode, in the background, falling back to
    /// memory with a warning) or to memory only (`ask`, or when the
    /// connection could not be written to disk). The SSH secrets a "Test
    /// connection" typed (`typed.ssh`) follow [`App::keep_tested_ssh`].
    pub(super) fn update_saved_password(
        &mut self,
        previous: Option<&ConnectionConfig>,
        c: &ConnectionConfig,
        typed: FormSecrets,
        persisted: bool,
    ) {
        let FormSecrets { password, ssh } = typed;
        let mode = password_mode(c);
        let old_mode = previous.and_then(password_mode);
        let invalidate = persisted
            && previous.is_some_and(|p| {
                p.kind != c.kind
                    || matches!(mode, Some(PasswordMode::None))
                    || (old_mode == Some(PasswordMode::Keyring) && mode != old_mode)
            });
        let ssh_forget =
            if persisted && ssh_secrets_invalidated(previous.and_then(|p| p.ssh()), c.ssh()) {
                let old_ssh = previous.and_then(|p| p.ssh()).map(|s| s.secrets);
                self.forget_ssh_secrets(&c.id, old_ssh)
            } else {
                None
            };
        let forget = if invalidate {
            self.forget_password(&c.id, old_mode)
        } else {
            None
        };
        // After every forget: a forget of the connection (database password
        // included) makes the SSH writes started before it write nothing.
        self.keep_tested_ssh(c, ssh, persisted, ssh_forget);
        match (mode, password) {
            (Some(PasswordMode::Keyring), Some(p))
                if persisted && !self.secrets.keyring_unavailable() =>
            {
                let store = self.secrets.store(&c.id, p);
                let events = self.events.clone();
                // One task, so the old entry is deleted before the new
                // one is written.
                self.rt.spawn(async move {
                    if let Some(forget) = forget {
                        forget.await;
                    }
                    if let Err(e) = store.await {
                        let _ = events.send(AppEvent::KeyringStoreFailed(e));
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

    /// Hands the SSH secrets a "Test connection" of `c`'s form typed to the
    /// app's secrets, as the tunnel would have (design §6.9): those it
    /// verified on the last hop go to the keyring when the tunnel keeps
    /// its secrets there (and `c` was written to disk), the others to
    /// memory; none with `secrets = none` or without a tunnel. The keyring
    /// writes run in one task after `forget` (the old tunnel's secrets),
    /// so that delete never removes them.
    fn keep_tested_ssh(
        &mut self,
        c: &ConnectionConfig,
        tested: Vec<SshKept>,
        persisted: bool,
        forget: Option<impl std::future::Future<Output = ()> + Send + 'static>,
    ) {
        let mode = c.ssh().map(|s| s.secrets);
        let mut writes = Vec::new();
        for s in tested {
            match mode {
                Some(PasswordMode::Keyring)
                    if s.in_keyring && persisted && !self.secrets.keyring_unavailable() =>
                {
                    writes.push(self.secrets.ssh_store(&c.id, s.kind, &s.owner, s.secret));
                }
                Some(PasswordMode::Keyring | PasswordMode::Ask) => {
                    self.secrets.ssh_remember(&c.id, s.kind, &s.owner, s.secret);
                }
                _ => {}
            }
        }
        if forget.is_none() && writes.is_empty() {
            return;
        }
        let events = self.events.clone();
        self.rt.spawn(async move {
            if let Some(forget) = forget {
                forget.await;
            }
            for write in writes {
                if let Err(e) = write.await {
                    let _ = events.send(AppEvent::KeyringStoreFailed(e));
                }
            }
        });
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
            Some(self.secrets.forget_password(id))
        } else {
            self.secrets.forget_in_memory(id);
            None
        }
    }

    /// Like [`App::forget_password`], for the SSH secrets of connection
    /// `id`, whose tunnel's secrets mode was `mode`.
    fn forget_ssh_secrets(
        &self,
        id: &str,
        mode: Option<PasswordMode>,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        if mode == Some(PasswordMode::Keyring) {
            Some(self.secrets.forget_ssh(id))
        } else {
            self.secrets.forget_ssh_in_memory(id);
            None
        }
    }

    /// Forgets every secret of a connection just deleted (in the
    /// background for the keyring): its database password and its SSH
    /// secrets. The keyring is only asked when one of the two modes keeps
    /// secrets there.
    pub(super) fn forget_deleted_password(&mut self, c: &ConnectionConfig) {
        let keyring = password_mode(c) == Some(PasswordMode::Keyring)
            || c.ssh().is_some_and(|s| s.secrets == PasswordMode::Keyring);
        if keyring {
            self.rt.spawn(self.secrets.forget(&c.id));
        } else {
            self.secrets.forget_in_memory(&c.id);
            self.secrets.forget_ssh_in_memory(&c.id);
        }
    }

    /// A connection attempt of `conn_id` failed with `e`: unless the
    /// password was the problem (the password dialog takes over then), a
    /// password typed in the dialog and waiting to be verified is dropped
    /// (see [`App::password_verified`]); it is only saved after a
    /// connection with it works right away.
    pub(super) fn drop_unverified_password(&mut self, conn_id: &str, e: &DbError) {
        if !needs_password(e) {
            self.verify_then_store.remove(conn_id);
        }
    }

    /// Opens the password dialog for connection `conn_id` (named
    /// `conn_name`) after `e` (no password, or the server rejected it),
    /// keeping `action` to do again once a password is typed. With the
    /// dialog already open for the same connection, `action` replaces the
    /// one waiting there (which is given up) and the dialog shows the
    /// newer error. Returns false, leaving everything as it was, when
    /// another dialog is open (or the one waiting is a form's test, whose
    /// form must not be lost): the caller then reports `e` as usual.
    pub(super) fn ask_password(
        &mut self,
        conn_id: &str,
        conn_name: &str,
        e: &DbError,
        action: PendingConnect,
    ) -> bool {
        let message = match e {
            DbError::AuthFailed(_) => Some(e.localized()),
            _ => None,
        };
        // The password waiting to be verified did not work.
        self.verify_then_store.remove(conn_id);
        match &mut self.modal {
            None => {
                self.modal = Some(Modal::Password {
                    conn_id: conn_id.to_string(),
                    conn_name: conn_name.to_string(),
                    error: message,
                    input: PasswordInput::default(),
                });
            }
            Some(Modal::Password {
                conn_id: id, error, ..
            }) if id == conn_id
                && !matches!(self.pending_connect, Some(PendingConnect::Test(_))) =>
            {
                *error = message;
            }
            Some(_) => return false,
        }
        if let Some(old) = self.pending_connect.replace(action) {
            self.give_up(old);
        }
        true
    }

    /// The password dialog's `Enter`: keeps the password in memory and
    /// does the waiting action again. In `keyring` mode the password goes
    /// to the keyring only once a connection with it succeeds (see
    /// [`App::password_verified`]). A form's test gets the password in the
    /// form's password field instead, and runs again.
    pub(super) fn submit_password(&mut self) {
        let Some(Modal::Password {
            conn_id, mut input, ..
        }) = self.modal.take()
        else {
            return;
        };
        let password = input.take();
        let Some(pending) = self.pending_connect.take() else {
            return;
        };
        if let PendingConnect::Test(mut form) = pending {
            form.password = (!password.is_empty()).then_some(password);
            match form.validate(crate::config::connections::new_connection_id) {
                Ok((cfg, _)) => {
                    form.error = None;
                    form.test = TestState::Running;
                    self.modal = Some(Modal::ConnectionForm(form));
                    self.test_connection(cfg);
                }
                Err(m) => {
                    form.error = Some(m);
                    self.modal = Some(Modal::ConnectionForm(form));
                }
            }
            return;
        }
        let Some(cfg) = self.store.get(&conn_id).cloned() else {
            // Deleted meanwhile.
            self.set_status(tr(Msg::UnknownConnection), MessageLevel::Error);
            return;
        };
        if password_mode(&cfg) == Some(PasswordMode::Keyring) && !self.secrets.keyring_unavailable()
        {
            // Saved in the keyring only once a connection with it works
            // (see `password_verified`).
            let copy = Secret::new(password.expose().to_owned());
            let generation = self.secrets.generation(&cfg.id);
            self.verify_then_store
                .insert(cfg.id.clone(), (generation, copy));
        }
        self.secrets.remember(&cfg.id, password);
        self.resume(pending, &cfg);
    }

    /// The password dialog's `Esc`: the waiting action is given up (a
    /// form's test goes back to its form).
    pub(super) fn cancel_password(&mut self) {
        self.modal = None;
        if let Some(p) = self.pending_connect.take() {
            self.give_up(p);
        }
        self.set_status(tr(Msg::ConnectAborted), MessageLevel::Warning);
    }

    /// Cleans up after an action that will not be done: a tree node stops
    /// loading, a form comes back (when no other dialog took its place).
    fn give_up(&mut self, p: PendingConnect) {
        match p {
            PendingConnect::Metadata {
                conn,
                database,
                request,
            } => self
                .tree
                .abandon(&MetaKey::new(&conn, database.as_deref()), &request),
            PendingConnect::Test(form) => {
                if self.modal.is_none() {
                    self.modal = Some(Modal::ConnectionForm(form));
                }
            }
            // A run that was waiting is dropped: say so.
            PendingConnect::Execute { .. } => {
                self.set_status(tr(Msg::ConnectAborted), MessageLevel::Warning);
            }
            // The picker that was waiting is gone: no run after it.
            PendingConnect::Databases { .. } => self.run_after_pick = None,
            // Completion keeps the schemas as needing a login.
            PendingConnect::Export(_) | PendingConnect::Completion { .. } => {}
        }
    }

    /// A session of connection `conn_id` connected: a password typed in the
    /// password dialog (`keyring` mode) works, so it now goes to the
    /// keyring, in the background. Nothing happens when the password was
    /// forgotten or changed since it was typed, or the keyring is off.
    pub(super) fn password_verified(&mut self, conn_id: &str) {
        let Some((generation, typed)) = self.verify_then_store.remove(conn_id) else {
            return;
        };
        let current = self.secrets.recall(conn_id);
        let same = current.is_some_and(|c| c.expose() == typed.expose());
        if !same
            || self.secrets.generation(conn_id) != generation
            || self.secrets.keyring_unavailable()
        {
            return;
        }
        let store = self.secrets.store(conn_id, typed);
        let events = self.events.clone();
        self.rt.spawn(async move {
            if let Err(e) = store.await {
                let _ = events.send(AppEvent::KeyringStoreFailed(e));
            }
        });
    }

    /// Does a waiting action again (the password of `cfg` is in memory
    /// now).
    fn resume(&mut self, p: PendingConnect, cfg: &ConnectionConfig) {
        match p {
            PendingConnect::Execute { tab, kind } => {
                let index = self.tabs.iter().position(|t| t.id == tab);
                if let Some(i) = index {
                    self.tabs.set_active(i);
                    // The run was sent once: a confirmation it had still
                    // holds (for the same statements).
                    let confirmed = self.tabs.active().confirmed_run.clone();
                    let params = self.tabs.active().run_params.clone();
                    let part = self.tabs.active().run_part.clone();
                    let consent =
                        super::exec::RunConsent::accepted(kind, confirmed, false, params, part);
                    self.run_active(consent, kind);
                }
            }
            PendingConnect::Metadata {
                conn,
                database,
                request,
            } => self.request_metadata(&MetaKey::new(&conn, database.as_deref()), request),
            PendingConnect::Export(req) => self.start_export(req),
            // The picker's database step comes back (loading again).
            PendingConnect::Databases { tab } => {
                let index = self.tabs.iter().position(|t| t.id == tab);
                match index {
                    Some(i) => {
                        self.tabs.set_active(i);
                        self.open_database_picker(cfg);
                    }
                    None => self.run_after_pick = None,
                }
            }
            PendingConnect::Completion { key, samples } => {
                self.completion_resume(&key, &samples);
            }
            // Handled by `submit_password` (it needs the password).
            PendingConnect::Test(_) => {}
        }
    }

    /// Warns once per process, the first time the keyring turned out
    /// unavailable, that passwords now live in memory only (added to the
    /// message already shown).
    pub(super) fn keyring_notice(&mut self) {
        if let Some(e) = self.secrets.take_unavailable_notice() {
            self.append_status(keyring_off_text(&e), MessageLevel::Warning);
        }
    }

    /// Reports a failed keyring write: as the once-per-process notice when
    /// it is what switched the keyring off, otherwise as a failed save.
    pub(super) fn on_keyring_store_failed(&mut self, e: &SecretError) {
        let msg = match self.secrets.take_unavailable_notice() {
            Some(off) => keyring_off_text(&off),
            None => format!("{} ({})", tr(Msg::KeyringStoreFailed), e.localized()),
        };
        self.set_status(msg, MessageLevel::Warning);
    }
}

/// The notice that the keyring is off, with why.
fn keyring_off_text(e: &SecretError) -> String {
    format!("{} ({})", tr(Msg::KeyringUnavailable), e.localized())
}

/// The secrets a "Test connection" starts with.
struct Trial {
    /// The password typed in the form.
    typed: Option<Secret>,
    /// Use the saved password when none was typed.
    use_saved: bool,
    /// SSH secrets the form kept from an earlier test.
    tested: Vec<SshKept>,
}

/// What a "Test connection" found.
struct TestOutcome {
    /// The server reached, or why connecting failed.
    result: Result<ServerVersion, DbError>,
    /// What the tunnel went through, when it came up.
    tunnel: Option<TunnelSummary>,
    /// The SSH secrets typed or first used (see
    /// [`Secrets::ssh_kept`](crate::secrets::Secrets::ssh_kept)).
    ssh_secrets: Vec<SshKept>,
}

/// Connects once with `cfg` and reports the server reached. The password
/// is the typed one, else (when `use_saved`) the saved one: from memory or
/// the keyring in `keyring` mode, from memory only in `ask` mode. A tunnel
/// is a scratch one of `ctx`'s (shared with nobody, closed after the
/// test); its login reads the SSH secrets saved for the connection, and
/// those the form kept, through a scratch store that only the test writes
/// to (design §6.10): what it typed comes back in the outcome.
async fn run_test(
    cfg: ConnectionConfig,
    trial: Trial,
    ctx: ConnectContext,
    timeout: Duration,
) -> TestOutcome {
    let secrets = &ctx.secrets;
    let password = match (trial.typed, password_mode(&cfg)) {
        (Some(p), _) => Some(p),
        (None, Some(PasswordMode::Keyring)) if trial.use_saved => {
            secrets.lookup(&cfg.id).await.ok().flatten()
        }
        (None, Some(PasswordMode::Ask)) if trial.use_saved => secrets.recall(&cfg.id),
        _ => None,
    };
    // A scratch store holding just this password: the test never changes
    // what is saved, and never asks the keyring again for it.
    let scratch = secrets.scratch();
    if let Some(p) = password {
        scratch.remember(&cfg.id, p);
    }
    for s in trial.tested {
        scratch.ssh_remember(&cfg.id, s.kind, &s.owner, s.secret);
    }
    let tunnels = ctx.tunnels.scratch();
    let ctx = ConnectContext {
        secrets: scratch.clone(),
        tunnels: tunnels.clone(),
        ..ctx
    };
    let mut tunnel = None;
    let result = async {
        // The tunnel first, for its summary; the session then joins it.
        let lease = match cfg.ssh() {
            Some(_) => {
                let req = LeaseRequest {
                    secrets: &scratch,
                    prompter: ctx.prompter.clone(),
                    timeout,
                    progress: None,
                };
                let lease = tunnels
                    .lease(&cfg, req)
                    .await
                    .map_err(|e| DbError::Ssh(Box::new(e)))?;
                tunnel = Some(lease.summary().clone());
                Some(lease)
            }
            None => None,
        };
        let session = open_session(&cfg, None, &ctx, timeout, false).await?;
        drop(lease);
        Ok(session.server_version().clone())
    }
    .await;
    TestOutcome {
        result,
        tunnel,
        ssh_secrets: scratch.ssh_kept(&cfg.id),
    }
}

/// The line of a test that reached `v`: through the tunnel `tunnel`, its
/// last hop and host key algorithm too, with its warnings below.
fn test_ok_text(v: &ServerVersion, tunnel: Option<&TunnelSummary>) -> String {
    let product = v.product.name();
    let Some(t) = tunnel else {
        return trf(
            Msg::FormTestOk,
            &[("product", &product), ("version", &v.version)],
        );
    };
    let hop = t.hops.last().map(ToString::to_string).unwrap_or_default();
    let mut text = trf(
        Msg::FormTestSshOk,
        &[
            ("hop", &hop),
            ("algorithm", &t.host_key_algorithm),
            ("product", &product),
            ("version", &v.version),
        ],
    );
    for w in &t.warnings {
        text.push('\n');
        text.push_str(w);
    }
    text
}

/// What a saved form typed: the database password and the SSH secrets a
/// "Test connection" kept.
#[derive(Default)]
pub(super) struct FormSecrets {
    /// The password typed in the form (see
    /// [`ConnectionFormState::typed_password`]).
    pub(super) password: Option<Secret>,
    /// See [`ConnectionFormState::tested_ssh_secrets`].
    pub(super) ssh: Vec<SshKept>,
}

impl FormSecrets {
    /// What `form` typed.
    pub(super) fn of(form: &ConnectionFormState) -> FormSecrets {
        FormSecrets {
            password: form.typed_password(),
            ssh: form.tested_ssh_secrets(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tunnel(host: &str) -> SshParams {
        SshParams {
            host: host.into(),
            user: None,
            port: None,
            identity_file: None,
            secrets: PasswordMode::Keyring,
        }
    }

    #[test]
    fn a_failed_test_asks_for_a_password_unless_mongo_has_no_user() {
        let mut f = ConnectionFormState::default();
        f.kind = crate::db::types::DriverKind::Mongodb;
        f.password_mode = PasswordMode::Ask;
        f.test = TestState::Running;
        assert!(needs_password(&DbError::PasswordRequired));
        assert!(!asks_password(&f), "no user: no authentication");
        f.user = "root".into();
        assert!(asks_password(&f));
        f.test = TestState::Idle;
        assert!(!asks_password(&f));
    }

    #[test]
    fn ssh_secrets_follow_the_tunnel() {
        let base = tunnel("bastion");
        let changed = |f: fn(&mut SshParams)| {
            let mut c = base.clone();
            f(&mut c);
            ssh_secrets_invalidated(Some(&base), Some(&c))
        };
        // Kept: no tunnel before, the same tunnel, another port (the owner
        // check refuses the old secret anyway), or a mode that now keeps
        // them in the keyring.
        assert!(!ssh_secrets_invalidated(None, None));
        assert!(!ssh_secrets_invalidated(None, Some(&base)));
        assert!(!changed(|_| {}));
        assert!(!changed(|c| c.port = Some(2222)));
        let ask = SshParams {
            secrets: PasswordMode::Ask,
            ..base.clone()
        };
        assert!(!ssh_secrets_invalidated(Some(&ask), Some(&base)));
        // Forgotten: the tunnel turned off, or another host, user or key,
        // or a mode that no longer keeps them in the keyring.
        assert!(ssh_secrets_invalidated(Some(&base), None));
        assert!(changed(|c| c.host = "other".into()));
        assert!(changed(|c| c.user = Some("root".into())));
        assert!(changed(|c| c.identity_file = Some("/k/id".into())));
        assert!(changed(|c| c.secrets = PasswordMode::Ask));
        assert!(changed(|c| c.secrets = PasswordMode::None));
    }
}
