//! MongoDB support.
//!
//! [`convert`] turns BSON documents into grid values and columns and writes relaxed Extended
//! JSON; [`barrier`] classifies operations; [`backend`] is the trait the engine and the
//! session use for all I/O; [`engine`] is the embedded JavaScript engine that runs a
//! session's statements; [`session`] is the [`Session`] over it, which
//! [`MongoDriver`] opens. The official driver behind the backend follows.

pub mod backend;
pub mod barrier;
pub mod convert;
pub mod engine;
pub mod session;

use std::sync::Arc;

use async_trait::async_trait;

use self::backend::MongoBackend;
use self::session::MongoSession;
use crate::db::types::DriverKind;
use crate::db::{ConnectTarget, DbError, Driver, Session};

/// The MongoDB driver: opens a [`MongoSession`] over a [`MongoBackend`].
#[derive(Default)]
pub struct MongoDriver {
    /// The backend every session uses; `None` is the official driver, which arrives later
    /// in stage 2a (connecting fails until then).
    backend: Option<Arc<dyn MongoBackend>>,
}

impl MongoDriver {
    /// The driver over the official MongoDB client. Until it arrives, `connect` fails with
    /// [`DbError::Unsupported`].
    pub fn new() -> MongoDriver {
        MongoDriver::default()
    }

    /// A driver whose sessions all go to `backend` (the fake document server in tests).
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
        let Some(backend) = &self.backend else {
            return Err(DbError::Unsupported("the MongoDB driver"));
        };
        let version = backend.server_version().await?;
        Ok(Box::new(MongoSession::new(
            backend.clone(),
            target,
            version,
        )))
    }
}
