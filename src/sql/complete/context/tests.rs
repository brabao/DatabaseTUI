//! Table tests of the completion context: SQL with `|` as the cursor.

use super::*;

const ALL: [Dialect; 4] = [
    Dialect::Generic,
    Dialect::Postgres,
    Dialect::Mysql,
    Dialect::Sqlite,
];

/// Analyzes `src`, where `|` marks the cursor.
fn ctx(src: &str, d: Dialect) -> Context {
    let (sql, cursor) = strip(src);
    analyze(&sql, cursor, d)
}

fn strip(src: &str) -> (String, usize) {
    let cursor = src.find('|').expect("test SQL marks the cursor with |");
    (format!("{}{}", &src[..cursor], &src[cursor + 1..]), cursor)
}

/// Byte offset of `needle` in `src` without the cursor mark.
fn at(src: &str, needle: &str) -> usize {
    strip(src).0.find(needle).expect("needle in test SQL")
}

fn table(schema: Option<&str>, name: &str) -> Source {
    Source::Table(TableRef {
        schema: schema.map(str::to_string),
        name: name.to_string(),
    })
}

fn named(cols: &[&str]) -> Vec<DerivedColumn> {
    cols.iter()
        .map(|c| DerivedColumn::Named(c.to_string()))
        .collect()
}

/// A scope table whose reference is written as it is named (no quotes).
fn st(source: Source, alias: Option<&str>, level: usize, offset: usize) -> ScopeTable {
    let written = alias.map(str::to_string).unwrap_or_else(|| match &source {
        Source::Table(r) => r.name.clone(),
        Source::Cte(name) => name.clone(),
        Source::Subquery(_) => String::new(),
    });
    ScopeTable {
        source,
        alias: alias.map(str::to_string),
        level,
        offset,
        written,
    }
}

fn tname(schema: Option<&str>, after_join: bool) -> ContextKind {
    ContextKind::TableName {
        schema: schema.map(str::to_string),
        after_join,
    }
}

fn expr(clause: Clause) -> ContextKind {
    ContextKind::Expression {
        after_on: false,
        clause,
    }
}

/// Sources of the scope's tables with their levels.
fn levels(c: &Context) -> Vec<(Source, usize)> {
    c.scope
        .tables
        .iter()
        .map(|t| (t.source.clone(), t.level))
        .collect()
}

#[test]
fn table_positions() {
    for d in ALL {
        for src in [
            "SELECT * FROM |",
            "UPDATE |",
            "INSERT INTO |",
            "SELECT * FROM a, |",
            "SELECT * FROM a JOIN b ON a.id = b.id, |",
            "TRUNCATE TABLE |",
            "TRUNCATE |",
            "DESCRIBE |",
            "DESC |",
            "TABLE |",
            "DELETE FROM |",
            "DROP TABLE IF EXISTS |",
        ] {
            assert_eq!(ctx(src, d).kind, tname(None, false), "{src} ({d:?})");
        }
        assert_eq!(ctx("SELECT * FROM a JOIN |", d).kind, tname(None, true));
        assert_eq!(
            ctx("SELECT * FROM a CROSS JOIN |", d).kind,
            tname(None, true)
        );
        let c = ctx("SELECT * FROM a LEFT OUTER JOIN app.|", d);
        assert_eq!(c.kind, tname(Some("app"), true));
        assert_eq!(c.prefix.qualifier, vec!["app".to_string()]);

        let c = ctx("SELECT * FROM ord|", d);
        assert_eq!(c.kind, tname(None, false));
        assert_eq!(c.prefix.text, "ord");
        assert_eq!((c.prefix.start, c.prefix.word_end), (14, 17));
        // The name being typed is not a reference yet.
        assert!(c.scope.tables.is_empty(), "{:?}", c.scope);
    }
}

#[test]
fn column_of_alias() {
    for d in ALL {
        let src = "SELECT o.| FROM orders o";
        let c = ctx(src, d);
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["o".into()]
            }
        );
        assert_eq!(
            c.prefix,
            Prefix {
                text: String::new(),
                quote: None,
                start: 9,
                word_end: 9,
                closed: false,
                qualifier: vec!["o".into()],
            }
        );
        assert_eq!(
            c.scope.tables,
            vec![st(table(None, "orders"), Some("o"), 0, at(src, "orders"))]
        );

        let c = ctx("SELECT o.na|me FROM orders o", d);
        assert_eq!(c.prefix.text, "na");
        assert_eq!((c.prefix.start, c.prefix.word_end), (9, 13));
        assert_eq!(c.prefix.qualifier, vec!["o".to_string()]);

        let src = "SELECT app.orders.| FROM app.orders";
        let c = ctx(src, d);
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["app".into(), "orders".into()]
            }
        );
        assert_eq!(
            c.scope.tables,
            vec![st(
                table(Some("app"), "orders"),
                None,
                0,
                at(src, "FROM app") + 5
            )]
        );
    }
    let c = ctx("SELECT \"O\".| FROM orders AS \"O\"", Dialect::Postgres);
    assert_eq!(
        c.kind,
        ContextKind::ColumnOf {
            qualifier: vec!["O".into()]
        }
    );
    assert_eq!(c.scope.tables[0].alias.as_deref(), Some("O"));
}

