//! Password and keyboard-interactive authentication (design §6.6, §6.8).
//!
//! A password comes from [`crate::secrets::Secrets`] when one is stored for
//! the hop (owner `user@host:port`) and was not refused yet, else from the
//! user, at most `NumberOfPasswordPrompts` times. Keyboard-interactive
//! rounds go to the [`crate::ssh::Prompter`]; a round that
//! [`is_password_prompt`] is answered like the password method, and any
//! other round (one-time codes) is asked every time and never kept.

use russh::client::{AuthResult, KeyboardInteractiveAuthResponse as Reply};

use super::{gave_up, method_names, settle, AuthCtx, Run, Step};
use crate::secrets::{Secret, SshSecretKind};
use crate::ssh::config::ResolvedHost;
use crate::ssh::hop::HopConn;
use crate::ssh::prompt::{PromptAnswer, PromptRequest};
use crate::ssh::{HopLabel, Method, SshError};

/// Words that make a keyboard-interactive question a password question
/// (design §6.6, verbatim), matched without regard to case.
const PASSWORD_WORDS: [&str; 5] = [
    "password",
    "senha",
    "contraseña",
    "passwort",
    "mot de passe",
];

/// Words that make it a one-time code instead, even next to a password
/// word ("One-time password"): design §6.6, verbatim.
const CODE_WORDS: [&str; 7] = [
    "code",
    "código",
    "otp",
    "token",
    "verification",
    "verificação",
    "one-time",
];

/// Whether a keyboard-interactive round (`(question, echo)` pairs) asks for
/// the password, so it may be answered with the stored one and its answer
/// kept like a password (design §6.6): exactly one question, hidden, whose
/// text holds a password word and no one-time-code word (case does not
/// matter). PAM's `Password:` passes; Google Authenticator's
/// `Verification code:` and Duo do not.
pub fn is_password_prompt(prompts: &[(String, bool)]) -> bool {
    let [(text, echo)] = prompts else {
        return false;
    };
    if *echo {
        return false;
    }
    let text = text.to_lowercase();
    PASSWORD_WORDS.iter().any(|w| text.contains(w)) && !CODE_WORDS.iter().any(|w| text.contains(w))
}

/// The owner of a hop's password in [`crate::secrets::Secrets`]:
/// `user@host:port`.
fn password_owner(hop: &HopLabel) -> String {
    format!("{}@{}:{}", hop.user, hop.host, hop.port)
}

/// A password about to be sent.
struct Candidate {
    secret: Secret,
    /// The user typed it just now.
    typed: bool,
    /// It has to be stored once it works: typed, or stored only in memory
    /// while the connection keeps its secrets in the keyring.
    store: bool,
}

/// The next password to send: the stored one, unless a password was
/// refused already, else one the user types (`retry` after a refusal), at
/// most `NumberOfPasswordPrompts` times per method (`typed` counts them).
/// `None` when there is none: nothing stored and no question allowed
/// (`BatchMode`, `secrets = none`: [`Run::barred`]), the user declined,
/// or the questions ran out.
async fn next_password(
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &AuthCtx<'_>,
    run: &mut Run,
    typed: &mut u32,
) -> Option<Candidate> {
    if !run.password_refused {
        let owner = password_owner(hop);
        if let Some((secret, settled)) = ctx.stored(SshSecretKind::Password, &owner).await {
            return Some(Candidate {
                secret,
                typed: false,
                store: !settled,
            });
        }
    }
    if !ctx.may_ask(r) {
        run.barred = true;
        return None;
    }
    if *typed >= r.password_prompts {
        return None;
    }
    *typed += 1;
    let req = PromptRequest::Password {
        hop: hop.clone(),
        retry: run.password_refused,
    };
    let answer = {
        let _asking = ctx.deadline.pause();
        ctx.prompter.ask(req).await
    };
    match answer {
        PromptAnswer::Secret(secret) => Some(Candidate {
            secret,
            typed: true,
            store: true,
        }),
        _ => {
            run.declined = true;
            None
        }
    }
}

