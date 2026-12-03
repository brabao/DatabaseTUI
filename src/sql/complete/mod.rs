//! SQL autocompletion core: pure functions with no UI and no I/O.
//!
//! [`analyze`] reads the statement under the cursor and reports what kind of
//! name fits there, the typed prefix and the tables, CTEs and aliases in
//! scope.

pub mod context;

pub use context::{
    analyze, Clause, Context, ContextKind, Cte, DerivedColumn, Prefix, Scope, ScopeTable, Source,
    TableRef,
};
