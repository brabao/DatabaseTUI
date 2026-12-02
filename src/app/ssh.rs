//! The SSH questions in the UI (design §6.6, plan decision 6): the
//! [`UiPrompter`] the tunnels ask through, the one-shot [`PromptReply`] that
//! carries the answer back, and the queue of questions the app shows one at
//! a time in a [`Modal::SshHostKey`] or [`Modal::SshPrompt`].
//!
//! A question goes in front of any other dialog (the server counts its
//! `LoginGraceTime` while the user does not answer): that dialog is kept,
//! with its state, and comes back once the queue is empty. A question whose
//! asker gave up (its reply closed: the connection was abandoned, the
//! tunnel's flight stopped) leaves the queue, and its dialog closes.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::oneshot;

use super::event::AppEvent;
use super::App;
use crate::db::worker::SessionEvent;
use crate::db::DbError;
use crate::export::job::ExportEvent;
use crate::i18n::{tr, trf, Msg};
use crate::ssh::{HopLabel, PromptAnswer, PromptRequest, Prompter, SshError};
use crate::ui::modal::{Modal, PasswordInput};

/// Where the answer to one [`AppEvent::SshPrompt`] goes. Clones share it;
/// only the first [`PromptReply::send`] is delivered.
#[derive(Clone)]
pub struct PromptReply(Arc<Mutex<Option<oneshot::Sender<PromptAnswer>>>>);

impl PromptReply {
    /// A reply that answers through `tx`.
    pub fn new(tx: oneshot::Sender<PromptAnswer>) -> PromptReply {
        PromptReply(Arc::new(Mutex::new(Some(tx))))
    }

    /// Sends `answer`, once: later calls do nothing, nor does a call made
    /// after the asker gave up.
    pub fn send(&self, answer: PromptAnswer) {
        if let Some(tx) = lock(&self.0).take() {
            let _ = tx.send(answer);
        }
    }

    /// Whether nobody waits for the answer any more: it was sent, or the
    /// asker gave up.
    pub fn is_closed(&self) -> bool {
        lock(&self.0)
            .as_ref()
            .is_none_or(oneshot::Sender::is_closed)
    }
}

impl fmt::Debug for PromptReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptReply")
            .field("closed", &self.is_closed())
            .finish()
    }
}

/// The app's [`Prompter`]: each question becomes an
/// [`AppEvent::SshPrompt`] for the UI thread, and the asker waits for the
/// user's answer. A UI that is gone (or that drops the question) declines.
#[derive(Debug)]
pub struct UiPrompter {
    events: Sender<AppEvent>,
    last_id: AtomicU64,
}

impl UiPrompter {
    /// A prompter that sends its questions to `events`.
    pub fn new(events: Sender<AppEvent>) -> UiPrompter {
        UiPrompter {
            events,
            last_id: AtomicU64::new(0),
        }
    }
}

#[async_trait]
impl Prompter for UiPrompter {
    async fn ask(&self, request: PromptRequest) -> PromptAnswer {
        let (tx, rx) = oneshot::channel();
        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let ev = AppEvent::SshPrompt {
            id,
            request,
            reply: PromptReply::new(tx),
        };
        if self.events.send(ev).is_err() {
            return PromptAnswer::Declined;
        }
        rx.await.unwrap_or(PromptAnswer::Declined)
    }
}

/// How long a dialog that just popped up ignores input: keys typed for
/// whatever the user was doing must not trust a host or answer a
/// password field.
pub(super) const INPUT_GUARD: Duration = Duration::from_millis(300);

/// A question waiting in the app's queue.
pub(super) struct PendingPrompt {
    id: u64,
    request: PromptRequest,
    reply: PromptReply,
}

/// What the user did with the SSH dialog shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SshChoice {
    /// `y` on the host key dialog.
    Trust,
    /// `Enter` on the question dialog: its fields are the answer.
    Submit,
    /// `n` or `Esc`.
    Decline,
}

