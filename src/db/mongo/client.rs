//! The official MongoDB driver behind [`MongoBackend`] (plan decisions 15–17).
//!
//! Every call goes through the session's one [`Client`], whose pool also carries the cancel
//! (`$currentOp` and `killOp` on another of its connections). Cursors are the driver's: a
//! [`DocStream`] reads one with `advance` and `deserialize_current`, and dropping it closes
//! it on the server. Dropping a driver cursor (or the last [`Client`]) needs no runtime: the
//! driver hands the `killCursors` (or `endSessions`) future to a task it spawned when the
//! cursor opened, through a oneshot channel (`AsyncDropToken` in the driver's `client.rs`),
//! so the engine's thread, outside any runtime, may drop them.
//!
//! Errors: a refused login is [`DbError::AuthFailed`]; at connect anything else is
//! [`DbError::Connect`]; afterwards a lost server (I/O, a cleared pool, no server to select)
//! is [`DbError::ConnectionLost`] and a failed command [`DbError::Query`]. Messages go
//! through [`redact`] with the password.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use mongodb::error::{Error, ErrorKind};
use mongodb::options::{
    AggregateOptions, ClientOptions, CountOptions, DistinctOptions, EstimatedDocumentCountOptions,
    FindOptions, Hint, ListDatabasesOptions, RunCursorCommandOptions,
};
use mongodb::{Client, Cursor};

use super::backend::{CursorRequest, DatabaseEntry, DocStream, MongoBackend};
use crate::db::net::redact;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::secrets::Secret;
use crate::ssh::tunnel::socks::SocksFront;

/// How long connecting waits when the options set no server selection limit.
const DEFAULT_CONNECT_LIMIT: Duration = Duration::from_secs(30);

/// How long past the server selection limit connecting may take (see
/// [`DriverBackend::connect`]).
const TIMEOUT_GRACE: Duration = Duration::from_secs(1);

/// MongoDB's `Unauthorized` error code.
const UNAUTHORIZED: i32 = 13;

/// MongoDB's `AuthenticationFailed` error code.
const AUTHENTICATION_FAILED: i32 = 18;

/// A connected official driver (see the module documentation).
pub(crate) struct DriverBackend {
    client: Client,
    /// The server version, read once at connect.
    version: String,
    /// The password, filtered out of every message.
    secret: Arc<Option<Secret>>,
    /// The SOCKS5 front the driver reaches the server through over an SSH tunnel. It closes
    /// (with those connections) when the last clone of the backend is dropped, so an engine
    /// or a [`CancelHandle`](crate::db::CancelHandle) holding one never talks through a
    /// closed port. Known cost (plan decision 18): an engine the session's watchdog gave up
    /// keeps its clone, and with it this front and the tunnel's lease, until its script ends
    /// or the app exits.
    _front: Option<SocksFront>,
}

impl DriverBackend {
    /// Connects with `opts` and reads the server version (`buildInfo` on `admin`), within
    /// the options' server selection limit: past it the driver says why no server could be
    /// used, and [`DbError::Timeout`] only comes [`TIMEOUT_GRACE`] later, for a server that
    /// accepted the connection and never answered.
    ///
    /// `front` is the SOCKS5 front `opts` point the driver at, when there is one; the
    /// backend keeps it open for as long as any clone of it lives.
    pub(crate) async fn connect(
        opts: ClientOptions,
        front: Option<SocksFront>,
    ) -> Result<DriverBackend, DbError> {
        let limit = opts
            .server_selection_timeout
            .unwrap_or(DEFAULT_CONNECT_LIMIT)
            + TIMEOUT_GRACE;
        let mut backend = DriverBackend::from_options(opts, front)?;
        let info = tokio::time::timeout(
            limit,
            backend
                .client
                .database("admin")
                .run_command(doc! {"buildInfo": 1}),
        )
        .await
        .map_err(|_| DbError::Timeout)?
        .map_err(|e| connect_error(&e, &backend.secret))?;
        backend.version = info.get_str("version").unwrap_or_default().to_owned();
        Ok(backend)
    }

    /// A backend over `opts` that has run no operation, so its version is empty. The
    /// driver's monitors still start connecting to the hosts of `opts` in the background,
    /// at once.
    #[cfg(test)]
    pub(crate) fn offline(opts: ClientOptions, front: Option<SocksFront>) -> DriverBackend {
        DriverBackend::from_options(opts, front).expect("the driver accepts the options")
    }

    /// A backend over the driver's [`Client`] for `opts`, with no version yet. Creating the
    /// client runs no operation, but starts the driver's monitors, which begin connecting
    /// to the hosts of `opts` in the background at once.
    fn from_options(
        opts: ClientOptions,
        front: Option<SocksFront>,
    ) -> Result<DriverBackend, DbError> {
        let secret = Arc::new(
            opts.credential
                .as_ref()
                .and_then(|c| c.password.clone())
                .map(Secret::new),
        );
        let client = Client::with_options(opts).map_err(|e| connect_error(&e, &secret))?;
        Ok(DriverBackend {
            client,
            version: String::new(),
            secret,
            _front: front,
        })
    }

