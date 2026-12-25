//! The question of an operation that needs a person's yes ([`Verdict::Ask`]).
//!
//! [`Shared::confirm`] sends an [`OpQuestion`] to the session and blocks the engine thread on
//! its answer, raced against the interrupter: no JavaScript runs meanwhile, nor from the answer
//! to the sending. Only a yes lets the operation run. A no, a question somebody dropped and a
//! channel nobody reads are [`DbError::OpDeclined`], which ends the statement like a refusal;
//! an interrupt is a cancel, whatever the answer was.
//!
//! Where there is a transaction, or the next write would open one, the question also says what
//! becomes of it ([`Leaving`]), which is decided before the question and is where the operation
//! then runs.
//!
//! What the question shows ([`question`]) comes from the arguments as they were converted, which
//! are what is sent, and never from the script. Nobody approves what they do not see, so nothing
//! the question is about is cut: any part may be the one that decides the effect. Only the
//! documents to insert are data, except in the server's own collections: how many there are and
//! the start of the first one say what they are. And a `bulkWrite` that is asked about for its
//! destructive items only counts the others, which need no question ([`bulk`]). A call whose text
//! has more than [`TEXT_MAX`] characters cannot be approved: the AI agent gets an error, and a
//! person a question that says that it is a part.
//!
//! The arguments may hold anything and end on a terminal: control characters are escaped, and so
//! are those nobody sees ([`is_unseen`]), or two different calls would look the same.

use std::fmt::Display;

use bson::{Bson, Document};
use rquickjs::Ctx;

use super::shell::{current_db, throw_error, Call};
use super::Shared;
use crate::db::mongo::barrier::{bulk_item_is_destructive, OpClass, Verdict};
use crate::db::mongo::convert::relaxed_json;
use crate::db::mongo::writes::BULK_OPERATIONS;
use crate::db::types::OpQuestion;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};

/// The most characters that a question shows.
const TEXT_MAX: usize = 4000;

/// The most characters of a text inside a document to insert.
const DATA_MAX: usize = 80;

/// The most characters of a name that a message shows whole; a question shows all of any name. A
/// server takes at most 255 bytes for a database and its collection together.
const NAME_MAX: usize = 255;

/// What an operation does to the session's transaction, for the question about it
/// ([`OpQuestion::leaves_tx`], [`OpQuestion::saves_earlier`], [`OpQuestion::capped`]).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Leaving {
    /// It runs outside.
    pub(super) leaves_tx: bool,
    /// One is open, which it commits.
    pub(super) saves_earlier: bool,
    /// It runs outside because its collection is capped.
    pub(super) capped: bool,
}

impl Shared {
    /// Asks about the operation of `call` when its `verdict` is a question: `Ok` when it may
    /// run. Anything but a yes is kept, and nothing JavaScript does goes past it. Only a call too
    /// long for the AI agent is an error like that of a wrong argument: nobody was asked.
    pub(super) fn confirm(
        &self,
        ctx: &Ctx<'_>,
        call: &Call<'_>,
        verdict: Verdict,
        leaving: Leaving,
    ) -> rquickjs::Result<()> {
        let allowed = match verdict {
            Verdict::Run => return Ok(()),
            Verdict::Ask => {
                let mut text = question(call, leaving.leaves_tx);
                let n = text.chars().count();
                if n > TEXT_MAX {
                    if self.policy.get().is_free_agent() {
                        let args: [(&str, &dyn Display); 2] = [("n", &n), ("max", &TEXT_MAX)];
                        let message = trf(Msg::MongoQuestionTooLong, &args);
                        return Err(throw_error(ctx, true, &message));
                    }
                    text = part_of(&text);
                }
                self.ask(ctx, call, text, leaving)
            }
            Verdict::Refuse => Ok(false),
        };
        let declined = || DbError::OpDeclined {
            op: call.op.clone(),
        };
        match allowed {
            Ok(true) => Ok(()),
            Ok(false) => Err(self.abort(ctx, declined())),
            Err(e) => Err(self.abort(ctx, e)),
        }
    }

    /// Waits for the answer to the question about `call`, which shows `detail`.
    fn ask(
        &self,
        ctx: &Ctx<'_>,
        call: &Call<'_>,
        detail: String,
        leaving: Leaving,
    ) -> Result<bool, DbError> {
        let database = current_db(ctx);
        let allowed = self.raced(async {
            let (mut question, answer) = OpQuestion::new(call.op.clone(), call.class, detail);
            question.leaves_tx = leaving.leaves_tx;
            question.saves_earlier = leaving.saves_earlier;
            question.capped = leaving.capped;
            question.database = database;
            // A closed channel gives the question back, and dropping it is a no.
            drop(self.questions.send(question));
            Ok::<bool, DbError>(answer.await.unwrap_or(false))
        })?;
        // The interrupt may come between the two looks of one poll: a cancel drops the question
        // right after it, and that no is not the user's.
        if self.interrupter.is_interrupted(self.generation.get()) {
            return Err(DbError::Cancelled);
        }
        Ok(allowed)
    }
}