#[test]
fn from_after_cursor_is_in_scope() {
    for d in ALL {
        let src = "SELECT | FROM orders o JOIN customers AS c ON c.id = o.customer_id WHERE 1 = 1";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::Select));
        assert_eq!(
            c.scope.tables,
            vec![
                st(table(None, "orders"), Some("o"), 0, at(src, "orders")),
                st(table(None, "customers"), Some("c"), 0, at(src, "customers")),
            ]
        );
    }
}

#[test]
fn subquery_levels() {
    for d in ALL {
        let c = ctx("SELECT * FROM a WHERE x IN (SELECT | FROM b)", d);
        assert_eq!(c.kind, expr(Clause::Select));
        assert_eq!(
            levels(&c),
            vec![(table(None, "b"), 0), (table(None, "a"), 1)]
        );

        let src = "SELECT s.| FROM (SELECT id, name AS n, b.* FROM b) AS s JOIN c ON true";
        let c = ctx(src, d);
        assert_eq!(
            c.scope.tables,
            vec![
                st(
                    Source::Subquery(vec![
                        DerivedColumn::Named("id".into()),
                        DerivedColumn::Named("n".into()),
                        DerivedColumn::Star(Some("b".into())),
                    ]),
                    Some("s"),
                    0,
                    at(src, "(SELECT"),
                ),
                st(table(None, "c"), None, 0, at(src, "c ON")),
            ]
        );

        // A subquery's alias column list wins over its SELECT list.
        let c = ctx("SELECT | FROM (SELECT 1, 2) s(a, b)", d);
        assert_eq!(
            c.scope.tables[0].source,
            Source::Subquery(named(&["a", "b"]))
        );

        // Correlated subqueries see the enclosing levels.
        let c = ctx(
            "SELECT * FROM a WHERE x IN (SELECT y FROM b WHERE z IN (SELECT | FROM c))",
            d,
        );
        assert_eq!(
            levels(&c),
            vec![
                (table(None, "c"), 0),
                (table(None, "b"), 1),
                (table(None, "a"), 2)
            ]
        );
        let c = ctx(
            "SELECT * FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = |)",
            d,
        );
        assert_eq!(c.kind, expr(Clause::Where));
        assert_eq!(
            levels(&c),
            vec![(table(None, "b"), 0), (table(None, "a"), 1)]
        );

        // A derived table does not see its siblings; a LATERAL one does.
        let c = ctx("SELECT * FROM a, (SELECT | FROM b) s", d);
        assert_eq!(levels(&c), vec![(table(None, "b"), 0)]);
        let c = ctx("SELECT * FROM a, LATERAL (SELECT | FROM b) s", d);
        assert!(levels(&c).contains(&(table(None, "a"), 1)), "{:?}", c.scope);

        // Function and list parentheses do not open a level.
        let c = ctx("SELECT count(|) FROM t WHERE x IN (1, 2)", d);
        assert_eq!(c.kind, expr(Clause::FunctionArgs));
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
        let c = ctx("SELECT * FROM t WHERE x IN (1, |)", d);
        assert_eq!(c.kind, expr(Clause::Where));
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
    }
}

#[test]
fn union_branches_have_their_own_tables() {
    for d in ALL {
        let c = ctx("SELECT a FROM t1 UNION ALL SELECT | FROM t2", d);
        assert_eq!(levels(&c), vec![(table(None, "t2"), 0)]);
        let c = ctx("SELECT | FROM t1 UNION SELECT b FROM t2", d);
        assert_eq!(levels(&c), vec![(table(None, "t1"), 0)]);
    }
}

#[test]
fn cte_columns() {
    for d in ALL {
        let c = ctx(
            "WITH x AS (SELECT o.id, total AS t, count(*) FROM o) SELECT x.| FROM x",
            d,
        );
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["x".into()]
            }
        );
        assert_eq!(
            c.scope.ctes,
            vec![Cte {
                name: "x".into(),
                columns: named(&["id", "t"]),
            }]
        );
        assert_eq!(levels(&c), vec![(Source::Cte("x".into()), 0)]);

        // An explicit column list wins.
        let c = ctx("WITH RECURSIVE x(a, b) AS (SELECT 1, 2) SELECT | FROM x", d);
        assert_eq!(c.scope.ctes[0].columns, named(&["a", "b"]));

        // A CTE citing an earlier CTE.
        let c = ctx(
            "WITH a AS (SELECT id FROM o), b AS MATERIALIZED (SELECT a.id, a.* FROM a) \
             SELECT | FROM b",
            d,
        );
        assert_eq!(
            c.scope.ctes,
            vec![
                Cte {
                    name: "a".into(),
                    columns: named(&["id"]),
                },
                Cte {
                    name: "b".into(),
                    columns: vec![
                        DerivedColumn::Named("id".into()),
                        DerivedColumn::Star(Some("a".into())),
                    ],
                },
            ]
        );
        assert_eq!(levels(&c), vec![(Source::Cte("b".into()), 0)]);

        // Inside a CTE body: the earlier CTE resolves, the main query's
        // tables are not visible, and later CTEs are not either.
        let c = ctx(
            "WITH a AS (SELECT id FROM o), b AS (SELECT | FROM a), z AS (SELECT 1) \
             SELECT * FROM b, t",
            d,
        );
        assert_eq!(levels(&c), vec![(Source::Cte("a".into()), 0)]);
        let names: Vec<&str> = c.scope.ctes.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);

        // The CTE name being typed is not a CTE yet.
        assert_eq!(ctx("WITH ab|", d).kind, ContextKind::None);
        assert!(ctx("WITH ab|", d).scope.ctes.is_empty());
    }
}

