//! The text view of a result: what the statement printed, then each loaded
//! row as indented JSON (MongoDB documents in relaxed Extended JSON, SQL
//! rows as the JSON export writes them), then the error of a statement that
//! failed.
//!
//! Only a line index is kept per row; the text of a line is written again
//! each time it is shown, so a large result costs no more memory as text
//! than as a grid.

use std::borrow::Cow;
use std::ops::Range;

use bson::oid::ObjectId;
use bson::spec::BinarySubtype;
use bson::{Binary, Bson, DateTime, Decimal128};

use crate::app::nav::{half, Nav, NavInput};
use crate::db::mongo::convert::relaxed_json;
use crate::db::types::{Column, Value};
use crate::export::{json_object, json_or_string, json_string, pretty_json, unique_keys};
use crate::i18n::{tr, Msg};
use crate::result::{GridOutcome, ResultSet};

/// Columns the text moves per press of `←`/`→`, as a plan's raw text.
const HSTEP: usize = 4;

/// How rows read as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFlavor {
    /// MongoDB: each row is a document in relaxed Extended JSON.
    Documents,
    /// SQL: each row is a JSON object, as the JSON export writes it.
    Rows,
}

/// A row as relaxed Extended JSON, keys in column order, `Missing` left out
/// (plan decision 22): `Other("ObjectId(\"…\")")` becomes `{"$oid": …}`,
/// `Timestamp` `{"$date": …}`, `Uuid` `{"$uuid": …}`, `Bytes` `$binary`
/// subtype 00 and `Decimal` `$numberDecimal`; `Json` and any other `Other`
/// text are embedded when they parse as JSON, and are strings otherwise.
/// Compact; the view indents it with `export::pretty_json`, which keeps the
/// key order.
pub fn document_json(columns: &[Column], row: &[Value]) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (c, v) in columns.iter().zip(row) {
        if matches!(v, Value::Missing) {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&json_string(&c.name));
        out.push(':');
        out.push_str(&value_json(v));
    }
    out.push('}');
    out
}

/// One grid value of a document as relaxed Extended JSON: the BSON it came
/// from is rebuilt and written by the app's one Extended JSON writer
/// ([`relaxed_json`]); text that already is Extended JSON is embedded.
fn value_json(v: &Value) -> String {
    let bson = match v {
        Value::Missing | Value::Null => Bson::Null,
        Value::Bool(b) => Bson::Boolean(*b),
        Value::Int(i) => Bson::Int64(*i),
        Value::Float(f) => Bson::Double(*f),
        Value::Decimal(s) => match s.parse::<Decimal128>() {
            Ok(d) => Bson::Decimal128(d),
            Err(_) => return json_string(s),
        },
        Value::Bytes(b) => Bson::Binary(Binary {
            subtype: BinarySubtype::Generic,
            bytes: b.clone(),
        }),
        Value::Timestamp(s) => match s.parse::<jiff::Timestamp>() {
            Ok(ts) => Bson::DateTime(DateTime::from_millis(ts.as_millisecond())),
            Err(_) => return json_string(s),
        },
        // The grid shows the plain UUID; as text it is the shell's `$uuid`.
        Value::Uuid(s) => return format!("{{\"$uuid\":{}}}", json_string(s)),
        Value::Other(s) => match object_id(s) {
            Some(oid) => Bson::ObjectId(oid),
            None => return json_or_string(s),
        },
        Value::Json(s) => return json_or_string(s),
        Value::Text(s) | Value::Date(s) | Value::Time(s) => return json_string(s),
    };
    relaxed_json(&bson)
}

/// The id in `ObjectId("…")`, the grid's text of an object id.
fn object_id(s: &str) -> Option<ObjectId> {
    let hex = s.strip_prefix("ObjectId(\"")?.strip_suffix("\")")?;
    ObjectId::parse_str(hex).ok()
}

/// Writes rows of one result as compact JSON objects.
enum RowWriter<'a> {
    /// Relaxed Extended JSON ([`document_json`]).
    Documents(&'a [Column]),
    /// The JSON export's objects, with its keys.
    Rows(Vec<String>),
}

