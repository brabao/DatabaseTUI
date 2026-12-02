//! Authentication of one hop (design §6.8): the order of the attempts
//! ([`plan`]), public key authentication (agent and key files, in
//! `publickey`), password and keyboard-interactive (in `interactive`, with
//! [`is_password_prompt`]), and the login loop that ties them together,
//! factor by factor when the server wants several
//! (`AuthenticationMethods publickey,keyboard-interactive`).

mod interactive;
mod plan;
mod publickey;

use std::future::Future;

use russh::client::AuthResult;
use russh::keys::HashAlg;
use russh::MethodSet;

pub use interactive::is_password_prompt;
pub use plan::{plan, AgentKey, Attempt};
pub(crate) use publickey::{connect_agent, Agent};

use super::config::ResolvedHost;
use super::deadline::{Deadline, Elapsed};
use super::hop::{blocking, timed_out, HopConn};
use super::keys::key_files;
use super::prompt::Prompter;
use super::{HopLabel, Method, SshError};
use crate::config::connections::PasswordMode;
use crate::secrets::{Secret, Secrets, SshSecretKind};

/// A secret to store once the login works: kind, owner, secret.
pub(crate) type ToStore = (SshSecretKind, String, Secret);

/// What the authentication of one hop needs.
pub(crate) struct AuthCtx<'a> {
    /// Stored passwords and passphrases.
    pub(crate) secrets: &'a Secrets,
    /// The connection the secrets belong to.
    pub(crate) conn_id: &'a str,
    /// How the connection keeps SSH secrets; `none` never asks.
    pub(crate) mode: PasswordMode,
    /// Asks for passphrases, passwords and keyboard-interactive rounds.
    pub(crate) prompter: &'a dyn Prompter,
    /// The limit of the authentication step (paused while asking).
    pub(crate) deadline: &'a Deadline,
    /// The agent, when one could be reached.
    pub(crate) agent: Option<&'a mut Agent>,
}

impl AuthCtx<'_> {
    /// Whether the user may be asked for a passphrase, a password or a
    /// keyboard-interactive round: never with `secrets = none` or
    /// `BatchMode yes` (design §6.6).
    pub(crate) fn may_ask(&self, r: &ResolvedHost) -> bool {
        self.mode != PasswordMode::None && !r.batch_mode
    }

    /// The stored SSH secret `kind` for `owner`, as this connection keeps
    /// it (`keyring`: memory then keyring; `ask`: memory only; `none`:
    /// nothing), with whether it already sits where it belongs. One that
    /// does not (only in memory, for a `keyring` connection: typed in an
    /// earlier login that did not finish) is handed back to be stored once
    /// it works.
    pub(crate) async fn stored(&self, kind: SshSecretKind, owner: &str) -> Option<(Secret, bool)> {
        match self.mode {
            PasswordMode::Keyring => self
                .secrets
                .ssh_find(self.conn_id, kind, owner)
                .await
                .ok()
                .flatten()
                .map(|found| (found.secret, found.in_keyring)),
            PasswordMode::Ask => self
                .secrets
                .ssh_recall(self.conn_id, kind, owner)
                .map(|s| (s, true)),
            PasswordMode::None => None,
        }
    }
}

/// Whether a step asked the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// No question was needed.
    No,
    /// The user was asked.
    Yes,
    /// A question was needed but may not be asked (`BatchMode yes`,
    /// `secrets = none`).
    Barred,
    /// The user was asked and declined.
    Declined,
}

/// A successful authentication.
pub(crate) struct AuthOutcome {
    /// The method that let the user in (the last factor when the server
    /// wanted several); `None` when the server asked for none.
    pub(crate) method: Option<Method>,
    /// The secrets that worked and have to be stored (`kind`, owner,
    /// secret), from every factor: ones the user typed or changed, and
    /// ones only kept in memory so far (a `keyring` connection whose
    /// earlier login did not finish). A secret that worked as the keyring
    /// holds it is left out, so the keyring is not rewritten on every
    /// login; keyboard-interactive answers other than a password are never
    /// here. The caller decides where they go (the keyring holds only the
    /// last hop's).
    pub(crate) to_store: Vec<ToStore>,
    /// Localized warnings (key files that could not be used, an agent that
    /// would not sign).
    pub(crate) warnings: Vec<String>,
}