#[test]
fn insert_columns() {
    for d in ALL {
        let c = ctx("INSERT INTO app.t (a, |", d);
        assert_eq!(
            c.kind,
            ContextKind::InsertColumns {
                table: TableRef {
                    schema: Some("app".into()),
                    name: "t".into(),
                }
            }
        );
        let c = ctx("INSERT INTO t (|) VALUES (1)", d);
        assert_eq!(
            c.kind,
            ContextKind::InsertColumns {
                table: TableRef {
                    schema: None,
                    name: "t".into(),
                }
            }
        );
        assert_eq!(
            ctx("INSERT INTO t (a, b) VALUES (|", d).kind,
            expr(Clause::Values)
        );
        assert_eq!(ctx("INSERT INTO t |", d).kind, KEYWORD);
        assert_eq!(ctx("INSERT INTO t (a |", d).kind, ContextKind::None);
    }
}

#[test]
fn on_and_clauses() {
    for d in ALL {
        assert_eq!(
            ctx("SELECT * FROM a JOIN b ON |", d).kind,
            ContextKind::Expression {
                after_on: true,
                clause: Clause::On,
            }
        );
        assert_eq!(
            ctx("SELECT * FROM a JOIN b ON a.id = |", d).kind,
            expr(Clause::On)
        );
        assert_eq!(ctx("SELECT * FROM t WHERE |", d).kind, expr(Clause::Where));
        assert_eq!(
            ctx("SELECT * FROM t WHERE a = 1 AND |", d).kind,
            expr(Clause::Where)
        );
        assert_eq!(
            ctx("SELECT * FROM t GROUP BY |", d).kind,
            expr(Clause::GroupBy)
        );
        assert_eq!(
            ctx("SELECT a FROM t GROUP BY a HAVING count(*) > |", d).kind,
            expr(Clause::Having)
        );
        assert_eq!(ctx("UPDATE t SET |", d).kind, expr(Clause::Set));
        assert_eq!(ctx("UPDATE t SET a = 1, |", d).kind, expr(Clause::Set));
        assert_eq!(
            ctx("DELETE FROM t RETURNING |", d).kind,
            expr(Clause::Returning)
        );
        assert_eq!(ctx("SELECT * FROM t LIMIT |", d).kind, expr(Clause::Other));

        let c = ctx("SELECT a AS x, b y, c, count(*) AS n FROM t ORDER BY |", d);
        assert_eq!(c.kind, expr(Clause::OrderBy));
        assert_eq!(c.scope.select_aliases, ["x", "y", "n"]);
        let c = ctx("SELECT a AS x FROM t WHERE |", d);
        assert!(c.scope.select_aliases.is_empty());

        let c = ctx("UPDATE t SET a = | WHERE id = 1", d);
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
    }
}

#[test]
fn keyword_positions() {
    for d in ALL {
        let start = ContextKind::Keyword {
            statement_start: true,
        };
        assert_eq!(ctx("|", d).kind, start);
        assert_eq!(ctx("  /* c */ |", d).kind, start);
        let c = ctx("sel|", d);
        assert_eq!(c.kind, start);
        assert_eq!(c.prefix.text, "sel");

        for src in [
            "SELECT * FROM t |",
            "SELECT * FROM t x |",
            "SELECT * FROM t AS x |",
            "SELECT * FROM t wh|",
            "SELECT * FROM a LEFT |",
            "SELECT * FROM t WHERE a = 1 |",
            "SELECT * FROM t GROUP |",
            "SELECT a, b |",
            "SELECT * |",
            "SELECT 1 UNION |",
            "SELECT * FROM t WHERE a IN (1, 2) |",
            "UPDATE t |",
            "DELETE |",
            "SELECT * FROM (|",
        ] {
            assert_eq!(ctx(src, d).kind, KEYWORD, "{src} ({d:?})");
        }
    }
}

#[test]
fn nothing_in_strings_comments_numbers() {
    for d in ALL {
        for src in [
            "SELECT 'abc|'",
            "SELECT 'abc|",
            "SELECT 1 -- x|",
            "SELECT /* | */ 1",
            "SELECT /* x|",
            "SELECT 12|",
            "SELECT 1.5|",
            "SELECT a AS |",
            "SELECT * FROM t AS |",
            "SELECT CAST(a AS |",
            "WITH |",
            "WITH x(|",
        ] {
            assert_eq!(ctx(src, d).kind, ContextKind::None, "{src} ({d:?})");
        }
        // After a closed string or comment the context resumes.
        assert_eq!(ctx("SELECT 'abc'|", d).kind, KEYWORD);
        assert_eq!(ctx("SELECT /* c */|", d).kind, expr(Clause::Select));
    }
    for src in [
        "SELECT $$ a| $$",
        "SELECT $$ a|",
        "SELECT $t$ a|$t$",
        "SELECT E'a\\'|'",
    ] {
        assert_eq!(ctx(src, Dialect::Postgres).kind, ContextKind::None, "{src}");
    }
    assert_eq!(ctx("SELECT 1 # x|", Dialect::Mysql).kind, ContextKind::None);
    assert_eq!(
        ctx("SELECT 'a\\'|'", Dialect::Mysql).kind,
        ContextKind::None
    );
    assert_eq!(
        ctx("SELECT /* a /* b */ |", Dialect::Postgres).kind,
        ContextKind::None
    );
}