/// What the question about `call` shows: the call as it is sent, with its arguments as relaxed
/// Extended JSON (`loja.pedidos.deleteMany({})`). Where an aggregate writes comes before it
/// (`$out → loja.x: loja.c.aggregate([…])`). `leaves_tx` is as in [`Leaving`].
fn question(call: &Call<'_>, leaves_tx: bool) -> String {
    let mut first = match (call.method(), call.get(0)) {
        ("bulkWrite", Some(Bson::Array(items))) => Some(bulk(items, call.class, leaves_tx)),
        ("insertOne" | "insertMany", Some(data)) if call.class != OpClass::Admin => {
            Some(inserts(data))
        }
        _ => None,
    };
    let args = call.values.iter().map(|arg| match (first.take(), arg) {
        (Some(first), _) => first,
        (None, Some(arg)) => shown(arg),
        (None, None) => "undefined".into(),
    });
    let args = args.collect::<Vec<_>>().join(", ");
    let destination = destination(call).unwrap_or_default();
    format!("{destination}{}.{}({args})", target(call), call.method())
}

/// The start of a `text` that is too long, after a line that says so: nobody has to scroll to it.
fn part_of(text: &str) -> String {
    let start: String = text.chars().take(TEXT_MAX).collect();
    format!("{}\n{start}…", tr(Msg::MongoQuestionPart))
}

/// The database `call` is sent to.
fn database<'c>(call: &'c Call<'_>) -> &'c str {
    match call.method() {
        "adminCommand" => "admin",
        _ => &call.db,
    }
}

/// `loja.pedidos`: what `call` acts on.
fn target(call: &Call<'_>) -> String {
    let db = database(call);
    match &call.coll {
        Some(coll) => format!("{}.{}", whole_name(db), whole_name(coll)),
        None => whole_name(db),
    }
}

/// The `$out` or `$merge` that `call`, an aggregate or a command that is one, writes with: the
/// last one, which is where the server takes it.
fn writing_stage<'c>(call: &'c Call<'_>) -> Option<(&'c String, &'c Bson)> {
    fn pipeline_of(cmd: &Document) -> Option<&Bson> {
        let (name, value) = cmd.iter().next()?;
        match name.to_ascii_lowercase().as_str() {
            "aggregate" => cmd.get("pipeline"),
            "explain" => pipeline_of(value.as_document()?),
            _ => None,
        }
    }
    let first = call.get(0)?;
    let pipeline = match call.method() {
        "aggregate" => first,
        "runCommand" | "adminCommand" => pipeline_of(first.as_document()?)?,
        _ => return None,
    };
    let stages = pipeline.as_array()?.iter().rev();
    stages
        .filter_map(Bson::as_document)
        .flatten()
        .find(|(name, _)| matches!(name.as_str(), "$out" | "$merge"))
}

/// `$merge → loja.clientes: `, when `call` is an aggregate that writes.
fn destination(call: &Call<'_>) -> Option<String> {
    let (stage, spec) = writing_stage(call)?;
    // Both stages also take only the name.
    let into = match spec {
        Bson::Document(merge) if stage == "$merge" => merge.get("into").unwrap_or(spec),
        _ => spec,
    };
    let (db, coll) = match into {
        Bson::Document(to) => (to.get("db"), to.get("coll")),
        name => (None, Some(name)),
    };
    let db = db.map_or(Some(database(call)), Bson::as_str);
    let into = match (db, coll.and_then(Bson::as_str)) {
        (Some(db), Some(coll)) => format!("{}.{}", whole_name(db), whole_name(coll)),
        _ => shown(into),
    };
    Some(format!("{stage} → {into}: "))
}

/// How large a document is as it is sent.
fn size_of(document: &Bson) -> u64 {
    let bytes = document.as_document().map(bson::serialize_to_vec);
    // Every document of a call was already converted from JavaScript: it can be written.
    bytes.map_or(0, |b| b.map_or(0, |b| b.len() as u64))
}

/// `bytes` with one decimal in the largest unit it fills: `2.1 MB`.
fn size_text(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    let mut unit = "KB";
    for larger in ["MB", "GB"] {
        // What would be written as 1000.0.
        if size < 999.95 {
            break;
        }
        size /= 1000.0;
        unit = larger;
    }
    format!("{size:.1} {unit}")
}

/// What is inserted: a document, or how many a list has, their size and the first one.
fn inserts(data: &Bson) -> String {
    match data {
        Bson::Array(docs) if docs.len() > 1 => {
            let size = size_text(docs.iter().map(size_of).sum());
            let args: [(&str, &dyn Display); 2] = [("n", &docs.len()), ("size", &size)];
            let words = trf(Msg::MongoInsertDocuments, &args);
            words + &shown(&shortened(&docs[0]))
        }
        data => shown(&shortened(data)),
    }
}

