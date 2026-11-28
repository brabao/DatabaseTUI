//! Text editor core: the rope-backed [`Buffer`] with selection and undo.

pub mod buffer;

pub use buffer::{Buffer, Motion, Pos};
