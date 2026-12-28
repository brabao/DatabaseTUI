//! Tests of what is said of a name with no collection, by doing it: what a message says to
//! write is written in the place of the name, and the `SELECT` has to be taken.

use crate::i18n::{with_locale, Locale};
use crate::mongo::sql::words::{FUNCTIONS, RESERVED};
use crate::mongo::sql::{translate, SqlErrorKind};

/// What is refused in a `SELECT`.
struct Said {
    at: usize,
    what: SqlErrorKind,
    message: String,
    /// The part that is refused, as the message shows it.
    part: String,
    /// What the message says to write in its place, one or the other.
    texts: Vec<String>,
}

impl Said {
    /// What is said of `sql`: nothing when it is taken.
    fn of(sql: &str) -> Option<Said> {
        let err = translate(sql).err()?;
        let message = err.what.message();
        // What the messages have between `` ` ``.
        let shown = message.split('`').skip(1).step_by(2);
        let mut shown = shown.filter(|text| *text != "…").map(str::to_string);
        Some(Said {
            at: err.at,
            part: shown.next().unwrap(),
            texts: shown.collect(),
            what: err.what,
            message,
        })
    }

    /// `sql` with `text` in the place of what is refused: a wrong qualifier, or a name with all
    /// of its parts.
    fn done(&self, sql: &str, text: &str) -> String {
        let (before, rest) = sql.split_at(self.at);
        let name = match self.what {
            SqlErrorKind::Qualifier(..) => self.part.len(),
            _ => name_len(rest),
        };
        format!("{before}{text}{}", &rest[name..])
    }
}

/// How long the name that `sql` starts with is, with all of its parts.
fn name_len(sql: &str) -> usize {
    let mut end = 0;
    loop {
        let rest = &sql[end..];
        end += match rest.strip_prefix('"') {
            Some(quoted) => quoted.find('"').unwrap() + 2,
            None if rest.starts_with('*') => 1,
            None => {
                let is_end = |c: char| !(c.is_alphanumeric() || c == '_');
                rest.find(is_end).unwrap_or(rest.len())
            }
        };
        if !sql[end..].starts_with('.') {
            return end;
        }
        end += 1;
    }
}

/// `sql` without its `^`, and where it is.
fn marked(sql: &str) -> (String, usize) {
    let sql = sql.replace("{from}", "FROM a JOIN b ON a.x = b.x");
    (sql.replace('^', ""), sql.find('^').unwrap())
}

/// Checks each `SELECT`, where `^` is before the name that is refused, and what its message says
/// to write; and that each one of these makes a `SELECT` that is taken. `{from}` is two
/// collections, `a` and `b`.
fn check(cases: &[(&str, &[&str])]) {
    for (sql, want) in cases {
        let (sql, place) = marked(sql);
        for locale in [Locale::En, Locale::PtBr] {
            with_locale(locale, || {
                let said = Said::of(&sql).unwrap_or_else(|| panic!("{sql}"));
                assert_eq!(said.at, place, "{sql}\n{}", said.message);
                assert_eq!(said.texts, **want, "{sql}\n{}", said.message);
                for text in &said.texts {
                    is_taken(&said.done(&sql, text), &said);
                }
            });
        }
    }
}

/// Checks that `sql`, which does what `said` says, is taken.
fn is_taken(sql: &str, said: &Said) {
    let refused = Said::of(sql).map(|said| said.message);
    assert_eq!(refused, None, "{sql}\nafter: {}", said.message);
}

/// The slip of the example in §1 of the spec.
#[test]
fn the_column_of_an_aggregate_in_a_having() {
    let from = "FROM pedidos p JOIN clientes c ON c._id = p.cliente_id GROUP BY c.uf";
    check(&[(
        &format!("SELECT c.uf, SUM(p.total) AS total {from} HAVING ^total > 10"),
        &["SUM(p.total)"],
    )]);
}

