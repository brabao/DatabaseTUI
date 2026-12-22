//! The question of an operation that needs a person's yes ([`Verdict::Ask`]).
//!
//! [`Shared::confirm`] sends an [`OpQuestion`] to the session and blocks the engine thread on
//! its answer, raced against the interrupter: no JavaScript runs meanwhile, nor from the answer
//! to the sending. Only a yes lets the operation run. A no, a question somebody dropped and a
//! channel nobody reads are [`DbError::OpDeclined`], which ends the statement like a refusal;
//! an interrupt is a cancel, whatever the answer was.
//!
//! The question of the AI agent's session also says what becomes of the transaction
//! ([`Leaving`]), which is decided before the question and is where the operation then runs.
//!
//! What the question shows ([`detail`]) comes from the arguments as they were converted, which
//! are what is sent, and never from the script. Nobody approves what they do not see: every field
//! and every item is there, at any depth, and only a long text, code or binary value is cut,
//! with its length. The documents to insert are the exception: they are counted, and the first
//! one is shown. A call whose text has more than [`TEXT_MAX`] characters cannot be approved: the
//! AI agent gets an error, and a person a question that says that it shows only a part.
//!
//! The arguments may hold anything and end on a terminal: control characters are escaped, and so
//! are those nobody sees ([`is_unseen`]), or two different calls would look the same.

use std::fmt::Display;

use bson::raw::CString;
use bson::{Binary, Bson, Document, Regex};
use rquickjs::Ctx;

use super::shell::{throw_error, Call};
use super::Shared;
use crate::db::mongo::barrier::{bulk_item_is_destructive, OpClass, Verdict};
use crate::db::mongo::convert::relaxed_json;
use crate::db::mongo::writes::BULK_OPERATIONS;
use crate::db::types::OpQuestion;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};

/// The most characters that a question shows.
const TEXT_MAX: usize = 4000;

/// The most characters of a text, a code or a binary value that a question shows.
const LEAF_MAX: usize = 80;

/// The most characters of a name that a message shows whole. A server takes at most 255 bytes for
/// a database and its collection together.
const NAME_MAX: usize = 255;

/// What an operation does to the session's transaction, for the question about it
/// ([`OpQuestion::leaves_tx`], [`OpQuestion::saves_earlier`]).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Leaving {
    /// It runs outside.
    pub(super) leaves_tx: bool,
    /// One is open, which it commits.
    pub(super) saves_earlier: bool,
}

