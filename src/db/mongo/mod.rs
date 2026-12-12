//! MongoDB support.
//!
//! The pieces are added task by task: [`convert`] turns BSON documents into grid values and
//! columns and writes relaxed Extended JSON; the operation barrier, the backend trait, the
//! embedded JavaScript engine, the session and the official driver glue follow.

pub mod barrier;
pub mod convert;