#[test]
fn quoted_prefix() {
    let c = ctx("SELECT \"Ped|", Dialect::Postgres);
    assert_eq!(c.kind, expr(Clause::Select));
    assert_eq!(
        c.prefix,
        Prefix {
            text: "Ped".into(),
            quote: Some('"'),
            start: 7,
            word_end: 11,
            closed: false,
            qualifier: Vec::new(),
        }
    );
    let c = ctx("SELECT * FROM `ord|", Dialect::Mysql);
    assert_eq!(c.kind, tname(None, false));
    assert_eq!(c.prefix.quote, Some('`'));
    assert_eq!(c.prefix.text, "ord");

    let c = ctx("SELECT cust|omer_id FROM t", Dialect::Postgres);
    assert_eq!(c.prefix.text, "cust");
    assert_eq!((c.prefix.start, c.prefix.word_end), (7, 18));

    // An open quote does not swallow the rest of the statement.
    let c = ctx("SELECT \"Ped| FROM t", Dialect::Postgres);
    assert_eq!(c.prefix.word_end, 11);
    assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);

    // Inside a closed quoted name, `Tab` replaces through the quote.
    let c = ctx("SELECT \"Ped|ido\" FROM t", Dialect::Postgres);
    assert_eq!(c.prefix.text, "Ped");
    assert_eq!(c.prefix.word_end, 15);
    assert!(c.prefix.closed);
    assert!(ctx("SELECT \"Pedido\"|", Dialect::Postgres).prefix.closed);
    assert!(!ctx("SELECT \"Ped|ido", Dialect::Postgres).prefix.closed);

    let c = ctx("SELECT \"a\"\"b|", Dialect::Postgres);
    assert_eq!(c.prefix.text, "a\"b");
    let c = ctx("SELECT \"App\".\"Ped|", Dialect::Postgres);
    assert_eq!(c.prefix.qualifier, vec!["App".to_string()]);
    assert_eq!(c.prefix.start, 13);
}

#[test]
fn deep_nesting_is_bounded() {
    let src = format!("{}|", "SELECT * FROM t WHERE x IN (".repeat(300));
    let c = ctx(&src, Dialect::Postgres);
    assert_eq!(c.kind, expr(Clause::Where));
    assert!(c.scope.tables.iter().all(|t| t.level < MAX_LEVELS));
    assert!(!c.scope.tables.is_empty());
}

#[test]
fn large_statement_is_linear() {
    let mut sql = String::from("WITH ");
    for i in 0..2_000usize {
        sql += &format!("c{i} AS (SELECT a{i}, b FROM c{}), ", i.saturating_sub(1));
    }
    sql += "z AS (SELECT 1) SELECT ";
    for i in 0..20_000 {
        sql += &format!("f(t.x{i}, (1 + 2)) AS y{i}, ");
    }
    sql += "1 FROM c1999 t ";
    for i in 0..2_000 {
        sql += &format!("JOIN c{i} ON c{i}.a = (SELECT 1 FROM u WHERE u.b = t.b) ");
    }
    sql += "ORDER BY ";
    let start = std::time::Instant::now();
    let c = analyze(&sql, sql.len(), Dialect::Postgres);
    // Generous for a debug build in a busy parallel suite; quadratic work
    // over these ~400,000 tokens would take far longer.
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(c.kind, expr(Clause::OrderBy));
    assert_eq!(c.scope.select_aliases.len(), 20_000);
    assert_eq!(c.scope.tables.len(), 2_001);
    assert_eq!(c.scope.ctes.len(), 2_001);
}

#[test]
fn is_distinct_from_is_an_operator() {
    for d in ALL {
        let src = "SELECT * FROM a WHERE x IS DISTINCT FROM b AND |";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::Where), "{d:?}");
        assert_eq!(
            c.scope.tables,
            vec![st(table(None, "a"), None, 0, at(src, "a WHERE"))]
        );
        let src = "SELECT * FROM a WHERE x IS NOT DISTINCT FROM y AND a.|";
        let c = ctx(src, d);
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["a".into()]
            }
        );
        assert_eq!(
            c.scope.tables,
            vec![st(table(None, "a"), None, 0, at(src, "a WHERE"))]
        );
        // In the SELECT list it is an operator too.
        let c = ctx("SELECT a IS DISTINCT FROM b AS z FROM t ORDER BY |", d);
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
        assert_eq!(c.scope.select_aliases, ["z"]);
    }
}

