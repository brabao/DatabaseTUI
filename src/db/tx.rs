//! Transaction state tracking for network engines.
//!
//! A [`Tracker`] follows the transaction state of a PostgreSQL, MySQL or
//! MariaDB session from the statements it runs and their outcomes. It is
//! pure: the session feeds it every statement ([`Tracker::before`], then
//! [`Tracker::after`]) and, when [`Tracker::needs_sync`] says the outcome
//! cannot be predicted, the state read back from the server
//! ([`Tracker::apply_sync`]). SQLite reads its real state instead and does
//! not need one (a tracker for it follows the PostgreSQL rules).

use crate::db::types::{Product, SyncedState, TxMode, TxState};
use crate::sql::safety::{implicit_commit, runs_outside_transaction};
use crate::sql::{tokenize, Dialect, TokenKind};

/// What a session does before running a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Before {
    /// Run it as it is.
    Run,
    /// Open a transaction (`BEGIN`) first, then run it (manual mode).
    BeginFirst,
    /// Do not run it: it cannot run inside the open transaction
    /// (PostgreSQL `VACUUM`, `CREATE DATABASE`, ...).
    Refuse,
}

/// Follows the transaction state of one session.
#[derive(Debug, Clone)]
pub struct Tracker {
    engine: Product,
    mode: TxMode,
    state: TxState,
}

/// What a statement does to the transaction, from its first words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// `BEGIN`, `START TRANSACTION`.
    Begin,
    /// `COMMIT`, `END`, `ROLLBACK`, `ABORT`, `PREPARE TRANSACTION`.
    End,
    /// `COMMIT AND CHAIN`, `ROLLBACK AND CHAIN`: ends and opens another.
    EndChain,
    /// `ROLLBACK TO [SAVEPOINT]`.
    RollbackTo,
    /// `COMMIT PREPARED`, `ROLLBACK PREPARED` (PostgreSQL): settles another
    /// transaction, outside any.
    Prepared,
    /// `CALL`.
    Call,
    /// Anything else.
    Other,
}

/// Upper-cased significant words of the first statement of `sql`; strings
/// and quoted identifiers come out empty, so they never match a keyword.
fn words(sql: &str, dialect: Dialect) -> Vec<String> {
    tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .take_while(|t| t.kind != TokenKind::Semicolon)
        .map(|t| match t.kind {
            TokenKind::String | TokenKind::QuotedIdentifier => String::new(),
            _ => sql[t.start..t.end].to_ascii_uppercase(),
        })
        .collect()
}

/// Whether `sql` is a `USE`, which moves a MySQL session: where it left it is
/// known only once the server says so.
pub(crate) fn is_use(sql: &str) -> bool {
    words(sql, Dialect::Mysql)
        .first()
        .is_some_and(|w| w == "USE")
}

fn classify(w: &[String]) -> Class {
    let at = |i: usize| w.get(i).map_or("", String::as_str);
    let chain = w.windows(2).any(|p| p[0] == "AND" && p[1] == "CHAIN");
    match at(0) {
        // MariaDB `BEGIN NOT ATOMIC ... END` is a compound statement.
        "BEGIN" if at(1) == "NOT" => Class::Other,
        "BEGIN" => Class::Begin,
        "START" if at(1) == "TRANSACTION" => Class::Begin,
        "COMMIT" | "ROLLBACK" if at(1) == "PREPARED" => Class::Prepared,
        "ROLLBACK" if w.iter().skip(1).take(2).any(|x| x == "TO") => Class::RollbackTo,
        "COMMIT" | "END" | "ROLLBACK" | "ABORT" if chain => Class::EndChain,
        "COMMIT" | "END" | "ROLLBACK" | "ABORT" => Class::End,
        "PREPARE" if at(1) == "TRANSACTION" => Class::End,
        "CALL" => Class::Call,
        _ => Class::Other,
    }
}

impl Tracker {
    /// A tracker for a new session of `engine` in `mode`, with no
    /// transaction open.
    pub fn new(engine: Product, mode: TxMode) -> Tracker {
        Tracker {
            engine,
            mode,
            state: TxState::Idle,
        }
    }

    fn mysql(&self) -> bool {
        matches!(self.engine, Product::Mysql | Product::Mariadb)
    }

    fn dialect(&self) -> Dialect {
        match self.engine {
            Product::Mysql | Product::Mariadb => Dialect::Mysql,
            Product::Postgres => Dialect::Postgres,
            Product::Sqlite => Dialect::Sqlite,
            // No MongoDB session keeps a tracker: its transactions are not SQL.
            Product::Mongodb => Dialect::Generic,
        }
    }

