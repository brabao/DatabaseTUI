//! Errors of the CLI mode: a stable code (for scripts and agents), a
//! message and an optional hint saying what to do.

use crate::db::DbError;

/// The hint of a MongoDB write the session's barrier refused: the CLI and the MCP server only
/// read MongoDB, whatever the flags say.
pub const MONGO_WRITES_LATER: &str = "Writing to MongoDB from the command line and the MCP \
     server arrives in a later version; nothing was sent.";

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
}

impl CliError {
    /// An error without a hint.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CliError {
            code,
            message: message.into(),
            hint: None,
            log: Vec::new(),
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

    /// A database-layer error.
    pub fn from_db(e: DbError) -> Self {
        let code = match &e {
            DbError::Connect(_) | DbError::AuthFailed(_) | DbError::ConnectionLost(_) => {
                ErrorCode::Connection
            }
            DbError::PasswordRequired => ErrorCode::PasswordRequired,
            DbError::OpRefused { .. } => ErrorCode::ReadOnly,
            DbError::Ssh(_) => ErrorCode::Ssh,
            DbError::Docker(_) => ErrorCode::Docker,
            DbError::Timeout => ErrorCode::Timeout,
            DbError::Cancelled => ErrorCode::Interrupted,
            DbError::Query { .. }
            | DbError::Unsupported(_)
            | DbError::Refused(_)
            | DbError::CancelFailed(_)
            | DbError::CancelTimeout => ErrorCode::Database,
        };
        let error = CliError::new(code, e.localized());
        match e {
            DbError::OpRefused { .. } => error.with_hint(MONGO_WRITES_LATER),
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
    fn op_refused_gets_the_writes_later_hint() {
        let e = CliError::from_db(DbError::OpRefused {
            op: "db.c.insertOne".into(),
            class: crate::db::mongo::barrier::OpClass::Write,
            read_only: true,
        });
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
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
                DbError::OpRefused {
                    op: "db.c.drop".into(),
                    class: crate::db::mongo::barrier::OpClass::Destructive,
                    read_only: true,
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
