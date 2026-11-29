//! Operators over char and line ranges, and the register they fill.

/// What kind of text a [`Register`] holds, which decides how it is pasted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RegisterKind {
    /// Part of a line (or a run across lines): pasted at the cursor.
    #[default]
    Char,
    /// Whole lines, ending in `\n`: pasted above or below the line.
    Line,
    /// A visual block, its lines joined by `\n`: pasted as a block.
    Block,
}

/// The single (unnamed) register: the text of the last yank, delete or
/// change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Register {
    /// The text.
    pub text: String,
    /// How it was taken.
    pub kind: RegisterKind,
}
