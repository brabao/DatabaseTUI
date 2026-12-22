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
//! are what is sent, and never from the script. A call that is too long is not cut at its end,
//! where its effect may be: each long value in it is, with a `…`, and what decides the effect is
//! whole ([`Pieces`]). Everything is written into a [`Line`] that takes no more than it shows, so
//! an argument of megabytes costs nothing. The arguments may hold anything and end on a terminal:
//! control characters are escaped, and so are those nobody sees ([`is_unseen`]), or two different
//! calls would look the same.

use std::borrow::Cow;
use std::ops::ControlFlow;

use bson::raw::CString;
use bson::{Binary, Bson, Document, Regex};
use rquickjs::Ctx;

use super::shell::Call;
use super::Shared;
use crate::db::mongo::barrier::{bulk_item_is_destructive, OpClass, Verdict};
use crate::db::mongo::convert::relaxed_json;
use crate::db::mongo::writes::BULK_OPERATIONS;
use crate::db::types::OpQuestion;
use crate::db::DbError;
use crate::i18n::{trf, Msg};

/// The most characters of a call, after the names of what it acts on, that a question shows as
/// they are. In a longer call it is what its long values share.
const DETAIL_MAX: usize = 200;

/// The fewest characters a long value is cut to: with less it would say nothing.
const LEAST: usize = 20;

/// The most characters of the name of a field inside a long value.
const KEY_MAX: usize = 64;

/// The most fields that a question names of a command or of options. No server knows as many.
const FIELDS_MAX: usize = 100;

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
/// Extended JSON (`loja.pedidos.deleteMany({})`), when after the names it has at most
/// [`DETAIL_MAX`] characters. A longer one shows its effect whole, and only then is anything cut:
///
/// - where an aggregate writes comes before the call (`$out → loja.x: loja.c.aggregate([…`);
/// - a `bulkWrite` says how many operations of each kind it has, and shows the first one it is
///   asked about ([`Pieces::bulk`]);
/// - the names given as arguments, and the fields of a command and of the options, are all there
///   ([`Pieces::fields`]);
/// - what is long, such as a filter and the update after it, shares the room.
fn detail(call: &Call<'_>) -> String {
    let mut line = Line::new(DETAIL_MAX);
    write_call(&mut line, call);
    if !line.cut {
        return target(call) + &line.text;
    }
    let mut pieces = Pieces::default();
    pieces.destination(call);
    pieces.shown(format!("{}.{}(", target(call), call.method()));
    if !(call.method() == "bulkWrite" && pieces.bulk(call)) {
        pieces.arguments(call, 0);
    }
    pieces.shown(")");
    pieces.finish()
}

/// The database `call` is sent to.
fn database<'c>(call: &'c Call<'_>) -> &'c str {
    match call.method() {
        "adminCommand" => "admin",
        _ => &call.db,
    }
}

/// `loja.pedidos`: what `call` acts on, which is never what is cut.
fn target(call: &Call<'_>) -> String {
    let db = database(call);
    match &call.coll {
        Some(coll) => format!("{}.{}", shown_name(db), shown_name(coll)),
        None => shown_name(db),
    }
}

fn write_call(line: &mut Line, call: &Call<'_>) {
    line.push_shown(".");
    line.push_shown(call.method());
    line.push_shown("(");
    for (i, arg) in call.values.iter().enumerate() {
        if i > 0 {
            line.push_shown(", ");
        }
        match arg {
            Some(arg) => write_value(line, arg),
            None => line.push_shown("undefined"),
        }
    }
    line.push_shown(")");
}

