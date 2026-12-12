//! MongoDB support.
//!
//! The pieces are added task by task: [`convert`] turns BSON documents into grid values and
//! columns and writes relaxed Extended JSON; [`barrier`] classifies operations; [`backend`] is the
//! trait the engine and the session use for all I/O; [`engine`] is the embedded JavaScript
//! engine that runs a session's statements. The session and the official driver glue follow.

pub mod backend;
pub mod barrier;
pub mod convert;
pub mod engine;