#[test]
fn join_after_on_condition() {
    for d in ALL {
        for m in ["LEFT", "INNER", "RIGHT", "FULL", "CROSS", "NATURAL"] {
            let src = format!("SELECT * FROM a JOIN b ON a.id = b.a_id {m} |");
            let c = ctx(&src, d);
            assert_eq!(c.kind, KEYWORD, "{src} ({d:?})");
            assert_eq!(
                levels(&c),
                vec![(table(None, "a"), 0), (table(None, "b"), 0)]
            );
            assert_eq!(ctx(&format!("SELECT * FROM a {m} |"), d).kind, KEYWORD);
        }
        let c = ctx("SELECT * FROM a JOIN b ON a.id = b.a_id LEFT JOIN |", d);
        assert_eq!(c.kind, tname(None, true));
        let c = ctx(
            "SELECT * FROM a JOIN b ON a.id = b.a_id LEFT OUTER JOIN c ON c.x = |",
            d,
        );
        assert_eq!(c.kind, expr(Clause::On));
        assert_eq!(
            levels(&c),
            vec![
                (table(None, "a"), 0),
                (table(None, "b"), 0),
                (table(None, "c"), 0)
            ]
        );
        // `LEFT(`/`RIGHT(` after an operator are functions.
        assert_eq!(
            ctx("SELECT * FROM a JOIN b ON a.n = LEFT(|", d).kind,
            expr(Clause::FunctionArgs)
        );
        assert_eq!(
            ctx("SELECT * FROM a JOIN b ON a.n = b.n AND RIGHT(|", d).kind,
            expr(Clause::FunctionArgs)
        );
        let c = ctx("SELECT * FROM a JOIN b ON a.n = RIGHT(b.n, 2) AND |", d);
        assert_eq!(c.kind, expr(Clause::On));
        // MySQL `STRAIGHT_JOIN` is a join.
        let c = ctx("SELECT * FROM a STRAIGHT_JOIN |", d);
        assert_eq!(c.kind, tname(None, true));
        let c = ctx(
            "SELECT * FROM a JOIN b ON a.id = b.id STRAIGHT_JOIN c ON c.id = |",
            d,
        );
        assert_eq!(c.kind, expr(Clause::On));
        assert_eq!(levels(&c).len(), 3, "{:?}", c.scope);
    }
}

#[test]
fn insert_target_scope() {
    for d in ALL {
        let src = "INSERT INTO t (a, b) SELECT | FROM u";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::Select));
        assert_eq!(
            c.scope.tables,
            vec![st(table(None, "u"), None, 0, at(src, "u"))]
        );
        let c = ctx("INSERT INTO t SELECT * FROM u WHERE |", d);
        assert_eq!(c.kind, expr(Clause::Where));
        assert_eq!(levels(&c), vec![(table(None, "u"), 0)]);

        let src = "INSERT INTO t SELECT * FROM u RETURNING |";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::Returning));
        assert_eq!(
            c.scope.tables,
            vec![
                st(table(None, "t"), None, 0, at(src, "t SELECT")),
                st(table(None, "u"), None, 0, at(src, "u RETURNING")),
            ]
        );
        let c = ctx(
            "INSERT INTO t AS x SELECT * FROM u ON CONFLICT (a) DO UPDATE SET b = |",
            d,
        );
        assert_eq!(c.kind, expr(Clause::Set));
        assert_eq!(
            levels(&c),
            vec![(table(None, "t"), 0), (table(None, "u"), 0)]
        );
        assert_eq!(c.scope.tables[0].alias.as_deref(), Some("x"));
        let c = ctx(
            "INSERT INTO t (a) SELECT a FROM u ON DUPLICATE KEY UPDATE a = |",
            d,
        );
        assert_eq!(c.kind, expr(Clause::Set));
        assert_eq!(
            levels(&c),
            vec![(table(None, "t"), 0), (table(None, "u"), 0)]
        );
        let c = ctx("INSERT INTO t (a, b) VALUES (|", d);
        assert_eq!(c.kind, expr(Clause::Values));
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
        // The first parenthesis still lists the target's columns.
        let c = ctx("INSERT INTO t (a, |) SELECT * FROM u", d);
        assert_eq!(
            c.kind,
            ContextKind::InsertColumns {
                table: TableRef {
                    schema: None,
                    name: "t".into(),
                }
            }
        );
    }
}

#[test]
fn delete_using_after_with_and_explain() {
    for d in ALL {
        for src in [
            "WITH q AS (SELECT 1) DELETE FROM a USING b WHERE |",
            "EXPLAIN DELETE FROM a USING b WHERE |",
            "EXPLAIN ANALYZE DELETE FROM a USING b WHERE |",
        ] {
            let c = ctx(src, d);
            assert_eq!(c.kind, expr(Clause::Where), "{src} ({d:?})");
            assert_eq!(
                c.scope.tables,
                vec![
                    st(table(None, "a"), None, 0, at(src, "a USING")),
                    st(table(None, "b"), None, 0, at(src, "b WHERE")),
                ],
                "{src} ({d:?})"
            );
        }
        assert_eq!(ctx("EXPLAIN |", d).kind, KEYWORD);
        assert_eq!(
            ctx("EXPLAIN ANALYZE SELECT * FROM |", d).kind,
            tname(None, false)
        );
    }
}

