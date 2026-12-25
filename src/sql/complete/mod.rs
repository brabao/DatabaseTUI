//! SQL autocompletion core: pure functions with no UI and no I/O.
//!
//! [`analyze`] reads the statement under the cursor and reports what kind of
//! name fits there, the typed prefix and the tables, CTEs and aliases in
//! scope. [`complete`] turns that context, the metadata catalog and the
//! snippets into the ranked list of items, with the JOIN clauses and `ON`
//! conditions [`joins`] builds from foreign keys, aliases from [`alias`]
//! and names quoted, keywords and functions listed by [`dialect`].

pub mod alias;
mod candidates;
pub mod context;
pub mod dialect;
pub mod joins;

pub(crate) use candidates::alphabetical;
pub use candidates::{
    complete, path_end, render_insertion, replace_range, sampled_collections, Completion,
    Insertion, Item, ItemKind, KeywordCase, MetaStatus, Request, MAX_ITEMS,
};
pub use context::{
    analyze, Clause, Context, ContextKind, Cte, DerivedColumn, Prefix, Scope, ScopeTable, Source,
    TableRef,
};
