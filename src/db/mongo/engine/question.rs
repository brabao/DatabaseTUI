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
//! are what is sent, and never from the script. It names what the call acts on in full, and then
//! the start of the call, with a `…` when anything is missing. That is written into a [`Line`]
//! that takes no more than it shows, so an argument of megabytes costs nothing. The arguments
//! may hold anything and end on a terminal: control characters are escaped, and so are those
//! nobody sees ([`is_unseen`]), or two different calls would look the same.

use std::borrow::Cow;
use std::ops::ControlFlow;

use bson::raw::CString;
use bson::{Binary, Bson, Document, Regex};
use rquickjs::Ctx;

use super::shell::Call;
use super::Shared;
use crate::db::mongo::barrier::{bulk_item_is_destructive, OpClass, Verdict};
use crate::db::mongo::convert::relaxed_json;
use crate::db::types::OpQuestion;
use crate::db::DbError;
use crate::i18n::{trf, Msg};

/// The most characters that a question shows of a call, after the names of what it acts on.
const DETAIL_MAX: usize = 200;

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
    /// run. Anything but a yes is kept, and nothing JavaScript does goes past it.
    pub(super) fn confirm(
        &self,
        ctx: &Ctx<'_>,
        call: &Call<'_>,
        verdict: Verdict,
        leaving: Leaving,
    ) -> rquickjs::Result<()> {
        let allowed = match verdict {
            Verdict::Run => return Ok(()),
            Verdict::Ask => self.ask(call, leaving),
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

    /// Waits for the answer to the question about `call`.
    fn ask(&self, call: &Call<'_>, leaving: Leaving) -> Result<bool, DbError> {
        let allowed = self.raced(async {
            let (mut question, answer) = OpQuestion::new(call.op.clone(), call.class, detail(call));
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
/// Extended JSON (`loja.pedidos.deleteMany({})`). After the names, which are whole, it has at
/// most [`DETAIL_MAX`] characters, and then `…`. A `bulkWrite` that does not fit says how many
/// operations it has instead, and shows the first one it is asked about
/// ([`write_bulk_summary`]).
fn detail(call: &Call<'_>) -> String {
    let mut line = Line::default();
    write_call(&mut line, call);
    if line.cut && call.method() == "bulkWrite" {
        let mut summary = Line::default();
        if write_bulk_summary(&mut summary, call) {
            line = summary;
        }
    }
    target(call) + &line.finish()
}

/// `loja.pedidos`: what `call` acts on, which is never what is cut.
fn target(call: &Call<'_>) -> String {
    let db = match call.method() {
        "adminCommand" => "admin",
        _ => &call.db,
    };
    match &call.coll {
        Some(coll) => format!("{}.{}", shown_name(db), shown_name(coll)),
        None => shown_name(db),
    }
}

/// `.deleteMany(`
fn write_method(line: &mut Line, call: &Call<'_>) {
    line.push_shown(".");
    line.push_shown(call.method());
    line.push_shown("(");
}

fn write_call(line: &mut Line, call: &Call<'_>) {
    write_method(line, call);
    for (i, arg) in call.values.iter().enumerate() {
        if i > 0 {
            line.push_shown(", ");
        }
        write_argument(line, arg);
    }
    line.push_shown(")");
}

fn write_argument(line: &mut Line, arg: &Option<Bson>) {
    match arg {
        Some(arg) => write_value(line, arg),
        None => line.push_shown("undefined"),
    }
}

/// A `bulkWrite` too long to show: how many operations it has, how many of them made it a
/// question, and the first of those. Whether there is such a summary.
fn write_bulk_summary(line: &mut Line, call: &Call<'_>) -> bool {
    let Some((Some(Bson::Array(items)), options)) = call.values.split_first() else {
        return false;
    };
    let n = items.len();
    let (first, words) = if call.class == OpClass::Admin {
        (0, trf(Msg::MongoBulkAllAdmin, &[("n", &n)]))
    } else {
        let Some(first) = items.iter().position(bulk_item_is_destructive) else {
            return false;
        };
        let k = items.iter().filter(|i| bulk_item_is_destructive(i)).count();
        let args: [(&str, &dyn std::fmt::Display); 3] = [("n", &n), ("k", &k), ("i", &first)];
        (first, trf(Msg::MongoBulkDestructive, &args))
    };
    let Some(item) = items.get(first) else {
        return false;
    };
    write_method(line, call);
    line.push_shown(&words);
    write_value(line, item);
    for arg in options {
        line.push_shown(", ");
        write_argument(line, arg);
    }
    line.push_shown(")");
    true
}

/// Text that stops growing at [`DETAIL_MAX`] characters.
#[derive(Default)]
struct Line {
    text: String,
    /// The characters in `text`.
    len: usize,
    /// Whether something did not fit. Nothing is added after it.
    cut: bool,
}

impl Line {
    /// Adds text that can be shown as it is.
    fn push_shown(&mut self, text: &str) {
        for c in text.chars() {
            if self.cut || self.len == DETAIL_MAX {
                self.cut = true;
                return;
            }
            self.text.push(c);
            self.len += 1;
        }
    }

    /// Adds JSON, escaping what nobody would see. A backslash in it is already doubled, so an
    /// escape is never taken for the text it is written with.
    fn push_json(&mut self, json: &str) {
        for c in json.chars() {
            if self.cut {
                return;
            }
            match escape(c) {
                Some(code) => self.push_shown(&code),
                None => self.push_shown(c.encode_utf8(&mut [0; 4])),
            }
        }
    }

    /// `text`, or a part of it that is enough to fill the line.
    fn part<'t>(&self, text: &'t str) -> &'t str {
        let more_than_fits = DETAIL_MAX - self.len + 1;
        match text.char_indices().nth(more_than_fits) {
            Some((end, _)) => &text[..end],
            None => text,
        }
    }

    /// Whether to go on to the next item.
    fn flow(&self) -> ControlFlow<()> {
        if self.cut {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    fn finish(mut self) -> String {
        if self.cut {
            self.text.push('…');
        }
        self.text
    }
}

/// Writes `b` as [`relaxed_json`] does, up to where `line` is full. Every level and every item
/// takes at least one character, which bounds the depth and the work.
fn write_value(line: &mut Line, b: &Bson) {
    if line.cut {
        return;
    }
    // A part of a leaf is longer than the room left: what is wrong after it never shows.
    let leaf = match b {
        Bson::Document(d) => return write_document(line, d),
        Bson::Array(items) => {
            line.push_shown("[");
            let _ = items.iter().enumerate().try_for_each(|(i, item)| {
                if i > 0 {
                    line.push_shown(",");
                }
                write_value(line, item);
                line.flow()
            });
            return line.push_shown("]");
        }
        Bson::String(s) => return write_text(line, s),
        Bson::JavaScriptCodeWithScope(c) => {
            line.push_shown("{\"$code\":");
            write_text(line, &c.code);
            line.push_shown(",\"$scope\":");
            write_document(line, &c.scope);
            return line.push_shown("}");
        }
        Bson::Symbol(s) => Cow::Owned(Bson::Symbol(line.part(s).to_string())),
        Bson::JavaScriptCode(s) => Cow::Owned(Bson::JavaScriptCode(line.part(s).to_string())),
        Bson::RegularExpression(r) => {
            // Part of a text without a NUL has none.
            let part = |text: &CString| {
                let part = line.part(text.as_str()).try_into();
                part.unwrap_or_else(|_| text.clone())
            };
            Cow::Owned(Bson::RegularExpression(Regex {
                pattern: part(&r.pattern),
                options: part(&r.options),
            }))
        }
        // In base64 every three bytes are four characters, which end with them.
        Bson::Binary(bin) => {
            let part = bin.bytes.len().min(3 * DETAIL_MAX);
            Cow::Owned(Bson::Binary(Binary {
                subtype: bin.subtype,
                bytes: bin.bytes[..part].to_vec(),
            }))
        }
        // Of a fixed size, but for a `DbPointer`: deprecated, and its parts cannot be read.
        other => Cow::Borrowed(other),
    };
    line.push_json(&relaxed_json(&leaf));
}

fn write_document(line: &mut Line, d: &Document) {
    line.push_shown("{");
    let _ = d.iter().enumerate().try_for_each(|(i, (key, value))| {
        if i > 0 {
            line.push_shown(",");
        }
        write_text(line, key);
        line.push_shown(":");
        write_value(line, value);
        line.flow()
    });
    line.push_shown("}");
}

fn write_text(line: &mut Line, text: &str) {
    let part = line.part(text).to_string();
    line.push_json(&relaxed_json(&Bson::String(part)));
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
        detail(&Call {
            op: format!("db.{method}"),
            db: db.into(),
            coll: coll.map(str::to_string),
            class,
            undefined_at: None,
            values: args,
        })
    }

    fn of(args: &[Option<Bson>]) -> String {
        asked("loja", Some("c"), "m", args)
    }

    /// What `of` must show of `args`, from their whole text.
    fn cut_from_whole(args: &[Option<Bson>]) -> String {
        let args: Vec<String> = args.iter().flatten().map(relaxed_json).collect();
        let whole: String = format!(".m({})", args.join(", "))
            .chars()
            .map(|c| escape(c).unwrap_or_else(|| c.to_string()))
            .collect();
        match whole.char_indices().nth(DETAIL_MAX) {
            Some((end, _)) => format!("loja.c{}…", &whole[..end]),
            None => format!("loja.c{whole}"),
        }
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

    /// Names that differ only in the middle are told apart, and a long one takes no room from
    /// what is done to it.
    #[test]
    fn a_name_is_shown_whole() {
        let tenant = |n: &str| format!("analytics_prod_events_tenant_{n}_region_us_archive_2024");
        let args = [Some(doc! {"a": "x".repeat(300)}.into())];
        let rest = |name: &str, text: String| text.strip_prefix(name).unwrap().to_string();
        let short = rest("d.c", asked("d", Some("c"), "deleteMany", &args));
        assert_eq!(short.chars().count(), DETAIL_MAX + 1);
        // The longest name of a collection, in a database of one letter.
        for name in [tenant("0412"), tenant("0977"), "é".repeat(253)] {
            assert_eq!(shown_name(&name), name);
            let text = asked("d", Some(&name), "deleteMany", &args);
            assert_eq!(rest(&format!("d.{name}"), text), short);
        }
        // Escapes take no room either.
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
            let text = asked(&name, Some(&name), "drop", &[]);
            assert!(text.ends_with(".drop()"), "{text}");
            assert!(text.chars().count() < 5000);
        }
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    /// The text is the start of the whole one, wherever the cut falls.
    #[test]
    fn the_text_is_a_prefix_of_the_call() {
        for (key, longer) in [
            ("status", "statusCode"),
            ("delete", "deletes"),
            ("update", "updates"),
        ] {
            for n in 0..=220 {
                let pad = "x".repeat(n);
                for args in [
                    vec![doc! {}, doc! {"$set": {key: pad.as_str(), longer: 7}}],
                    vec![doc! {key: pad.as_str(), longer: [{"q": {}, "limit": 0}]}],
                    vec![
                        doc! {"a": pad.as_str()},
                        doc! {key: 1, longer: 2, "z": {longer: 3}},
                    ],
                    vec![doc! {pad.as_str(): 1, format!("{pad}{key}"): 2, longer: 3}],
                ] {
                    let args: Vec<_> = args.into_iter().map(|d| Some(d.into())).collect();
                    assert_eq!(of(&args), cut_from_whole(&args), "{key} {n}");
                }
            }
        }
    }

    #[test]
    fn every_type_is_cut_like_its_whole_text() {
        let long = "\u{e9}\n\"\\\u{200b}x".repeat(120);
        let binary = |len| {
            Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: (0..=255).cycle().take(len).collect(),
            })
        };
        let regex = |pattern: &str| {
            Bson::RegularExpression(Regex {
                pattern: pattern.try_into().unwrap(),
                options: "i".try_into().unwrap(),
            })
        };
        let code = |code: &str| {
            Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
                code: code.into(),
                scope: doc! {"a": long.as_str(), "b": 1},
            })
        };
        // As deep as `relaxed_json` writes.
        let mut nested = Bson::Int32(1);
        for _ in 0..MAX_DEPTH {
            nested = Bson::Array(vec![nested]);
        }
        let values: Vec<Bson> = vec![
            long.as_str().into(),
            Bson::Symbol(long.clone()),
            Bson::JavaScriptCode(long.clone()),
            binary(1000),
            binary(10),
            regex(&long),
            regex("^a"),
            code(&long),
            code("f()"),
            Bson::Array((0..500).map(Bson::Int32).collect()),
            Bson::Array(vec![Bson::String(String::new()); 500]),
            Bson::Document((0..500).map(|i| (format!("k{i}"), Bson::Null)).collect()),
            Bson::DateTime(bson::DateTime::MIN),
            Bson::Double(f64::NAN),
            nested,
        ];
        for value in values {
            for n in 0..=DETAIL_MAX {
                let args = [Some("x".repeat(n).into()), Some(value.clone())];
                assert_eq!(of(&args), cut_from_whole(&args), "{n}");
            }
        }
    }

    /// Written whole, each of these is megabytes: a thousand times over would take minutes.
    #[test]
    fn a_large_argument_is_not_written_whole() {
        let text = "x".repeat(8 << 20);
        let args = [
            Some(Bson::String(text.clone())),
            Some(Bson::Array(vec![doc! {"a": 1}.into(); 100_000])),
            Some(Bson::Document(
                (0..100_000)
                    .map(|i| (format!("k{i}"), Bson::Null))
                    .collect(),
            )),
            Some(doc! {text.as_str(): 1}.into()),
            Some(Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: text.into_bytes(),
            })),
        ];
        let started = Instant::now();
        for _ in 0..1000 {
            for arg in &args {
                assert_eq!(
                    of(std::slice::from_ref(arg)).chars().count(),
                    "loja.c".len() + DETAIL_MAX + 1
                );
            }
        }
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_long_bulk_shows_what_it_is_asked_about() {
        let insert = |i: i32| Bson::Document(doc! {"insertOne": {"document": {"_id": i}}});
        let all = Bson::Document(doc! {"deleteMany": {"filter": {}}});
        let bulk = |class, items: Vec<Bson>, options: Option<Document>| {
            let mut args = vec![Some(Bson::Array(items))];
            args.extend(options.map(|o| Some(o.into())));
            asked_as(class, "loja", Some("pedidos"), "bulkWrite", &args)
        };
        let words = |k: usize, i: usize| {
            let args: [(&str, &dyn std::fmt::Display); 3] = [("n", &41), ("k", &k), ("i", &i)];
            trf(Msg::MongoBulkDestructive, &args)
        };
        // One that fits is shown as it is.
        assert_eq!(
            bulk(OpClass::Destructive, vec![insert(1), all.clone()], None),
            r#"loja.pedidos.bulkWrite([{"insertOne":{"document":{"_id":1}}},{"deleteMany":{"filter":{}}}])"#
        );
        // The destructive one last, behind more than what is shown.
        let mut items: Vec<Bson> = (0..40).map(insert).collect();
        items.push(all.clone());
        assert_eq!(
            bulk(OpClass::Destructive, items.clone(), None),
            format!(
                r#"loja.pedidos.bulkWrite({}{{"deleteMany":{{"filter":{{}}}}}})"#,
                words(1, 40)
            )
        );
        items[37] = all;
        let ordered = Some(doc! {"ordered": false});
        assert_eq!(
            bulk(OpClass::Destructive, items.clone(), ordered),
            format!(
                r#"loja.pedidos.bulkWrite({}{{"deleteMany":{{"filter":{{}}}}}}, {{"ordered":false}})"#,
                words(2, 37)
            )
        );
        assert_eq!(
            bulk(OpClass::Admin, items.clone(), None),
            format!(
                r#"loja.pedidos.bulkWrite({}{{"insertOne":{{"document":{{"_id":0}}}}}})"#,
                trf(Msg::MongoBulkAllAdmin, &[("n", &41)])
            )
        );
        // A long name and large counts leave room for it.
        let many = vec![Bson::Document(doc! {"deleteMany": {"filter": {}}}); 100_000];
        let name = "n".repeat(200);
        let args = [Some(Bson::Array(many))];
        let counts: [(&str, &dyn std::fmt::Display); 3] =
            [("n", &100_000), ("k", &100_000), ("i", &0)];
        assert_eq!(
            asked("loja", Some(&name), "bulkWrite", &args),
            format!(
                r#"loja.{name}.bulkWrite({}{{"deleteMany":{{"filter":{{}}}}}})"#,
                trf(Msg::MongoBulkDestructive, &counts)
            )
        );
        // The one shown is cut too.
        let update = doc! {"filter": {}, "update": {"$set": {"a": "x".repeat(300)}}};
        items[3] = doc! {"updateMany": update}.into();
        let text = bulk(OpClass::Destructive, items, None);
        let start = format!(r#"loja.pedidos.bulkWrite({}{{"updateMany":"#, words(3, 3));
        assert!(text.starts_with(&start) && text.ends_with("x…"), "{text}");
        assert_eq!(text.chars().count(), "loja.pedidos".len() + DETAIL_MAX + 1);
    }

    #[test]
    fn the_words_of_a_bulk() {
        use crate::i18n::{textf, Locale};
        let args: [(&str, &dyn std::fmt::Display); 3] = [("n", &41), ("k", &2), ("i", &37)];
        for (locale, some, all) in [
            (
                Locale::En,
                "41 operations, 2 destructive; first is [37]: ",
                "41 operations, all administrative; first is [0]: ",
            ),
            (
                Locale::PtBr,
                "41 operações, 2 destrutivas; a primeira é [37]: ",
                "41 operações, todas administrativas; a primeira é [0]: ",
            ),
        ] {
            assert_eq!(textf(locale, Msg::MongoBulkDestructive, &args), some);
            assert_eq!(textf(locale, Msg::MongoBulkAllAdmin, &args), all);
        }
    }
}
