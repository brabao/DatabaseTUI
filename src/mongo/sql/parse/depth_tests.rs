//! Tests of the depth, the stack and the time of the reading.

use std::time::{Duration, Instant};

use super::super::ast::Node;
use super::tests::{read, survives};
use super::*;

/// What opens and closes a level: each accepted text repeats one of them, or
/// both of a pair in turns.
const SHAPES: &[(&str, &str)] = &[
    ("(", ")"),
    ("- ", ""),
    ("LOWER(", ")"),
    ("EXTRACT(YEAR FROM ", ")"),
    ("DATE_TRUNC('day', ", ")"),
    ("CAST(", " AS INT)"),
    ("COALESCE(1, ", ")"),
    ("COUNT(DISTINCT ", ")"),
    ("CASE WHEN a = 1 THEN ", " END"),
    ("CASE WHEN a = 1 THEN 1 ELSE ", " END"),
    (
        "CASE WHEN a = 1 OR a = 1 AND NOT a = 1 || 1 + 1 * ",
        " THEN 1 END",
    ),
    ("CASE WHEN a BETWEEN 1 AND ", " THEN 1 END"),
    ("CASE WHEN a IN (1, ", ") THEN 1 END"),
    ("CASE ", " WHEN 1 THEN 1 END"),
    ("CASE a WHEN 1 THEN ", " END"),
    ("1 / (", ")"),
    ("1 || (1 + 1 * (", "))"),
];

/// The same, of conditions.
const CONDITIONS: &[(&str, &str)] = &[
    ("(", ")"),
    ("NOT ", ""),
    ("NOT (", ")"),
    ("NOT (b = 1 OR ", ")"),
    ("b = 1 AND (b = 1 OR ", ")"),
    ("b = 1 OR b = 1 AND NOT (", ")"),
];

/// Runs `f` on a thread with a stack of 512 KB, a quarter of a worker's.
fn on_a_small_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(512 * 1024);
    thread.spawn(f).unwrap().join().unwrap();
}

/// `text` with `n` levels of `a` and `b`, in turns, around it.
fn around(text: &str, a: (&str, &str), b: (&str, &str), n: usize) -> String {
    let levels = || (0..n).map(|i| if i % 2 == 0 { a } else { b });
    let open: String = levels().map(|(open, _)| open).collect();
    let closed: Vec<&str> = levels().map(|(_, close)| close).collect();
    let close: String = closed.into_iter().rev().collect();
    format!("{open}{text}{close}")
}

/// Checks a text of every number of levels: read up to a limit, too deep after
/// it, which it gives. The deepest one goes to [`walk`].
fn check_levels(text: impl Fn(usize) -> String) -> usize {
    let deepest = (1..=2 * MAX_DEPTH)
        .take_while(|&n| parse(&text(n)).is_ok())
        .last();
    let deepest = deepest.unwrap_or_else(|| panic!("{}: {:?}", text(1), parse(&text(1))));
    walk(&read(&text(deepest)));
    for n in [deepest + 1, deepest + 2, 1_000] {
        let what = parse(&text(n)).map_err(|e| e.what);
        assert_eq!(what, Err(SqlErrorKind::TooDeep), "{n}: {}", text(1));
    }
    deepest
}

/// Goes down the whole tree, as the translation does, copies and drops it.
fn walk(tree: &Select) {
    fn height(node: Node<'_>) -> usize {
        1 + node.children().into_iter().map(height).max().unwrap_or(0)
    }
    let filter = tree.filter.iter().map(Node::Cond);
    let items = tree.items.iter().filter_map(|item| match item {
        Item::Value(value, _) => Some(Node::Expr(value)),
        _ => None,
    });
    for node in items.chain(filter) {
        assert!(height(node) <= MAX_DEPTH, "{}", height(node));
    }
    assert_eq!(*tree, tree.clone());
}

