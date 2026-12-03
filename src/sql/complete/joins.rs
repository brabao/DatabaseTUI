//! JOIN clauses and `ON` conditions suggested from foreign keys, in the
//! style of DataGrip: after `FROM orders o JOIN`, the clause
//! `customers c ON c.id = o.customer_id`.
//!
//! Only tables cited at the cursor's query level before the cursor take
//! part: an `ON` cannot reference the tables joined after it.

use std::borrow::Cow;

use crate::db::types::{ForeignKey, TableInfo};
use crate::metadata::Catalog;
use crate::sql::Dialect;

use super::dialect::quote_ident;
use super::{alias, Context, ScopeTable, Source};

/// A JOIN clause or `ON` condition built from a foreign key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinSuggestion {
    /// What the list shows: [`text`](Self::text) with the names as they
    /// are, without quotes.
    pub label: String,
    /// What is inserted, with the names quoted where the dialect needs it.
    pub text: String,
    /// The foreign key's name or, without one, `from_table → to_table`.
    pub detail: String,
}

/// JOIN clauses for the foreign keys between the tables cited at the
/// cursor's query level and any other table, in both directions and for
/// self-references: `X x ON x.c1 = a.c1 AND …`, where `a` is the cited
/// table's alias (or its name), inserted as the statement writes it.
///
/// The last cited table comes first; for each table, its own foreign keys
/// ("from T to X") come before those that reference it ("from X to T"),
/// each in the catalog's order. `X` is qualified with its schema when the
/// search path resolves its name to another table or to none. Its alias
/// avoids the statement's aliases and the names of the tables in scope; a
/// table the statement already names gets a numbered alias (`e2`).
pub fn join_clauses(ctx: &Context, cat: &Catalog, d: Dialect) -> Vec<JoinSuggestion> {
    let b = Builder::new(ctx, cat, d);
    let mut out = Vec::new();
    for c in cited(ctx, cat) {
        let Some(t) = c.table else { continue };
        for fk in cat.fks_from(&t.schema, &t.name) {
            let x = End::to(fk);
            out.extend(b.clause(&x, &c.reference, &fk.from_columns, fk));
        }
        let mut to: Vec<&ForeignKey> = cat.fks_to(&t.schema, &t.name).collect();
        // The index of referencing schemas has no order of its own.
        to.sort_by(|a, b| a.from_schema.cmp(&b.from_schema));
        for fk in to {
            let x = End::from(fk);
            out.extend(b.clause(&x, &c.reference, &fk.to_columns, fk));
        }
    }
    out
}

/// For `JOIN X x ON |`: the conditions of the foreign keys between the
/// table just joined (the last cited before the cursor) and each other
/// table cited before it, last cited first, without the `X x ON` part.
/// For each table, those "from it to `X`" come first, as in
/// [`join_clauses`].
pub fn on_conditions(ctx: &Context, cat: &Catalog, d: Dialect) -> Vec<JoinSuggestion> {
    let cited = cited(ctx, cat);
    let Some((joined, others)) = cited.split_first() else {
        return Vec::new();
    };
    let Some(j) = joined.table else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in others {
        let Some(t) = c.table else { continue };
        // From the other table to the joined one, then the other way.
        let to_joined = cat
            .fks_from(&t.schema, &t.name)
            .filter(|fk| End::to(fk).is(j))
            .map(|fk| (fk, &fk.to_columns, &fk.from_columns));
        let from_joined = cat
            .fks_from(&j.schema, &j.name)
            .filter(|fk| End::to(fk).is(t))
            .map(|fk| (fk, &fk.from_columns, &fk.to_columns));
        for (fk, left, right) in to_joined.chain(from_joined) {
            out.extend(on_condition(
                &joined.reference,
                left,
                &c.reference,
                right,
                fk,
                d,
            ));
        }
    }
    out
}

/// A name in a JOIN clause or `ON` condition: as it is, and how the
/// statement writes it when it comes from the statement (inserted as it
/// is), else quoted for the dialect.
#[derive(Clone, Copy)]
struct Name<'s> {
    name: &'s str,
    written: Option<&'s str>,
}

impl<'s> Name<'s> {
    /// A name the clause makes up (an alias) or takes from the catalog.
    fn new(name: &'s str) -> Self {
        Name {
            name,
            written: None,
        }
    }

    /// `self` for `d` (see [`spelled`]), as the statement writes it if
    /// it does.
    fn spelled(&self, d: Option<Dialect>) -> Cow<'s, str> {
        match (d, self.written) {
            (Some(_), Some(w)) => Cow::Borrowed(w),
            _ => spelled(self.name, d),
        }
    }
}

