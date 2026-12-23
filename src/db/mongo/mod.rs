//! MongoDB support.
//!
//! [`convert`] turns BSON documents into grid values and columns and writes relaxed Extended
//! JSON; [`barrier`] classifies operations; [`backend`] is the trait the engine and the
//! session use for all I/O, and [`writes`] the operations it sends that change the server;
//! [`tx`] decides which operations run in a transaction;
//! [`engine`] is the embedded JavaScript engine that runs a session's statements;
//! [`session`] is the [`Session`] over it, which [`MongoDriver`] opens; [`structure`]
//! infers a collection's fields from sampled documents and reads its indexes.
//! The official driver is the production backend: `client` wraps it and `connect` builds its
//! options (TLS, credentials, the SSH tunnel's SOCKS5 front).

pub mod backend;
pub mod barrier;
mod client;
mod connect;
pub mod convert;
pub mod engine;
mod outcome;
pub mod session;
pub mod structure;
pub mod tx;
pub mod writes;

use std::sync::Arc;

use async_trait::async_trait;

use self::backend::MongoBackend;
use self::session::MongoSession;
use crate::db::types::DriverKind;
use crate::db::{ConnectTarget, DbError, Driver, Session};

/// The database `db` starts on when the connection names none, as in mongosh.
pub const DEFAULT_DATABASE: &str = "test";

/// The MongoDB driver: opens a [`MongoSession`] over a [`MongoBackend`].
#[derive(Default)]
pub struct MongoDriver {
    /// The backend every session uses; `None` connects each session with the official
    /// driver.
    backend: Option<Arc<dyn MongoBackend>>,
}

impl MongoDriver {
    /// The driver over the official MongoDB client: each session gets its own client.
    pub fn new() -> MongoDriver {
        MongoDriver::default()
    }

    /// A driver whose sessions all go to `backend` (the fake document server in tests).
    #[cfg(any(test, feature = "testing"))]
    pub fn with_backend(backend: Arc<dyn MongoBackend>) -> MongoDriver {
        MongoDriver {
            backend: Some(backend),
        }
    }
}

#[async_trait]
impl Driver for MongoDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Mongodb
    }

    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
        let backend: Arc<dyn MongoBackend> = match &self.backend {
            Some(backend) => backend.clone(),
            None => Arc::new(connect::open(target).await?),
        };
        let version = backend.server_version().await?;
        Ok(Box::new(MongoSession::new(backend, target, version)))
    }
}