/// What one attempt led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Step {
    /// The user is in.
    Done,
    /// The attempt's method passed, and the server wants more: the methods
    /// it still lists (`partial_success`).
    Partial(Vec<String>),
    /// Refused.
    Failed,
}

impl Step {
    /// The step a `russh` reply means.
    fn of(res: AuthResult) -> Step {
        match res {
            AuthResult::Success => Step::Done,
            AuthResult::Failure {
                remaining_methods,
                partial_success: true,
            } => Step::Partial(method_names(&remaining_methods)),
            AuthResult::Failure { .. } => Step::Failed,
        }
    }
}

/// The state of one authentication.
#[derive(Default)]
pub(super) struct Run {
    /// What was tried, in order.
    pub(super) tried: Vec<Method>,
    pub(super) warnings: Vec<String>,
    /// The RSA signature hash the server takes, once asked.
    pub(super) rsa_hash: Option<Option<HashAlg>>,
    /// The method of the last factor that passed.
    passed: Option<Method>,
    /// The secrets of the factors that passed, to store.
    to_store: Vec<ToStore>,
    /// A question was needed but `BatchMode` or `secrets = none` barred
    /// it.
    pub(super) barred: bool,
    /// A password (stored or typed) was refused: the stored one is not
    /// offered again, and the next question says the last one failed.
    pub(super) password_refused: bool,
    /// The user declined a question: a failed login is then
    /// [`SshError::Declined`].
    pub(super) declined: bool,
}

impl Run {
    /// Records `step` of `method`: when it passed (the login or one of
    /// its factors), the method and the secret to store, which replaces
    /// one of the same kind and owner.
    pub(super) fn record(&mut self, step: Step, method: Method, secret: Option<ToStore>) -> Step {
        if step != Step::Failed {
            self.passed = Some(method);
            if let Some(secret) = secret {
                self.to_store
                    .retain(|(kind, owner, _)| (kind, owner) != (&secret.0, &secret.1));
                self.to_store.push(secret);
            }
        }
        step
    }
}

/// Logs in to the hop of `conn` as `r.user`. Asks with `none` first (the
/// answer lists the methods), then tries [`plan`]'s attempts in order.
/// When one passes a factor (`partial_success`), the loop plans again with
/// the methods the server still lists, minus the ones that passed and the
/// attempts already made, until the server lets the user in. Fails with
/// [`SshError::AuthFailed`] (what was tried), with [`SshError::Declined`]
/// when the user declined a question of this login, with
/// [`SshError::ServerGaveUp`] when the server closed the connection while
/// a question waited, or with [`SshError::Connect`] when a step ran out of
/// time.
pub(crate) async fn authenticate(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
) -> Result<AuthOutcome, SshError> {
    let mut run = Run::default();
    let first = net(
        ctx.deadline,
        hop,
        conn.handle.authenticate_none(r.user.clone()),
    )
    .await?;
    let mut methods = match first {
        AuthResult::Success => {
            return Ok(AuthOutcome {
                method: None,
                to_store: Vec::new(),
                warnings: Vec::new(),
            })
        }
        AuthResult::Failure {
            remaining_methods, ..
        } => method_names(&remaining_methods),
    };
    if conn.handle.is_closed() {
        return Err(closed(conn, hop, &run));
    }
    let (files, warnings) = {
        let (r, hop) = (r.clone(), hop.clone());
        blocking(move || key_files(&r, &hop))
            .await
            .unwrap_or_default()
    };
    run.warnings.extend(warnings);
    let agent_keys = ctx.agent.as_ref().map(|a| a.keys()).unwrap_or_default();

    // Methods that passed a factor, and the attempts made so far.
    let mut passed: Vec<&'static str> = Vec::new();
    let mut made: Vec<Attempt> = Vec::new();
    'factors: loop {
        methods.retain(|m| !passed.contains(&m.as_str()));
        let attempts: Vec<Attempt> = plan(r, &agent_keys, &files, &methods)
            .into_iter()
            .filter(|a| !made.contains(a))
            .collect();
        for attempt in attempts {
            made.push(attempt.clone());
            let step = match &attempt {
                Attempt::Agent { index } => {
                    publickey::agent_attempt(conn, hop, r, ctx, *index, &mut run).await?
                }
                Attempt::File { path, cert } => {
                    publickey::file_attempt(conn, hop, r, ctx, path, cert.as_deref(), &mut run)
                        .await?
                }
                Attempt::KeyboardInteractive => {
                    interactive::kbd_attempt(conn, hop, r, ctx, &mut run).await?
                }
                Attempt::Password => {
                    interactive::password_attempt(conn, hop, r, ctx, &mut run).await?
                }
            };
            match step {
                Step::Done => {
                    return Ok(AuthOutcome {
                        method: run.passed,
                        to_store: run.to_store,
                        warnings: run.warnings,
                    })
                }
                Step::Partial(remaining) => {
                    passed.push(attempt.method_name());
                    methods = remaining;
                    continue 'factors;
                }
                Step::Failed if conn.handle.is_closed() => return Err(closed(conn, hop, &run)),
                Step::Failed => {}
            }
        }
        break;
    }
    Err(failed(hop, &run, false))
}