/// The first argument of `method` that is options, when it has any.
fn options_at(method: &str) -> usize {
    match method {
        // All of a command decides what it does.
        "runCommand" | "adminCommand" => 0,
        "updateOne" | "updateMany" | "replaceOne" | "findOneAndUpdate" | "findOneAndReplace" => 2,
        "createView" => 3,
        _ => 1,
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

/// The text of a question about a call that does not fit, in order.
#[derive(Default)]
struct Pieces<'b>(Vec<Piece<'b>>);

enum Piece<'b> {
    /// Text that is shown whole.
    Shown(String),
    /// A value that may be long: these share [`DETAIL_MAX`] characters.
    Long(&'b Bson),
}

impl<'b> Pieces<'b> {
    fn shown(&mut self, text: impl Into<String>) {
        self.0.push(Piece::Shown(text.into()));
    }

    /// A value: whole when it has a fixed size or may be a name.
    fn value(&mut self, b: &'b Bson) {
        let name = |s: &String| s.chars().nth(NAME_MAX).is_none();
        if is_fixed(b) || matches!(b, Bson::String(s) if name(s)) {
            let mut line = Line::new(usize::MAX);
            write_value(&mut line, b);
            self.shown(line.text);
        } else {
            self.0.push(Piece::Long(b));
        }
    }

    /// `{...}` with every field named: nothing is hidden behind a long value. The document
    /// in the field called `inner`, if any, is written so too.
    fn fields(&mut self, fields: impl Iterator<Item = (&'b String, &'b Bson)>, inner: &str) {
        self.shown("{");
        let mut left = 0;
        for (i, (name, value)) in fields.enumerate() {
            if i >= FIELDS_MAX {
                left += 1;
                continue;
            }
            let comma = if i > 0 { "," } else { "" };
            self.shown(format!("{comma}{}:", short_text(name, NAME_MAX)));
            match value {
                Bson::Document(d) if name == inner => self.fields(d.iter(), ""),
                value => self.value(value),
            }
        }
        if left > 0 {
            self.shown(format!(",… +{left}"));
        }
        self.shown("}");
    }

    /// The arguments of `call` from `first` on.
    fn arguments(&mut self, call: &'b Call<'_>, first: usize) {
        let options = options_at(call.method());
        // Where a `mapReduce` writes.
        let inner = if options == 0 { "out" } else { "" };
        for (i, arg) in call.values.iter().enumerate().skip(first) {
            if i > 0 {
                self.shown(", ");
            }
            match arg {
                None => self.shown("undefined"),
                Some(Bson::Document(d)) if i >= options => self.fields(d.iter(), inner),
                Some(arg) => self.value(arg),
            }
        }
    }

    /// `$merge → loja.clientes {"whenMatched":"replace"}: `, when `call` is an aggregate that
    /// writes.
    fn destination(&mut self, call: &'b Call<'_>) {
        let Some((stage, spec)) = writing_stage(call) else {
            return;
        };
        self.shown(format!("{stage} → "));
        // Both stages also take only the name.
        let (into, own): (&Bson, &[&str]) = match spec {
            Bson::Document(merge) if stage == "$merge" => {
                (merge.get("into").unwrap_or(spec), &["into"])
            }
            _ => (spec, &["db", "coll"]),
        };
        let db = database(call);
        let names = match into {
            Bson::String(coll) => Some((db, coll.as_str())),
            Bson::Document(to) => match (to.get("db"), to.get("coll")) {
                (None, Some(Bson::String(coll))) => Some((db, coll.as_str())),
                (Some(Bson::String(db)), Some(Bson::String(coll))) => {
                    Some((db.as_str(), coll.as_str()))
                }
                _ => None,
            },
            _ => None,
        };
        match names {
            Some((db, coll)) => self.shown(format!("{}.{}", shown_name(db), shown_name(coll))),
            None => self.value(into),
        }
        let rest = || {
            let fields = spec.as_document().into_iter().flatten();
            fields.filter(|(name, _)| !own.contains(&name.as_str()))
        };
        if rest().next().is_some() {
            self.shown(" ");
            self.fields(rest(), "");
        }
        self.shown(": ");
    }

    /// The arguments of a `bulkWrite`: how many operations it has, of which kinds, how many of
    /// them made it a question, and the first of those (or of all). Whether there are any.
    fn bulk(&mut self, call: &'b Call<'_>) -> bool {
        let Some(Some(Bson::Array(items))) = call.values.first() else {
            return false;
        };
        let destructive = items.iter().filter(|i| bulk_item_is_destructive(i)).count();
        let first = match items.iter().position(bulk_item_is_destructive) {
            Some(first) if call.class != OpClass::Admin => first,
            _ => 0,
        };
        let Some(item) = items.get(first) else {
            return false;
        };
        let msg = match call.class {
            OpClass::Admin => Msg::MongoBulkAllAdmin,
            _ if destructive > 0 => Msg::MongoBulkDestructive,
            _ => Msg::MongoBulkOperations,
        };
        let kinds = BULK_OPERATIONS.iter().filter_map(|kind| {
            let is_one = |item: &&Bson| item.as_document().is_some_and(|d| d.contains_key(kind));
            let n = items.iter().filter(is_one).count();
            (n > 0).then(|| format!("{kind}: {n}"))
        });
        let kinds = kinds.collect::<Vec<_>>().join(", ");
        self.shown(trf(
            msg,
            &[
                ("n", &items.len()),
                ("kinds", &kinds),
                ("k", &destructive),
                ("i", &first),
            ],
        ));
        self.value(item);
        self.arguments(call, 1);
        true
    }

    fn finish(self) -> String {
        let long = self.0.iter().filter_map(|piece| match piece {
            Piece::Long(b) => Some(length(b, DETAIL_MAX)),
            Piece::Shown(_) => None,
        });
        let mut rooms = share_out(&long.collect::<Vec<_>>(), DETAIL_MAX).into_iter();
        let text = |piece| match piece {
            Piece::Shown(text) => text,
            Piece::Long(b) => short(b, rooms.next().unwrap_or(LEAST)),
        };
        self.0.into_iter().map(text).collect()
    }
}

/// Whether `b` is of a type that is never long: a number, a date, an id.
fn is_fixed(b: &Bson) -> bool {
    !matches!(
        b,
        Bson::Document(_)
            | Bson::Array(_)
            | Bson::String(_)
            | Bson::Symbol(_)
            | Bson::JavaScriptCode(_)
            | Bson::JavaScriptCodeWithScope(_)
            | Bson::RegularExpression(_)
            | Bson::Binary(_)
            | Bson::DbPointer(_)
    )
}

/// `b` as it is, when it has at most `room` characters.
fn whole(b: &Bson, room: usize) -> Option<String> {
    let mut line = Line::new(room);
    write_value(&mut line, b);
    (!line.cut).then_some(line.text)
}

/// The characters of `b`, or one more than `room` when it has more.
fn length(b: &Bson, room: usize) -> usize {
    whole(b, room).map_or(room + 1, |text| text.chars().count())
}

/// The room each of the values of these `lengths` gets of `room`: all it needs when that is less
/// than its part, and what it leaves goes to the others. Never less than [`LEAST`].
fn share_out(lengths: &[usize], room: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..lengths.len()).collect();
    order.sort_by_key(|i| lengths[*i]);
    let (mut rooms, mut left) = (vec![0; lengths.len()], room);
    for (done, i) in order.into_iter().enumerate() {
        let part = (left / (lengths.len() - done)).max(LEAST).min(lengths[i]);
        rooms[i] = part;
        left = left.saturating_sub(part);
    }
    rooms
}