#[test]
fn the_name_of_a_column() {
    check(&[
        // A column that is not a field with its name is its expression.
        (
            "SELECT b.nome AS cliente {from} WHERE ^cliente = 'Ana'",
            &["b.nome"],
        ),
        (
            "SELECT b.nome AS cliente {from} WHERE a.k = 1 AND LOWER(^cliente) = 'ana'",
            &["b.nome"],
        ),
        (
            "SELECT b.nome AS cliente FROM a JOIN b ON a.x = b.x AND ^cliente = 'Ana'",
            &["b.nome"],
        ),
        (
            "SELECT b.uf AS e, COUNT(*) AS n {from} GROUP BY b.uf HAVING MAX(^e) = 'SP'",
            &["b.uf"],
        ),
        (
            "SELECT b.uf AS e, MAX(^e) AS m {from} GROUP BY b.uf",
            &["b.uf"],
        ),
        (
            "SELECT b.uf AS e, COUNT(*) AS n {from} GROUP BY b.uf ORDER BY MAX(^e)",
            &["b.uf"],
        ),
        (
            "SELECT b.uf AS e, COUNT(*) AS n {from} GROUP BY b.uf HAVING ^e = 'SP'",
            &["b.uf"],
        ),
        (
            "SELECT b.uf, COUNT(*) AS n {from} GROUP BY uf HAVING ^n > 1",
            &["COUNT(*)"],
        ),
        (
            "SELECT COUNT(*) {from} HAVING ^\"COUNT(*)\" > 1",
            &["COUNT(*)"],
        ),
        (
            "SELECT YEAR(a.d) AS ano, COUNT(*) AS n {from} GROUP BY LOWER(^ano), ano",
            &["YEAR(a.d)"],
        ),
        ("SELECT a.k AS n, ^n + 1 AS m {from}", &["a.k"]),
        // With what holds it together: `n * 2` is not `a.k + 1 * 2`.
        (
            "SELECT a.k + 1 AS n {from} WHERE ^n * 2 = 4",
            &["(a.k + 1)"],
        ),
        ("SELECT -a.k AS n {from} WHERE 2 - ^n = 4", &["(-a.k)"]),
        (
            "SELECT a.s || b.s AS n {from} WHERE LOWER(^n) = 'x'",
            &["(a.s || b.s)"],
        ),
        // Or the field with its name, when there is one.
        (
            "SELECT LOWER(b.uf) AS uf {from} WHERE ^uf = 'sp'",
            &["LOWER(b.uf)", "b.uf"],
        ),
        (
            "SELECT SUM(a.k) AS k {from} GROUP BY a.k HAVING ^k > 1",
            &["SUM(a.k)", "a.k"],
        ),
        // A column that is the field: only that one is there after the groups.
        (
            "SELECT b.uf {from} GROUP BY uf HAVING ^uf = 'SP'",
            &["b.uf"],
        ),
        ("SELECT b.uf {from} WHERE ^uf = 'SP'", &["a.uf", "b.uf"]),
        // Its own name in it is not the column.
        (
            "SELECT SUM(^total) AS total {from}",
            &["a.total", "b.total"],
        ),
    ]);
}

/// The start of a path may be a field or the name of a column, and nothing says which: both are
/// shown, first the field, of each collection as for a name alone.
#[test]
fn a_path_that_starts_with_the_name_of_a_column() {
    let all: &[&str] = &["a.cliente.uf", "b.cliente.uf", "b.cliente.nome.uf"];
    let of_a_group: &[&str] = &["MAX(b.cliente.uf)", "b.cliente.nome.uf"];
    let of_four = "FROM a JOIN b ON a.x = b.x JOIN c ON a.x = c.x JOIN d ON a.x = d.x";
    let in_four = |sql: &str| sql.replace("{four}", of_four);
    check(&[
        ("SELECT b.cliente.nome AS cliente, b.cliente.uf {from} WHERE ^cliente.uf = 'SP'", all),
        ("SELECT b.cliente.nome AS cliente {from} AND ^cliente.uf = 'SP'", all),
        ("SELECT b.cliente.nome AS cliente, MAX(^cliente.uf) AS n {from} GROUP BY b.cliente.nome", all),
        ("SELECT b.cliente.nome AS cliente {from} GROUP BY b.cliente.nome, ^cliente.uf", all),
        (
            "SELECT b.cliente.nome AS cliente {from} GROUP BY b.cliente.nome HAVING ^cliente.uf = 'SP'",
            of_a_group,
        ),
        (
            "SELECT b.endereco AS e {from} WHERE ^e.uf = 'SP'",
            &["a.e.uf", "b.e.uf", "b.endereco.uf"],
        ),
        (
            "SELECT b.endereco AS e {from} GROUP BY b.endereco HAVING ^e.uf = 'SP'",
            &["MAX(a.e.uf)", "b.endereco.uf"],
        ),
        // The part of the column is one of the fields.
        (
            "SELECT b.cliente {from} WHERE ^cliente.uf = 'SP'",
            &["a.cliente.uf", "b.cliente.uf"],
        ),
        ("SELECT b.cliente {from} GROUP BY b.cliente HAVING ^cliente.uf = 'SP'", &["b.cliente.uf"]),
        (
            &in_four("SELECT b.e {four} WHERE ^e.uf = 'SP'"),
            &["a.e.uf", "b.e.uf", "c.e.uf"],
        ),
        // One that is not among the first ones is shown all the same.
        (
            &in_four("SELECT d.e {four} WHERE ^e.uf = 'SP'"),
            &["a.e.uf", "b.e.uf", "c.e.uf", "d.e.uf"],
        ),
    ]);
}