#[test]
fn the_deepest_texts_fit_a_small_stack() {
    on_a_small_stack(|| {
        for &a in SHAPES {
            for &b in SHAPES {
                check_levels(|n| format!("SELECT {} FROM t", around("a", a, b, n)));
            }
        }
        for &a in CONDITIONS {
            for &b in CONDITIONS {
                let whole = |n| format!("SELECT 1 FROM t WHERE {}", around("a = 1", a, b, n));
                check_levels(whole);
            }
        }
        let limits = |n| {
            let nested = around(
                "b",
                ("CASE WHEN a BETWEEN 1 AND (", ") THEN 1 END"),
                ("(", ")"),
                n,
            );
            format!("SELECT 1 FROM t WHERE a BETWEEN 1 AND {nested}")
        };
        check_levels(limits);
        // One node a level uses nearly all of them.
        for shape in ["(", "- ", "LOWER(", "CAST(", "CASE a WHEN 1 THEN "] {
            let shape = SHAPES.iter().find(|(open, _)| *open == shape).unwrap();
            let text = |n| format!("SELECT {} FROM t", around("a", *shape, *shape, n));
            assert!(check_levels(text) >= MAX_DEPTH - 1, "{shape:?}");
        }
        // What never closes.
        let open = [
            "a BETWEEN 1 AND (",
            "NOT ",
            "(",
            "a IN (",
            "CASE ",
            "- ",
            "LOWER(",
        ];
        for open in open {
            let text = |n| format!("SELECT 1 FROM t WHERE {}", open.repeat(n));
            for n in [MAX_DEPTH + 1, 5_000] {
                let what = parse(&text(n)).map_err(|e| e.what);
                assert_eq!(what, Err(SqlErrorKind::TooDeep), "{open}");
            }
        }
    });
}

#[test]
fn a_long_list_is_one_level() {
    on_a_small_stack(|| {
        for (sign, term, test) in [
            (" || ", "a", ""),
            (" + ", "a", ""),
            (" - ", "a", ""),
            (" * ", "a", ""),
            (" + ", "(a - b) - a", ""),
            (" AND ", "a = 1", ""),
            (" OR ", "a = 1", ""),
        ] {
            let list = vec![term; 5_000].join(sign);
            let text = match term {
                "a = 1" => format!("SELECT 1 FROM t WHERE {list}{test}"),
                _ => format!("SELECT {list} FROM t"),
            };
            let tree = read(&text);
            let node = match (&tree.filter, &tree.items[0]) {
                (Some(filter), _) => Node::Cond(filter),
                (None, Item::Value(value, _)) => Node::Expr(value),
                other => panic!("{other:?}"),
            };
            assert!(node.children().len() >= 5_000, "{sign}{term}");
        }
    });
    // `/` and `%` nest to the left.
    let divided = |n: usize| parse(&format!("SELECT a{} FROM t", " / b".repeat(n)));
    assert!(divided(MAX_DEPTH - 1).is_ok());
    assert_eq!(
        divided(5_000).map_err(|e| e.what),
        Err(SqlErrorKind::TooDeep)
    );
}

/// The shortest of some readings of `text`.
fn time_of(text: &str) -> Duration {
    let once = |_| {
        let start = Instant::now();
        survives(text);
        start.elapsed()
    };
    (0..5).map(once).min().unwrap_or_default()
}

/// Four times the text takes about four times as long, and not sixteen.
#[test]
fn the_time_grows_as_the_text_does() {
    let pieces = [
        "(",
        "NOT ",
        "a.",
        "a, ",
        "- ",
        "+ ",
        "CASE ",
        "a - ",
        "a + ",
        "a || ",
        "a * ",
        "a = ",
        "a = 1 AND ",
        "[",
        "LOWER(",
        "f(",
        "'' ",
        ")",
        "x\n",
        "/* */",
        "CASE WHEN a = 1 THEN 1 END, ",
        "1, ",
        "\"a\".",
        "“",
    ];
    for before in [
        "",
        "SELECT ",
        "SELECT * FROM t WHERE ",
        "SELECT * FROM ",
        "SELECT f(",
    ] {
        for piece in pieces {
            let text = |n: usize| format!("{before}{}", piece.repeat(n));
            let (few, many) = (time_of(&text(500)), time_of(&text(2_000)));
            let limit = few * 10 + Duration::from_millis(2);
            assert!(many < limit, "{before}{piece}: {few:?}, then {many:?}");
        }
    }
    let joined = |n: usize| format!("SELECT * FROM t {}", "JOIN u ON a = b ".repeat(n));
    let (few, many) = (time_of(&joined(500)), time_of(&joined(2_000)));
    assert!(
        many < few * 10 + Duration::from_millis(2),
        "{few:?}, then {many:?}"
    );
}