/// `b` in about `room` characters: as it is if it fits, else with a `…` in each part of it that
/// is long, and one after its items when some have no place, with how many are missing.
fn short(b: &Bson, room: usize) -> String {
    if let Some(text) = whole(b, room) {
        return text;
    }
    let inner = room.saturating_sub(2);
    match b {
        Bson::Document(d) => {
            let fields = d.iter().map(|(name, value)| (Some(name), value));
            format!("{{{}}}", short_items(fields, d.len(), inner))
        }
        Bson::Array(items) => {
            let all = items.iter().map(|item| (None, item));
            format!("[{}]", short_items(all, items.len(), inner))
        }
        Bson::String(text) => short_text(text, room),
        _ => {
            let mut line = Line::new(inner);
            write_value(&mut line, b);
            line.text + "…"
        }
    }
}

/// The `n` items of a document (with their names) or of an array, in about `room` characters. The
/// numbers and flags of a document take their place first: a `limit: 0` is not hidden by what is
/// long before it.
fn short_items<'b>(
    items: impl Iterator<Item = (Option<&'b String>, &'b Bson)>,
    n: usize,
    room: usize,
) -> String {
    // No more than these have a place: every one takes a character.
    let items: Vec<_> = items.take(room).collect();
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|i| {
        let (name, value) = items[*i];
        name.is_some() && !is_fixed(value)
    });
    let mut left = room;
    // Of each one shown: its name, and the length of its value.
    let mut shown: Vec<Option<(String, usize)>> = vec![None; items.len()];
    for i in order {
        let (name, value) = items[i];
        let name = name.map(|name| short_text(name, KEY_MAX.min(room / 3)) + ":");
        let name = name.unwrap_or_default();
        let length = length(value, room);
        let least = if is_fixed(value) {
            length
        } else {
            length.min(LEAST)
        };
        let comma = 1;
        let Some(after) = left.checked_sub(comma + name.chars().count() + least) else {
            break;
        };
        left = after;
        shown[i] = Some((name, length));
    }
    // What is left once each has its least is for the values that need more.
    let is_long = |value: &Bson, length: usize| !is_fixed(value) && length > LEAST;
    let places = || items.iter().zip(&shown);
    let long: Vec<usize> = places()
        .filter_map(|((_, value), shown)| {
            let (_, length) = shown.as_ref()?;
            is_long(value, *length).then_some(*length)
        })
        .collect();
    let mut rooms = share_out(&long, left + LEAST * long.len()).into_iter();
    let mut texts: Vec<String> = places()
        .filter_map(|((_, value), shown)| {
            let (name, length) = shown.as_ref()?;
            let room = if is_long(value, *length) {
                rooms.next().unwrap_or(LEAST)
            } else {
                *length
            };
            Some(format!("{name}{}", short(value, room)))
        })
        .collect();
    if texts.len() < n {
        texts.push(format!("… +{}", n - texts.len()));
    }
    texts.join(",")
}