    /// A failed operation as [`DbError`].
    fn err(&self, e: Error) -> DbError {
        op_error(&e, &self.secret)
    }

    /// The documents of a command that answers with a cursor (`listCollections`,
    /// `listIndexes`); `cmd` holds `comment`, which the `getMore`s carry too.
    async fn cursor_command(
        &self,
        db: &str,
        cmd: Document,
        comment: &str,
    ) -> Result<Vec<Document>, DbError> {
        let mut options = RunCursorCommandOptions::default();
        options.comment = Some(Bson::String(comment.to_owned()));
        let cursor = self
            .client
            .database(db)
            .run_cursor_command(cmd)
            .with_options(options)
            .await
            .map_err(|e| self.err(e))?;
        let mut stream = DriverCursor {
            cursor,
            secret: self.secret.clone(),
        };
        stream.next_batch(usize::MAX).await
    }
}

/// The text of a driver error: the server's own message for a command, else the kind's.
pub(crate) fn describe(e: &Error) -> String {
    match e.kind.as_ref() {
        ErrorKind::Command(c) if !c.message.is_empty() => c.message.clone(),
        kind => kind.to_string(),
    }
}

/// Whether the server refused the login.
fn is_auth_failure(e: &Error) -> bool {
    match e.kind.as_ref() {
        ErrorKind::Authentication { .. } => true,
        ErrorKind::Command(c) => c.code == AUTHENTICATION_FAILED,
        _ => false,
    }
}

/// A failed connect as [`DbError`].
fn connect_error(e: &Error, secret: &Option<Secret>) -> DbError {
    let message = redact(&describe(e), secret.as_ref());
    if is_auth_failure(e) {
        DbError::AuthFailed(message)
    } else {
        DbError::Connect(message)
    }
}

/// A failed operation on a connected client as [`DbError`].
fn op_error(e: &Error, secret: &Option<Secret>) -> DbError {
    let message = redact(&describe(e), secret.as_ref());
    match e.kind.as_ref() {
        ErrorKind::Io(_)
        | ErrorKind::ConnectionPoolCleared { .. }
        | ErrorKind::ServerSelection { .. }
        | ErrorKind::DnsResolve { .. }
        | ErrorKind::ProxyConnect { .. }
        | ErrorKind::Shutdown => DbError::ConnectionLost(message),
        _ if is_auth_failure(e) => DbError::AuthFailed(message),
        _ => DbError::Query {
            message,
            position: None,
        },
    }
}

/// A `hint` as the driver takes it: an index name or its keys.
fn hint(value: Option<&Bson>) -> Result<Option<Hint>, DbError> {
    match value {
        None => Ok(None),
        Some(Bson::String(name)) => Ok(Some(Hint::Name(name.clone()))),
        Some(Bson::Document(keys)) => Ok(Some(Hint::Keys(keys.clone()))),
        Some(_) => Err(DbError::Query {
            message: trf(Msg::MongoArgDocument, &[("op", &"hint"), ("n", &1)]),
            position: None,
        }),
    }
}

/// A `maxTimeMS` as the driver takes it.
fn max_time(ms: Option<u64>) -> Option<Duration> {
    ms.map(Duration::from_millis)
}

#[async_trait]
impl MongoBackend for DriverBackend {
    async fn server_version(&self) -> Result<String, DbError> {
        Ok(self.version.clone())
    }

    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError> {
        let mut options = ListDatabasesOptions::default();
        options.authorized_databases = Some(true);
        options.comment = Some(Bson::String(comment.to_owned()));
        let dbs = self
            .client
            .list_databases()
            .with_options(options)
            .await
            .map_err(|e| self.err(e))?;
        Ok(dbs
            .into_iter()
            .map(|d| DatabaseEntry {
                name: d.name,
                size_on_disk: d.size_on_disk,
                empty: d.empty,
            })
            .collect())
    }

    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError> {
        self.cursor_command(db, doc! {"listCollections": 1, "comment": comment}, comment)
            .await
    }