/// The id of the question `m` shows, when it is an SSH dialog.
fn shown_prompt(m: Option<&Modal>) -> Option<u64> {
    match m {
        Some(Modal::SshHostKey { prompt_id, .. } | Modal::SshPrompt { prompt_id, .. }) => {
            Some(*prompt_id)
        }
        _ => None,
    }
}

/// The hop a question is about.
fn hop_of(req: &PromptRequest) -> &HopLabel {
    match req {
        PromptRequest::HostKey { hop, .. }
        | PromptRequest::Passphrase { hop, .. }
        | PromptRequest::Password { hop, .. }
        | PromptRequest::KeyboardInteractive { hop, .. } => hop,
    }
}

/// Text from the server shown in a dialog: no control characters (but the
/// line breaks of an instruction).
fn printable(s: &str, keep_newlines: bool) -> String {
    s.chars()
        .filter(|c| !c.is_control() || (keep_newlines && *c == '\n'))
        .collect()
}

/// The dialog that asks `p`.
fn dialog_for(p: &PendingPrompt) -> Modal {
    let field = |label: Msg| (format!("{}:", tr(label)), false, PasswordInput::default());
    match &p.request {
        PromptRequest::HostKey {
            hop,
            host_key_name,
            algorithm,
            fingerprint_sha256,
            save_to,
        } => Modal::SshHostKey {
            prompt_id: p.id,
            hop: hop.clone(),
            name: printable(host_key_name, false),
            algorithm: printable(algorithm, false),
            fingerprint: fingerprint_sha256.clone(),
            save_to: save_to.clone(),
        },
        PromptRequest::Passphrase {
            key_path, retry, ..
        } => Modal::SshPrompt {
            prompt_id: p.id,
            title: trf(Msg::SshPassphraseTitle, &[("path", &key_path.display())]),
            instruction: String::new(),
            fields: vec![field(Msg::SshPassphraseLabel)],
            focus: 0,
            retry: *retry,
        },
        PromptRequest::Password { hop, retry } => Modal::SshPrompt {
            prompt_id: p.id,
            title: trf(Msg::SshPasswordTitle, &[("hop", hop)]),
            instruction: String::new(),
            fields: vec![field(Msg::FormPassword)],
            focus: 0,
            retry: *retry,
        },
        PromptRequest::KeyboardInteractive {
            hop,
            name,
            instruction,
            prompts,
        } => {
            let name = printable(name, false);
            Modal::SshPrompt {
                prompt_id: p.id,
                title: if name.trim().is_empty() {
                    trf(Msg::SshLoginTitle, &[("hop", hop)])
                } else {
                    name.trim().to_owned()
                },
                instruction: printable(instruction, true).trim().to_owned(),
                fields: prompts
                    .iter()
                    .map(|(text, echo)| {
                        let label = printable(text, false).trim_end().to_owned();
                        (label, *echo, PasswordInput::default())
                    })
                    .collect(),
                focus: 0,
                retry: false,
            }
        }
    }
}

/// The answer the dialog `m` holds for `req`, after `choice`.
fn answer_from(m: &mut Modal, req: &PromptRequest, choice: SshChoice) -> PromptAnswer {
    match (choice, req, m) {
        (SshChoice::Trust, PromptRequest::HostKey { .. }, Modal::SshHostKey { .. }) => {
            PromptAnswer::Trust
        }
        (
            SshChoice::Submit,
            PromptRequest::Passphrase { .. } | PromptRequest::Password { .. },
            Modal::SshPrompt { fields, .. },
        ) => match fields.first_mut() {
            Some((_, _, input)) => PromptAnswer::Secret(input.take()),
            None => PromptAnswer::Declined,
        },
        (
            SshChoice::Submit,
            PromptRequest::KeyboardInteractive { .. },
            Modal::SshPrompt { fields, .. },
        ) => PromptAnswer::Answers(
            fields
                .iter_mut()
                .map(|(_, _, input)| input.take())
                .collect(),
        ),
        _ => PromptAnswer::Declined,
    }
}