/// A table cited at the cursor's query level.
struct Cited<'c, 'a> {
    /// What qualifies its columns: its alias or, without one, its name,
    /// with how the statement writes it.
    reference: Name<'c>,
    /// The catalog's table it names; `None` for CTEs, subqueries and names
    /// the catalog does not know.
    table: Option<&'a TableInfo>,
}

/// The tables cited at the cursor's query level before the cursor, last
/// cited first.
fn cited<'c, 'a>(ctx: &'c Context, cat: &Catalog<'a>) -> Vec<Cited<'c, 'a>> {
    let mut tables: Vec<&ScopeTable> = ctx
        .scope
        .tables
        .iter()
        .filter(|t| t.level == 0 && t.offset < ctx.prefix.start)
        .collect();
    tables.sort_by_key(|t| std::cmp::Reverse(t.offset));
    tables
        .into_iter()
        .map(|t| Cited {
            reference: Name {
                name: t.alias.as_deref().unwrap_or_else(|| source_name(&t.source)),
                written: (!t.written.is_empty()).then_some(t.written.as_str()),
            },
            table: resolve(t, cat),
        })
        .collect()
}

/// The name a scope table is cited by (empty for a subquery).
fn source_name(source: &Source) -> &str {
    match source {
        Source::Table(r) => &r.name,
        Source::Cte(name) => name,
        Source::Subquery(_) => "",
    }
}

/// The catalog's table `t` names, if it names one.
fn resolve<'a>(t: &ScopeTable, cat: &Catalog<'a>) -> Option<&'a TableInfo> {
    match &t.source {
        Source::Table(r) => cat.resolve_table(r.schema.as_deref(), &r.name),
        Source::Cte(_) | Source::Subquery(_) => None,
    }
}

/// One end of a foreign key: a table and its columns.
struct End<'a> {
    schema: &'a str,
    table: &'a str,
    columns: &'a [String],
}

impl<'a> End<'a> {
    /// The referencing end of `fk`.
    fn from(fk: &'a ForeignKey) -> Self {
        End {
            schema: &fk.from_schema,
            table: &fk.from_table,
            columns: &fk.from_columns,
        }
    }

    /// The referenced end of `fk`.
    fn to(fk: &'a ForeignKey) -> Self {
        End {
            schema: &fk.to_schema,
            table: &fk.to_table,
            columns: &fk.to_columns,
        }
    }

    /// Whether this end is the table `t`.
    fn is(&self, t: &TableInfo) -> bool {
        self.schema == t.schema && self.table == t.name
    }
}

/// What every JOIN clause of one statement shares.
struct Builder<'c, 'a> {
    cat: &'c Catalog<'a>,
    d: Dialect,
    /// The aliases and table names of the scope, which new aliases avoid.
    taken: Vec<&'c str>,
    /// The catalog's tables the scope names, at any level.
    named: Vec<&'a TableInfo>,
}

impl<'c, 'a> Builder<'c, 'a> {
    fn new(ctx: &'c Context, cat: &'c Catalog<'a>, d: Dialect) -> Self {
        let tables = &ctx.scope.tables;
        let taken = tables
            .iter()
            .flat_map(|t| [t.alias.as_deref(), Some(source_name(&t.source))])
            .flatten()
            .filter(|name| !name.is_empty())
            .collect();
        let named = tables.iter().filter_map(|t| resolve(t, cat)).collect();
        Builder {
            cat,
            d,
            taken,
            named,
        }
    }

    /// `X x ON x.c1 = a.c1 AND …` for the table `x` of `fk`, joined to the
    /// cited table `reference` by its columns `columns`.
    fn clause(
        &self,
        x: &End,
        reference: &Name,
        columns: &[String],
        fk: &ForeignKey,
    ) -> Option<JoinSuggestion> {
        let alias = if self.named.iter().any(|t| x.is(t)) {
            alias::generate_numbered(x.table, &self.taken, self.d)
        } else {
            alias::generate(x.table, &self.taken, self.d)
        };
        let qualify = self
            .cat
            .resolve_table(None, x.table)
            .is_none_or(|t| !x.is(t));
        let spell = |d: Option<Dialect>| {
            let cond = condition(&Name::new(&alias), x.columns, reference, columns, d)?;
            let table = spelled(x.table, d);
            let alias = spelled(&alias, d);
            Some(if qualify {
                let schema = spelled(x.schema, d);
                format!("{schema}.{table} {alias} ON {cond}")
            } else {
                format!("{table} {alias} ON {cond}")
            })
        };
        Some(JoinSuggestion {
            label: spell(None)?,
            text: spell(Some(self.d))?,
            detail: detail(fk),
        })
    }
}