impl RowWriter<'_> {
    fn new(flavor: TextFlavor, rs: &ResultSet) -> RowWriter<'_> {
        match flavor {
            TextFlavor::Documents => RowWriter::Documents(rs.columns()),
            TextFlavor::Rows => {
                let names: Vec<String> = rs.columns().iter().map(|c| c.name.clone()).collect();
                RowWriter::Rows(unique_keys(&names))
            }
        }
    }

    /// `row`, indented with 2 spaces.
    fn pretty(&self, row: &[Value]) -> String {
        let compact = match self {
            RowWriter::Documents(columns) => document_json(columns, row),
            RowWriter::Rows(keys) => json_object(keys, row),
        };
        pretty_json(&compact)
    }
}

/// The text view of a result tab: where it is scrolled and how many lines
/// each loaded row takes (the text itself is rendered for the visible lines
/// only).
#[derive(Debug, Clone, PartialEq)]
pub struct TextView {
    flavor: TextFlavor,
    /// First line shown.
    pub scroll: usize,
    /// Columns scrolled out to the left.
    pub hscroll: usize,
    /// Log entries taken in so far.
    log_entries: usize,
    /// Lines those entries take.
    log_lines: usize,
    /// `ends[i]`: the lines of rows `0..=i`, the log not counted.
    ends: Vec<usize>,
    /// Lines the error takes (0: none).
    error_lines: usize,
}

impl TextView {
    /// An empty view, at the top, for rows read as `flavor`.
    pub fn new(flavor: TextFlavor) -> TextView {
        TextView {
            flavor,
            scroll: 0,
            hscroll: 0,
            log_entries: 0,
            log_lines: 0,
            ends: Vec::new(),
            error_lines: 0,
        }
    }

    /// Takes in rows loaded since the last call (rows are only ever
    /// appended; a result that has fewer rows than were taken in was
    /// replaced, and is taken in again from the start).
    pub fn sync(&mut self, rs: &ResultSet) {
        if rs.row_count() < self.ends.len() {
            self.ends.clear();
        }
        if rs.log.len() < self.log_entries {
            self.log_entries = 0;
            self.log_lines = 0;
        }
        for entry in &rs.log[self.log_entries..] {
            self.log_lines += entry.split('\n').count();
        }
        self.log_entries = rs.log.len();
        self.error_lines = rs.error.as_ref().map_or(0, |e| e.split('\n').count());
        if self.ends.len() == rs.row_count() {
            return;
        }
        let writer = RowWriter::new(self.flavor, rs);
        let mut total = self.ends.last().copied().unwrap_or(0);
        for row in &rs.rows()[self.ends.len()..] {
            total += writer.pretty(row).split('\n').count();
            self.ends.push(total);
        }
    }

    /// Number of lines of the text (as of the last [`TextView::sync`]).
    pub fn line_count(&self) -> usize {
        self.error_start() + self.error_lines
    }

    /// The first line of the error, after the log and the rows (the line
    /// count when there is no error).
    pub fn error_start(&self) -> usize {
        self.log_lines + self.ends.last().copied().unwrap_or(0)
    }

    /// Lines the log takes, at the start of the text.
    pub fn log_lines(&self) -> usize {
        self.log_lines
    }

    /// Lines `range` of the text: the log first, then each row
    /// pretty-printed (2 spaces), then the error (its first line after the
    /// grid's error prefix). Lines past the end are left out.
    pub fn lines(&self, rs: &ResultSet, range: Range<usize>) -> Vec<String> {
        let end = range.end.min(self.line_count());
        let start = range.start.min(end);
        let mut out = Vec::with_capacity(end - start);
        self.walk(rs, start, |line| {
            if out.len() >= end - start {
                return false;
            }
            out.push(line.into_owned());
            true
        });
        out
    }