    /// What to do before running `sql`.
    ///
    /// PostgreSQL: a statement that cannot run inside a transaction runs
    /// alone when none is open and is refused otherwise; in manual mode,
    /// with no transaction open, any other statement except transaction
    /// control gets a `BEGIN` first. MySQL/MariaDB always run (their manual
    /// mode is the server's `autocommit = 0`).
    pub fn before(&self, sql: &str) -> Before {
        if self.mysql() {
            return Before::Run;
        }
        if runs_outside_transaction(sql) {
            return if self.state == TxState::Idle {
                Before::Run
            } else {
                Before::Refuse
            };
        }
        let class = classify(&words(sql, self.dialect()));
        let control = matches!(
            class,
            Class::Begin | Class::End | Class::EndChain | Class::RollbackTo | Class::Prepared
        );
        if self.mode == TxMode::Manual && self.state == TxState::Idle && !control {
            Before::BeginFirst
        } else {
            Before::Run
        }
    }

    /// Records that `sql` ran: `ok` when it succeeded, `lost` when the
    /// connection dropped (the server then undid any transaction). Returns
    /// the new state.
    ///
    /// A statement [`Tracker::before`] asked a `BEGIN` for is taken as run
    /// inside that transaction; when it fails, the session rolls that
    /// `BEGIN` back, so the state stays [`TxState::Idle`].
    pub fn after(&mut self, sql: &str, ok: bool, lost: bool) -> TxState {
        if lost {
            self.state = TxState::Idle;
            return self.state;
        }
        let began = self.before(sql) == Before::BeginFirst;
        let w = words(sql, self.dialect());
        let class = classify(&w);
        self.state = if self.mysql() {
            self.after_mysql(sql, &w, class, ok)
        } else {
            self.after_postgres(class, ok, began)
        };
        self.state
    }

    fn after_postgres(&self, class: Class, ok: bool, began: bool) -> TxState {
        use TxState::*;
        // An error inside a transaction block aborts it (PostgreSQL only;
        // a SQLite tracker keeps it open).
        let on_error = |s: TxState| match s {
            Open if self.engine == Product::Postgres => Failed,
            s => s,
        };
        match class {
            Class::Begin if ok && self.state == Idle => Open,
            Class::Begin if ok => self.state,
            Class::End => Idle,
            Class::EndChain if ok => Open,
            Class::EndChain => Idle,
            Class::RollbackTo if ok => Open,
            _ if began => {
                if ok {
                    Open
                } else {
                    Idle
                }
            }
            _ if ok => self.state,
            _ => on_error(self.state),
        }
    }

    fn after_mysql(&self, sql: &str, w: &[String], class: Class, ok: bool) -> TxState {
        use TxState::*;
        let manual = self.mode == TxMode::Manual;
        match class {
            Class::Begin if ok => Open,
            // An error does not end the transaction here (unlike
            // PostgreSQL's failed COMMIT): a failed `COMMIT`/`ROLLBACK`,
            // or an `END`/`ABORT` (syntax errors on these servers), keeps
            // the state.
            Class::End if ok => Idle,
            Class::EndChain if ok => Open,
            // A procedure may commit, or open a transaction and leave it.
            // MySQL cannot tell afterwards: the state is never claimed Idle.
            // MariaDB reports `@@in_transaction` in the sync that follows.
            Class::Call if self.engine == Product::Mysql => Unknown,
            Class::Call if self.mode == TxMode::Auto && self.state == Idle => Idle,
            Class::Call => Unknown,
            _ if ok && implicit_commit(sql) => {
                // `SET autocommit = 1` also leaves manual mode.
                if manual && !mentions_autocommit(w) {
                    Open
                } else {
                    Idle
                }
            }
            _ if ok && manual => Open,
            _ => self.state,
        }
    }

    /// Records a switch of the transaction mode, once the session applied it.
    /// On MySQL/MariaDB, switching to autocommit commits the open
    /// transaction.
    pub fn set_mode(&mut self, m: TxMode) {
        self.mode = m;
        if self.mysql() && m == TxMode::Auto {
            self.state = TxState::Idle;
        }
    }

    /// Whether the outcome of `sql` on the session state cannot be predicted,
    /// so the session must ask the server (MySQL/MariaDB: `CALL`, `SET` of
    /// `autocommit`, `USE`).
    pub fn needs_sync(&self, sql: &str) -> bool {
        if !self.mysql() {
            return false;
        }
        let w = words(sql, Dialect::Mysql);
        match w.first().map(String::as_str) {
            Some("CALL" | "USE") => true,
            Some("SET") => mentions_autocommit(&w),
            _ => false,
        }
    }

    /// The current transaction state.
    pub fn state(&self) -> TxState {
        self.state
    }

    /// The current transaction mode.
    pub fn mode(&self) -> TxMode {
        self.mode
    }

