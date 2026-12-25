//! What the editor and the worker need to know about the text of a
//! mongosh-style script.
//!
//! The module is pure: it reads text and does no I/O. Lexing lives in
//! [`lexer`]; the rest of the shell's text handling joins it here, autocomplete
//! included ([`complete`], over the lists of [`methods`] and [`operators`]).
//! [`sql`] recognises the statements written in SQL.

pub mod complete;
pub mod lexer;
pub mod methods;
pub mod operators;
#[cfg(test)]
mod script_tests;
pub mod shell;
pub mod split;
pub mod sql;
pub mod starts;
pub mod uri;

pub use lexer::{tokenize, tokenize_from, LexState};
pub use shell::{parse, ShellCommand};
pub use split::{classify, rewrite_declarations, split_statements, statement_at, Rewritten};
pub use starts::StatementStarts;
