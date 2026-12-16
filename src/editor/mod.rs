//! Text editor core: the rope-backed [`Buffer`] with selection and undo,
//! the standard keymap and mouse, the vim engine, the highlighted view widget and
//! find/replace.

pub mod buffer;
pub mod completion;
pub mod editorconfig;
pub mod find;
pub mod keymap;
pub mod mouse;
pub mod search;
pub mod snippet;
pub mod tokens;
pub mod view;
pub mod vim;

pub use buffer::{Buffer, Changed, Gravity, MarkId, Motion, Pos};
pub use find::{FindField, FindOption, FindOutcome, FindState};
pub use keymap::{handle_key, paste, KeyOutcome};
pub use snippet::{SessionStep, SnippetSession};
pub use tokens::TokenCache;
pub use view::{EditorGeometry, EditorView, EditorViewState, RunMark};