/// The `ON` condition of `fk` between `left` and `right` (see
/// [`condition`]) as a suggestion.
fn on_condition(
    left: &Name,
    left_columns: &[String],
    right: &Name,
    right_columns: &[String],
    fk: &ForeignKey,
    d: Dialect,
) -> Option<JoinSuggestion> {
    Some(JoinSuggestion {
        label: condition(left, left_columns, right, right_columns, None)?,
        text: condition(left, left_columns, right, right_columns, Some(d))?,
        detail: detail(fk),
    })
}

/// `left.l1 = right.r1 AND left.l2 = right.r2 …`, spelled for `d` (as is
/// with `None`); `None` when there are no columns or the two sides have
/// different numbers of them (a malformed foreign key).
fn condition(
    left: &Name,
    left_columns: &[String],
    right: &Name,
    right_columns: &[String],
    d: Option<Dialect>,
) -> Option<String> {
    if left_columns.len() != right_columns.len() {
        return None;
    }
    let (left, right) = (left.spelled(d), right.spelled(d));
    let terms: Vec<String> = left_columns
        .iter()
        .zip(right_columns)
        .map(|(l, r)| {
            let (l, r) = (spelled(l, d), spelled(r, d));
            format!("{left}.{l} = {right}.{r}")
        })
        .collect();
    (!terms.is_empty()).then(|| terms.join(" AND "))
}

/// `name` quoted for `d` where needed, or as is with `None`.
fn spelled(name: &str, d: Option<Dialect>) -> Cow<'_, str> {
    match d {
        Some(d) => quote_ident(name, d),
        None => Cow::Borrowed(name),
    }
}