/// `password` was accepted (the login or one of its factors): kept in
/// memory at once, so a retry after the server gives up does not ask
/// again, and handed back to be stored when it has to be.
fn accepted(hop: &HopLabel, ctx: &AuthCtx<'_>, password: Candidate) -> Option<super::ToStore> {
    let owner = password_owner(hop);
    let copy = Secret::new(password.secret.expose().to_owned());
    ctx.secrets
        .ssh_remember(ctx.conn_id, SshSecretKind::Password, &owner, copy);
    password
        .store
        .then_some((SshSecretKind::Password, owner, password.secret))
}

/// The `password` method: the stored password, then the ones the user
/// types, until one is accepted.
pub(super) async fn password_attempt(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
    run: &mut Run,
) -> Result<Step, SshError> {
    let mut typed = 0;
    let mut sent = false;
    loop {
        let Some(password) = next_password(hop, r, ctx, run, &mut typed).await else {
            return Ok(Step::Failed);
        };
        if password.typed && conn.handle.is_closed() {
            return Err(gave_up(conn, hop, run));
        }
        if !sent {
            run.tried.push(Method::Password);
            sent = true;
        }
        let text = password.secret.expose().to_owned();
        let reply = ctx
            .deadline
            .run(conn.handle.authenticate_password(r.user.clone(), text))
            .await;
        let reply = settle(conn, hop, ctx.deadline, run, password.typed, reply)?;
        // `russh` turns a connection that closed before the server replied
        // into a failure listing no methods: the answer was never judged.
        let unanswered = matches!(
            &reply,
            AuthResult::Failure { remaining_methods, partial_success: false }
                if remaining_methods.is_empty()
        );
        match Step::of(reply) {
            Step::Failed if conn.handle.is_closed() => {
                // A real refusal before the hang-up is a failed login
                // (the loop reports it); only a typed answer the server
                // never replied to means it gave up waiting.
                return if unanswered && password.typed {
                    Err(gave_up(conn, hop, run))
                } else {
                    run.password_refused |= !unanswered;
                    Ok(Step::Failed)
                };
            }
            Step::Failed => run.password_refused = true,
            step => {
                let store = accepted(hop, ctx, password);
                return Ok(run.record(step, Method::Password, store));
            }
        }
    }
}