/// The `items` of a `bulkWrite`: how many there are, of which kinds, the size of the documents it
/// inserts and, each with its position, the ones that the question is about: the destructive ones
/// when it is because of them, else all. Of the inserts only the first one is there, except in a
/// collection of the server's own.
fn bulk(items: &[Bson], class: OpClass, leaves_tx: bool) -> String {
    let is = |item: &Bson, kind: &str| item.as_document().is_some_and(|d| d.contains_key(kind));
    let kinds = BULK_OPERATIONS.iter().filter_map(|kind| {
        let of_kind = items.iter().filter(|item| is(item, kind));
        let n = of_kind.clone().count();
        let size = (*kind == "insertOne").then(|| {
            let documents = of_kind.filter_map(|item| {
                let insert = item.as_document()?.get_document(kind).ok()?;
                insert.get("document")
            });
            format!(" ({})", size_text(documents.map(size_of).sum()))
        });
        (n > 0).then(|| format!("{kind}: {n}{}", size.unwrap_or_default()))
    });
    let kinds = kinds.collect::<Vec<_>>().join(", ");
    let destructive = items.iter().filter(|i| bulk_item_is_destructive(i)).count();
    let msg = match class {
        OpClass::Admin => Msg::MongoBulkAllAdmin,
        _ if destructive > 0 => Msg::MongoBulkDestructive,
        _ => Msg::MongoBulkOperations,
    };
    let first_insert = items.iter().position(|item| is(item, "insertOne"));
    let all = class != OpClass::Destructive || leaves_tx;
    let about = items.iter().enumerate().filter_map(|(i, item)| {
        if class != OpClass::Admin && is(item, "insertOne") {
            (Some(i) == first_insert).then(|| format!("[{i}] {}", shown(&shortened(item))))
        } else {
            (all || bulk_item_is_destructive(item)).then(|| format!("[{i}] {}", shown(item)))
        }
    });
    let about = about.collect::<Vec<_>>().join(", ");
    let args: [(&str, &dyn Display); 3] =
        [("n", &items.len()), ("kinds", &kinds), ("k", &destructive)];
    trf(msg, &args) + &about
}

/// A document to insert with its long texts cut to [`DATA_MAX`] characters, each with its length.
fn shortened(data: &Bson) -> Bson {
    match data {
        Bson::String(text) if text.chars().nth(DATA_MAX).is_some() => {
            let start: String = text.chars().take(DATA_MAX).collect();
            format!("{start}… ({})", text.chars().count()).into()
        }
        Bson::Document(d) => {
            let fields = d.iter().map(|(name, b)| (name.clone(), shortened(b)));
            Bson::Document(fields.collect())
        }
        Bson::Array(items) => items.iter().map(shortened).collect::<Vec<_>>().into(),
        other => other.clone(),
    }
}

/// `b` as relaxed Extended JSON, whole. A backslash in it is already doubled, so an escape is
/// never taken for the text it is written with.
fn shown(b: &Bson) -> String {
    escaped(&relaxed_json(b))
}

/// `name` of a database or a collection, whole and with its backslashes doubled, as in JSON.
fn whole_name(name: &str) -> String {
    escaped(&name.replace('\\', r"\\"))
}

/// `text` with what nobody would see escaped.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match escape(c) {
            Some(code) => out.push_str(&code),
            None => out.push(c),
        }
    }
    out
}

/// [`whole_name`] for a message that is not a question: a name of more than [`NAME_MAX`]
/// characters, which no server takes, loses its middle to a `…`.
pub(super) fn shown_name(name: &str) -> String {
    if name.chars().nth(NAME_MAX).is_none() {
        return whole_name(name);
    }
    let half = NAME_MAX / 2;
    let start = name.char_indices().nth(half).map_or(0, |(i, _)| i);
    let end = name.char_indices().nth_back(half - 1).map_or(0, |(i, _)| i);
    format!(
        "{}…{}",
        whole_name(&name[..start]),
        whole_name(&name[end..])
    )
}

/// How `c` is written when it must not be shown as it is: `\u001b`, or `\u{e0061}` past
/// U+FFFF, where four digits would not tell its end.
fn escape(c: char) -> Option<String> {
    let code = u32::from(c);
    is_unseen(c).then(|| {
        if code > 0xffff {
            format!("\\u{{{code:x}}}")
        } else {
            format!("\\u{code:04x}")
        }
    })
}

