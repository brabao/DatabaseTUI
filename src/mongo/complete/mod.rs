//! Autocomplete of the MongoDB shell: pure functions with no UI and no I/O.
//!
//! [`analyze`] reads the statement under the cursor and reports what fits there (the
//! [`Want`], with a [`Place`] inside the arguments of a call) and the typed prefix;
//! [`complete`] turns that context and the metadata catalog into the ranked list, with the
//! list types of [`crate::sql::complete`]. The names of methods and global functions come
//! from [`super::methods`], the ones of stages and operators from [`super::operators`].

#[cfg(test)]
mod argument_tests;
mod arguments;
mod candidates;
mod context;
mod documents;
#[cfg(test)]
mod tests;

pub use candidates::{brings_quotes, complete, replace_range, Request};
pub use context::{analyze, CollRef, Context, Place, Want, MAX_CHAIN};
