//! SQL autocompletion core: pure functions with no UI and no I/O.
//!
//! [`analyze`] reads the statement under the cursor and reports what kind of
//! name fits there, the typed prefix and the tables, CTEs and aliases in
//! scope. [`joins`] suggests JOIN clauses and `ON` conditions from foreign
//! keys, with aliases from [`alias`] and names quoted by [`dialect`].

pub mod alias;
pub mod context;
pub mod dialect;
pub mod joins;

pub use context::{
    analyze, Clause, Context, ContextKind, Cte, DerivedColumn, Prefix, Scope, ScopeTable, Source,
    TableRef,
};
