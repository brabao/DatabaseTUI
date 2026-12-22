//! The question of an operation that needs a person's yes ([`Verdict::Ask`]).
//!
//! [`Shared::confirm`] sends an [`OpQuestion`] to the session and blocks the engine thread on
//! its answer, raced against the interrupter: no JavaScript runs meanwhile, nor from the answer
//! to the sending. Only a yes lets the operation run. A no, a question somebody dropped and a
//! channel nobody reads are [`DbError::OpDeclined`], which ends the statement like a refusal;
//! an interrupt is a cancel, whatever the answer was.
//!
//! What the question shows ([`detail`]) comes from the arguments as they were converted, which
//! are what is sent, and never from the script. They may hold anything and end on a terminal:
//! control characters are escaped, and so are the invisible ones that reorder or hide text.

use std::fmt::Write as _;

use bson::raw::CString;
use bson::{Binary, Bson, Document, JavaScriptCodeWithScope, Regex};
use rquickjs::Ctx;

use super::shell::Call;
use super::Shared;
use crate::db::mongo::barrier::Verdict;
use crate::db::mongo::convert::relaxed_json;
use crate::db::types::OpQuestion;
use crate::db::DbError;

/// The most characters of a call that a question shows.
const DETAIL_MAX: usize = 200;

impl Shared {
    /// Asks about the operation of `call` when its `verdict` is a question: `Ok` when it may
    /// run. Anything but a yes is kept, and nothing JavaScript does goes past it.
    pub(super) fn confirm(
        &self,
        ctx: &Ctx<'_>,
        call: &Call<'_>,
        verdict: Verdict,
    ) -> rquickjs::Result<()> {
        let allowed = match verdict {
            Verdict::Run => return Ok(()),
            Verdict::Ask => self.ask(call),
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
    fn ask(&self, call: &Call<'_>) -> Result<bool, DbError> {
        let allowed = self.raced(async {
            let detail = detail(&call.db, call.coll.as_deref(), call.method(), call.values);
            let (question, answer) = OpQuestion::new(escaped(&call.op), call.class, detail);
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

/// The call of `method` on `db` (or on its collection `coll`) with `args`, its converted
/// arguments, as relaxed Extended JSON: `loja.pedidos.deleteMany({})`. At most [`DETAIL_MAX`]
/// characters, and then `…`.
fn detail(db: &str, coll: Option<&str>, method: &str, args: &[Option<Bson>]) -> String {
    // One more than what is shown, to know that there is more.
    let mut room = DETAIL_MAX + 1;
    let args: Vec<String> = args
        .iter()
        .map(|arg| match arg {
            Some(arg) => relaxed_json(&clip(arg, &mut room)),
            None => "undefined".to_string(),
        })
        .collect();
    let on: String = coll.map(|c| format!("{c}.")).unwrap_or_default();
    let mut text = escaped(&format!("{db}.{on}{method}({})", args.join(", ")));
    if let Some((end, _)) = text.char_indices().nth(DETAIL_MAX) {
        text.truncate(end);
        text.push('…');
    }
    text
}

/// `text` with the characters that must not reach a terminal written as `\u001b`.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_unseen(c) {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether `c` is a control character, or an invisible one that reorders or hides the text
/// around it. All of them are below U+10000.
fn is_unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{feff}')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}')
}

/// A copy of `b` whose Extended JSON starts with the same `room` characters, without what can
/// only come after them, so that an argument of megabytes costs nothing. `room` loses at most
/// what the copy takes there, and every value loses some.
fn clip(b: &Bson, room: &mut usize) -> Bson {
    let whole = *room;
    *room = room.saturating_sub(1);
    match b {
        Bson::Document(d) => Bson::Document(clip_document(d, room)),
        Bson::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if *room == 0 {
                    break;
                }
                out.push(clip(item, room));
            }
            Bson::Array(out)
        }
        Bson::String(s) => Bson::String(clip_text(s, room)),
        Bson::Symbol(s) => Bson::Symbol(clip_text(s, room)),
        Bson::JavaScriptCode(s) => Bson::JavaScriptCode(clip_text(s, room)),
        Bson::JavaScriptCodeWithScope(c) => {
            Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
                code: clip_text(&c.code, room),
                scope: clip_document(&c.scope, room),
            })
        }
        Bson::RegularExpression(r) => {
            // Part of a text without a NUL has none.
            let mut part = |text: &CString| {
                let part = clip_text(text.as_str(), room);
                part.try_into().unwrap_or_else(|_| text.clone())
            };
            Bson::RegularExpression(Regex {
                pattern: part(&r.pattern),
                options: part(&r.options),
            })
        }
        // In base64 every three bytes are four characters, which end with them.
        Bson::Binary(bin) => {
            let shown = bin.bytes.len().min(3 * whole);
            *room = room.saturating_sub(shown);
            Bson::Binary(Binary {
                subtype: bin.subtype,
                bytes: bin.bytes[..shown].to_vec(),
            })
        }
        // Of a fixed size, but for a `DbPointer`: deprecated, and its parts cannot be read.
        other => other.clone(),
    }
}