#[test]
fn table_functions_and_values_enter_scope() {
    for d in ALL {
        let src = "SELECT * FROM t t1 CROSS JOIN LATERAL jsonb_array_elements(t1.j) AS e(v) \
                   WHERE e.|";
        let c = ctx(src, d);
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["e".into()]
            }
        );
        assert_eq!(
            c.scope.tables,
            vec![
                st(table(None, "t"), Some("t1"), 0, at(src, "t t1")),
                st(
                    Source::Subquery(named(&["v"])),
                    Some("e"),
                    0,
                    at(src, "jsonb_array_elements")
                ),
            ]
        );
        let src = "SELECT g.| FROM generate_series(1, 3) g";
        let c = ctx(src, d);
        assert_eq!(
            c.scope.tables,
            vec![st(
                Source::Subquery(Vec::new()),
                Some("g"),
                0,
                at(src, "generate_series")
            )]
        );
        let src = "SELECT v.| FROM (VALUES (1, 2)) v(a, b)";
        let c = ctx(src, d);
        assert_eq!(
            c.scope.tables,
            vec![st(
                Source::Subquery(named(&["a", "b"])),
                Some("v"),
                0,
                at(src, "(VALUES")
            )]
        );
        // Inside the function's arguments.
        let c = ctx("SELECT * FROM t, generate_series(1, |) g", d);
        assert_eq!(c.kind, expr(Clause::FunctionArgs));
        // Inside the VALUES list.
        let c = ctx("SELECT * FROM (VALUES (1, |)) v(a, b)", d);
        assert_eq!(c.kind, expr(Clause::Values));
    }
}

#[test]
fn comma_after_join_using_continues_the_from_list() {
    for d in ALL {
        let src = "SELECT * FROM a JOIN b USING (id), c WHERE |";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::Where));
        assert_eq!(
            c.scope.tables,
            vec![
                st(table(None, "a"), None, 0, at(src, "a JOIN")),
                st(table(None, "b"), None, 0, at(src, "b USING")),
                st(table(None, "c"), None, 0, at(src, "c WHERE")),
            ]
        );
        assert_eq!(
            ctx("SELECT * FROM a JOIN b USING (id), |", d).kind,
            tname(None, false)
        );
        assert_eq!(
            ctx("SELECT * FROM a JOIN b USING (id) LEFT JOIN |", d).kind,
            tname(None, true)
        );
        assert_eq!(
            ctx("SELECT * FROM a JOIN b USING (|", d).kind,
            expr(Clause::Other)
        );
        assert_eq!(ctx("SELECT * FROM a JOIN b USING (id) |", d).kind, KEYWORD);
        // In a DELETE, a join's USING is still a join's.
        let src = "DELETE FROM a USING b JOIN c USING (id), e WHERE |";
        let c = ctx(src, d);
        assert_eq!(levels(&c).len(), 4, "{:?}", c.scope);
    }
}

#[test]
fn keyword_table_names() {
    for d in ALL {
        let src = "SELECT * FROM key k WHERE |";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::Where));
        assert_eq!(
            c.scope.tables,
            vec![st(table(None, "key"), Some("k"), 0, at(src, "key"))]
        );
        for name in [
            "key", "index", "view", "match", "temp", "status", "data", "user", "name", "value",
        ] {
            let src = format!("SELECT x.| FROM app.{name} AS x JOIN {name} ON true");
            let c = ctx(&src, d);
            assert_eq!(
                levels(&c),
                vec![(table(Some("app"), name), 0), (table(None, name), 0)],
                "{src} ({d:?})"
            );
            assert_eq!(c.scope.tables[0].alias.as_deref(), Some("x"));
            let c = ctx(&format!("UPDATE {name} SET |"), d);
            assert_eq!(c.kind, expr(Clause::Set));
            assert_eq!(levels(&c), vec![(table(None, name), 0)]);
        }
        // Words that end a reference are not names.
        assert_eq!(ctx("SELECT * FROM t WHERE |", d).kind, expr(Clause::Where));
        let c = ctx("INSERT INTO t DEFAULT VALUES RETURNING |", d);
        assert_eq!(c.scope.tables[0].alias, None);
        let c = ctx("DROP TABLE t CASCADE |", d);
        assert!(c.scope.tables.iter().all(|t| t.alias.is_none()));
        assert_eq!(ctx("TRUNCATE TABLE |", d).kind, tname(None, false));
    }
}

#[test]
fn from_subqueries_do_not_see_themselves_or_later_siblings() {
    for d in ALL {
        let src = "SELECT * FROM t t1, LATERAL (SELECT t1.| FROM u) s";
        let c = ctx(src, d);
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["t1".into()]
            }
        );
        assert_eq!(
            c.scope.tables,
            vec![
                st(table(None, "u"), None, 0, at(src, "u)")),
                st(table(None, "t"), Some("t1"), 1, at(src, "t t1")),
            ]
        );
        let c = ctx(
            "SELECT * FROM a JOIN LATERAL (SELECT | FROM b) s ON true JOIN c ON true",
            d,
        );
        assert_eq!(
            levels(&c),
            vec![(table(None, "b"), 0), (table(None, "a"), 1)]
        );
        // A subquery nested in a LATERAL one sees the same outer entries.
        let c = ctx(
            "SELECT * FROM a, LATERAL (SELECT * FROM b WHERE x IN (SELECT | FROM c)) s, e",
            d,
        );
        assert_eq!(
            levels(&c),
            vec![
                (table(None, "c"), 0),
                (table(None, "b"), 1),
                (table(None, "a"), 2)
            ]
        );
        // WHERE and SELECT subqueries still see the whole outer level.
        let c = ctx("SELECT (SELECT | FROM u) FROM a, b", d);
        assert_eq!(
            levels(&c),
            vec![
                (table(None, "u"), 0),
                (table(None, "a"), 1),
                (table(None, "b"), 1)
            ]
        );
    }
}