    /// The whole text, lines joined with `\n` (copy); `None` as soon as it
    /// passes `cap` bytes.
    pub fn full_text_within(&self, rs: &ResultSet, cap: usize) -> Option<String> {
        let mut out = String::new();
        let mut fits = true;
        self.walk(rs, 0, |line| {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&line);
            fits = out.len() <= cap;
            fits
        });
        fits.then_some(out)
    }

    /// Calls `f` on each line from line `from` on, until it returns false
    /// or the text ends. Only the rows from `from` on are written.
    fn walk(&self, rs: &ResultSet, from: usize, mut f: impl FnMut(Cow<'_, str>) -> bool) {
        let mut at = from;
        if at < self.log_lines {
            for line in rs.log.iter().flat_map(|e| e.split('\n')).skip(at) {
                if !f(Cow::Borrowed(line)) {
                    return;
                }
            }
            at = self.log_lines;
        }
        let rows_end = self.error_start();
        if at < rows_end {
            let writer = RowWriter::new(self.flavor, rs);
            let line = at - self.log_lines;
            let first = self.ends.partition_point(|&e| e <= line);
            let mut skip = line - first.checked_sub(1).map_or(0, |r| self.ends[r]);
            for values in rs.rows()[..self.ends.len().min(rs.row_count())]
                .iter()
                .skip(first)
            {
                for l in writer.pretty(values).split('\n').skip(skip) {
                    if !f(Cow::Borrowed(l)) {
                        return;
                    }
                }
                skip = 0;
            }
            at = rows_end;
        }
        let Some(error) = &rs.error else {
            return;
        };
        for (i, line) in error.split('\n').enumerate().skip(at - rows_end) {
            let line = match i {
                0 => Cow::Owned(format!("{}{line}", tr(Msg::ResultErrorPrefix))),
                _ => Cow::Borrowed(line),
            };
            if !f(line) {
                return;
            }
        }
    }

    /// Scrolls; `page` is the number of visible lines. Up and down move the
    /// text by lines, pages or half pages, `Home`/`End` and `←`/`→` move it
    /// sideways (as they move the grid by columns), `Top` and `Bottom` go to
    /// its start and its end. `NeedMore` when a move down reaches the end of
    /// the text and `rs.can_fetch_more()`.
    pub fn nav(&mut self, rs: &ResultSet, n: NavInput, page: usize) -> GridOutcome {
        self.sync(rs);
        let page = page.max(1);
        let count = n.count.max(1);
        let last = self.line_count().saturating_sub(page);
        let down = |view: &mut TextView, lines: usize| {
            let target = view.scroll.saturating_add(lines);
            view.scroll = target.min(last);
            if target >= last && rs.can_fetch_more() {
                GridOutcome::NeedMore
            } else {
                GridOutcome::Moved
            }
        };
        let up = |view: &mut TextView, lines: usize| {
            view.scroll = view.scroll.saturating_sub(lines).min(last);
            GridOutcome::Moved
        };
        let sideways = |view: &mut TextView, to: usize| {
            view.hscroll = to;
            GridOutcome::Moved
        };
        match n.nav {
            Nav::Up => up(self, count),
            Nav::Down => down(self, count),
            Nav::PageUp => up(self, page.saturating_mul(count)),
            Nav::PageDown => down(self, page.saturating_mul(count)),
            Nav::HalfPageUp => up(self, half(page).saturating_mul(count)),
            Nav::HalfPageDown => down(self, half(page).saturating_mul(count)),
            Nav::Left => sideways(self, self.hscroll.saturating_sub(HSTEP * count)),
            Nav::Right => sideways(self, self.hscroll.saturating_add(HSTEP * count)),
            Nav::Home => sideways(self, 0),
            // Drawing stops it where the longest line shown ends.
            Nav::End => sideways(self, usize::MAX),
            Nav::Top | Nav::FirstRow => up(self, usize::MAX),
            Nav::Bottom | Nav::LastRow => down(self, usize::MAX),
            Nav::Row(r) => {
                let target = r.saturating_sub(1);
                if target > self.scroll {
                    down(self, target - self.scroll)
                } else {
                    up(self, self.scroll - target)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str) -> Column {
        Column {
            name: n.into(),
            type_name: String::new(),
        }
    }

    #[test]
    fn documents_come_back_as_extended_json() {
        let cols = [
            col("_id"),
            col("n"),
            col("at"),
            col("u"),
            col("sub"),
            col("gone"),
        ];
        let row = [
            Value::Other("ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\")".into()),
            Value::Int(1),
            Value::Timestamp("2026-12-12T10:00:00.000Z".into()),
            Value::Uuid("12121212-1212-1212-1212-121212121212".into()),
            Value::Json("{\"a\":[1,2]}".into()),
            Value::Missing,
        ];
        assert_eq!(
            document_json(&cols, &row),
            concat!(
                r#"{"_id":{"$oid":"65f0a1b2c3d4e5f6a7b8c9d0"},"n":1,"at":{"$date":"2026-12-12T10:00:00.000Z"},"#,
                r#""u":{"$uuid":"12121212-1212-1212-1212-121212121212"},"sub":{"a":[1,2]}}"#,
            )
        );
        let other = [col("d"), col("b"), col("x")];
        let row = [
            Value::Decimal("10.50".into()),
            Value::Bytes(vec![1, 2]),
            Value::Other("not json".into()),
        ];
        assert_eq!(
            document_json(&other, &row),
            r#"{"d":{"$numberDecimal":"10.50"},"b":{"$binary":{"base64":"AQI=","subType":"00"}},"x":"not json"}"#
        );
    }

    #[test]
    fn grid_values_of_every_bson_type_read_back() {
        use crate::db::mongo::convert::to_value;
        use bson::{doc, Regex, Timestamp};
        // What the grid holds for a document, written back as text, is the
        // document's own relaxed Extended JSON.
        let d = doc! {
            "_id": ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap(),
            "f": 2.5, "inf": f64::INFINITY, "s": "q\"", "t": true, "z": null,
            "ts": Timestamp { time: 1, increment: 2 },
            "re": Regex { pattern: "a".try_into().unwrap(), options: "i".try_into().unwrap() },
            "far": DateTime::from_millis(253_402_300_800_000),
            "old": DateTime::from_millis(-1),
            "sub": {"b": 1, "a": [DateTime::from_millis(0)]},
        };
        let cols: Vec<Column> = d.keys().map(|k| col(k)).collect();
        let row: Vec<Value> = d.values().map(to_value).collect();
        let expected = relaxed_json(&Bson::Document(d));
        assert_eq!(document_json(&cols, &row), expected);
    }

    #[test]
    fn text_is_log_then_rows_and_grows_with_them() {
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.log = vec!["hello".into()];
        rs.push_rows(vec![vec![Value::Int(1)]], false);
        let mut v = TextView::new(TextFlavor::Documents);
        v.sync(&rs);
        assert_eq!(
            v.lines(&rs, 0..v.line_count()),
            ["hello", "{", "  \"a\": 1", "}"]
        );
        rs.push_rows(vec![vec![Value::Int(2)]], true);
        v.sync(&rs);
        assert_eq!(v.line_count(), 7);
        let mut sql = TextView::new(TextFlavor::Rows);
        sql.sync(&rs);
        assert!(sql
            .full_text_within(&rs, usize::MAX)
            .unwrap()
            .contains("\"a\": 2"));
    }

    #[test]
    fn lines_are_cut_anywhere_and_log_entries_split() {
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        rs.log = vec!["one\ntwo".into(), String::new()];
        rs.push_rows(
            vec![
                vec![Value::Int(1), Value::Missing],
                vec![Value::Int(2), Value::Text("x".into())],
            ],
            true,
        );
        let mut v = TextView::new(TextFlavor::Documents);
        v.sync(&rs);
        assert_eq!(v.log_lines(), 3);
        let all = v.lines(&rs, 0..usize::MAX);
        assert_eq!(
            all,
            [
                "one",
                "two",
                "",
                "{",
                "  \"a\": 1",
                "}",
                "{",
                "  \"a\": 2,",
                "  \"b\": \"x\"",
                "}"
            ]
        );
        assert_eq!(v.line_count(), all.len());
        assert_eq!(v.full_text_within(&rs, usize::MAX).unwrap(), all.join("\n"));
        for start in 0..all.len() {
            for end in start..=all.len() + 1 {
                assert_eq!(
                    v.lines(&rs, start..end),
                    all[start..end.min(all.len())],
                    "{start}..{end}"
                );
            }
        }
        // A new result (fewer rows) is taken in from the start.
        let mut fresh = ResultSet::new(vec![col("a")]);
        fresh.push_rows(vec![vec![Value::Int(9)]], true);
        v.sync(&fresh);
        assert_eq!(v.lines(&fresh, 0..9), ["{", "  \"a\": 9", "}"]);
    }

    #[test]
    fn a_failed_result_reads_as_its_log_then_its_error() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let mut rs = ResultSet::failed("boom\nat line 1".into(), None);
        rs.log = vec!["step 1".into()];
        let mut v = TextView::new(TextFlavor::Documents);
        v.sync(&rs);
        let prefix = crate::i18n::tr(crate::i18n::Msg::ResultErrorPrefix);
        let want = [
            "step 1".to_string(),
            format!("{prefix}boom"),
            "at line 1".to_string(),
        ];
        assert_eq!(v.line_count(), 3);
        assert_eq!(v.error_start(), 1);
        assert_eq!(v.lines(&rs, 0..9), want);
        assert_eq!(v.lines(&rs, 2..3), want[2..]);
        assert_eq!(v.full_text_within(&rs, usize::MAX), Some(want.join("\n")));
    }

    #[test]
    fn full_text_stops_past_the_cap() {
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows((0..1000).map(|i| vec![Value::Int(i)]).collect(), true);
        let mut v = TextView::new(TextFlavor::Documents);
        v.sync(&rs);
        let all = v.full_text_within(&rs, usize::MAX).unwrap();
        assert_eq!(v.full_text_within(&rs, all.len()), Some(all.clone()));
        assert_eq!(v.full_text_within(&rs, all.len() - 1), None);
        assert_eq!(v.full_text_within(&rs, 100), None);
    }

    #[test]
    fn sql_rows_are_written_as_the_json_export() {
        let mut rs = ResultSet::new(vec![col("id"), col("id"), col("d")]);
        rs.push_rows(
            vec![vec![
                Value::Int(1),
                Value::Text("x".into()),
                Value::Date("2026-12-12".into()),
            ]],
            true,
        );
        let mut v = TextView::new(TextFlavor::Rows);
        v.sync(&rs);
        assert_eq!(
            v.full_text_within(&rs, usize::MAX).unwrap(),
            "{\n  \"id\": 1,\n  \"id_2\": \"x\",\n  \"d\": \"2026-12-12\"\n}"
        );
    }

    #[test]
    fn scrolling_past_the_end_asks_for_more() {
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows((0..10).map(|i| vec![Value::Int(i)]).collect(), false);
        let mut v = TextView::new(TextFlavor::Documents);
        v.sync(&rs);
        assert_eq!(v.nav(&rs, NavInput::once(Nav::Down), 5), GridOutcome::Moved);
        assert_eq!(
            v.nav(&rs, NavInput::once(Nav::LastRow), 5),
            GridOutcome::NeedMore
        );
        // 30 lines, 5 shown: the last page starts at line 25.
        assert_eq!(v.scroll, 25);
        assert_eq!(
            v.nav(&rs, NavInput::once(Nav::Down), 5),
            GridOutcome::NeedMore
        );
        rs.complete = true;
        assert_eq!(v.nav(&rs, NavInput::once(Nav::Down), 5), GridOutcome::Moved);
        assert_eq!(v.scroll, 25);
        assert_eq!(v.nav(&rs, NavInput::once(Nav::Top), 5), GridOutcome::Moved);
        assert_eq!(v.scroll, 0);
        v.nav(&rs, NavInput::once(Nav::PageDown), 5);
        assert_eq!(v.scroll, 5);
        v.nav(&rs, NavInput::once(Nav::Row(12)), 5);
        assert_eq!(v.scroll, 11);
        v.nav(&rs, NavInput::once(Nav::HalfPageUp), 5);
        assert_eq!(v.scroll, 9);
    }

    #[test]
    fn home_end_and_arrows_scroll_sideways() {
        let rs = ResultSet::new(vec![col("a")]);
        let mut v = TextView::new(TextFlavor::Documents);
        v.nav(&rs, NavInput::once(Nav::Right), 5);
        assert_eq!(v.hscroll, HSTEP);
        v.nav(&rs, NavInput::once(Nav::Left), 5);
        assert_eq!(v.hscroll, 0);
        v.nav(&rs, NavInput::once(Nav::End), 5);
        assert_eq!(v.hscroll, usize::MAX);
        v.nav(&rs, NavInput::once(Nav::Home), 5);
        assert_eq!(v.hscroll, 0);
        assert_eq!(v.scroll, 0);
    }
}
