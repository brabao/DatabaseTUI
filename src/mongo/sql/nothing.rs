//! What the one row of an aggregate says when no document was found.

use super::ast::{Aggregate, Expr, ExprKind, Function, Node, Type};

/// The value of a column over no document at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nothing {
    /// `NULL`: `MAX(a)`, `AVG(a)`.
    Null,
    /// Zero: `COUNT(*)`, and `SUM(a)`, which here is zero too.
    Zero,
}

/// What `column` gives over no document. `None` when it is another value, or when only the
/// server knows it.
pub(super) fn of(column: &Expr) -> Option<Nothing> {
    use Nothing::{Null, Zero};
    let is_null = |e: &Expr| of(e) == Some(Null);
    match &column.kind {
        ExprKind::Null => Some(Null),
        ExprKind::Int(0) => Some(Zero),
        ExprKind::Aggregate(aggregate) => Some(match aggregate {
            Aggregate::CountRows
            | Aggregate::Count(_)
            | Aggregate::CountDistinct(_)
            | Aggregate::Sum(_) => Zero,
            Aggregate::Avg(_) | Aggregate::Min(_) | Aggregate::Max(_) => Null,
        }),
        // These have a value where a part of them is `NULL`.
        ExprKind::Case { .. } | ExprKind::CaseOf { .. } => None,
        ExprKind::Call(Function::Coalesce, args) => {
            let first = args.iter().find(|arg| !is_null(arg));
            first.map_or(Some(Null), of)
        }
        ExprKind::Call(Function::NullIf, args) => match (of(&args[0])?, of(&args[1])) {
            (Zero, Some(Zero)) | (Null, _) => Some(Null),
            (Zero, Some(Null)) => Some(Zero),
            (Zero, None) => None,
        },
        // Any other one is `NULL` when a part of it is.
        _ if Node::Expr(column)
            .children()
            .into_iter()
            .any(|part| matches!(part, Node::Expr(e) if is_null(e))) =>
        {
            Some(Null)
        }
        ExprKind::Neg(e)
        | ExprKind::Cast(e, Type::Int | Type::BigInt | Type::Double | Type::Decimal) => of(e),
        ExprKind::Call(
            Function::Abs | Function::Round | Function::Ceil | Function::Floor,
            args,
        ) => of(&args[0]),
        ExprKind::Add(terms) => {
            let mut terms = terms.iter();
            terms
                .all(|term| of(term.of()) == Some(Zero))
                .then_some(Zero)
        }
        ExprKind::Mul(parts) => {
            let is_zero = |e: &Expr| of(e) == Some(Zero);
            let is_number = |e: &Expr| matches!(e.kind, ExprKind::Int(_) | ExprKind::Double(_));
            let are_known = parts.iter().all(|e| is_zero(e) || is_number(e));
            (are_known && parts.iter().any(is_zero)).then_some(Zero)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mongo::sql::translate;

    #[test]
    fn what_a_column_gives_with_no_documents() {
        use Nothing::{Null, Zero};
        for (column, want) in [
            ("COUNT(*)", Some(Zero)),
            ("COUNT(a)", Some(Zero)),
            ("COUNT(DISTINCT a)", Some(Zero)),
            ("SUM(a)", Some(Zero)),
            ("MIN(a)", Some(Null)),
            ("MAX(a)", Some(Null)),
            ("AVG(a)", Some(Null)),
            ("ROUND(AVG(a), 2)", Some(Null)),
            ("ROUND(SUM(a), 2)", Some(Zero)),
            ("-SUM(a)", Some(Zero)),
            ("CAST(SUM(a) AS DOUBLE)", Some(Zero)),
            ("CAST(SUM(a) AS TEXT)", None),
            ("SUM(a) + COUNT(*)", Some(Zero)),
            ("SUM(a) + 1", None),
            ("MAX(a) - MIN(a)", Some(Null)),
            ("MAX(a) + 1", Some(Null)),
            ("SUM(a) * 100", Some(Zero)),
            ("SUM(a) * AVG(a)", Some(Null)),
            ("SUM(a) / COUNT(*)", None),
            ("LOWER(MAX(a))", Some(Null)),
            ("CONCAT('x', MAX(a))", Some(Null)),
            ("COALESCE(MAX(a), 0)", Some(Zero)),
            ("COALESCE(MAX(a), 7)", None),
            ("COALESCE(SUM(a), 7)", Some(Zero)),
            ("COALESCE(MAX(a), MIN(a))", Some(Null)),
            ("NULLIF(COUNT(*), 0)", Some(Null)),
            ("NULLIF(COUNT(*), 1)", None),
            ("NULLIF(MAX(a), 1)", Some(Null)),
            ("CASE WHEN COUNT(*) = 0 THEN 'x' END", None),
            ("'x'", None),
        ] {
            let sql = format!("SELECT {column} AS c, COUNT(*) AS n FROM t");
            let nothing = translate(&sql)
                .unwrap_or_else(|e| panic!("{sql}: {}", e.message()))
                .nothing;
            let of_column = nothing.iter().find(|(i, _)| *i == 0).map(|(_, n)| *n);
            assert_eq!(of_column, want, "{column}");
            assert_eq!(nothing.last(), Some(&(1, Zero)), "{column}");
        }
        // Without its one row there is nothing to compare.
        for sql in [
            "SELECT a, NULL AS n FROM t",
            "SELECT COUNT(*) FROM t GROUP BY a",
        ] {
            assert_eq!(translate(sql).unwrap().nothing, [], "{sql}");
        }
    }
}
