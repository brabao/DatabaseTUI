//! Text editor core: the rope-backed [`Buffer`] with selection and undo,
//! the standard keymap and the highlighted view widget.

pub mod buffer;
pub mod keymap;
pub mod view;

pub use buffer::{Buffer, Motion, Pos};
pub use keymap::{handle_key, paste, KeyOutcome};
pub use view::{EditorView, EditorViewState};