/// `text` between quotes, in about `room` characters: the start of one that is longer, and `…`.
fn short_text(text: &str, room: usize) -> String {
    let mut line = Line::new(room);
    write_text(&mut line, text);
    if !line.cut {
        return line.text;
    }
    let mut line = Line::new(room.saturating_sub(2));
    write_text(&mut line, text);
    line.text + "…\""
}

/// Text that stops growing at `max` characters.
struct Line {
    text: String,
    max: usize,
    /// The characters in `text`.
    len: usize,
    /// Whether something did not fit. Nothing is added after it.
    cut: bool,
}

impl Line {
    fn new(max: usize) -> Line {
        Line {
            text: String::new(),
            max,
            len: 0,
            cut: false,
        }
    }

    /// Adds text that can be shown as it is.
    fn push_shown(&mut self, text: &str) {
        for c in text.chars() {
            if self.cut || self.len == self.max {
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
        let more_than_fits = (self.max - self.len).saturating_add(1);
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
            let part = bin
                .bytes
                .len()
                .min(line.max.saturating_mul(3).saturating_add(3));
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
        assert!(short.contains("xxx…\"}") && short.chars().count() > DETAIL_MAX);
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

    /// Whatever the length of what is before it, a short part is never the one cut.
    #[test]
    fn only_what_is_long_is_cut() {
        for (key, longer) in [
            ("status", "statusCode"),
            ("delete", "deletes"),
            ("update", "updates"),
        ] {
            for n in 0..=420 {
                let pad = "x".repeat(n);
                for (args, last) in [
                    (
                        vec![doc! {}, doc! {"$set": {key: pad.as_str(), longer: 7}}],
                        format!("\"{longer}\":7}}}})"),
                    ),
                    (
                        vec![doc! {key: pad.as_str(), longer: [{"q": {}, "limit": 0}]}],
                        format!("\"{longer}\":[{{\"q\":{{}},\"limit\":0}}]}})"),
                    ),
                    (
                        vec![
                            doc! {"a": pad.as_str()},
                            doc! {key: 1, longer: 2, "z": {longer: 3}},
                        ],
                        format!("{{\"{key}\":1,\"{longer}\":2,\"z\":{{\"{longer}\":3}}}})"),
                    ),
                ] {
                    let args: Vec<_> = args.into_iter().map(|d| Some(d.into())).collect();
                    let text = asked("loja", Some("c"), "deleteMany", &args);
                    assert!(text.ends_with(&last), "{key} {n}: {text}");
                    assert!(text.chars().count() <= "loja.c.deleteMany".len() + 280);
                    let kept = text.contains(&format!("\"{pad}\""));
                    assert_eq!(kept, !text.contains('…'), "{key} {n}: {text}");
                }
            }
        }
    }

    #[test]
    fn a_long_value_of_any_type_is_cut_to_the_start_of_its_text() {
        let long = "\u{e9}\n\"\\\u{200b}x".repeat(120);
        let binary = |len| {
            Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: (0..=255).cycle().take(len).collect(),
            })
        };
        let regex = Bson::RegularExpression(Regex {
            pattern: long.as_str().try_into().unwrap(),
            options: "i".try_into().unwrap(),
        });
        let scoped = Bson::JavaScriptCodeWithScope(JavaScriptCodeWithScope {
            code: long.clone(),
            scope: doc! {"a": long.as_str(), "b": 1},
        });
        for value in [
            long.as_str().into(),
            Bson::Symbol(long.clone()),
            Bson::JavaScriptCode(long.clone()),
            binary(1000),
            regex,
            scoped,
        ] {
            let all: String = relaxed_json(&value)
                .chars()
                .map(|c| escape(c).unwrap_or_else(|| c.to_string()))
                .collect();
            for room in LEAST..=DETAIL_MAX {
                let text = short(&value, room);
                assert!(text.chars().count() <= room, "{room}: {text}");
                let (start, _) = text.rsplit_once('…').unwrap();
                assert!(all.starts_with(start), "{room}: {text}");
                assert!(start.chars().count() >= room - 2, "{room}: {text}");
            }
        }
    }

    /// Where the items do not all have a place, how many are missing is said.
    #[test]
    fn many_items_are_counted() {
        let mut nested = Bson::Int32(1);
        // As deep as `relaxed_json` writes.
        for _ in 0..MAX_DEPTH {
            nested = Bson::Array(vec![nested]);
        }
        for (value, n) in [
            (Bson::Array((0..500).map(Bson::Int32).collect()), 500),
            (Bson::Array(vec![Bson::String(String::new()); 500]), 500),
            (
                Bson::Document((0..500).map(|i| (format!("k{i}"), Bson::Null)).collect()),
                500,
            ),
            (Bson::Array(vec![nested.clone(); 500]), 500),
        ] {
            for room in LEAST..=DETAIL_MAX {
                let text = short(&value, room);
                assert!(text.chars().count() <= room + 8, "{room}: {text}");
                let (_, missing) = text.rsplit_once("… +").unwrap();
                let missing: usize = missing[..missing.len() - 1].parse().unwrap();
                assert!(missing > 0 && missing <= n, "{room}: {text}");
            }
            assert!(short(&value, 50).len() < 80);
        }
        assert_eq!(
            short(&Bson::Array((0..500).map(Bson::Int32).collect()), 20),
            "[0,1,2,3,4,5,6,7,8,… +491]"
        );
        assert!(short(&nested, 20).chars().count() < 40);
        // The fields of a command are all there up to more than any command has.
        let fields = |n: i32| -> Bson { doc_of((0..n).map(|i| (format!("campo{i}"), i))) };
        let text = asked("loja", None, "runCommand", &[Some(fields(100))]);
        assert!(text.ends_with(r#""campo99":99})"#), "{text}");
        let text = asked("loja", None, "runCommand", &[Some(fields(107))]);
        assert!(text.ends_with(r#""campo99":99,… +7})"#), "{text}");
    }

    fn doc_of(fields: impl Iterator<Item = (String, i32)>) -> Bson {
        Bson::Document(fields.map(|(name, i)| (name, Bson::Int32(i))).collect())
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
                let text = of(std::slice::from_ref(arg));
                assert!(text.contains('…') && text.chars().count() < 400, "{text}");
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
            let kinds = format!("deleteMany: {k}, insertOne: {}", 41 - k);
            let args: [(&str, &dyn std::fmt::Display); 4] =
                [("n", &41), ("kinds", &kinds), ("k", &k), ("i", &i)];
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
                trf(
                    Msg::MongoBulkAllAdmin,
                    &[("n", &41), ("kinds", &"deleteMany: 2, insertOne: 39")]
                )
            )
        );
        // A long name and large counts leave room for it.
        let many = vec![Bson::Document(doc! {"deleteMany": {"filter": {}}}); 100_000];
        let name = "n".repeat(200);
        let args = [Some(Bson::Array(many))];
        let counts: [(&str, &dyn std::fmt::Display); 4] = [
            ("n", &100_000),
            ("kinds", &"deleteMany: 100000"),
            ("k", &100_000),
            ("i", &0),
        ];
        assert_eq!(
            asked("loja", Some(&name), "bulkWrite", &args),
            format!(
                r#"loja.{name}.bulkWrite({}{{"deleteMany":{{"filter":{{}}}}}})"#,
                trf(Msg::MongoBulkDestructive, &counts)
            )
        );
        // The one shown is cut too, and with nothing destructive it is the first.
        let update = doc! {"filter": {}, "update": {"$set": {"a": "x".repeat(300)}}};
        items[3] = doc! {"updateMany": update}.into();
        let text = bulk(OpClass::Destructive, items, None);
        let shown = r#": {"updateMany":{"filter":{},"update":{"$set":{"a":"xxx"#;
        assert!(text.contains(shown) && text.contains("[3]"), "{text}");
        assert!(text.ends_with("x…\"}}}})"), "{text}");
        assert_eq!(
            bulk(OpClass::Write, (0..41).map(insert).collect(), None),
            format!(
                r#"loja.pedidos.bulkWrite({}{{"insertOne":{{"document":{{"_id":0}}}}}})"#,
                trf(
                    Msg::MongoBulkOperations,
                    &[("n", &41), ("kinds", &"insertOne: 41")]
                )
            )
        );
    }

    /// What each method that asks must show of a call whose other parts are padded, in this order.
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
                    &name,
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
                vec!["{\"campo0\":1}", "… +", "\"expireAfterSeconds\":0", "\"unique\":true"],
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
                vec!["\"indice_0\"", "… +"],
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
                vec!["[{\"a\":\"xxx", "{\"a\":\"xxx", "{\"a\":\"xxx", "{\"ordered\":false})"],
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
                vec!["{\"createIndexes\":\"c\"", "\"key\":{\"a\":1", "\"expireAfterSeconds\":0", "… +"],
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
            assert!(text.chars().count() < 1100, "{method}: {text}");
        }
        assert!(missing.is_empty(), "{}", missing.join("\n"));
    }

    #[test]
    fn the_words_of_a_bulk() {
        use crate::i18n::{textf, Locale};
        let args: [(&str, &dyn std::fmt::Display); 4] = [
            ("n", &41),
            ("kinds", &"deleteMany: 2, insertOne: 39"),
            ("k", &2),
            ("i", &37),
        ];
        for (locale, none, some, all) in [
            (
                Locale::En,
                "41 operations (deleteMany: 2, insertOne: 39); first is [0]: ",
                "41 operations (deleteMany: 2, insertOne: 39), 2 destructive; first is [37]: ",
                "41 operations (deleteMany: 2, insertOne: 39), all administrative; first is [0]: ",
            ),
            (
                Locale::PtBr,
                "41 operações (deleteMany: 2, insertOne: 39); a primeira é [0]: ",
                "41 operações (deleteMany: 2, insertOne: 39), 2 destrutivas; a primeira é [37]: ",
                "41 operações (deleteMany: 2, insertOne: 39), todas administrativas; a primeira é [0]: ",
            ),
        ] {
            assert_eq!(textf(locale, Msg::MongoBulkOperations, &args), none);
            assert_eq!(textf(locale, Msg::MongoBulkDestructive, &args), some);
            assert_eq!(textf(locale, Msg::MongoBulkAllAdmin, &args), all);
        }
    }
}