    /// Adopts what the server reported.
    pub fn apply_sync(&mut self, s: &SyncedState) {
        if let Some(tx) = s.tx {
            self.state = tx;
        }
        if let Some(m) = s.mode {
            self.mode = m;
        }
    }
}

/// Whether a statement's words name the `autocommit` variable.
fn mentions_autocommit(w: &[String]) -> bool {
    w.iter().any(|x| x.contains("AUTOCOMMIT"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Product::{Mariadb, Mysql, Postgres};
    use TxMode::{Auto, Manual};
    use TxState::{Failed, Idle, Open, Unknown};

    /// Runs `steps` (statement, success) and returns the final state.
    fn run(engine: Product, mode: TxMode, steps: &[(&str, bool)]) -> TxState {
        let mut t = Tracker::new(engine, mode);
        for (sql, ok) in steps {
            t.after(sql, *ok, false);
        }
        t.state()
    }

    /// Engine, mode, statements with their success, expected final state.
    type Case = (Product, TxMode, &'static [(&'static str, bool)], TxState);

    #[test]
    fn tracker_table() {
        let cases: &[Case] = &[
            (
                Postgres,
                Auto,
                &[
                    ("BEGIN", true),
                    ("insert into t values (1)", true),
                    ("COMMIT", true),
                ],
                Idle,
            ),
            (
                Postgres,
                Auto,
                &[("BEGIN", true), ("insert x", false)],
                Failed,
            ),
            (
                Postgres,
                Auto,
                &[("BEGIN", true), ("insert x", false), ("ROLLBACK", true)],
                Idle,
            ),
            // COMMIT of a failed transaction rolls it back.
            (
                Postgres,
                Auto,
                &[("BEGIN", true), ("x", false), ("commit", true)],
                Idle,
            ),
            (
                Postgres,
                Auto,
                &[("start transaction", true), ("end", true)],
                Idle,
            ),
            (Postgres, Auto, &[("begin", true), ("abort", true)], Idle),
            (
                Postgres,
                Auto,
                &[("begin", true), ("prepare transaction 'p'", true)],
                Idle,
            ),
            // ROLLBACK TO SAVEPOINT does not close, and recovers a failure.
            (
                Postgres,
                Auto,
                &[
                    ("begin", true),
                    ("savepoint s", true),
                    ("x", false),
                    ("ROLLBACK TO SAVEPOINT s", true),
                ],
                Open,
            ),
            // An error outside a transaction changes nothing.
            (Postgres, Auto, &[("x", false)], Idle),
            // CALL/DO are deterministic on PostgreSQL.
            (Postgres, Auto, &[("call p()", true)], Idle),
            (Postgres, Auto, &[("begin", true), ("call p()", true)], Open),
            (
                Postgres,
                Manual,
                &[("insert into t values (1)", true)],
                Open,
            ),
            // A failed statement in the transaction opened just for it: the
            // session rolls that BEGIN back.
            (Postgres, Manual, &[("insert x", false)], Idle),
            (Postgres, Manual, &[("vacuum", true)], Idle),
            (Mysql, Manual, &[("select 1", true)], Open),
            (
                Mysql,
                Manual,
                &[("select 1", true), ("create table x(a int)", true)],
                Open,
            ),
            (
                Mysql,
                Auto,
                &[("select 1", true), ("create table x(a int)", true)],
                Idle,
            ),
            (
                Mysql,
                Auto,
                &[("START TRANSACTION", true), ("CALL p()", true)],
                Unknown,
            ),
            (Mysql, Auto, &[("CALL p()", true)], Unknown),
            (
                Mysql,
                Manual,
                &[("select 1", true), ("call p()", true)],
                Unknown,
            ),
            (Mariadb, Auto, &[("CALL p()", true)], Idle),
            (
                Mariadb,
                Auto,
                &[("begin", true), ("CALL p()", true)],
                Unknown,
            ),
            (
                Mysql,
                Auto,
                &[("START TRANSACTION", true), ("commit", true)],
                Idle,
            ),
            (
                Mysql,
                Auto,
                &[
                    ("begin", true),
                    ("insert x", true),
                    ("create table y(a int)", true),
                ],
                Idle,
            ),
            (
                Mysql,
                Auto,
                &[("begin", true), ("rollback to savepoint s", true)],
                Open,
            ),
            (Mysql, Auto, &[("begin", true), ("insert x", false)], Open),
            (Mysql, Manual, &[("select 1", true), ("commit", true)], Idle),
            // A failed transaction end keeps the transaction (MySQL and
            // MariaDB errors never end one).
            (Mysql, Manual, &[("insert x", true), ("end", false)], Open),
            (Mariadb, Auto, &[("begin", true), ("commit", false)], Open),
            (Mysql, Auto, &[("begin", true), ("rollback", false)], Open),
            (
                Mariadb,
                Auto,
                &[("begin", true), ("commit and chain", false)],
                Open,
            ),
            (Mysql, Manual, &[("abort", false)], Idle),
            // PostgreSQL: a failed COMMIT still ends the transaction.
            (Postgres, Auto, &[("begin", true), ("commit", false)], Idle),
            (
                Mysql,
                Manual,
                &[("select 1", true), ("set autocommit = 1", true)],
                Idle,
            ),
            (
                Mariadb,
                Auto,
                &[("begin", true), ("commit and chain", true)],
                Open,
            ),
            (
                Mariadb,
                Auto,
                &[("begin not atomic select 1; end", true)],
                Idle,
            ),
        ];
        for (engine, mode, steps, want) in cases {
            assert_eq!(
                run(*engine, *mode, steps),
                *want,
                "{engine:?} {mode:?} {steps:?}"
            );
        }
    }

    #[test]
    fn before_rules() {
        let pg_manual = Tracker::new(Postgres, Manual);
        assert_eq!(
            pg_manual.before("insert into t values (1)"),
            Before::BeginFirst
        );
        assert_eq!(pg_manual.before("savepoint s"), Before::BeginFirst);
        assert_eq!(pg_manual.before("begin"), Before::Run);
        assert_eq!(pg_manual.before("COMMIT"), Before::Run);
        assert_eq!(pg_manual.before("commit prepared 'x'"), Before::Run);
        // Cannot run inside a transaction: no BEGIN, and the state stays.
        assert_eq!(pg_manual.before("vacuum"), Before::Run);
        assert_eq!(Tracker::new(Postgres, Auto).before("select 1"), Before::Run);

        let mut open = Tracker::new(Postgres, Auto);
        open.after("begin", true, false);
        assert_eq!(open.before("vacuum"), Before::Refuse);
        assert_eq!(open.before("create database x"), Before::Refuse);
        assert_eq!(open.before("select 1"), Before::Run);
        open.after("x", false, false);
        assert_eq!(open.state(), Failed);
        assert_eq!(open.before("vacuum full"), Before::Refuse);

        let mut manual_open = Tracker::new(Postgres, Manual);
        manual_open.after("insert x", true, false);
        assert_eq!(manual_open.before("insert y"), Before::Run);
        assert_eq!(manual_open.before("vacuum"), Before::Refuse);

        // MySQL/MariaDB use the server's autocommit flag instead.
        assert_eq!(Tracker::new(Mysql, Manual).before("insert x"), Before::Run);
        assert_eq!(Tracker::new(Mariadb, Manual).before("vacuum"), Before::Run);
    }

    #[test]
    fn lost_connection_is_idle() {
        let mut t = Tracker::new(Postgres, Auto);
        t.after("begin", true, false);
        assert_eq!(t.after("insert x", false, true), Idle);
        let mut m = Tracker::new(Mysql, Manual);
        m.after("select 1", true, false);
        assert_eq!(m.after("select 2", false, true), Idle);
    }

    #[test]
    fn sync_rules() {
        let my = Tracker::new(Mysql, Auto);
        for sql in [
            "CALL p()",
            "set autocommit = 0",
            "SET SESSION autocommit=1",
            "use db2",
        ] {
            assert!(my.needs_sync(sql), "{sql}");
        }
        for sql in ["select 1", "set names utf8mb4", "insert into t values (1)"] {
            assert!(!my.needs_sync(sql), "{sql}");
        }
        assert!(Tracker::new(Mariadb, Manual).needs_sync("call p"));
        assert!(!Tracker::new(Postgres, Auto).needs_sync("call p()"));

        let mut t = Tracker::new(Mysql, Auto);
        t.after("set autocommit = 0", true, false);
        t.apply_sync(&SyncedState {
            tx: None,
            mode: Some(Manual),
            database: Some("db".into()),
        });
        assert_eq!(t.mode(), Manual);
        assert_eq!(t.state(), Idle);
        t.after("select 1", true, false);
        assert_eq!(t.state(), Open);
        t.apply_sync(&SyncedState {
            tx: Some(Idle),
            ..SyncedState::default()
        });
        assert_eq!(t.state(), Idle);
        assert_eq!(t.mode(), Manual);
    }

    #[test]
    fn set_mode_rules() {
        // MySQL: `SET autocommit = 1` commits the open transaction.
        let mut my = Tracker::new(Mysql, Manual);
        my.after("insert x", true, false);
        my.set_mode(Auto);
        assert_eq!((my.state(), my.mode()), (Idle, Auto));
        // PostgreSQL: only the mode changes.
        let mut pg = Tracker::new(Postgres, Manual);
        pg.after("insert x", true, false);
        pg.set_mode(Auto);
        assert_eq!((pg.state(), pg.mode()), (Open, Auto));
        assert_eq!(pg.before("insert y"), Before::Run);
    }
}
