//! Errors of the CLI mode: a stable code (for scripts and agents), a
//! message and an optional hint saying what to do.

use crate::db::mongo::barrier::{OpClass, Policy};
use crate::db::types::StatementKind;
use crate::db::DbError;

/// The hint of a write without `--write`.
pub(crate) const USE_WRITE: &str = "Run it again with --write to allow writes.";

/// The hint of a write on a production connection without `--allow-production`.
pub(crate) const USE_ALLOW_PRODUCTION: &str =
    "Add --allow-production (with --write) to allow writes on production.";

/// The hint of an operation a session that writes from outside the app
/// refuses (administrative, or destructive on production).
pub const MONGO_USE_THE_APP: &str = "Use the TUI for it: it asks before destructive and \
administrative operations on production.";

/// The kind of a CLI error. [`ErrorCode::as_str`] is part of the CLI's
/// interface: agents and scripts match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// Bad command line.
    Usage,
    /// A write without `--write`.
    ReadOnly,
    /// A write on a production connection without `--allow-production`.
    Production,
    /// A destructive statement on a production connection.
    Destructive,
    /// Refused by the statement guard (several statements, transaction
    /// control, ...).
    Rejected,
    /// The connection could not be found, opened or kept.
    Connection,
    /// No password for a connection that needs one.
    PasswordRequired,
    /// The SSH tunnel failed.
    Ssh,
    /// The Docker container of the connection cannot be reached.
    Docker,
    /// The database reported an error.
    Database,
    /// `--timeout` expired.
    Timeout,
    /// Ctrl+C.
    Interrupted,
}

impl ErrorCode {
    /// The code as written in JSON errors.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Usage => "usage",
            ErrorCode::ReadOnly => "read_only",
            ErrorCode::Production => "production",
            ErrorCode::Destructive => "destructive",
            ErrorCode::Rejected => "rejected",
            ErrorCode::Connection => "connection",
            ErrorCode::PasswordRequired => "password_required",
            ErrorCode::Ssh => "ssh",
            ErrorCode::Docker => "docker",
            ErrorCode::Database => "database",
            ErrorCode::Timeout => "timeout",
            ErrorCode::Interrupted => "interrupted",
        }
    }

    /// The process exit code.
    pub fn exit_code(self) -> i32 {
        match self {
            ErrorCode::Usage => 2,
            ErrorCode::ReadOnly
            | ErrorCode::Production
            | ErrorCode::Destructive
            | ErrorCode::Rejected => 3,
            ErrorCode::Timeout => 4,
            ErrorCode::Interrupted => 130,
            ErrorCode::Connection
            | ErrorCode::PasswordRequired
            | ErrorCode::Ssh
            | ErrorCode::Docker
            | ErrorCode::Database => 1,
        }
    }
}

/// A CLI error: what happened and, when there is one, what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// The kind.
    pub code: ErrorCode,
    /// One line saying what happened.
    pub message: String,
    /// One line saying what to do instead.
    pub hint: Option<String>,
    /// What a MongoDB script printed before it failed (empty otherwise).
    pub log: Vec<String>,
    /// What became of what a MongoDB script wrote before it failed: `true`, nothing stayed;
    /// `false`, some of it ran outside a transaction, where it stays if it changed anything.
    /// `None` when it wrote nothing, when nobody knows, and for every other error.
    pub atomic: Option<bool>,
    /// What [`CliError::may_have_stayed`] answers (`false` for every other error).
    pub stayed: bool,
    /// The strongest kind of write a MongoDB script sent before it failed (`None` when it
    /// sent none, and for every other error).
    pub kind: Option<StatementKind>,
    /// As [`QueryOutcome::cancel_pending`](super::run::QueryOutcome::cancel_pending), of a
    /// statement that failed.
    pub cancel_pending: bool,
}