    async fn open_cursor(
        &self,
        req: &CursorRequest,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        let comment = Some(Bson::String(comment.to_owned()));
        let cursor = match req {
            CursorRequest::Find { db, coll, spec } => {
                let mut options = FindOptions::default();
                options.projection = spec.projection.clone();
                options.sort = spec.sort.clone();
                options.skip = spec.skip;
                options.limit = spec.limit;
                options.hint = hint(spec.hint.as_ref())?;
                options.max_time = max_time(spec.max_time_ms);
                options.batch_size = spec.batch_size;
                options.comment = comment;
                self.client
                    .database(db)
                    .collection::<Document>(coll)
                    .find(spec.filter.clone())
                    .with_options(options)
                    .await
            }
            CursorRequest::Aggregate {
                db,
                coll,
                pipeline,
                batch_size,
                max_time_ms,
                hint: index,
            } => {
                let mut options = AggregateOptions::default();
                options.batch_size = *batch_size;
                options.max_time = max_time(*max_time_ms);
                options.hint = hint(index.as_ref())?;
                options.comment = comment;
                let database = self.client.database(db);
                match coll {
                    Some(coll) => {
                        database
                            .collection::<Document>(coll)
                            .aggregate(pipeline.clone())
                            .with_options(options)
                            .await
                    }
                    None => {
                        database
                            .aggregate(pipeline.clone())
                            .with_options(options)
                            .await
                    }
                }
            }
        }
        .map_err(|e| self.err(e))?;
        Ok(Box::new(DriverCursor {
            cursor,
            secret: self.secret.clone(),
        }))
    }

    async fn count_documents(
        &self,
        db: &str,
        coll: &str,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        comment: &str,
    ) -> Result<u64, DbError> {
        let mut options = CountOptions::default();
        options.skip = skip;
        options.limit = limit;
        options.comment = Some(Bson::String(comment.to_owned()));
        self.client
            .database(db)
            .collection::<Document>(coll)
            .count_documents(filter)
            .with_options(options)
            .await
            .map_err(|e| self.err(e))
    }

    async fn estimated_count(&self, db: &str, coll: &str, comment: &str) -> Result<u64, DbError> {
        let mut options = EstimatedDocumentCountOptions::default();
        options.comment = Some(Bson::String(comment.to_owned()));
        self.client
            .database(db)
            .collection::<Document>(coll)
            .estimated_document_count()
            .with_options(options)
            .await
            .map_err(|e| self.err(e))
    }

    async fn distinct(
        &self,
        db: &str,
        coll: &str,
        key: &str,
        filter: Document,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError> {
        let mut options = DistinctOptions::default();
        options.comment = Some(Bson::String(comment.to_owned()));
        self.client
            .database(db)
            .collection::<Document>(coll)
            .distinct(key, filter)
            .with_options(options)
            .await
            .map_err(|e| self.err(e))
    }

    async fn list_indexes(
        &self,
        db: &str,
        coll: &str,
        comment: &str,
    ) -> Result<Vec<Document>, DbError> {
        self.cursor_command(db, doc! {"listIndexes": coll, "comment": comment}, comment)
            .await
    }

    async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError> {
        self.client
            .database(db)
            .run_command(cmd)
            .await
            .map_err(|e| self.err(e))
    }

    /// Finds the operations whose command (or, for a `getMore`, whose cursor's command)
    /// carries `comment` with `$currentOp` on `admin`, then `killOp`s each. Without
    /// `allUsers` the server lists only the user's own operations, which the user may kill
    /// without the `inprog` or `killop` privileges. A refusal is [`DbError::CancelFailed`]
    /// with [`Msg::MongoKillOpDenied`].
    async fn kill_ops(&self, comment: &str) -> Result<usize, DbError> {
        let admin = self.client.database("admin");
        let refused = |e: Error| match e.kind.as_ref() {
            ErrorKind::Command(c) if c.code == UNAUTHORIZED => {
                DbError::CancelFailed(tr(Msg::MongoKillOpDenied).to_owned())
            }
            _ => self.err(e),
        };
        let pipeline = [
            doc! {"$currentOp": {}},
            doc! {"$match": {"$or": [
                {"command.comment": comment},
                {"cursor.originatingCommand.comment": comment},
            ]}},
        ];
        let cursor = admin.aggregate(pipeline).await.map_err(refused)?;
        let ops = DriverCursor {
            cursor,
            secret: self.secret.clone(),
        }
        .next_batch(usize::MAX)
        .await?;
        let mut killed = 0;
        for opid in ops.into_iter().filter_map(|op| op.get("opid").cloned()) {
            admin
                .run_command(doc! {"killOp": 1, "op": opid})
                .await
                .map_err(refused)?;
            killed += 1;
        }
        Ok(killed)
    }
}

/// A driver cursor as a [`DocStream`]. Dropping it closes the cursor on the server, without
/// needing a runtime (see the module documentation).
struct DriverCursor {
    cursor: Cursor<Document>,
    secret: Arc<Option<Secret>>,
}

#[async_trait]
impl DocStream for DriverCursor {
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        let mut out = Vec::new();
        while out.len() < max {
            let more = self
                .cursor
                .advance()
                .await
                .map_err(|e| op_error(&e, &self.secret))?;
            if !more {
                break;
            }
            out.push(
                self.cursor
                    .deserialize_current()
                    .map_err(|e| op_error(&e, &self.secret))?,
            );
        }
        Ok(out)
    }
}