#[test]
fn keyword_after_with_as_and_nulls() {
    for d in ALL {
        assert_eq!(ctx("WITH x AS |", d).kind, KEYWORD);
        assert_eq!(ctx("WITH x AS NOT |", d).kind, KEYWORD);
        assert_eq!(ctx("WITH x (a) AS |", d).kind, KEYWORD);
        assert_eq!(
            ctx("SELECT * FROM t ORDER BY a DESC NULLS |", d).kind,
            KEYWORD
        );
        assert_eq!(ctx("SELECT * FROM t ORDER BY a NULLS |", d).kind, KEYWORD);
        // `AS` of an alias still declares a name.
        assert_eq!(ctx("SELECT a AS |", d).kind, ContextKind::None);
    }
}

#[test]
fn select_aliases_in_group_by_and_mysql_having() {
    for d in ALL {
        let src = "SELECT a AS x, count(*) AS n FROM t GROUP BY |";
        let c = ctx(src, d);
        assert_eq!(c.kind, expr(Clause::GroupBy));
        assert_eq!(c.scope.select_aliases, ["x", "n"], "{d:?}");
        let c = ctx("SELECT a AS x, count(*) AS n FROM t GROUP BY x HAVING |", d);
        assert_eq!(c.kind, expr(Clause::Having));
        if d == Dialect::Mysql {
            assert_eq!(c.scope.select_aliases, ["x", "n"]);
        } else {
            assert!(c.scope.select_aliases.is_empty(), "{d:?}");
        }
        let c = ctx("SELECT a AS x FROM t WHERE |", d);
        assert!(c.scope.select_aliases.is_empty());
    }
}

#[test]
fn every_offset_of_corpus_never_panics() {
    let nested = "SELECT * FROM a WHERE x IN (SELECT y FROM b WHERE y IN (SELECT z FROM c \
                  WHERE z IN (SELECT w FROM d WHERE w IN (SELECT v FROM e WHERE v IN \
                  (SELECT u FROM f)))))";
    let corpus = [
        "",
        "SELECT",
        "SELECT 'unterminated FROM t WHERE",
        "SELECT $$ never closed FROM t",
        "SELECT $tag$ a $tag FROM t",
        "SELECT (((( FROM t",
        "SELECT ))))) FROM t ((",
        "SELECT 'a;b' ; SELECT \"c;d\" FROM t; ",
        nested,
        "SELECT ação, \"Pedido\", `ordem` FROM tabela_çã t WHERE t.ñ = 'é' -- ☃",
        "WITH x(a, b AS (SELECT FROM , ) SELECT x. FROM x,, JOIN ON ON",
        "INSERT INTO app.t (a, b VALUES ((1, 2), (",
        "UPDATE t SET a = (SELECT max(b) FROM u WHERE u.id = t.id), b = DEFAULT RETURNING *",
        "DELETE FROM a USING b WHERE a.id = b.id AND",
        "SELECT * FROM a NATURAL FULL OUTER JOIN b USING (id) ORDER BY 1 DESC NULLS LAST",
        "/* open comment SELECT * FROM t",
        "SELECT e'\\' FROM t # x\n FROM `a``b` . \"c\"\"d\" .",
        "SELECT DISTINCT ON (a) a, b FROM t UNION SELECT * FROM (VALUES (1)) v(x) LATERAL",
        "WITH RECURSIVE r AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT * FROM r AS",
        "SELECT a.b.c.d.* FROM \"x\".\"y\" AS z (q, r) CROSS JOIN LATERAL f(z.q) g",
        "INSERT INTO t SELECT * FROM u ON CONFLICT (a) DO UPDATE SET b = excluded.b",
        "\u{0}\u{7}\t\u{b} SELECT ?, @x, :y, $1 FROM [t] {u}",
        "SELECT * FROM a WHERE x IS NOT DISTINCT FROM b AND y IS DISTINCT FROM",
        "SELECT * FROM t t1, LATERAL (SELECT t1. FROM u WHERE EXISTS (SELECT",
        "SELECT * FROM (VALUES (1, 2), (3 v(a, b) JOIN LATERAL jsonb_each(v.a) AS",
        "SELECT * FROM a JOIN b USING (id, , c LEFT JOIN d USING (",
        "SELECT * FROM key k, index, view AS v STRAIGHT_JOIN match ON k. = LEFT(",
        "INSERT INTO t (a) SELECT a FROM u ON DUPLICATE KEY UPDATE a = RETURNING",
        "EXPLAIN ANALYZE WITH q AS (SELECT 1) DELETE FROM a USING b WHERE a. ORDER BY x NULLS",
    ];
    for d in ALL {
        for src in corpus {
            for cursor in 0..=src.len() + 2 {
                let c = analyze(src, cursor, d);
                let len = src.len();
                assert!(c.prefix.start <= c.prefix.word_end && c.prefix.word_end <= len);
                assert!(c.scope.tables.iter().all(|t| t.offset <= len));
            }
        }
    }
}

