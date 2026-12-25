//! What `src/mongo/sql/js.rs` writes of a person's text is that text again in the
//! engine.

use super::test_support::engine;
use super::*;
use crate::mongo::sql::ast::Name;
use crate::mongo::sql::js::{regex_quote, Js, Key};

/// The pieces of the random texts: what could end a literal, start code or mean
/// something in a pattern.
const PIECES: &[&str] = &[
    "a",
    "Z",
    "_",
    "10",
    " ",
    "'",
    "\"",
    "`",
    "\\",
    "\\\\",
    "/",
    "//",
    "/*",
    "*/",
    "\n",
    "\r",
    "\t",
    "\0",
    "\u{7}",
    "\u{7f}",
    "\u{85}",
    "\u{a0}",
    "\u{2028}",
    "\u{2029}",
    "\u{202e}",
    "\u{feff}",
    "é",
    "e\u{301}",
    "🚀",
    "👩‍💻",
    "$",
    "${x}",
    "$where",
    "{",
    "}",
    "[",
    "]",
    "(",
    ")",
    "(?:",
    "^",
    ".",
    "*",
    "+",
    "?",
    "|",
    "-",
    ",",
    ":",
    ";",
    "u{41}",
    "x41",
    "n",
    "u2028",
    "%",
    "<!--",
    "-->",
    "</script>",
    "__proto__",
    "constructor",
    "f()",
];

/// `n` texts of up to six pieces, the same in every run (xorshift).
fn texts(n: usize) -> Vec<String> {
    let mut state = 0x2026_1223_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut text = || {
        let pieces = below(7);
        (0..pieces).map(|_| PIECES[below(PIECES.len())]).collect()
    };
    (0..n).map(|_| text()).collect()
}

/// The values of `items`, written in one array, as the engine gives them back.
async fn values(e: &Engine, items: Vec<Js>, generation: u64) -> Vec<Bson> {
    let n = items.len();
    let js = Js::Array(items).to_string();
    let read = match e.eval(&js, generation).await.result {
        Ok(Final::Values(values)) => values,
        Ok(Final::Docs(docs)) => docs.into_iter().map(Bson::Document).collect(),
        Ok(_) => panic!("{js}: not an array"),
        Err(err) => panic!("{js}: {err}"),
    };
    assert_eq!(read.len(), n, "{js}");
    read
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_a_key_and_a_pattern_come_back_the_same() {
    let e = engine("fake://engine-sql-text", Policy::ReadOnly);
    let texts = texts(5_000);
    let mut generation = 0;
    for texts in texts.chunks(500) {
        generation += 3;
        let written = texts.iter().cloned().map(Js::Str).collect();
        let read = values(&e, written, generation).await;
        for (text, read) in texts.iter().zip(read) {
            assert_eq!(read, Bson::String(text.clone()));
        }
        let patterns = texts.iter().map(|text| Js::Regex {
            source: regex_quote(text),
            ignore_case: false,
        });
        let read = values(&e, patterns.collect(), generation + 1).await;
        for (text, read) in texts.iter().zip(read) {
            let Bson::RegularExpression(read) = read else {
                panic!("{read:?}");
            };
            assert_eq!(read.options.as_str(), "s");
            // Read as the server does, it is that text and nothing more or less.
            let pattern = format!(r"\A(?s:{})\z", read.pattern.as_str());
            let pattern = regex::Regex::new(&pattern).unwrap();
            assert!(pattern.is_match(text), "{pattern} of {text:?}");
            assert!(!pattern.is_match(&format!("{text}x")), "{pattern}");
        }
    }
    // A key cannot be any text: the ones that are no `Name` are left out.
    let names = |n| {
        let all = self::texts(n);
        all.into_iter().filter_map(|text| Name::new(&text, 0).ok())
    };
    let keys: Vec<Name> = names(12_000).take(5_000).collect();
    assert_eq!(keys.len(), 5_000);
    for keys in keys.chunks(500) {
        generation += 3;
        let objects = keys.iter().enumerate().map(|(i, key)| {
            let path = vec![key.clone(), keys[(i + 1) % keys.len()].clone()];
            let one = |key| (key, Js::Int(1));
            Js::Object(vec![
                one(Key::Path(vec![key.clone()])),
                one(Key::Path(path)),
            ])
        });
        let read = values(&e, objects.collect(), generation).await;
        for (i, read) in read.into_iter().enumerate() {
            let (key, next) = (keys[i].as_str(), keys[(i + 1) % keys.len()].as_str());
            let mut want = bson::Document::new();
            want.insert(key, 1);
            want.insert(format!("{key}.{next}"), 1);
            assert_eq!(read, Bson::Document(want));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_number_comes_back_the_same() {
    let e = engine("fake://engine-sql-number", Policy::ReadOnly);
    let mut numbers = Vec::new();
    for n in [0, 1, -5, 1 << 31, (1 << 53) + 1, i64::MAX, i64::MIN] {
        numbers.push((Js::Int(n), n as f64));
    }
    for n in [0.5, -1.5, 1e300, 5e-324, f64::MAX, 0.1 + 0.2] {
        numbers.push((Js::Double(n), n));
    }
    let written = numbers.iter().map(|(js, _)| js.clone()).collect();
    for (read, (js, want)) in values(&e, written, 1).await.into_iter().zip(numbers) {
        match (read, js) {
            (Bson::Int32(n), Js::Int(want)) => assert_eq!(i64::from(n), want),
            (Bson::Int64(n), Js::Int(want)) => assert_eq!(n, want),
            (Bson::Double(n), _) => assert_eq!(n, want),
            other => panic!("{other:?}"),
        }
    }
}