impl App {
    /// Whether an SSH question's dialog is the one shown.
    pub(super) fn ssh_dialog_shown(&self) -> bool {
        shown_prompt(self.modal.as_ref()).is_some()
    }

    /// The dialog the app's own flows work with: the one an SSH question
    /// put aside while it is shown, else the one open.
    pub(super) fn base_modal(&self) -> Option<&Modal> {
        if self.ssh_dialog_shown() {
            self.stashed_modal.as_ref()
        } else {
            self.modal.as_ref()
        }
    }

    /// Runs `f` with the dialog put aside by an SSH question in
    /// `self.modal` (where every flow of the app looks for its dialog),
    /// then puts back the SSH dialog in front of whatever `f` left open.
    pub(super) fn with_base_modal<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> R {
        if !self.ssh_dialog_shown() {
            return f(self);
        }
        let ssh = self.modal.take();
        self.modal = self.stashed_modal.take();
        let r = f(self);
        self.stashed_modal = self.modal.take();
        self.modal = ssh;
        r
    }

    /// A question from the tunnels: queued, and shown unless another one
    /// is.
    pub(super) fn on_ssh_prompt(&mut self, id: u64, request: PromptRequest, reply: PromptReply) {
        if reply.is_closed() {
            return;
        }
        self.ssh_prompts
            .push_back(PendingPrompt { id, request, reply });
        self.sync_ssh_prompts();
    }

    /// Drops the questions nobody waits for any more and shows the first
    /// one left, putting aside the dialog open (with its state); with none
    /// left, brings that dialog back. Runs after every event and before
    /// every draw.
    pub(super) fn sync_ssh_prompts(&mut self) {
        self.ssh_prompts.retain(|p| !p.reply.is_closed());
        let shown = shown_prompt(self.modal.as_ref());
        match self.ssh_prompts.front() {
            None if shown.is_some() || self.modal.is_none() => {
                self.modal = self.stashed_modal.take();
            }
            // Another dialog is open and nothing is put aside (always so
            // without a question shown).
            None => self.stashed_modal = None,
            Some(p) if shown == Some(p.id) => {}
            Some(p) => {
                let dialog = dialog_for(p);
                if shown.is_none() {
                    if let Some(m) = self.modal.take() {
                        self.stashed_modal = Some(m);
                    }
                }
                self.modal = Some(dialog);
                self.ssh_input_from = Instant::now() + self.ssh_input_guard;
            }
        }
    }

    /// The user answered the SSH dialog shown: the answer goes to the
    /// asker, and the next question (or the dialog put aside) shows.
    pub(super) fn answer_ssh_prompt(&mut self, choice: SshChoice) {
        let Some(id) = shown_prompt(self.modal.as_ref()) else {
            return;
        };
        let Some(mut dialog) = self.modal.take() else {
            return;
        };
        let at = self.ssh_prompts.iter().position(|p| p.id == id);
        if let Some(p) = at.and_then(|i| self.ssh_prompts.remove(i)) {
            p.reply.send(answer_from(&mut dialog, &p.request, choice));
        }
        self.sync_ssh_prompts();
    }

    /// Whether the SSH question shown is about the hop the active tab's
    /// connection is logging in to (`F9` then gives that connection up).
    pub(super) fn ssh_question_of_active_tab(&self) -> bool {
        let Some(id) = shown_prompt(self.modal.as_ref()) else {
            return false;
        };
        let Some(p) = self.ssh_prompts.iter().find(|p| p.id == id) else {
            return false;
        };
        let tab = self.tabs.active();
        tab.connecting && tab.connecting_hop.as_ref() == Some(hop_of(&p.request))
    }