/// [`clip`] of a document.
fn clip_document(d: &Document, room: &mut usize) -> Document {
    let mut out = Document::new();
    for (key, value) in d {
        if *room == 0 {
            break;
        }
        out.insert(clip_text(key, room), clip(value, room));
    }
    out
}

/// The first `room` characters of `text`, taken from `room`.
fn clip_text(text: &str, room: &mut usize) -> String {
    let shown: String = text.chars().take(*room).collect();
    *room -= shown.chars().count();
    shown
}

#[cfg(test)]
mod tests {
    use bson::doc;
    use bson::spec::BinarySubtype;

    use super::*;

    fn of(args: &[Option<Bson>]) -> String {
        detail("loja", Some("c"), "m", args)
    }

    #[test]
    fn the_detail_is_the_call() {
        assert_eq!(of(&[Some(doc! {}.into())]), "loja.c.m({})");
        assert_eq!(
            detail("loja", None, "dropDatabase", &[]),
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
    }

    #[test]
    fn what_a_terminal_would_obey_is_escaped() {
        let hidden = "a\u{1b}[2J\u{9b}\u{7f}\u{202e}\n";
        let want = r#"loja.c.m("a\u001b[2J\u009b\u007f\u202e\n")"#;
        assert_eq!(of(&[Some(hidden.into())]), want);
        assert_eq!(
            detail("d\r", Some("x\u{1b}]0;"), "drop", &[]),
            r"d\u000d.x\u001b]0;.drop()"
        );
    }

    #[test]
    fn a_long_call_is_cut_by_characters() {
        let head = "loja.c.m(\"".len();
        let fits = "é".repeat(DETAIL_MAX - head - 2);
        assert_eq!(
            of(&[Some(fits.as_str().into())]).chars().count(),
            DETAIL_MAX
        );
        let cut = of(&[Some(format!("{fits}é").into())]);
        assert_eq!(cut.chars().count(), DETAIL_MAX + 1);
        assert!(cut.ends_with("é\"…"), "{cut}");
    }

    /// The copy the text is made from shows what the whole value would, whatever its type.
    #[test]
    fn clipping_changes_nothing_that_is_shown() {
        let long = "\u{e9}\n\"x".repeat(120);
        let binary = Binary {
            subtype: BinarySubtype::Generic,
            bytes: (0..=255).cycle().take(1000).collect(),
        };
        let regex = Regex {
            pattern: long.as_str().try_into().unwrap(),
            options: "i".try_into().unwrap(),
        };
        let code = JavaScriptCodeWithScope {
            code: "f()".into(),
            scope: doc! {"a": long.as_str(), "b": 1},
        };
        let mut nested = Bson::Int32(1);
        for _ in 0..150 {
            nested = Bson::Array(vec![nested]);
        }
        let values: Vec<Bson> = vec![
            long.as_str().into(),
            Bson::Symbol(long.clone()),
            Bson::JavaScriptCode(long.clone()),
            Bson::Binary(binary),
            Bson::RegularExpression(regex),
            Bson::JavaScriptCodeWithScope(code),
            Bson::Array((0..500).map(Bson::Int32).collect()),
            Bson::Array(vec![Bson::String(String::new()); 500]),
            Bson::Document((0..500).map(|i| (format!("k{i}"), Bson::Null)).collect()),
            Bson::Document(doc! {long.as_str(): 1, format!("{long}2"): 2}),
            Bson::DateTime(bson::DateTime::MIN),
            nested,
        ];
        for value in values {
            for before in ["", "abc"] {
                let whole = format!(
                    "loja.c.m({}, {})",
                    relaxed_json(&before.into()),
                    relaxed_json(&value)
                );
                let want: String = escaped(&whole).chars().take(DETAIL_MAX).collect();
                let got = of(&[Some(before.into()), Some(value.clone())]);
                let shown: String = got.chars().take(DETAIL_MAX).collect();
                assert_eq!(shown, want);
            }
        }
    }

    #[test]
    fn a_large_argument_is_not_written_whole() {
        let documents = Bson::Array(vec![doc! {"a": "x".repeat(100)}.into(); 100_000]);
        for large in [Bson::String("x".repeat(16 << 20)), documents] {
            let mut room = DETAIL_MAX + 1;
            let copy = clip(&large, &mut room);
            assert_eq!(room, 0);
            assert!(relaxed_json(&copy).len() < 10 * DETAIL_MAX);
        }
    }
}