/// An expression is shown as it is, in one line, or not at all.
#[test]
fn an_expression_is_shown_as_it_is() {
    check(&[
        (
            "SELECT COALESCE(a.cod, '-  -') AS c {from} WHERE ^c = 'x'",
            &["COALESCE(a.cod, '-  -')"],
        ),
        (
            "SELECT COALESCE(\n  a.\"x  y\",\t0) AS c {from} WHERE ^c = 1",
            &["COALESCE( a.\"x  y\", 0)"],
        ),
        (
            "SELECT a.k {from} WHERE ^\"x  y\" = 1",
            &["'…'", "a.\"x  y\"", "b.\"x  y\""],
        ),
        // There would be no line after the comment, nor in the text.
        ("SELECT LOWER(a.s -- a.t\n) AS c {from} WHERE ^c = 'x'", &[]),
        (
            "SELECT LOWER(a.s /* a.t */) AS c {from} WHERE ^c = 'x'",
            &[],
        ),
        (
            "SELECT COALESCE(a.s, 'x\ny') AS c {from} WHERE ^c = 'x'",
            &[],
        ),
        (
            "SELECT LOWER(a.uf /* */) AS uf {from} WHERE ^uf = 'x'",
            &["a.uf"],
        ),
        ("SELECT SUM(a.k /* */) AS k {from} WHERE ^k = 1", &["a.k"]),
        (
            "SELECT SUM(a.k /* */) AS total {from} WHERE ^total = 1",
            &[],
        ),
    ]);
    // Its expression is not to be repeated where it is not accepted.
    let what = Said::of("SELECT SUM(a.k /* */) AS k FROM a JOIN b ON a.x = b.x WHERE k = 1");
    let what = what.unwrap().what;
    assert_eq!(what, SqlErrorKind::NoQualifier("k".into(), "a.k".into()));
}

/// A part of a column of a collection that is not joined yet cannot be written, so only the
/// fields of the ones before are shown.
#[test]
fn a_part_of_a_column_of_a_later_collection() {
    let joins = "{from} AND ^e.uf = 1 JOIN c ON c.x = a.x";
    let fields: &[&str] = &["a.e.uf", "b.e.uf"];
    check(&[
        (&format!("SELECT c.endereco AS e {joins}"), fields),
        (&format!("SELECT LOWER(c.endereco) AS e {joins}"), fields),
    ]);
}

/// A `GROUP BY` takes no constant: one is not what to write there.
#[test]
fn a_constant_in_a_group_by() {
    for sql in [
        "SELECT 'x' AS tipo, COUNT(a.tipo) AS n {from} GROUP BY ^tipo",
        "SELECT 'x' AS tipo, COUNT(*) AS n {from} GROUP BY ^tipo",
        "SELECT NULL AS tipo, COUNT(a.tipo) AS n {from} GROUP BY ^tipo",
        "SELECT 5 AS tipo, COUNT(*) AS n {from} GROUP BY LOWER(^tipo)",
    ] {
        check(&[(sql, &["a.tipo", "b.tipo"])]);
        let what = Said::of(&marked(sql).0).unwrap().what;
        assert!(
            matches!(what, SqlErrorKind::ConstantInGroupBy(..)),
            "{what:?}"
        );
    }
}

/// In the expression of the column that is meant, a name comes first: with it as it is, the
/// expression would not be taken either.
#[test]
fn a_name_in_the_column_that_is_meant() {
    for sql in [
        "SELECT LOWER(^nome) AS n {from} WHERE n = 'x'",
        "SELECT LOWER(^nome) AS n, UPPER(n) AS m {from} WHERE m = 'x'",
        // Each one is the name of the other.
        "SELECT ^nome AS n, n AS nome {from}",
    ] {
        let (sql, place) = marked(sql);
        let said = Said::of(&sql).unwrap();
        assert_eq!(said.at, place, "{sql}\n{}", said.message);
        assert_eq!(said.texts, ["a.nome", "b.nome"], "{sql}\n{}", said.message);
    }
}