impl Shared {
    /// Asks about the operation of `call` when its `verdict` is a question: `Ok` when it may
    /// run. Anything but a yes is kept, and nothing JavaScript does goes past it. Only a call that
    /// the AI agent has to split is an error like that of a wrong argument: nobody was asked.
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
                let text = question(call, leaving.leaves_tx);
                if text.is_cut() && self.policy.get().is_free_agent() {
                    let args: [(&str, &dyn Display); 2] = [("n", &text.len), ("max", &TEXT_MAX)];
                    let message = trf(Msg::MongoQuestionTooLong, &args);
                    return Err(throw_error(ctx, true, &message));
                }
                self.ask(call, text.finish(), leaving)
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
    fn ask(&self, call: &Call<'_>, detail: String, leaving: Leaving) -> Result<bool, DbError> {
        let allowed = self.raced(async {
            let (mut question, answer) = OpQuestion::new(call.op.clone(), call.class, detail);
            question.leaves_tx = leaving.leaves_tx;
            question.saves_earlier = leaving.saves_earlier;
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
fn question(call: &Call<'_>, leaves_tx: bool) -> Line {
    let mut line = Line::default();
    write_destination(&mut line, call);
    line.push_shown(&format!("{}.{}(", target(call), call.method()));
    let mut args = call.values.iter();
    let counted = match call.method() {
        "bulkWrite" => write_bulk(&mut line, call, leaves_tx),
        "insertMany" => write_inserts(&mut line, call),
        _ => false,
    };
    if counted {
        args.next();
    }
    // Of a command, the names in it are shown whole too.
    let names = match call.method() {
        "runCommand" | "adminCommand" => 3,
        _ => 1,
    };
    for (i, arg) in args.enumerate() {
        if i > 0 || counted {
            line.push_shown(", ");
        }
        match arg {
            Some(arg) => write_value(&mut line, arg, names),
            None => line.push_shown("undefined"),
        }
    }
    line.push_shown(")");
    line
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
        Some(coll) => format!("{}.{}", shown_name(db), shown_name(coll)),
        None => shown_name(db),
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

/// `$merge → loja.clientes {"whenMatched":"replace"}: `, when `call` is an aggregate that writes.
fn write_destination(line: &mut Line, call: &Call<'_>) {
    let Some((stage, spec)) = writing_stage(call) else {
        return;
    };
    // Both stages also take only the name.
    let (into, own): (&Bson, &[&str]) = match spec {
        Bson::Document(merge) if stage == "$merge" => {
            (merge.get("into").unwrap_or(spec), &["into"])
        }
        _ => (spec, &["db", "coll"]),
    };
    let (db, coll) = match into {
        Bson::Document(to) => (to.get("db"), to.get("coll")),
        name => (None, Some(name)),
    };
    let db = db.map_or(Some(database(call)), Bson::as_str);
    line.push_shown(&format!("{stage} → "));
    match (db, coll.and_then(Bson::as_str)) {
        (Some(db), Some(coll)) => {
            line.push_shown(&format!("{}.{}", shown_name(db), shown_name(coll)));
        }
        _ => write_value(line, into, 0),
    }
    let mut rest = spec.as_document().cloned().unwrap_or_default();
    for name in own {
        rest.remove(name);
    }
    if !rest.is_empty() {
        line.push_shown(" ");
        write_document(line, &rest, 0);
    }
    line.push_shown(": ");
}

/// The first argument of an `insertMany` of more than one document: how many, and the first.
/// Whether it was written.
fn write_inserts(line: &mut Line, call: &Call<'_>) -> bool {
    match call.get(0) {
        Some(Bson::Array(docs)) if docs.len() > 1 => {
            line.push_shown(&trf(Msg::MongoInsertDocuments, &[("n", &docs.len())]));
            write_value(line, &docs[0], 0);
            true
        }
        _ => false,
    }
}

/// The first argument of a `bulkWrite`: how many operations it has, of which kinds, and, each
/// with its position, the first insert and every other operation that the question is about:
/// the destructive ones when it is because of them, else all. Whether it was written.
fn write_bulk(line: &mut Line, call: &Call<'_>, leaves_tx: bool) -> bool {
    let Some(Bson::Array(items)) = call.get(0) else {
        return false;
    };
    let is = |item: &Bson, kind: &str| item.as_document().is_some_and(|d| d.contains_key(kind));
    let kinds = BULK_OPERATIONS.iter().filter_map(|kind| {
        let n = items.iter().filter(|item| is(item, kind)).count();
        (n > 0).then(|| format!("{kind}: {n}"))
    });
    let kinds = kinds.collect::<Vec<_>>().join(", ");
    let destructive = items.iter().filter(|i| bulk_item_is_destructive(i)).count();
    let msg = match call.class {
        OpClass::Admin => Msg::MongoBulkAllAdmin,
        _ if destructive > 0 => Msg::MongoBulkDestructive,
        _ => Msg::MongoBulkOperations,
    };
    let args: [(&str, &dyn Display); 3] =
        [("n", &items.len()), ("kinds", &kinds), ("k", &destructive)];
    line.push_shown(&trf(msg, &args));
    let all = call.class != OpClass::Destructive || leaves_tx;
    let first_insert = items.iter().position(|item| is(item, "insertOne"));
    let shown = items.iter().enumerate().filter(|(i, item)| {
        if is(item, "insertOne") {
            Some(*i) == first_insert
        } else {
            all || bulk_item_is_destructive(item)
        }
    });
    for (done, (i, item)) in shown.enumerate() {
        let comma = if done > 0 { ", " } else { "" };
        line.push_shown(&format!("{comma}[{i}] "));
        write_value(line, item, 0);
    }
    true
}

/// The start of a text of any length, and the length of all of it.
#[derive(Default)]
struct Line {
    /// At most [`TEXT_MAX`] characters.
    text: String,
    /// The characters written, those not in `text` included.
    len: usize,
}

impl Line {
    /// Adds text that can be shown as it is.
    fn push_shown(&mut self, text: &str) {
        for c in text.chars() {
            if self.len < TEXT_MAX {
                self.text.push(c);
            }
            self.len += 1;
        }
    }

    /// Adds JSON, escaping what nobody would see. A backslash in it is already doubled, so an
    /// escape is never taken for the text it is written with.
    fn push_json(&mut self, json: &str) {
        for c in json.chars() {
            match escape(c) {
                Some(code) => self.push_shown(&code),
                None => self.push_shown(c.encode_utf8(&mut [0; 4])),
            }
        }
    }

    fn is_cut(&self) -> bool {
        self.len > TEXT_MAX
    }

    /// The text. When it is only a part, a line before it says so: nobody has to scroll to it.
    fn finish(self) -> String {
        if self.is_cut() {
            format!("{}\n{}…", tr(Msg::MongoQuestionPart), self.text)
        } else {
            self.text
        }
    }
}

/// Writes `b` as [`relaxed_json`] does, but for the long texts, codes and binary values in it,
/// which are cut to [`LEAF_MAX`] characters (see [`write_text`]). `names` is how many documents
/// deep a text may be a name, which has [`NAME_MAX`].
fn write_value(line: &mut Line, b: &Bson, names: usize) {
    let mut length = 0;
    let mut start = |text: &str| -> String {
        let n = text.chars().count();
        length += n;
        text.chars().take(LEAF_MAX).collect()
    };
    let leaf = match b {
        Bson::Document(d) => return write_document(line, d, names.saturating_sub(1)),
        Bson::Array(items) => {
            line.push_shown("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    line.push_shown(",");
                }
                write_value(line, item, names);
            }
            return line.push_shown("]");
        }
        Bson::String(s) => return write_text(line, s, if names > 0 { NAME_MAX } else { LEAF_MAX }),
        Bson::JavaScriptCodeWithScope(c) => {
            line.push_shown("{\"$code\":");
            write_text(line, &c.code, LEAF_MAX);
            line.push_shown(",\"$scope\":");
            write_document(line, &c.scope, 0);
            return line.push_shown("}");
        }
        Bson::Symbol(s) => Bson::Symbol(start(s)),
        Bson::JavaScriptCode(s) => Bson::JavaScriptCode(start(s)),
        Bson::RegularExpression(r) => {
            // Part of a text without a NUL has none.
            let mut part = |text: &CString| {
                let part = start(text.as_str()).try_into();
                part.unwrap_or_else(|_| text.clone())
            };
            Bson::RegularExpression(Regex {
                pattern: part(&r.pattern),
                options: part(&r.options),
            })
        }
        // In base64 every three bytes are four characters.
        Bson::Binary(bin) => {
            length = bin.bytes.len().div_ceil(3) * 4;
            let part = bin.bytes.len().min(LEAF_MAX / 4 * 3);
            Bson::Binary(Binary {
                subtype: bin.subtype,
                bytes: bin.bytes[..part].to_vec(),
            })
        }
        // Of a fixed size, but for a `DbPointer`: deprecated, and its parts cannot be read.
        other => other.clone(),
    };
    line.push_json(&relaxed_json(&leaf));
    write_length(line, length, LEAF_MAX);
}

fn write_document(line: &mut Line, d: &Document, names: usize) {
    line.push_shown("{");
    for (i, (name, value)) in d.iter().enumerate() {
        if i > 0 {
            line.push_shown(",");
        }
        write_text(line, name, NAME_MAX);
        line.push_shown(":");
        write_value(line, value, names);
    }
    line.push_shown("}");
}

/// Writes `text` between quotes, or the first `max` characters of a longer one and its length:
/// `"abc"… (400)`. What is outside the quotes is never part of it.
fn write_text(line: &mut Line, text: &str, max: usize) {
    let start: String = text.chars().take(max).collect();
    line.push_json(&relaxed_json(&Bson::String(start)));
    write_length(line, text.chars().count(), max);
}

fn write_length(line: &mut Line, length: usize, max: usize) {
    if length > max {
        line.push_shown(&format!("… ({length})"));
    }
}

/// `name` of a database, collection or method as a message shows it: whole, escaped and with its
/// backslashes doubled. One of more than [`NAME_MAX`] characters, which no server takes, loses
/// its middle to a `…`.
pub(super) fn shown_name(name: &str) -> String {
    let written = |part: &str| -> String {
        let one = |c| match c {
            '\\' => r"\\".to_string(),
            c => escape(c).unwrap_or_else(|| c.to_string()),
        };
        part.chars().map(one).collect()
    };
    if name.chars().nth(NAME_MAX).is_none() {
        return written(name);
    }
    let half = NAME_MAX / 2;
    let start = name.char_indices().nth(half).map_or(0, |(i, _)| i);
    let end = name.char_indices().nth_back(half - 1).map_or(0, |(i, _)| i);
    format!("{}…{}", written(&name[..start]), written(&name[end..]))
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
    use std::time::{Duration, Instant};

    use bson::doc;
    use bson::spec::BinarySubtype;
    use bson::JavaScriptCodeWithScope;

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
        question(&call, false).finish()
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
            let name = shown_name(&format!("a{c}b"));
            assert_eq!(name, format!("a{written}b"));
            let text = of(&[Some(format!("a{c}b").into())]);
            assert_eq!(text, format!("loja.c.m(\"a{written}b\")"));
            // A name spelled like the escape is another name.
            assert_ne!(shown_name(&format!("a{written}b")), name);
            assert_ne!(of(&[Some(format!("a{written}b").into())]), text);
        }
        for seen in ["pedidos", "ação", "日本", "🎉", "a b"] {
            assert_eq!(shown_name(seen), seen);
        }
    }

    /// Names that differ only in the middle are told apart.
    #[test]
    fn a_name_is_shown_whole() {
        let tenant = |n: &str| format!("analytics_prod_events_tenant_{n}_region_us_archive_2024");
        let args = [Some(doc! {"a": "x".repeat(300)}.into())];
        let rest = |name: &str, text: String| text.strip_prefix(name).unwrap().to_string();
        let short = rest("d.c", asked("d", Some("c"), "deleteMany", &args));
        assert_eq!(
            short,
            format!(".deleteMany({{\"a\":\"{}\"… (300)}})", "x".repeat(80))
        );
        // The longest name of a collection, in a database of one letter.
        for name in [tenant("0412"), tenant("0977"), "é".repeat(253)] {
            assert_eq!(shown_name(&name), name);
            let text = asked("d", Some(&name), "deleteMany", &args);
            assert_eq!(rest(&format!("d.{name}"), text), short);
        }
        // However long its escapes are.
        let name = "\u{e0061}".repeat(200);
        assert_eq!(shown_name(&name), r"\u{e0061}".repeat(200));
    }

    /// No server takes such a name: only the work and the text must have an end.
    #[test]
    fn an_absurd_name_is_bounded() {
        let long = |end: &str| format!("{}{end}", "\u{e0061}".repeat(1 << 20));
        let (a, b) = (shown_name(&long("_2025")), shown_name(&long("_2026")));
        assert_ne!(a, b);
        assert!(a.contains('…') && a.ends_with("_2025"), "{a}");
        let name = long("");
        let started = Instant::now();
        for _ in 0..1000 {
            let text = asked("d", Some(&name), "drop", &[]);
            assert!(text.ends_with(".drop()"), "{text}");
            assert!(text.chars().count() < 5000);
        }
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    /// Only a long text, code or binary value is cut, and says how long it is.
    #[test]
    fn a_leaf_is_cut_with_its_length() {
        let long = "\u{e9}\n\"\\\u{200b}x".repeat(20);
        let binary = |len: usize| {
            Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: vec![0; len],
            })
        };
        let regex = |pattern: &str| {
            Bson::RegularExpression(Regex {
                pattern: pattern.try_into().unwrap(),
                options: "i".try_into().unwrap(),
            })
        };
        let scoped = |code: &str| {
            Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
                code: code.into(),
                scope: doc! {"a": 1},
            })
        };
        let written = |b: &Bson| {
            let json = relaxed_json(b);
            let one = |c| escape(c).unwrap_or_else(|| c.to_string());
            json.chars().map(one).collect::<String>()
        };
        let start: String = long.chars().take(LEAF_MAX).collect();
        for (whole, part, length) in [
            (long.as_str().into(), start.as_str().into(), 120),
            (Bson::Symbol(long.clone()), Bson::Symbol(start.clone()), 120),
            (
                Bson::JavaScriptCode(long.clone()),
                Bson::JavaScriptCode(start.clone()),
                120,
            ),
            // The one of its options too.
            (regex(&long), regex(&start), 121),
            (binary(61), binary(60), 84),
        ] {
            let of = |b: Bson| of(&[Some(doc! {"a": [b], "z": 0}.into())]);
            let cut = format!("{}… ({length})", written(&part));
            assert_eq!(of(whole), format!("loja.c.m({{\"a\":[{cut}],\"z\":0}})"));
            let fits = format!("loja.c.m({{\"a\":[{}],\"z\":0}})", written(&part));
            // A regular expression counts its options.
            if length != 121 {
                assert_eq!(of(part), fits);
            }
        }
        let code = of(&[Some(scoped(&long))]);
        assert!(code.ends_with("… (120),\"$scope\":{\"a\":1}})"), "{code}");
        // What never is long is whole, and a name of a field up to what a server takes.
        for value in [
            Bson::DateTime(bson::DateTime::MIN),
            Bson::Double(f64::NAN),
            Bson::Null,
        ] {
            let text = of(&[Some(value.clone())]);
            assert_eq!(text, format!("loja.c.m({})", relaxed_json(&value)));
        }
        for (n, length) in [(255, ""), (256, "… (256)")] {
            let text = of(&[Some(doc! {"k".repeat(n): 1}.into())]);
            let name = "k".repeat(255);
            assert_eq!(text, format!("loja.c.m({{\"{name}\"{length}:1}})"));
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
    fn a_text_too_long_says_that_it_is_a_part() {
        // `loja.c.m("x", [7,7])`, as long as asked: 16 characters and two for each number.
        let text = |n: usize| {
            let pad = "x".repeat(1 + n % 2);
            let numbers = vec![Bson::Int32(7); (n - 16) / 2];
            of(&[Some(pad.into()), Some(Bson::Array(numbers))])
        };
        for n in [3998, 3999, 4000] {
            assert_eq!(
                (text(n).chars().count(), text(n).contains('\n')),
                (n, false)
            );
        }
        for n in [4001, 4002, 9000] {
            let text = text(n);
            let (line, part) = text.split_once('\n').unwrap();
            assert_eq!(line, tr(Msg::MongoQuestionPart));
            assert!(part.starts_with("loja.c.m(\"x") && part.ends_with('…'));
            assert_eq!(part.chars().count(), TEXT_MAX + 1);
        }
    }

    /// Written whole, each of these is megabytes.
    #[test]
    fn a_large_argument_is_not_kept_whole() {
        let text = "x".repeat(8 << 20);
        let args = [
            Some(Bson::String(text.clone())),
            Some(Bson::Array(vec![doc! {"a": 1}.into(); 100_000])),
            Some(doc! {text.as_str(): 1}.into()),
            Some(Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: text.into_bytes(),
            })),
        ];
        let started = Instant::now();
        for arg in &args {
            let text = of(std::slice::from_ref(arg));
            assert!(text.contains('…') && text.chars().count() < 4100);
        }
        assert!(started.elapsed() < Duration::from_secs(20));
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
            question(&call, leaves_tx).finish()
        };
        let counts: [(&str, &dyn Display); 3] = [
            ("n", &7),
            ("kinds", &"deleteMany: 2, insertOne: 3, updateOne: 2"),
            ("k", &2),
        ];
        let destructive = format!("[0] {insert}, [1] {all}, [6] {all}");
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
            (OpClass::Admin, false, Msg::MongoBulkAllAdmin, &writes),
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
        let far = format!("$merge → outra.{long} {{");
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
                vec![stage(doc! {"$out": {"db": "outra", "coll": "a\u{1b}b", "timeseries": {"timeField": "t"}}})],
                vec!["$out → outra.a\\u001bb {\"timeseries\":{\"timeField\":\"t\"}}: loja.c.aggregate(["],
            ),
            (
                "aggregate",
                vec![stage(doc! {"$merge": "clientes"}), doc(doc! {"let": noise()})],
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
                    "}: loja.c.aggregate([",
                ],
            ),
            (
                "aggregate",
                vec![stage(doc! {"$merge": {
                    "into": "clientes",
                    "whenMatched": [{"$set": {"a": pad}}, {"$unset": "b"}],
                }})],
                vec!["$merge → loja.clientes {\"whenMatched\":[{\"$set\"", "{\"$unset\":\"b\"}"],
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
                    "\"… (250)",
                    "\"partialFilterExpression\":{\"note\"",
                    "\"collation\"",
                    "\"unique\":true",
                    "\"expireAfterSeconds\":0",
                ],
            ),
            (
                "createIndexes",
                vec![
                    Bson::Array((0..90).map(|i| doc! {format!("campo{i}"): 1}.into()).collect()),
                    doc(doc! {"expireAfterSeconds": 0, "unique": true}),
                ],
                vec!["{\"campo0\":1}", "{\"campo89\":1}]", "\"expireAfterSeconds\":0", "\"unique\":true"],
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
                vec![&name, "\"validator\"", "\"capped\":true", "\"expireAfterSeconds\":1"],
            ),
            (
                "createView",
                vec!["v".into(), long.into(), stage(doc! {"$project": {"a": 1}}), doc(doc! {"collation": {"locale": "pt"}})],
                vec!["\"v\", ", &name, "{\"$project\":{\"a\":1}}", "\"collation\":{\"locale\":\"pt\"}"],
            ),
            (
                "dropIndexes",
                vec![Bson::Array((0..90).map(|i| format!("indice_{i}").into()).collect())],
                vec!["\"indice_0\"", "\"indice_89\"])"],
            ),
            (
                "updateMany",
                vec![doc(noise()), doc(doc! {"$set": {"a": pad}}), doc(doc! {"upsert": true})],
                vec!["({\"note\":{\"$ne\":\"xxx", "{\"$set\":{\"a\":\"xxx", "{\"upsert\":true})"],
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
                vec![doc(noise()), doc(doc! {"a": pad, "b": 1}), doc(doc! {"sort": {"a": pad}, "upsert": true})],
                vec!["\"$ne\":\"xxx", "{\"a\":\"xxx", "\"b\":1}", "\"sort\"", "\"upsert\":true"],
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
                vec![Bson::Array(vec![doc! {"a": pad}.into(); 3]), doc(doc! {"ordered": false})],
                vec!["insertMany(3 ", ": {\"a\":\"xxx", "{\"ordered\":false})"],
            ),
            (
                "bulkWrite",
                vec![
                    bulk(doc! {"updateMany": {"filter": noise(), "update": {"$unset": {"a": 1}}, "upsert": true}}),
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
                vec!["{\"mapReduce\":\"c\"", "\"map\"", "\"query\"", "\"out\":{\"replace\":", &name, "\"db\":\"outra\"}"],
            ),
            (
                "runCommand",
                vec![doc(doc! {
                    "collMod": "c",
                    "comment": pad,
                    "index": {"name": pad, "expireAfterSeconds": 0},
                    "validator": noise(),
                })],
                vec!["{\"collMod\":\"c\"", "\"index\":{\"name\":\"xxx", "\"expireAfterSeconds\":0", "\"validator\""],
            ),
            (
                "runCommand",
                vec![doc(doc! {"delete": "c", "deletes": [{"q": noise(), "limit": 0}]})],
                vec!["{\"delete\":\"c\"", "\"q\":{\"note\"", "\"limit\":0"],
            ),
            (
                "runCommand",
                vec![doc(doc! {
                    "aggregate": "c",
                    "pipeline": stage(doc! {"$out": "clientes"}),
                    "cursor": {},
                })],
                vec!["$out → loja.clientes: loja.runCommand({\"aggregate\":\"c\"", "\"cursor\":{}"],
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
                vec!["{\"createIndexes\":\"c\"", "\"key\":{\"a\":1", &name, "\"wildcardProjection\":{\"note\"", "\"expireAfterSeconds\":0"],
            ),
            (
                "adminCommand",
                vec![doc(doc! {
                    "renameCollection": format!("loja.{}", &long[..245]),
                    "comment": pad,
                    "to": format!("loja.{}", &long[..245]),
                    "dropTarget": true,
                })],
                vec!["admin.adminCommand({\"renameCollection\":\"loja.nnn", &to, "\"dropTarget\":true"],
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
            assert!(
                text.chars().count() < 2000 && !text.contains("… +"),
                "{method}: {text}"
            );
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