/// The foreign key's name or, without one, `from_table → to_table`.
fn detail(fk: &ForeignKey) -> String {
    fk.name
        .clone()
        .unwrap_or_else(|| format!("{} → {}", fk.from_table, fk.to_table))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::{ForeignKey, TableInfo, TableType};
    use crate::db::worker::MetadataResponse;
    use crate::metadata::{MetaKey, MetadataCache};
    use crate::sql::complete::analyze;

    const PUBLIC: &[&str] = &["public"];

    /// A cache with `tables` (`schema.name`) and `fks`, loaded through
    /// [`MetadataCache::apply`] like the worker's answers.
    fn cache(tables: &[&str], fks: &[ForeignKey]) -> (MetadataCache, MetaKey) {
        let key = MetaKey::new("c", Some("db"));
        let mut c = MetadataCache::default();
        let mut schemas: Vec<&str> = tables
            .iter()
            .filter_map(|t| t.split_once('.').map(|(s, _)| s))
            .chain(fks.iter().map(|f| f.from_schema.as_str()))
            .collect();
        schemas.sort_unstable();
        schemas.dedup();
        for schema in schemas {
            let infos = tables
                .iter()
                .filter_map(|t| t.split_once('.'))
                .filter(|(s, _)| *s == schema)
                .map(|(s, n)| TableInfo {
                    schema: s.into(),
                    name: n.into(),
                    kind: TableType::Table,
                    partition_of: None,
                })
                .collect();
            let own = fks
                .iter()
                .filter(|f| f.from_schema == schema)
                .cloned()
                .collect();
            assert!(c.apply(
                &key,
                0,
                MetadataResponse::Tables {
                    schema: schema.into(),
                    tables: infos,
                }
            ));
            assert!(c.apply(
                &key,
                0,
                MetadataResponse::ForeignKeys {
                    schema: schema.into(),
                    fks: own,
                }
            ));
        }
        (c, key)
    }

    /// A foreign key from `from` (`schema.table`) columns to `to` columns.
    fn fk(
        name: Option<&str>,
        from: &str,
        from_cols: &[&str],
        to: &str,
        to_cols: &[&str],
    ) -> ForeignKey {
        let split = |t: &str| {
            let (s, n) = t.split_once('.').expect("schema.table");
            (s.to_string(), n.to_string())
        };
        let (from_schema, from_table) = split(from);
        let (to_schema, to_table) = split(to);
        let cols = |c: &[&str]| c.iter().map(|c| c.to_string()).collect();
        ForeignKey {
            name: name.map(str::to_string),
            from_schema,
            from_table,
            from_columns: cols(from_cols),
            to_schema,
            to_table,
            to_columns: cols(to_cols),
        }
    }

    /// Analyzes `src`, where `|` marks the cursor.
    fn ctx(src: &str, d: Dialect) -> Context {
        let cursor = src.find('|').expect("test SQL marks the cursor with |");
        let sql = format!("{}{}", &src[..cursor], &src[cursor + 1..]);
        analyze(&sql, cursor, d)
    }

    fn texts(s: &[JoinSuggestion]) -> Vec<&str> {
        s.iter().map(|s| s.text.as_str()).collect()
    }

    fn clauses(src: &str, c: &MetadataCache, k: &MetaKey, path: &[&str]) -> Vec<JoinSuggestion> {
        let path: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        let cat = Catalog::new(c, k, Some(&path));
        join_clauses(&ctx(src, Dialect::Postgres), &cat, Dialect::Postgres)
    }

    fn conditions(src: &str, c: &MetadataCache, k: &MetaKey) -> Vec<JoinSuggestion> {
        let path = vec!["public".to_string()];
        let cat = Catalog::new(c, k, Some(&path));
        on_conditions(&ctx(src, Dialect::Postgres), &cat, Dialect::Postgres)
    }

    fn orders_customers() -> (MetadataCache, MetaKey) {
        cache(
            &["public.orders", "public.customers"],
            &[fk(
                Some("orders_customer_id_fkey"),
                "public.orders",
                &["customer_id"],
                "public.customers",
                &["id"],
            )],
        )
    }

    #[test]
    fn both_directions() {
        let (c, k) = orders_customers();
        let s = clauses("SELECT * FROM orders o JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["customers c ON c.id = o.customer_id"]);
        assert_eq!(s[0].label, s[0].text);
        assert_eq!(s[0].detail, "orders_customer_id_fkey");

        let s = clauses("SELECT * FROM customers c LEFT JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["orders o ON o.customer_id = c.id"]);

        // Without an alias, the table's name qualifies its columns.
        let s = clauses("SELECT * FROM orders JOIN cu|", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["customers c ON c.id = orders.customer_id"]);
    }

    #[test]
    fn composite_and_self_reference() {
        let (c, k) = cache(
            &["public.t", "public.x"],
            &[fk(None, "public.x", &["a", "b"], "public.t", &["a", "b"])],
        );
        let s = clauses("SELECT * FROM t JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["x x ON x.a = t.a AND x.b = t.b"]);
        assert_eq!(s[0].detail, "x → t");

        let (c, k) = cache(
            &["public.employees"],
            &[fk(
                Some("employees_manager_fk"),
                "public.employees",
                &["manager_id"],
                "public.employees",
                &["id"],
            )],
        );
        let s = clauses("SELECT * FROM employees e JOIN |", &c, &k, PUBLIC);
        assert_eq!(
            texts(&s),
            [
                "employees e2 ON e2.id = e.manager_id",
                "employees e2 ON e2.manager_id = e.id",
            ]
        );
    }

    #[test]
    fn last_cited_first() {
        let (c, k) = cache(
            &["public.a", "public.b", "public.c", "public.d"],
            &[
                fk(None, "public.b", &["a_id"], "public.a", &["id"]),
                fk(None, "public.b", &["c_id"], "public.c", &["id"]),
                fk(None, "public.a", &["d_id"], "public.d", &["id"]),
            ],
        );
        let s = clauses(
            "SELECT * FROM a JOIN b ON a.id = b.a_id JOIN |",
            &c,
            &k,
            PUBLIC,
        );
        assert_eq!(
            texts(&s),
            [
                "a a2 ON a2.id = b.a_id",
                "c c ON c.id = b.c_id",
                "d d ON d.id = a.d_id",
                "b b2 ON b2.a_id = a.id",
            ]
        );
        // Tables cited after the cursor cannot be referenced by its ON.
        let s = clauses("SELECT * FROM a JOIN | JOIN b ON true", &c, &k, PUBLIC);
        assert_eq!(
            texts(&s),
            ["d d ON d.id = a.d_id", "b b2 ON b2.a_id = a.id"]
        );
    }

    #[test]
    fn cross_schema_is_qualified() {
        let fks = [fk(
            None,
            "public.orders",
            &["invoice_id"],
            "billing.invoices",
            &["id"],
        )];
        let (c, k) = cache(&["public.orders", "billing.invoices"], &fks);
        let s = clauses("SELECT * FROM orders o JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["billing.invoices i ON i.id = o.invoice_id"]);
        let s = clauses(
            "SELECT * FROM orders o JOIN |",
            &c,
            &k,
            &["public", "billing"],
        );
        assert_eq!(texts(&s), ["invoices i ON i.id = o.invoice_id"]);
        // A table of the same name earlier on the search path shadows it.
        let (c, k) = cache(
            &["public.orders", "public.invoices", "billing.invoices"],
            &fks,
        );
        let s = clauses(
            "SELECT * FROM orders o JOIN |",
            &c,
            &k,
            &["public", "billing"],
        );
        assert_eq!(texts(&s), ["billing.invoices i ON i.id = o.invoice_id"]);
        // The other direction, from the schema-qualified reference.
        let s = clauses("SELECT * FROM billing.invoices JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["orders o ON o.invoice_id = invoices.id"]);
    }

    #[test]
    fn names_are_quoted() {
        let (c, k) = cache(
            &["public.orders", "public.Pedido"],
            &[fk(
                Some("pedido_fk"),
                "public.orders",
                &["pedidoId"],
                "public.Pedido",
                &["id"],
            )],
        );
        let s = clauses("SELECT * FROM orders \"Order\" JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["\"Pedido\" p ON p.id = \"Order\".\"pedidoId\""]);
        assert_eq!(s[0].label, "Pedido p ON p.id = Order.pedidoId");

        let path = vec!["public".to_string()];
        let cat = Catalog::new(&c, &k, Some(&path));
        let s = join_clauses(
            &ctx("SELECT * FROM orders o JOIN |", Dialect::Mysql),
            &cat,
            Dialect::Mysql,
        );
        assert_eq!(texts(&s), ["Pedido p ON p.id = o.pedidoId"]);
    }

    #[test]
    fn aliases_avoid_the_statement() {
        let (c, k) = orders_customers();
        // `c` is taken by another table and `customers` is in scope.
        let s = clauses(
            "SELECT * FROM orders o, categories c JOIN |",
            &c,
            &k,
            PUBLIC,
        );
        assert_eq!(texts(&s), ["customers cu ON cu.id = o.customer_id"]);
    }

    #[test]
    fn on_conditions_after_on() {
        let (c, k) = orders_customers();
        let s = conditions("SELECT * FROM orders o JOIN customers c ON |", &c, &k);
        assert_eq!(texts(&s), ["c.id = o.customer_id"]);
        assert_eq!(s[0].detail, "orders_customer_id_fkey");
        let s = conditions("SELECT * FROM customers c JOIN orders o ON |", &c, &k);
        assert_eq!(texts(&s), ["o.customer_id = c.id"]);
        // Only the conditions of the table just joined.
        let s = conditions("SELECT * FROM orders o JOIN orders o2 ON |", &c, &k);
        assert!(s.is_empty());

        let (c, k) = cache(
            &["public.a", "public.b", "public.c"],
            &[
                fk(None, "public.b", &["a_id"], "public.a", &["id"]),
                fk(None, "public.c", &["b_id"], "public.b", &["id"]),
                fk(None, "public.b", &["c_id"], "public.c", &["id"]),
                fk(None, "public.c", &["x", "y"], "public.a", &["x", "y"]),
            ],
        );
        let s = conditions(
            "SELECT * FROM a JOIN b ON b.a_id = a.id JOIN c ON | JOIN d ON true",
            &c,
            &k,
        );
        assert_eq!(
            texts(&s),
            ["c.id = b.c_id", "c.b_id = b.id", "c.x = a.x AND c.y = a.y",]
        );
        // A self-join offers both directions of the foreign key.
        let (c, k) = cache(
            &["public.employees"],
            &[fk(
                None,
                "public.employees",
                &["manager_id"],
                "public.employees",
                &["id"],
            )],
        );
        let s = conditions("SELECT * FROM employees e JOIN employees m ON |", &c, &k);
        assert_eq!(texts(&s), ["m.id = e.manager_id", "m.manager_id = e.id"]);
    }

    #[test]
    fn malformed_foreign_keys_are_skipped() {
        // Two referencing columns for one referenced column: no suggestion
        // rather than a condition cut to the first pair.
        let (c, k) = cache(
            &["public.orders", "public.customers"],
            &[
                fk(
                    None,
                    "public.orders",
                    &["customer_id", "region"],
                    "public.customers",
                    &["id"],
                ),
                fk(
                    Some("ok"),
                    "public.orders",
                    &["customer_id"],
                    "public.customers",
                    &["id"],
                ),
            ],
        );
        let s = clauses("SELECT * FROM orders o JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["customers c ON c.id = o.customer_id"]);
        let s = clauses("SELECT * FROM customers c JOIN |", &c, &k, PUBLIC);
        assert_eq!(texts(&s), ["orders o ON o.customer_id = c.id"]);
        let s = conditions("SELECT * FROM orders o JOIN customers c ON |", &c, &k);
        assert_eq!(texts(&s), ["c.id = o.customer_id"]);
    }
}