/// The column is an aggregate, which is only seen where it may be.
#[test]
fn the_column_of_an_aggregate_where_there_is_none() {
    let sql = "SELECT b.uf, SUM(a.k) AS total {from}";
    for (rest, want) in [
        ("WHERE ^total > 1 GROUP BY b.uf", "HAVING"),
        ("AND ^total > 1 GROUP BY b.uf", "HAVING"),
        ("GROUP BY b.uf HAVING MAX(^total) > 1", "$group"),
        ("GROUP BY b.uf, LOWER(^total)", "GROUP BY"),
    ] {
        let (sql, place) = marked(&format!("{sql} {rest}"));
        let Said {
            at, message, part, ..
        } = Said::of(&sql).unwrap();
        assert_eq!((at, part.as_str()), (place, "SUM(a.k)"), "{sql}\n{message}");
        assert!(message.contains(want), "{sql}\n{message}");
    }
    let (sql, _) = marked(&format!("^{sql} GROUP BY b.uf HAVING SUM(a.k) > 1"));
    assert!(Said::of(&sql).is_none());
    // With a field of that name, which is what SQL would take.
    let (sql, _) = marked("SELECT SUM(a.k) AS k {from} WHERE ^k > 1");
    let said = Said::of(&sql).unwrap();
    assert_eq!(said.texts, ["SUM(a.k)", "a.k"], "{}", said.message);
    assert!(said.message.contains("HAVING"), "{}", said.message);
    is_taken(&said.done(&sql, "a.k"), &said);
    check(&[("SELECT SUM(a.k) AS k, MAX(^k) AS m {from}", &["a.k"])]);
}

#[test]
fn a_name_that_is_no_column() {
    check(&[
        ("SELECT * {from} WHERE ^k = 1", &["a.k", "b.k"]),
        ("SELECT SUM(^k) AS n {from}", &["a.k", "b.k"]),
        (
            "SELECT * {from} WHERE b.uf = ^\"SP\"",
            &["'…'", "a.SP", "b.SP"],
        ),
        (
            "SELECT * {from} WHERE b.uf = ^\"S P\"",
            &["'…'", "a.\"S P\"", "b.\"S P\""],
        ),
        // After the groups, only what they have.
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b.uf HAVING ^uf = 'SP'",
            &["b.uf"],
        ),
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b.uf ORDER BY ^uf",
            &["b.uf"],
        ),
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b.uf HAVING ^k > 1",
            &["MAX(a.k)"],
        ),
        (
            "SELECT ^k, COUNT(*) AS n {from} GROUP BY b.uf",
            &["MAX(a.k)"],
        ),
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b.uf HAVING b.uf = ^\"SP\"",
            &["'…'"],
        ),
        // What it groups by has to give the columns.
        ("SELECT LOWER(b.uf) AS uf {from} GROUP BY ^uf", &["b.uf"]),
        ("SELECT LOWER(b.uf) AS e {from} GROUP BY ^uf", &["b.uf"]),
        (
            "SELECT YEAR(a.d) AS ano, SUM(a.ano) AS n {from} GROUP BY ^ano",
            &["YEAR(a.d)"],
        ),
        // What may be either.
        (
            "SELECT a.d, YEAR(a.d) AS ano {from} GROUP BY a.d, ^ano",
            &["a.ano", "b.ano"],
        ),
        // What a `DISTINCT` leaves.
        ("SELECT DISTINCT b.uf AS e {from} ORDER BY ^uf", &["b.uf"]),
        ("SELECT DISTINCT b.uf AS e {from} ORDER BY ^k", &[]),
    ]);
}

#[test]
fn the_name_of_a_collection_is_no_field() {
    check(&[
        ("SELECT COUNT(^b) AS n {from}", &["b._id"]),
        ("SELECT a.k FROM a JOIN b ON a.x = ^b", &["b._id"]),
        ("SELECT a.k {from} WHERE ^b IS NULL", &["b._id"]),
        ("SELECT a.k {from} ORDER BY ^b", &["b._id"]),
        ("SELECT ^b, a.k {from}", &["b._id"]),
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b._id HAVING ^b > 1",
            &["b._id"],
        ),
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b.uf HAVING ^b > 1",
            &["MAX(b._id)"],
        ),
        ("SELECT b.uf, COUNT(*) AS n {from} GROUP BY ^b", &["b.uf"]),
        // A column may be called as one.
        ("SELECT a.uf AS b {from} WHERE ^b = 'SP'", &["a.uf"]),
        ("SELECT a.b {from} WHERE ^b = 'SP'", &["a.b", "b.b"]),
    ]);
}

