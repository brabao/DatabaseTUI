//! Questions asked to the user while an SSH login runs: an unknown host
//! key, a key's passphrase, a password or a keyboard-interactive round.
//!
//! The tunnel asks through a [`Prompter`]. The app's one shows a modal;
//! [`DenyPrompter`] declines everything (callers without a UI) and
//! [`ScriptedPrompter`] answers from a list (tests).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;

use super::HopLabel;
use crate::secrets::Secret;

/// Asks the user something during an SSH login. The time spent waiting for
/// the answer never counts against the connection's time limit.
#[async_trait]
pub trait Prompter: Send + Sync {
    /// Asks `req` and waits for the answer.
    async fn ask(&self, req: PromptRequest) -> PromptAnswer;
}

/// A question for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptRequest {
    /// The hop's host key is not in `known_hosts`: trust it?
    HostKey {
        /// The hop.
        hop: HopLabel,
        /// The name the key is filed under (`[host]:port`).
        host_key_name: String,
        /// The key's algorithm (`ssh-ed25519`).
        algorithm: String,
        /// The key's fingerprint (`SHA256:…`).
        fingerprint_sha256: String,
        /// The `known_hosts` file the key goes to.
        save_to: PathBuf,
    },
    /// The passphrase of an encrypted private key.
    Passphrase {
        /// The hop.
        hop: HopLabel,
        /// The key file.
        key_path: PathBuf,
        /// The previous passphrase (stored or typed) did not decrypt it.
        retry: bool,
    },
    /// The hop's password.
    Password {
        /// The hop.
        hop: HopLabel,
        /// The previous password was refused.
        retry: bool,
    },
    /// One keyboard-interactive round (PAM prompts, one-time codes).
    KeyboardInteractive {
        /// The hop.
        hop: HopLabel,
        /// The round's name, from the server.
        name: String,
        /// The round's instruction, from the server.
        instruction: String,
        /// The questions, with whether the answer may be shown (`echo`).
        prompts: Vec<(String, bool)>,
    },
}

/// The user's answer to a [`PromptRequest`].
#[derive(Debug)]
pub enum PromptAnswer {
    /// Trust the host key.
    Trust,
    /// The passphrase or password.
    Secret(Secret),
    /// The answers of a keyboard-interactive round, in order.
    Answers(Vec<Secret>),
    /// The user gave up (or nobody can answer).
    Declined,
}

/// Declines every question: unknown host keys, passphrases, passwords and
/// keyboard-interactive rounds all become errors. For callers without a UI.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyPrompter;

#[async_trait]
impl Prompter for DenyPrompter {
    async fn ask(&self, _req: PromptRequest) -> PromptAnswer {
        PromptAnswer::Declined
    }
}

/// Answers from a list, in order, and records every question (tests).
/// Once the list runs out, it declines.
#[derive(Debug, Default)]
pub struct ScriptedPrompter {
    answers: Mutex<VecDeque<PromptAnswer>>,
    asked: Mutex<Vec<PromptRequest>>,
    delay: Duration,
}

impl ScriptedPrompter {
    /// A prompter that gives `answers`, one per question, in order.
    pub fn new(answers: Vec<PromptAnswer>) -> ScriptedPrompter {
        ScriptedPrompter {
            answers: Mutex::new(answers.into()),
            asked: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
        }
    }

    /// Waits `delay` before each answer, like a user thinking it over.
    pub fn with_delay(mut self, delay: Duration) -> ScriptedPrompter {
        self.delay = delay;
        self
    }

    /// The questions asked so far, in order.
    pub fn requests(&self) -> Vec<PromptRequest> {
        lock(&self.asked).clone()
    }
}

#[async_trait]
impl Prompter for ScriptedPrompter {
    async fn ask(&self, req: PromptRequest) -> PromptAnswer {
        lock(&self.asked).push(req);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        lock(&self.answers)
            .pop_front()
            .unwrap_or(PromptAnswer::Declined)
    }
}

/// Locks `m`; a panic elsewhere while it was held leaves plain data that
/// is still usable.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop() -> HopLabel {
        HopLabel {
            user: "u".into(),
            host: "h".into(),
            port: 22,
            via: None,
        }
    }

    #[tokio::test]
    async fn scripted_answers_in_order_then_declines() {
        let p = ScriptedPrompter::new(vec![
            PromptAnswer::Trust,
            PromptAnswer::Secret(Secret::new("pw".into())),
        ]);
        let req = PromptRequest::Password {
            hop: hop(),
            retry: false,
        };
        assert!(matches!(p.ask(req.clone()).await, PromptAnswer::Trust));
        assert!(matches!(p.ask(req.clone()).await, PromptAnswer::Secret(s) if s.expose() == "pw"));
        assert!(matches!(p.ask(req.clone()).await, PromptAnswer::Declined));
        assert_eq!(p.requests(), vec![req.clone(), req.clone(), req]);
    }

    #[tokio::test]
    async fn deny_declines() {
        let req = PromptRequest::Password {
            hop: hop(),
            retry: false,
        };
        assert!(matches!(
            DenyPrompter.ask(req).await,
            PromptAnswer::Declined
        ));
    }

    #[test]
    fn answers_never_print_secrets() {
        let a = PromptAnswer::Answers(vec![Secret::new("123456".into())]);
        assert!(!format!("{a:?}").contains("123456"));
    }
}