    /// `ev`, with a connection failure that follows the user declining an
    /// SSH question as a cancelled connection (like `Esc` on the
    /// database's password dialog). The tunnel says so itself: a login
    /// given up at a question ([`SshError::Declined`]), or an unknown host
    /// key not trusted ([`SshError::HostKeyRejected`], only ever the answer
    /// to its question). Both belong to the login that asked, so another
    /// connection's real failure is never hidden.
    pub(super) fn declined_as_cancelled(ev: AppEvent) -> AppEvent {
        let declined = |e: &DbError| match e {
            DbError::Ssh(e) => matches!(
                **e,
                SshError::HostKeyRejected { .. } | SshError::Declined { .. }
            ),
            _ => false,
        };
        match ev {
            AppEvent::Session(id, SessionEvent::ConnectFailed(e)) if declined(&e) => {
                AppEvent::Session(id, SessionEvent::ConnectFailed(DbError::Cancelled))
            }
            AppEvent::ConnectTest {
                form_id,
                result: Err(e),
                tunnel,
                ssh_secrets,
            } if declined(&e) => AppEvent::ConnectTest {
                form_id,
                result: Err(DbError::Cancelled),
                tunnel,
                ssh_secrets,
            },
            AppEvent::Export(ExportEvent::ConnectFailed { id, error }) if declined(&error) => {
                AppEvent::Export(ExportEvent::ConnectFailed {
                    id,
                    error: DbError::Cancelled,
                })
            }
            ev => ev,
        }
    }
}

/// The questions waiting, the first one shown (see the module docs).
pub(super) type PromptQueue = VecDeque<PendingPrompt>;

/// Locks `m`; a panic elsewhere while it was held leaves plain data that
/// is still usable.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::Secret;

    #[test]
    fn a_reply_answers_once() {
        let (tx, mut rx) = oneshot::channel();
        let reply = PromptReply::new(tx);
        let copy = reply.clone();
        assert!(!reply.is_closed());
        copy.send(PromptAnswer::Trust);
        reply.send(PromptAnswer::Declined);
        assert!(reply.is_closed());
        assert!(matches!(rx.try_recv(), Ok(PromptAnswer::Trust)));
    }

    #[test]
    fn a_reply_closes_when_the_asker_gives_up() {
        let (tx, rx) = oneshot::channel();
        let reply = PromptReply::new(tx);
        drop(rx);
        assert!(reply.is_closed());
        // Sending then is harmless.
        reply.send(PromptAnswer::Secret(Secret::new("x".into())));
        assert_eq!(format!("{reply:?}"), "PromptReply { closed: true }");
    }

    #[tokio::test]
    async fn ui_prompter_asks_through_the_events() {
        let (tx, rx) = std::sync::mpsc::channel();
        let prompter = UiPrompter::new(tx);
        let ask = tokio::spawn(async move {
            prompter
                .ask(PromptRequest::Password {
                    hop: HopLabel {
                        user: "u".into(),
                        host: "h".into(),
                        port: 22,
                        via: None,
                    },
                    retry: false,
                })
                .await
        });
        let ev = tokio::task::spawn_blocking(move || rx.recv().unwrap())
            .await
            .unwrap();
        let AppEvent::SshPrompt { id, reply, .. } = ev else {
            panic!("{ev:?}");
        };
        assert_eq!(id, 1);
        reply.send(PromptAnswer::Secret(Secret::new("pw".into())));
        let answer = ask.await.unwrap();
        assert!(matches!(answer, PromptAnswer::Secret(s) if s.expose() == "pw"));
    }

    #[tokio::test]
    async fn ui_prompter_declines_without_a_ui() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(rx);
        let answer = UiPrompter::new(tx)
            .ask(PromptRequest::Password {
                hop: HopLabel {
                    user: "u".into(),
                    host: "h".into(),
                    port: 22,
                    via: None,
                },
                retry: false,
            })
            .await;
        assert!(matches!(answer, PromptAnswer::Declined));
    }
}