/// The whole path, also when its start may be a wrong name of a collection.
#[test]
fn a_path_with_no_collection() {
    check(&[
        (
            "SELECT * FROM pedidos p JOIN clientes c ON c._id = p.cliente_id \
             WHERE ^endereco.cidade = 'x'",
            &["p.endereco.cidade"],
        ),
        ("SELECT ^c.nome {from}", &["a.c.nome"]),
        (
            "SELECT COUNT(*) AS n {from} GROUP BY b.local.uf HAVING ^local.uf = 'SP'",
            &["b.local.uf"],
        ),
        (
            "SELECT COUNT(*) AS n {from} HAVING ^local.uf = 'SP'",
            &["MAX(a.local.uf)"],
        ),
        ("SELECT ^x.y.\"a b\" {from}", &["a.x.y.\"a b\""]),
        ("SELECT a.k, ^c.* {from}", &["a.*"]),
        ("SELECT ^A.k {from}", &["a"]),
    ]);
    // It is one, but not yet.
    let (sql, place) = marked("SELECT * {from} AND ^c.x = 1 JOIN c ON c.x = b.x");
    let said = Said::of(&sql).unwrap();
    assert_eq!(
        (said.at, said.part.as_str()),
        (place, "c"),
        "{}",
        said.message
    );
    assert!(said.texts.is_empty(), "{}", said.message);
    // A column of it, whose expression is not taken there either.
    let (sql, place) = marked("SELECT LOWER(c.k) AS n {from} AND ^n = 1 JOIN c ON c.x = b.x");
    let said = Said::of(&sql).unwrap();
    assert_eq!(
        (said.at, said.part.as_str()),
        (place, "c"),
        "{}",
        said.message
    );
}

/// A name is shown as it has to be written.
#[test]
fn what_is_shown_can_be_written() {
    let words = RESERVED.iter().chain(FUNCTIONS.iter().map(|f| &f.name));
    let odd = [
        "1", "a b", "a'b", "ação", "_id", "x1", "desc", "1x", "a$b", "é",
    ];
    for word in words.chain(&odd) {
        let quoted = format!("\"{word}\"");
        let from = format!("FROM t {quoted} JOIN u z ON {quoted}.x = z.x");
        let is_digits = word.bytes().all(|b| b.is_ascii_digit());
        for (sql, count) in [
            (format!("SELECT * {from} WHERE ^k = 1"), 2),
            (format!("SELECT * {from} WHERE ^k.w = 1"), 1),
            (format!("SELECT * {from} WHERE ^{quoted} = 1"), 1),
            (format!("SELECT * {from} WHERE ^t.k = 1"), 1),
            (format!("SELECT {quoted}.k AS n {from} WHERE ^n = 1"), 1),
            (
                format!("SELECT * FROM t z JOIN u ON z.x = u.x WHERE ^k.{quoted} = 1"),
                1,
            ),
            // The example of an `ON`.
            (
                format!("SELECT * FROM t z JOIN u {quoted} ON ^{quoted}.x > z.x"),
                1,
            ),
        ] {
            if is_digits && sql.contains(&format!("k.{quoted}")) {
                continue;
            }
            let (sql, place) = marked(&sql);
            let said = Said::of(&sql).unwrap();
            let shown = (said.at, said.texts.len());
            assert_eq!(shown, (place, count), "{sql}\n{}", said.message);
            for text in &said.texts {
                let done = match said.what {
                    SqlErrorKind::NoJoinEquality(..) => format!("{}{text}", &sql[..place]),
                    _ => said.done(&sql, text),
                };
                is_taken(&done, &said);
            }
        }
    }
}

/// Numbers that are the same in every run (xorshift).
struct Random(u64);

impl Random {
    fn of<'t>(&mut self, texts: &[&'t str]) -> &'t str {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        texts[(self.0 >> 16) as usize % texts.len()]
    }

    /// `text` with each `@` a name or a path, and each `#` the name of a column.
    fn filled(&mut self, text: &str) -> String {
        let paths = [
            "k",
            "n",
            "w",
            "a.k",
            "b.n",
            "a.w",
            "b.k",
            "k.w",
            "e.uf",
            "b",
            "\"order\"",
            "a.e.uf",
        ];
        let columns = ["k", "n", "w", "e", "b", "\"order\"", "\"x y\""];
        text.chars().fold(String::new(), |out, c| match c {
            '@' => out + self.of(&paths),
            '#' => out + self.of(&columns),
            c => out + &c.to_string(),
        })
    }
}