/// The login failed (`too_many`: the server said the attempts were too
/// many): [`SshError::Declined`] when the user declined a question of it,
/// else [`SshError::AuthFailed`].
fn failed(hop: &HopLabel, run: &Run, too_many: bool) -> SshError {
    if run.declined {
        return SshError::Declined { hop: hop.clone() };
    }
    SshError::AuthFailed {
        hop: hop.clone(),
        tried: run.tried.clone(),
        too_many,
        non_interactive: run.barred,
    }
}

/// The server said "too many authentication failures/attempts" (OpenSSH
/// and `russh` do when the keys tried exceeded `MaxAuthTries`) when it
/// closed the connection.
fn too_many(conn: &HopConn) -> bool {
    conn.state
        .disconnect_reason()
        .is_some_and(|m| m.to_ascii_lowercase().contains("too many"))
}

/// The server closed the connection during authentication.
fn closed(conn: &HopConn, hop: &HopLabel, run: &Run) -> SshError {
    failed(hop, run, too_many(conn))
}

/// The server closed the connection while the user answered a question,
/// or right after, before it replied: it gave up waiting
/// (`LoginGraceTime`), unless it said the attempts were too many.
pub(super) fn gave_up(conn: &HopConn, hop: &HopLabel, run: &Run) -> SshError {
    if too_many(conn) {
        closed(conn, hop, run)
    } else {
        SshError::ServerGaveUp { hop: hop.clone() }
    }
}

pub(super) fn method_names(set: &MethodSet) -> Vec<String> {
    set.iter().map(String::from).collect()
}

/// One network request of the authentication, within the step's limit.
pub(super) async fn net<T>(
    deadline: &Deadline,
    hop: &HopLabel,
    request: impl Future<Output = Result<T, russh::Error>>,
) -> Result<T, SshError> {
    settle_with(deadline, hop, deadline.run(request).await, |e| {
        SshError::Connect {
            hop: hop.clone(),
            message: e.to_string(),
        }
    })
}

/// The result of a request sent with `deadline.run`: a `russh` error on a
/// closed connection is [`gave_up`] when the user had just answered a
/// question (`asked`), else [`closed`].
pub(super) fn settle<T>(
    conn: &HopConn,
    hop: &HopLabel,
    deadline: &Deadline,
    run: &Run,
    asked: bool,
    sent: Result<Result<T, russh::Error>, Elapsed>,
) -> Result<T, SshError> {
    settle_with(deadline, hop, sent, |e| {
        if !conn.handle.is_closed() {
            SshError::Connect {
                hop: hop.clone(),
                message: e.to_string(),
            }
        } else if asked {
            gave_up(conn, hop, run)
        } else {
            closed(conn, hop, run)
        }
    })
}

fn settle_with<T>(
    deadline: &Deadline,
    hop: &HopLabel,
    sent: Result<Result<T, russh::Error>, Elapsed>,
    error: impl FnOnce(russh::Error) -> SshError,
) -> Result<T, SshError> {
    match sent {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(error(e)),
        Err(Elapsed) => Err(timed_out(hop, deadline.limit())),
    }
}