/// The `keyboard-interactive` method: each round goes to the user; the
/// first password round of an exchange is the password (stored, or asked
/// as [`PromptRequest::Password`]), and later ones (PAM's "New password:")
/// are asked with the server's text and never kept. A failed exchange
/// starts over while the user has questions left
/// (`NumberOfPasswordPrompts`) or a stored password was just refused.
/// With `NumberOfPasswordPrompts 0`, like OpenSSH, the method is only
/// tried when a stored password could answer.
pub(super) async fn kbd_attempt(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
    run: &mut Run,
) -> Result<Step, SshError> {
    let may_ask = ctx.may_ask(r);
    if !may_ask || r.password_prompts == 0 {
        // Only a stored password could answer: do not start without one.
        let owner = password_owner(hop);
        let stored =
            !run.password_refused && ctx.stored(SshSecretKind::Password, &owner).await.is_some();
        if !stored {
            run.barred |= !may_ask;
            return Ok(Step::Failed);
        }
    }
    run.tried.push(Method::KeyboardInteractive);
    let mut typed_passwords = 0;
    let mut asked_exchanges = 0;
    loop {
        // Whether the user answered a question in this exchange.
        let mut asked = false;
        let mut password: Option<Candidate> = None;
        // The exchange's first password round was seen: later ones are
        // ordinary rounds.
        let mut password_round = false;
        // A round could not be answered: the exchange is ended with empty
        // answers, and the method given up.
        let mut abandoned = false;
        let start = ctx
            .deadline
            .run(
                conn.handle
                    .authenticate_keyboard_interactive_start(r.user.clone(), None),
            )
            .await;
        let mut reply = settle(conn, hop, ctx.deadline, run, false, start)?;
        let step = loop {
            let (name, instruction, prompts) = match reply {
                Reply::Success => break Step::Done,
                Reply::Failure {
                    remaining_methods,
                    partial_success: true,
                } => break Step::Partial(method_names(&remaining_methods)),
                Reply::Failure { .. } => break Step::Failed,
                Reply::InfoRequest { .. } if abandoned => break Step::Failed,
                Reply::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => (name, instructions, prompts),
            };
            let prompts: Vec<(String, bool)> =
                prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
            let count = prompts.len();
            let answers = if prompts.is_empty() {
                Some(Vec::new())
            } else if !password_round && is_password_prompt(&prompts) {
                password_round = true;
                match next_password(hop, r, ctx, run, &mut typed_passwords).await {
                    Some(candidate) => {
                        asked |= candidate.typed;
                        let answer = candidate.secret.expose().to_owned();
                        password = Some(candidate);
                        Some(vec![answer])
                    }
                    None => None,
                }
            } else if may_ask {
                asked = true;
                let req = PromptRequest::KeyboardInteractive {
                    hop: hop.clone(),
                    name,
                    instruction,
                    prompts,
                };
                let answer = {
                    let _asking = ctx.deadline.pause();
                    ctx.prompter.ask(req).await
                };
                let answers = round_answers(answer, count);
                run.declined |= answers.is_none();
                answers
            } else {
                run.barred = true;
                None
            };
            if asked && conn.handle.is_closed() {
                return Err(gave_up(conn, hop, run));
            }
            let answers = answers.unwrap_or_else(|| {
                abandoned = true;
                vec![String::new(); count]
            });
            let sent = ctx
                .deadline
                .run(
                    conn.handle
                        .authenticate_keyboard_interactive_respond(answers),
                )
                .await;
            reply = settle(conn, hop, ctx.deadline, run, asked && !abandoned, sent)?;
        };
        if !matches!(step, Step::Failed) {
            let store = password.and_then(|p| accepted(hop, ctx, p));
            return Ok(run.record(step, Method::KeyboardInteractive, store));
        }
        let used_password = password.is_some();
        if used_password {
            run.password_refused = true;
        }
        if conn.handle.is_closed() {
            // The server refused, then hung up: a failed login (the loop
            // reports it). Hanging up before replying is caught by
            // `settle`, as `russh` reports it as an error.
            return Ok(Step::Failed);
        }
        if asked {
            asked_exchanges += 1;
        }
        let again = !abandoned
            && (asked || used_password)
            && may_ask
            && asked_exchanges < r.password_prompts;
        if !again {
            return Ok(Step::Failed);
        }
    }
}

/// The user's answer to a round of `count` questions, as the strings to
/// send; `None` when the user declined (or answered something else).
fn round_answers(answer: PromptAnswer, count: usize) -> Option<Vec<String>> {
    match answer {
        PromptAnswer::Answers(answers) if answers.len() == count => {
            Some(answers.iter().map(|s| s.expose().to_owned()).collect())
        }
        PromptAnswer::Secret(s) if count == 1 => Some(vec![s.expose().to_owned()]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_prompt_classifier() {
        let cases: [(&[(&str, bool)], bool); 10] = [
            (&[("Password: ", false)], true),
            (&[("Senha:", false)], true),
            (&[("Verification code: ", false)], false),
            (&[("Password: ", true)], false),
            (&[("Password:", false), ("OTP:", false)], false),
            (&[("One-time password:", false)], false),
            (&[("CONTRASEÑA:", false)], true),
            (&[("dbtui@host's password: ", false)], true),
            (&[("Código de verificação:", false)], false),
            (&[], false),
        ];
        for (prompts, expected) in cases {
            let prompts: Vec<(String, bool)> =
                prompts.iter().map(|(p, e)| (p.to_string(), *e)).collect();
            assert_eq!(is_password_prompt(&prompts), expected, "{prompts:?}");
        }
    }
}