#[test]
fn of_and_escape_end_a_table_name() {
    for d in ALL {
        let c = ctx("SELECT * FROM t FOR UPDATE OF |", d);
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)], "{d:?}");
        // `UPDATE` reads a table name: `OF` is not one.
        let c = ctx("CREATE TRIGGER g BEFORE UPDATE OF |", d);
        assert!(c.scope.tables.is_empty(), "{d:?}: {:?}", c.scope);
        let c = ctx("CREATE TRIGGER g BEFORE UPDATE OF c ON t FOR EACH ROW |", d);
        assert!(c.scope.tables.is_empty(), "{d:?}: {:?}", c.scope);
    }
}

#[test]
fn closed_quote_with_a_doubled_quote() {
    let src = "SELECT \"a\"\"b|\" FROM t";
    let c = ctx(src, Dialect::Postgres);
    assert_eq!(c.prefix.text, "a\"b");
    assert!(c.prefix.closed);
    assert_eq!(c.prefix.quote, Some('"'));
    let (start, word_end) = (c.prefix.start, c.prefix.word_end);
    assert_eq!((start, word_end), (7, 13));
    assert_eq!(
        crate::sql::complete::replace_range(&c, false),
        start..word_end
    );
}

#[test]
fn written_reference_keeps_the_source_text() {
    let d = Dialect::Postgres;
    let written = |src: &str| -> Vec<String> {
        ctx(src, d)
            .scope
            .tables
            .iter()
            .map(|t| t.written.clone())
            .collect()
    };
    assert_eq!(written("SELECT | FROM orders O"), ["O"]);
    assert_eq!(written("SELECT | FROM orders \"O\""), ["\"O\""]);
    assert_eq!(written("SELECT | FROM orders AS O"), ["O"]);
    assert_eq!(written("SELECT | FROM app.Orders"), ["Orders"]);
    assert_eq!(written("SELECT | FROM \"App\".\"Orders\""), ["\"Orders\""]);
    assert_eq!(written("SELECT | FROM (SELECT 1) s"), ["s"]);
    assert_eq!(written("SELECT | FROM (SELECT 1)"), [""]);
}

/// Columns named like non-reserved keywords still derive from a CTE, an
/// aliased subquery and an alias.
#[test]
fn keyword_named_columns_derive() {
    let seven = named(&["next", "skip", "first", "key", "rows", "zone", "current"]);
    for d in ALL {
        let c = ctx(
            "with c as (select next, skip, first, key, rows, zone, current from t) \
             select c.| from c",
            d,
        );
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["c".into()]
            },
            "{d:?}"
        );
        assert_eq!(c.scope.ctes.len(), 1, "{d:?}");
        assert_eq!(c.scope.ctes[0].columns, seven, "{d:?}");

        // Qualified, and in an aliased subquery.
        let c = ctx(
            "select s.| from (select t.next, t.skip, t.first, t.key, t.rows, t.zone, t.current \
             from t) s",
            d,
        );
        assert_eq!(
            c.scope.tables[0].source,
            Source::Subquery(seven.clone()),
            "{d:?}"
        );

        // An alias named like a keyword.
        let c = ctx("select s.| from (select x as next, y as key from t) s", d);
        assert_eq!(
            c.scope.tables[0].source,
            Source::Subquery(named(&["next", "key"])),
            "{d:?}"
        );

        // A CTE named like a keyword, with a column list of them.
        let c = ctx(
            "with next (key, rows) as (select 1, 2) select | from next",
            d,
        );
        assert_eq!(
            c.scope.ctes,
            vec![Cte {
                name: "next".into(),
                columns: named(&["key", "rows"]),
            }],
            "{d:?}"
        );
        assert_eq!(levels(&c), vec![(Source::Cte("next".into()), 0)], "{d:?}");

        // The completion around them is unchanged.
        assert_eq!(ctx("select next, |", d).kind, expr(Clause::Select), "{d:?}");
        assert_eq!(ctx("select next from t |", d).kind, KEYWORD, "{d:?}");
        assert_eq!(
            ctx("select next from |", d).kind,
            tname(None, false),
            "{d:?}"
        );
    }
}

/// A reserved word is never a column name.
#[test]
fn reserved_still_breaks() {
    for d in ALL {
        let c = ctx("with c as (select from from t) select c.| from c", d);
        assert_eq!(c.scope.ctes.len(), 1, "{d:?}");
        assert!(c.scope.ctes[0].columns.is_empty(), "{d:?}");
        let c = ctx("select s.| from (select a, where from t) s", d);
        assert_eq!(
            c.scope.tables[0].source,
            Source::Subquery(named(&["a"])),
            "{d:?}"
        );
        // A keyword after a column is not one.
        let c = ctx("select s.| from (select a next from t) s", d);
        assert_eq!(c.scope.tables[0].source, Source::Subquery(vec![]), "{d:?}");
    }
}