/// Whether `c` is a control character, a separator of lines, or one that shows nothing by
/// itself: Unicode's default ignorable code points and the interlinear annotations.
fn is_unseen(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use bson::spec::BinarySubtype;
    use bson::{doc, Binary, JavaScriptCodeWithScope, Regex};

    use super::*;
    use crate::db::mongo::convert::MAX_DEPTH;

    /// The question about `method` of `db` (or of its collection `coll`).
    fn asked(db: &str, coll: Option<&str>, method: &str, args: &[Option<Bson>]) -> String {
        asked_as(OpClass::Destructive, db, coll, method, args)
    }

    fn asked_as(
        class: OpClass,
        db: &str,
        coll: Option<&str>,
        method: &str,
        args: &[Option<Bson>],
    ) -> String {
        let call = Call {
            op: format!("db.{method}"),
            db: db.into(),
            coll: coll.map(str::to_string),
            class,
            undefined_at: None,
            values: args,
        };
        question(&call, false)
    }

    fn of(args: &[Option<Bson>]) -> String {
        asked("loja", Some("c"), "m", args)
    }

    #[test]
    fn the_detail_is_the_call() {
        assert_eq!(of(&[Some(doc! {}.into())]), "loja.c.m({})");
        assert_eq!(
            asked("loja", None, "dropDatabase", &[]),
            "loja.dropDatabase()"
        );
        let args = [
            Some(Bson::Document(doc! {"a": 1_i64, "b": [true, null]})),
            None,
            Some("x".into()),
        ];
        assert_eq!(
            of(&args),
            r#"loja.c.m({"a":1,"b":[true,null]}, undefined, "x")"#
        );
        // Where it is sent, which is not the database it was called on.
        let args = [Some(doc! {"killOp": 1}.into())];
        let want = r#"admin.adminCommand({"killOp":1})"#;
        assert_eq!(asked("loja", None, "adminCommand", &args), want);
        let want = r#"loja.runCommand({"killOp":1})"#;
        assert_eq!(asked("loja", None, "runCommand", &args), want);
    }

    #[test]
    fn what_a_terminal_would_obey_is_escaped() {
        let hidden = "a\u{1b}[2J\u{9b}\u{7f}\u{202e}\n";
        let want = r#"loja.c.m("a\u001b[2J\u009b\u007f\u202e\n")"#;
        assert_eq!(of(&[Some(hidden.into())]), want);
        assert_eq!(
            asked("d\r", Some("x\u{1b}]0;"), "drop", &[]),
            r"d\u000d.x\u001b]0;.drop()"
        );
    }

    #[test]
    fn names_that_look_the_same_are_told_apart() {
        let unseen = [
            0xad, 0x34f, 0x61c, 0x115f, 0x1160, 0x17b4, 0x180b, 0x180e, 0x200b, 0x200d, 0x202e,
            0x2060, 0x206f, 0x3164, 0xfe00, 0xfe0f, 0xfeff, 0xffa0, 0xfff9, 0xfffb, 0x1d173,
            0xe0000, 0xe0061, 0xe007f, 0xe0100, 0xe01ef,
        ];
        for code in unseen {
            let c = char::from_u32(code).unwrap();
            let written = if code > 0xffff {
                format!("\\u{{{code:x}}}")
            } else {
                format!("\\u{code:04x}")
            };
            let name = whole_name(&format!("a{c}b"));
            assert_eq!(name, format!("a{written}b"));
            let text = of(&[Some(format!("a{c}b").into())]);
            assert_eq!(text, format!("loja.c.m(\"a{written}b\")"));
            // A name spelled like the escape is another name.
            assert_ne!(whole_name(&format!("a{written}b")), name);
            assert_ne!(of(&[Some(format!("a{written}b").into())]), text);
        }
        for seen in ["pedidos", "ação", "日本", "🎉", "a b"] {
            assert_eq!(whole_name(seen), seen);
        }
    }

    /// However long it is, and it is told apart from one that differs only in the middle.
    #[test]
    fn a_name_is_shown_whole() {
        let tenant = |n: &str| format!("analytics_prod_events_tenant_{n}_region_us_archive_2024");
        for name in [
            tenant("0412"),
            tenant("0977"),
            "é".repeat(253),
            "n".repeat(3000),
        ] {
            let text = asked("d", Some(&name), "drop", &[]);
            assert_eq!(text, format!("d.{name}.drop()"));
            let stage = doc! {"$out": {"db": name.as_str(), "coll": name.as_str()}};
            let text = asked("d", Some("c"), "aggregate", &[Some(vec![stage].into())]);
            let start = format!("$out → {name}.{name}: d.c.aggregate([");
            assert!(text.starts_with(&start), "{text}");
        }
    }

    /// No server takes such a name, and no message needs all of it.
    #[test]
    fn an_absurd_name_is_bounded_in_a_message() {
        for name in ["é".repeat(255), "\u{e0061}".repeat(200), r"a\b".to_string()] {
            assert_eq!(shown_name(&name), whole_name(&name));
        }
        let long = |end: &str| format!("{}{end}", "\u{e0061}".repeat(1 << 20));
        let (a, b) = (shown_name(&long("_2025")), shown_name(&long("_2026")));
        assert_ne!(a, b);
        assert!(a.contains('…') && a.ends_with("_2025"), "{a}");
        assert!(a.chars().count() < 5000);
    }

    /// The end of any value may be what decides.
    #[test]
    fn a_value_is_shown_whole() {
        let long = "\u{e9}\n\"\\\u{200b}x".repeat(100);
        let scoped = JavaScriptCodeWithScope {
            code: long.clone(),
            scope: doc! {"a": long.as_str()},
        };
        for value in [
            Bson::String(long.clone()),
            Bson::Symbol(long.clone()),
            Bson::JavaScriptCode(long.clone()),
            Bson::JavaScriptCodeWithScope(scoped),
            Bson::RegularExpression(Regex {
                pattern: long.as_str().try_into().unwrap(),
                options: "i".try_into().unwrap(),
            }),
            Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: vec![7; 600],
            }),
            Bson::Document(doc! {long.as_str(): 1}),
            Bson::DateTime(bson::DateTime::MIN),
            Bson::Double(f64::NAN),
            Bson::Null,
        ] {
            let json = relaxed_json(&value).replace('\u{200b}', r"\u200b");
            let text = of(&[Some(doc! {"a": [value], "z": 0}.into())]);
            assert_eq!(text, format!("loja.c.m({{\"a\":[{json}],\"z\":0}})"));
        }
    }

    /// Only there, and only when its class is not Admin.
    #[test]
    fn a_long_text_to_insert_is_cut_with_its_length() {
        let doc = |n: usize| {
            let text = "é".repeat(n);
            Bson::Document(
                doc! {"_id": n as i32, "a": [{"b": text}], "c": Bson::Symbol("s".repeat(90))},
            )
        };
        let json = |text: &str, n: usize| {
            let symbol = "s".repeat(90);
            format!(r#"{{"_id":{n},"a":[{{"b":"{text}"}}],"c":{{"$symbol":"{symbol}"}}}}"#)
        };
        let whole = |n: usize| json(&"é".repeat(n), n);
        let cut = |n: usize| json(&format!("{}… ({n})", "é".repeat(80)), n);
        let docs = |all: &[usize]| Bson::Array(all.iter().map(|n| doc(*n)).collect());
        let bytes = [81, 82].map(|n| bson::serialize_to_vec(&doc(n)).unwrap().len());
        let size = size_text(bytes.iter().sum::<usize>() as u64);
        let count = trf(Msg::MongoInsertDocuments, &[("n", &2), ("size", &size)]);
        for (class, method, data, want) in [
            (OpClass::Write, "insertOne", doc(80), whole(80)),
            (OpClass::Write, "insertOne", doc(81), cut(81)),
            (
                OpClass::Write,
                "insertMany",
                docs(&[81]),
                format!("[{}]", cut(81)),
            ),
            (
                OpClass::Write,
                "insertMany",
                docs(&[81, 82]),
                format!("{count}{}", cut(81)),
            ),
            (OpClass::Admin, "insertOne", doc(81), whole(81)),
            (
                OpClass::Admin,
                "insertMany",
                docs(&[81, 82]),
                format!("[{},{}]", whole(81), whole(82)),
            ),
            // Not a document to insert.
            (OpClass::Write, "deleteMany", doc(81), whole(81)),
        ] {
            let text = asked_as(class, "d", Some("c"), method, &[Some(data)]);
            assert_eq!(text, format!("d.c.{method}({want})"));
        }
    }

    /// At any depth.
    #[test]
    fn every_field_and_item_is_there() {
        let mut nested = Bson::Document(doc! {"last": 0});
        for i in 1..MAX_DEPTH {
            nested = if i % 2 == 0 {
                Bson::Array(vec![1.into(), nested, 2.into()])
            } else {
                Bson::Document(doc! {"a": 1, "b": nested, "c": 2})
            };
        }
        let many: Document = (0..200).map(|i| (format!("k{i}"), i.into())).collect();
        for arg in [nested, many.into()] {
            let text = of(&[Some(arg.clone())]);
            assert_eq!(text, format!("loja.c.m({})", relaxed_json(&arg)));
        }
    }

    #[test]
    fn a_size_has_one_decimal() {
        for (bytes, want) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 KB"),
            (1949, "1.9 KB"),
            (999_949, "999.9 KB"),
            (999_950, "1.0 MB"),
            (2_100_000, "2.1 MB"),
            (999_999_999, "1.0 GB"),
            (12_340_000_000, "12.3 GB"),
            (4_000_000_000_000, "4000.0 GB"),
        ] {
            assert_eq!(size_text(bytes), want);
        }
    }

    #[test]
    fn a_text_too_long_says_that_it_is_a_part() {
        let part = part_of(&"é".repeat(TEXT_MAX + 1));
        let want = format!("{}\n{}…", tr(Msg::MongoQuestionPart), "é".repeat(TEXT_MAX));
        assert_eq!(part, want);
    }

    #[test]
    fn a_bulk_shows_what_it_is_asked_about() {
        let item = |text: &str| -> Bson { serde_json::from_str::<Bson>(text).unwrap() };
        let insert = r#"{"insertOne":{"document":{"_id":1}}}"#;
        let one = r#"{"updateOne":{"filter":{"a":1},"update":{"$set":{"b":2}}}}"#;
        let all = r#"{"deleteMany":{"filter":{}}}"#;
        let items = [insert, all, insert, one, insert, one, all].map(item);
        let args = [
            Some(Bson::Array(items.to_vec())),
            Some(doc! {"ordered": false}.into()),
        ];
        let asked = |class, leaves_tx| {
            let call = Call {
                op: "db.c.bulkWrite".into(),
                db: "loja".into(),
                coll: Some("c".into()),
                class,
                undefined_at: None,
                values: &args,
            };
            question(&call, leaves_tx)
        };
        let counts: [(&str, &dyn Display); 3] = [
            ("n", &7),
            // `{_id: 1}` has 14 bytes.
            ("kinds", &"deleteMany: 2, insertOne: 3 (42 B), updateOne: 2"),
            ("k", &2),
        ];
        let destructive = format!("[0] {insert}, [1] {all}, [6] {all}");
        let every = [insert, all, insert, one, insert, one, all];
        let every = every.iter().enumerate();
        let every = every.map(|(i, item)| format!("[{i}] {item}"));
        let every = every.collect::<Vec<_>>().join(", ");
        let writes = format!("[0] {insert}, [1] {all}, [3] {one}, [5] {one}, [6] {all}");
        for (class, leaves_tx, msg, shown) in [
            (
                OpClass::Destructive,
                false,
                Msg::MongoBulkDestructive,
                &destructive,
            ),
            (
                OpClass::Destructive,
                true,
                Msg::MongoBulkDestructive,
                &writes,
            ),
            (OpClass::Admin, false, Msg::MongoBulkAllAdmin, &every),
        ] {
            let words = trf(msg, &counts);
            let want = format!("loja.c.bulkWrite({words}{shown}, {{\"ordered\":false}})");
            assert_eq!(asked(class, leaves_tx), want);
        }
    }

    /// What each method that asks shows of a call, in this order.
    #[test]
    fn a_long_call_shows_its_effect() {
        let pad = "x".repeat(400);
        let pad = pad.as_str();
        let long = "n".repeat(250);
        let long = long.as_str();
        let noise = || doc! {"note": {"$ne": pad}};
        let stage =
            |stage: Document| Bson::Array(vec![doc! {"$match": noise()}.into(), stage.into()]);
        let insert =
            |i: i32| Bson::Document(doc! {"insertOne": {"document": {"_id": i, "a": pad}}});
        let bulk = |first: Document| {
            let mut items = vec![Bson::Document(first)];
            items.extend((0..40).map(insert));
            Bson::Array(items)
        };
        let far = format!("$merge → outra.{long}: loja.c.aggregate([");
        let name = format!("\"{long}\"");
        let to = format!("\"to\":\"loja.{}\"", &long[..245]);
        let doc = Bson::Document;
        let cases: Vec<(&str, Vec<Bson>, Vec<&str>)> = vec![
            (
                "aggregate",
                vec![stage(doc! {"$out": "clientes"})],
                vec!["$out → loja.clientes: loja.c.aggregate([", "$ne"],
            ),
            (
                "aggregate",
                vec![stage(
                    doc! {"$out": {"db": "outra", "coll": "a\u{1b}b", "timeseries": {"timeField": "t"}}},
                )],
                vec![
                    "$out → outra.a\\u001bb: loja.c.aggregate([",
                    "\"timeseries\":{\"timeField\":\"t\"}",
                ],
            ),
            (
                "aggregate",
                vec![
                    stage(doc! {"$merge": "clientes"}),
                    doc(doc! {"let": noise()}),
                ],
                vec!["$merge → loja.clientes: loja.c.aggregate(["],
            ),
            (
                "aggregate",
                vec![stage(doc! {"$merge": {
                    "on": [pad, pad],
                    "whenMatched": "replace",
                    "whenNotMatched": "discard",
                    "into": {"db": "outra", "coll": long},
                }})],
                vec![
                    &far,
                    "\"whenMatched\":\"replace\"",
                    "\"whenNotMatched\":\"discard\"",
                ],
            ),
            (
                "aggregate",
                vec![stage(doc! {"$merge": {
                    "into": "clientes",
                    "whenMatched": [{"$set": {"a": pad}}, {"$unset": "b"}],
                }})],
                vec![
                    "$merge → loja.clientes: loja.c.aggregate([",
                    "\"whenMatched\":[{\"$set\"",
                    "{\"$unset\":\"b\"}",
                ],
            ),
            (
                "createIndex",
                vec![
                    doc(doc! {"a": 1, pad: 1}),
                    doc(doc! {
                        "name": long,
                        "partialFilterExpression": noise(),
                        "collation": {"locale": pad},
                        "unique": true,
                        "expireAfterSeconds": 0,
                    }),
                ],
                vec![
                    "loja.c.createIndex({\"a\":1,\"xxx",
                    "\"name\":\"nnn",
                    "nnn\",",
                    "\"partialFilterExpression\":{\"note\"",
                    "\"collation\"",
                    "\"unique\":true",
                    "\"expireAfterSeconds\":0",
                ],
            ),
            (
                "createIndexes",
                vec![
                    Bson::Array(
                        (0..90)
                            .map(|i| doc! {format!("campo{i}"): 1}.into())
                            .collect(),
                    ),
                    doc(doc! {"expireAfterSeconds": 0, "unique": true}),
                ],
                vec![
                    "{\"campo0\":1}",
                    "{\"campo89\":1}]",
                    "\"expireAfterSeconds\":0",
                    "\"unique\":true",
                ],
            ),
            (
                "renameCollection",
                vec![long.into(), true.into()],
                vec!["loja.c.renameCollection(", &name, ", true)"],
            ),
            (
                "createCollection",
                vec![
                    long.into(),
                    doc(doc! {"validator": noise(), "capped": true, "expireAfterSeconds": 1}),
                ],
                vec![
                    &name,
                    "\"validator\"",
                    "\"capped\":true",
                    "\"expireAfterSeconds\":1",
                ],
            ),
            (
                "createView",
                vec![
                    "v".into(),
                    long.into(),
                    stage(doc! {"$project": {"a": 1}}),
                    doc(doc! {"collation": {"locale": "pt"}}),
                ],
                vec![
                    "\"v\", ",
                    &name,
                    "{\"$project\":{\"a\":1}}",
                    "\"collation\":{\"locale\":\"pt\"}",
                ],
            ),
            (
                "dropIndexes",
                vec![Bson::Array(
                    (0..90).map(|i| format!("indice_{i}").into()).collect(),
                )],
                vec!["\"indice_0\"", "\"indice_89\"])"],
            ),
            (
                "updateMany",
                vec![
                    doc(noise()),
                    doc(doc! {"$set": {"a": pad}}),
                    doc(doc! {"upsert": true}),
                ],
                vec![
                    "({\"note\":{\"$ne\":\"xxx",
                    "{\"$set\":{\"a\":\"xxx",
                    "{\"upsert\":true})",
                ],
            ),
            (
                "updateOne",
                vec![doc(noise()), doc(doc! {"$unset": {"a": 1}})],
                vec!["({\"note\":{\"$ne\":\"xxx", "{\"$unset\":{\"a\":1}})"],
            ),
            (
                "replaceOne",
                vec![doc(noise()), doc(doc! {})],
                vec!["({\"note\":{\"$ne\":\"xxx", ", {})"],
            ),
            (
                "findOneAndReplace",
                vec![
                    doc(noise()),
                    doc(doc! {"a": pad, "b": 1}),
                    doc(doc! {"sort": {"a": pad}, "upsert": true}),
                ],
                vec![
                    "\"$ne\":\"xxx",
                    "{\"a\":\"xxx",
                    "\"b\":1}",
                    "\"sort\"",
                    "\"upsert\":true",
                ],
            ),
            (
                "findOneAndDelete",
                vec![doc(noise()), doc(doc! {"sort": {"a": -1}})],
                vec!["\"$ne\":\"xxx", "{\"sort\":{\"a\":-1}})"],
            ),
            (
                "deleteMany",
                vec![doc(doc! {"a": pad, "$or": [{}, {"b": pad}]})],
                vec!["{\"a\":\"xxx", "\"$or\":[{},{\"b\":\"xxx"],
            ),
            (
                "insertMany",
                vec![
                    Bson::Array(vec![doc! {"a": pad}.into(); 3]),
                    doc(doc! {"ordered": false}),
                ],
                vec!["insertMany(3 ", ": {\"a\":\"xxx", "{\"ordered\":false})"],
            ),
            (
                "bulkWrite",
                vec![
                    bulk(
                        doc! {"updateMany": {"filter": noise(), "update": {"$unset": {"a": 1}}, "upsert": true}},
                    ),
                    doc(doc! {"ordered": false}),
                ],
                vec![
                    "loja.c.bulkWrite(41 ",
                    "insertOne: 40",
                    "updateMany: 1",
                    "{\"updateMany\":{\"filter\":{\"note\"",
                    "\"update\":{\"$unset\":{\"a\":1}}",
                    "\"upsert\":true",
                    "{\"ordered\":false})",
                ],
            ),
            (
                "runCommand",
                vec![doc(doc! {
                    "mapReduce": "c",
                    "map": pad,
                    "reduce": pad,
                    "query": noise(),
                    "out": {"replace": long, "db": "outra"},
                })],
                vec![
                    "{\"mapReduce\":\"c\"",
                    "\"map\"",
                    "\"query\"",
                    "\"out\":{\"replace\":",
                    &name,
                    "\"db\":\"outra\"}",
                ],
            ),
            (
                "runCommand",
                vec![doc(doc! {
                    "collMod": "c",
                    "comment": pad,
                    "index": {"name": pad, "expireAfterSeconds": 0},
                    "validator": noise(),
                })],
                vec![
                    "{\"collMod\":\"c\"",
                    "\"index\":{\"name\":\"xxx",
                    "\"expireAfterSeconds\":0",
                    "\"validator\"",
                ],
            ),
            (
                "runCommand",
                vec![doc(
                    doc! {"delete": "c", "deletes": [{"q": noise(), "limit": 0}]},
                )],
                vec!["{\"delete\":\"c\"", "\"q\":{\"note\"", "\"limit\":0"],
            ),
            (
                "runCommand",
                vec![doc(doc! {
                    "aggregate": "c",
                    "pipeline": stage(doc! {"$out": "clientes"}),
                    "cursor": {},
                })],
                vec![
                    "$out → loja.clientes: loja.runCommand({\"aggregate\":\"c\"",
                    "\"cursor\":{}",
                ],
            ),
            (
                "runCommand",
                vec![doc(doc! {"createIndexes": "c", "indexes": [{
                    "key": {"a": 1, pad: 1},
                    "name": long,
                    "partialFilterExpression": noise(),
                    "collation": {"locale": pad},
                    "weights": noise(),
                    "wildcardProjection": noise(),
                    "storageEngine": noise(),
                    "expireAfterSeconds": 0,
                }]})],
                vec![
                    "{\"createIndexes\":\"c\"",
                    "\"key\":{\"a\":1",
                    &name,
                    "\"wildcardProjection\":{\"note\"",
                    "\"expireAfterSeconds\":0",
                ],
            ),
            (
                "adminCommand",
                vec![doc(doc! {
                    "renameCollection": format!("loja.{}", &long[..245]),
                    "comment": pad,
                    "to": format!("loja.{}", &long[..245]),
                    "dropTarget": true,
                })],
                vec![
                    "admin.adminCommand({\"renameCollection\":\"loja.nnn",
                    &to,
                    "\"dropTarget\":true",
                ],
            ),
        ];
        let mut missing = Vec::new();
        for (method, args, wants) in cases {
            let args: Vec<Option<Bson>> = args.into_iter().map(Some).collect();
            let coll = (!method.ends_with("Command")).then_some("c");
            let text = asked_as(OpClass::Write, "loja", coll, method, &args);
            let mut rest = text.as_str();
            for want in wants {
                match rest.split_once(want) {
                    Some((_, after)) => rest = after,
                    None => missing.push(format!("{method}: {want}\n  in {text}")),
                }
            }
            // Only the documents to insert are not all there.
            let inserts = matches!(method, "insertMany" | "bulkWrite");
            if text.contains('…') != inserts || text.chars().count() > TEXT_MAX {
                missing.push(format!("{method}: not whole\n  in {text}"));
            }
        }
        assert!(missing.is_empty(), "{}", missing.join("\n"));
    }

    #[test]
    fn the_words_of_a_bulk() {
        use crate::i18n::{textf, Locale};
        let args: [(&str, &dyn Display); 3] = [
            ("n", &41),
            ("kinds", &"deleteMany: 2, insertOne: 39"),
            ("k", &2),
        ];
        for (locale, none, some, all) in [
            (
                Locale::En,
                "41 operations (deleteMany: 2, insertOne: 39): ",
                "41 operations (deleteMany: 2, insertOne: 39), 2 destructive: ",
                "41 operations (deleteMany: 2, insertOne: 39), all administrative: ",
            ),
            (
                Locale::PtBr,
                "41 operações (deleteMany: 2, insertOne: 39): ",
                "41 operações (deleteMany: 2, insertOne: 39), 2 destrutivas: ",
                "41 operações (deleteMany: 2, insertOne: 39), todas administrativas: ",
            ),
        ] {
            assert_eq!(textf(locale, Msg::MongoBulkOperations, &args), none);
            assert_eq!(textf(locale, Msg::MongoBulkDestructive, &args), some);
            assert_eq!(textf(locale, Msg::MongoBulkAllAdmin, &args), all);
        }
    }
}