/// Whether `what` is about a name that does not say its collection, or does not say it well.
/// The others are mistakes that a `SELECT` has with good names too.
fn is_of_a_name(what: &SqlErrorKind) -> bool {
    use SqlErrorKind::*;
    !matches!(
        what,
        AggregateInWhere(_)
            | AggregateInOn(_)
            | AggregateInGroupBy(_)
            | NestedAggregate(_)
            | NotGrouped(_)
            | DuplicateColumn(_)
            | DistinctOrder(_)
            | LaterCollection(_)
            | NoGroup(_)
    )
}

/// What the messages say is done, one after the other. No name that was written because of one
/// is refused for its collection again, and nothing is left to say of them in the end.
#[test]
fn doing_what_is_said_ends_well() {
    let values = ["@", "@", "@ + 1", "COALESCE(@, @)"];
    let mut random = Random(0x2026_1226);
    let (mut steps, mut taken) = (0, 0);
    for _ in 0..4_000 {
        let from = "FROM a JOIN b ON a.x = b.x AND @ = 1 JOIN u \"order\" ON \"order\".x = a.x";
        let value = random.of(&values);
        let value = random.filled(value);
        let filter = random.of(&["", "WHERE @ = 1", "WHERE @ + 1 = @"]);
        let sql = match random.of(&["rows", "groups"]) {
            "groups" => format!(
                "SELECT {value} AS #, {} AS c {from} {filter} GROUP BY {value} {}",
                random.of(&["SUM(@)", "COUNT(@)", "COUNT(*)"]),
                random.of(&[
                    "",
                    "HAVING @ > 1",
                    "HAVING MAX(@) > 1",
                    "HAVING c > @",
                    "ORDER BY @"
                ]),
            ),
            _ => format!(
                "SELECT {}{value} AS #, {} AS c {from} {filter} {}",
                random.of(&["", "", "DISTINCT "]),
                random.of(&values),
                random.of(&["", "ORDER BY @", "ORDER BY @ + 1"]),
            ),
        };
        let mut sql = random.filled(&sql);
        let mut done = vec![sql.clone()];
        // Where the last text was written.
        let mut last = 0..0;
        loop {
            let Some(said) = Said::of(&sql) else {
                taken += 1;
                break;
            };
            assert!(done.len() < 15, "{done:#?}\n{}", said.message);
            if !is_of_a_name(&said.what) {
                break;
            }
            assert!(!last.contains(&said.at), "{done:#?}\n{}", said.message);
            assert!(!said.texts.is_empty(), "{done:#?}\n{}", said.message);
            let texts: Vec<&str> = said.texts.iter().map(String::as_str).collect();
            let text = random.of(&texts);
            if text.contains('…') && text != "'…'" {
                // Too long for a message.
                break;
            }
            sql = said.done(&sql, text);
            last = said.at..said.at + text.len();
            done.push(sql.clone());
            steps += 1;
        }
    }
    assert!(steps > 10_000 && taken > 1_000, "{steps} {taken}");
}

#[test]
fn a_long_select_with_a_wrong_name_takes_no_longer() {
    let start = std::time::Instant::now();
    for (columns, rest) in [
        ("LOWER(w@) AS c@", "GROUP BY c1, c2 HAVING c3 > 1"),
        ("c@ AS w@", "ORDER BY LOWER(w1)"),
        ("a.w@ AS c@", "WHERE c2999 = 1"),
    ] {
        let column = |n: usize| columns.replace('@', &n.to_string());
        let columns: Vec<_> = (1..3_000).map(column).collect();
        let columns = columns.join(", ");
        let sql = format!("SELECT {columns} FROM a JOIN b ON a.x = b.x {rest}");
        assert!(Said::of(&sql).is_some());
    }
    let joins = (1..1_500).map(|n| format!("JOIN c t{n} ON t{n}.x = t0.x"));
    let joins = joins.collect::<Vec<_>>().join(" ");
    let columns = (1..1_500).map(|n| format!("t{n}.k AS k{n}, w{n}"));
    let columns = columns.collect::<Vec<_>>().join(", ");
    let sql = format!("SELECT {columns} FROM c t0 {joins} GROUP BY k1, k2, k3");
    assert!(Said::of(&sql).is_some());
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
}