impl CliError {
    /// An error without a hint.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CliError {
            code,
            message: message.into(),
            hint: None,
            log: Vec::new(),
            atomic: None,
            stayed: false,
            kind: None,
            cancel_pending: false,
        }
    }

    /// The same error with a hint.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// The same error with what the script printed before it failed.
    pub fn with_log(mut self, log: Vec<String>) -> Self {
        self.log = log;
        self
    }

    /// The same error with what became of what the script wrote.
    pub fn with_atomic(mut self, atomic: Option<bool>) -> Self {
        self.atomic = atomic;
        self
    }

    /// The same error with the kind of what the script sent.
    pub fn with_kind(mut self, kind: Option<StatementKind>) -> Self {
        self.kind = kind;
        self
    }

    /// The same error saying whether something the script wrote stayed, or may have.
    pub fn with_stayed(mut self, stayed: bool) -> Self {
        self.stayed = stayed;
        self
    }

    /// The same error saying whether a cancel is still on its way.
    pub(crate) fn with_cancel_pending(mut self, pending: bool) -> Self {
        self.cancel_pending = pending;
        self
    }

    /// Whether a script failed leaving some of what it wrote on the server, or maybe so. A
    /// write outside a transaction that changed nothing leaves nothing, though it was not
    /// [`atomic`](CliError::atomic).
    pub fn may_have_stayed(&self) -> bool {
        self.stayed
    }

    /// A database-layer error.
    pub fn from_db(e: DbError) -> Self {
        let code = match &e {
            DbError::Connect(_) | DbError::AuthFailed(_) | DbError::ConnectionLost(_) => {
                ErrorCode::Connection
            }
            DbError::PasswordRequired => ErrorCode::PasswordRequired,
            DbError::OpRefused { class, policy, .. } => match (policy, class) {
                (Policy::Unattended | Policy::UnattendedProduction, OpClass::Admin) => {
                    ErrorCode::Rejected
                }
                (Policy::UnattendedProduction, OpClass::Destructive) => ErrorCode::Destructive,
                // No flag lets one run. The agent's policies, which are not of a session of
                // these, refuse nothing.
                (Policy::Explain | Policy::Agent | Policy::AgentProduction, _) => {
                    ErrorCode::Rejected
                }
                _ => ErrorCode::ReadOnly,
            },
            DbError::OpDeclined { .. } => ErrorCode::Rejected,
            DbError::Ssh(_) => ErrorCode::Ssh,
            DbError::Docker(_) => ErrorCode::Docker,
            DbError::Timeout => ErrorCode::Timeout,
            DbError::Cancelled | DbError::CancelledAfterWrites { .. } => ErrorCode::Interrupted,
            DbError::Query { .. }
            | DbError::Unsupported(_)
            | DbError::Refused(_)
            | DbError::TxExpired(_)
            | DbError::CancelFailed(_)
            | DbError::CancelTimeout => ErrorCode::Database,
        };
        let error = CliError::new(code, e.localized());
        match e {
            DbError::OpRefused {
                policy: Policy::Explain | Policy::Agent | Policy::AgentProduction,
                ..
            } => error,
            DbError::OpRefused { .. } => match code {
                ErrorCode::Rejected | ErrorCode::Destructive => error.with_hint(MONGO_USE_THE_APP),
                _ => error.with_hint(USE_WRITE),
            },
            _ => error,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::mongo::barrier::Policy;

    #[test]
    fn exit_codes() {
        use ErrorCode::*;
        assert_eq!(Usage.exit_code(), 2);
        for c in [ReadOnly, Production, Destructive, Rejected] {
            assert_eq!(c.exit_code(), 3, "{c:?}");
        }
        assert_eq!(Timeout.exit_code(), 4);
        assert_eq!(Interrupted.exit_code(), 130);
        for c in [Connection, PasswordRequired, Ssh, Docker, Database] {
            assert_eq!(c.exit_code(), 1, "{c:?}");
        }
    }

    #[test]
    fn codes_as_written() {
        use ErrorCode::*;
        let all = [
            (Usage, "usage"),
            (ReadOnly, "read_only"),
            (Production, "production"),
            (Destructive, "destructive"),
            (Rejected, "rejected"),
            (Connection, "connection"),
            (PasswordRequired, "password_required"),
            (Ssh, "ssh"),
            (Docker, "docker"),
            (Database, "database"),
            (Timeout, "timeout"),
            (Interrupted, "interrupted"),
        ];
        for (c, s) in all {
            assert_eq!(c.as_str(), s);
        }
    }

    #[test]
    fn refusals_of_the_policies_have_their_codes() {
        use crate::db::mongo::barrier::OpClass::{self, Admin, Write};
        use ErrorCode::*;
        let refused = |policy, class| {
            CliError::from_db(DbError::OpRefused {
                op: "db.c.x".into(),
                class,
                policy,
            })
        };
        for (policy, class, code, hint) in [
            (Policy::Unattended, Admin, Rejected, MONGO_USE_THE_APP),
            (
                Policy::UnattendedProduction,
                OpClass::Destructive,
                Destructive,
                MONGO_USE_THE_APP,
            ),
            (
                Policy::UnattendedProduction,
                Admin,
                Rejected,
                MONGO_USE_THE_APP,
            ),
            (Policy::ReadOnly, Write, ReadOnly, USE_WRITE),
            (Policy::ReadOnly, Admin, ReadOnly, USE_WRITE),
            (Policy::ReadOnly, OpClass::Destructive, ReadOnly, USE_WRITE),
        ] {
            let e = refused(policy, class);
            assert_eq!(e.code, code, "{policy:?} {class:?}");
            assert_eq!(e.hint.as_deref(), Some(hint), "{policy:?} {class:?}");
        }
        // No flag of the CLI would change these.
        for policy in [Policy::Explain, Policy::Agent, Policy::AgentProduction] {
            let e = refused(policy, Write);
            assert_eq!((e.code, e.hint), (Rejected, None), "{policy:?}");
        }
        let e = CliError::from_db(DbError::OpDeclined {
            op: "db.c.x".into(),
        });
        assert_eq!((e.code, e.hint), (Rejected, None));
    }

    #[test]
    fn op_refused_says_how_to_write() {
        let e = CliError::from_db(DbError::OpRefused {
            op: "db.c.insertOne".into(),
            class: crate::db::mongo::barrier::OpClass::Write,
            policy: Policy::ReadOnly,
        });
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(USE_WRITE));
        assert!(e.log.is_empty());
        // Other errors keep no hint.
        assert_eq!(CliError::from_db(DbError::Timeout).hint, None);
    }

    #[test]
    fn db_errors_map_to_codes() {
        use ErrorCode::*;
        let cases = [
            (DbError::Connect("x".into()), Connection),
            (DbError::AuthFailed("x".into()), Connection),
            (DbError::ConnectionLost("x".into()), Connection),
            (DbError::PasswordRequired, PasswordRequired),
            (DbError::Timeout, Timeout),
            (DbError::Cancelled, Interrupted),
            (
                DbError::CancelledAfterWrites {
                    done: 1,
                    in_flight: false,
                    kind: crate::db::types::StatementKind::Insert,
                    affected: Some(1),
                },
                Interrupted,
            ),
            (
                DbError::OpRefused {
                    op: "db.c.drop".into(),
                    class: crate::db::mongo::barrier::OpClass::Destructive,
                    policy: Policy::ReadOnly,
                },
                ReadOnly,
            ),
            (
                DbError::Docker(crate::docker::LinkError::NotRunning("x".into())),
                Docker,
            ),
            (
                DbError::Query {
                    message: "no such table: t".into(),
                    position: None,
                },
                Database,
            ),
        ];
        for (e, code) in cases {
            let got = CliError::from_db(e);
            assert_eq!(got.code, code, "{got:?}");
        }
        let q = CliError::from_db(DbError::Query {
            message: "no such table: t".into(),
            position: None,
        });
        assert_eq!(q.message, "no such table: t");
    }
}
