//! Serializers that turn query results into CSV, TSV, JSON, JSON Lines,
//! Markdown, SQL INSERT, HTML or aligned text.
//!
//! Pure: the only I/O is the generic [`Write`] the caller supplies. Every
//! format streams row batches except [`Format::Text`], which needs all rows
//! to compute column widths and writes on [`Exporter::finish`].

pub mod job;

use std::io::{self, Write};

use crate::db::mongo::convert::document_json;
use crate::db::types::{Column, Value};
use crate::i18n::{tr, Msg};
use crate::result::{flat_char, text_width};
use crate::sql::{is_keyword, tokenize, Dialect, TokenKind};

/// An export format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Comma-separated values.
    Csv,
    /// Tab-separated values.
    Tsv,
    /// A JSON array of objects.
    Json,
    /// One JSON object per line.
    JsonLines,
    /// A Markdown table.
    Markdown,
    /// `INSERT` statements.
    SqlInsert,
    /// An HTML table.
    Html,
    /// Aligned plain text.
    Text,
}

impl Format {
    /// Every format, in menu order.
    pub const ALL: [Format; 8] = [
        Format::Csv,
        Format::Tsv,
        Format::Json,
        Format::JsonLines,
        Format::Markdown,
        Format::SqlInsert,
        Format::Html,
        Format::Text,
    ];

    /// File extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Json => "json",
            Format::JsonLines => "jsonl",
            Format::Markdown => "md",
            Format::SqlInsert => "sql",
            Format::Html => "html",
            Format::Text => "txt",
        }
    }

    /// Name shown in menus.
    pub fn label(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Tsv => "TSV",
            Format::Json => "JSON",
            Format::JsonLines => "JSON Lines",
            Format::Markdown => "Markdown",
            Format::SqlInsert => "SQL INSERT",
            Format::Html => "HTML",
            Format::Text => tr(Msg::FormatText),
        }
    }
}

/// Options shared by all formats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    /// Write the header row (CSV, TSV and aligned text; the others ignore it
    /// or always write one).
    pub headers: bool,
    /// Target table of `INSERT` statements, optionally `schema.table`.
    pub table: String,
    /// Dialect used to quote identifiers and encode bytes in SQL.
    pub dialect: Dialect,
    /// Rows are MongoDB documents: JSON and JSON Lines write each one in
    /// relaxed Extended JSON ([`document_json`]) instead of the grid's
    /// text. The other formats ignore it.
    pub documents: bool,
}

/// A cell of the buffered aligned-text output.
struct TextCell {
    text: String,
    right: bool,
}

/// Streams rows into a writer in one [`Format`].
pub struct Exporter<W: Write> {
    w: W,
    format: Format,
    opts: ExportOptions,
    names: Vec<String>,
    /// Pre-rendered JSON keys (JSON and JSON Lines).
    keys: Vec<String>,
    /// Pre-rendered `INSERT INTO ... VALUES (` prefix.
    insert_prefix: String,
    rows: u64,
    /// Rows held back by [`Format::Text`] until `finish`.
    text_rows: Vec<Vec<TextCell>>,
}

impl<W: Write> Exporter<W> {
    /// Starts an export, writing any preamble (headers, `<table>`, ...).
    pub fn new(w: W, format: Format, opts: ExportOptions, columns: &[Column]) -> io::Result<Self> {
        let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        let keys = if matches!(format, Format::Json | Format::JsonLines) {
            unique_keys(&names)
        } else {
            Vec::new()
        };
        let insert_prefix = if format == Format::SqlInsert {
            let cols: Vec<String> = names.iter().map(|n| quote_ident(n, opts.dialect)).collect();
            format!(
                "INSERT INTO {} ({}) VALUES (",
                quote_path(&opts.table, opts.dialect),
                cols.join(", ")
            )
        } else {
            String::new()
        };
        let mut e = Exporter {
            w,
            format,
            opts,
            names,
            keys,
            insert_prefix,
            rows: 0,
            text_rows: Vec::new(),
        };
        e.preamble()?;
        Ok(e)
    }

    fn preamble(&mut self) -> io::Result<()> {
        match self.format {
            Format::Csv if self.opts.headers => {
                let line = join_csv(self.names.iter().map(|n| csv_field(n)));
                self.w.write_all(line.as_bytes())
            }
            Format::Tsv if self.opts.headers => {
                let line = format!(
                    "{}\n",
                    self.names
                        .iter()
                        .map(|n| tsv_field(n))
                        .collect::<Vec<_>>()
                        .join("\t")
                );
                self.w.write_all(line.as_bytes())
            }
            Format::Markdown => {
                let head: Vec<String> = self.names.iter().map(|n| md_field(n)).collect();
                let sep = vec!["---"; self.names.len()];
                writeln!(self.w, "| {} |", head.join(" | "))?;
                writeln!(self.w, "| {} |", sep.join(" | "))
            }
            Format::Html => {
                let head: String = self
                    .names
                    .iter()
                    .map(|n| format!("<th>{}</th>", html_escape(n)))
                    .collect();
                write!(
                    self.w,
                    "<table>\n  <thead>\n    <tr>{head}</tr>\n  </thead>\n  <tbody>\n"
                )
            }
            _ => Ok(()),
        }
    }

    /// Adds columns that appear after rows were written (document
    /// databases); later rows carry a value for them after the existing
    /// ones. JSON and JSON Lines take them in. The other formats already
    /// wrote their header (or fixed their columns), so they leave them out
    /// and drop those values from later rows. Returns how many columns were
    /// left out.
    pub fn add_columns(&mut self, more: &[Column]) -> usize {
        if !matches!(self.format, Format::Json | Format::JsonLines) {
            return more.len();
        }
        self.names.extend(more.iter().map(|c| c.name.clone()));
        // Recomputed from the start, so the new keys stay unique; the
        // existing keys come out the same.
        self.keys = unique_keys(&self.names);
        0
    }

    /// Writes a batch of rows (buffered for [`Format::Text`]).
    pub fn write_rows(&mut self, rows: &[Vec<Value>]) -> io::Result<()> {
        for row in rows {
            // Values of columns left out (`add_columns`) are dropped.
            let row = &row[..row.len().min(self.names.len())];
            match self.format {
                Format::Csv => {
                    let line = join_csv(row.iter().map(csv_value));
                    self.w.write_all(line.as_bytes())?;
                }
                Format::Tsv => {
                    let cells: Vec<String> = row.iter().map(tsv_value).collect();
                    writeln!(self.w, "{}", cells.join("\t"))?;
                }
                Format::Json => {
                    let sep = if self.rows == 0 { "[\n  " } else { ",\n  " };
                    write!(self.w, "{sep}{}", self.json_row(row))?;
                }
                Format::JsonLines => writeln!(self.w, "{}", self.json_row(row))?,
                Format::Markdown => {
                    let cells: Vec<String> = row.iter().map(|v| md_field(&v.full_text())).collect();
                    writeln!(self.w, "| {} |", cells.join(" | "))?;
                }
                Format::SqlInsert => {
                    let vals: Vec<String> = row
                        .iter()
                        .map(|v| sql_value(v, self.opts.dialect))
                        .collect();
                    writeln!(self.w, "{}{});", self.insert_prefix, vals.join(", "))?;
                }
                Format::Html => {
                    let cells: String = row
                        .iter()
                        .map(|v| format!("<td>{}</td>", html_escape(&v.full_text())))
                        .collect();
                    writeln!(self.w, "    <tr>{cells}</tr>")?;
                }
                Format::Text => self.text_rows.push(
                    row.iter()
                        .map(|v| TextCell {
                            text: v.full_text().chars().filter_map(flat_char).collect(),
                            right: matches!(v, Value::Int(_) | Value::Float(_) | Value::Decimal(_)),
                        })
                        .collect(),
                ),
            }
            self.rows += 1;
        }
        Ok(())
    }

    /// `row` as one compact JSON object: a document in Extended JSON with
    /// `documents`, else the grid's values under the unique keys.
    fn json_row(&self, row: &[Value]) -> String {
        if self.opts.documents {
            // Document fields are unique: the raw names are the keys.
            document_json(&self.names, row)
        } else {
            json_object(&self.keys, row)
        }
    }

    /// Number of rows written (or buffered) so far.
    pub fn rows_written(&self) -> u64 {
        self.rows
    }

    /// Writes the trailer and returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        match self.format {
            Format::Json => {
                let tail: &[u8] = if self.rows == 0 { b"[]\n" } else { b"\n]\n" };
                self.w.write_all(tail)?;
            }
            Format::Html => self.w.write_all(b"  </tbody>\n</table>\n")?,
            Format::Text => self.write_text()?,
            _ => {}
        }
        self.w.flush()?;
        Ok(self.w)
    }

    fn write_text(&mut self) -> io::Result<()> {
        let n = self.names.len();
        let mut widths: Vec<usize> = if self.opts.headers {
            self.names.iter().map(|s| text_width(s)).collect()
        } else {
            vec![0; n]
        };
        for row in &self.text_rows {
            for (w, cell) in widths.iter_mut().zip(row) {
                *w = (*w).max(text_width(&cell.text));
            }
        }
        if self.opts.headers {
            let head: Vec<TextCell> = self
                .names
                .iter()
                .map(|s| TextCell {
                    text: s.chars().filter_map(flat_char).collect(),
                    right: false,
                })
                .collect();
            write_text_line(&mut self.w, &head, &widths)?;
            let sep: Vec<String> = widths.iter().map(|w| "-".repeat(w + 2)).collect();
            writeln!(self.w, "{}", sep.join("+"))?;
        }
        for row in &self.text_rows {
            write_text_line(&mut self.w, row, &widths)?;
        }
        Ok(())
    }
}

fn write_text_line<W: Write>(w: &mut W, cells: &[TextCell], widths: &[usize]) -> io::Result<()> {
    let mut line = String::new();
    for (i, (cell, width)) in cells.iter().zip(widths).enumerate() {
        if i > 0 {
            line.push('|');
        }
        let pad = " ".repeat(width.saturating_sub(text_width(&cell.text)));
        line.push(' ');
        if cell.right {
            line.push_str(&pad);
            line.push_str(&cell.text);
        } else {
            line.push_str(&cell.text);
            line.push_str(&pad);
        }
        line.push(' ');
    }
    writeln!(w, "{}", line.trim_end())
}

/// A growing buffer that refuses writes once it would exceed `cap` bytes, so
/// a caller can abandon an export that is already too big.
#[derive(Debug)]
pub struct CappedWriter {
    buf: Vec<u8>,
    cap: usize,
}

impl CappedWriter {
    /// A writer accepting at most `cap` bytes.
    pub fn new(cap: usize) -> Self {
        CappedWriter {
            buf: Vec::new(),
            cap,
        }
    }

    /// The text written so far.
    pub fn into_string(self) -> String {
        String::from_utf8_lossy(&self.buf).into_owned()
    }
}

impl Write for CappedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.cap {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                "output over the size budget",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serializes the whole result into a `String`.
pub fn to_string(
    format: Format,
    opts: &ExportOptions,
    columns: &[Column],
    rows: &[Vec<Value>],
) -> String {
    let result = Exporter::new(Vec::new(), format, opts.clone(), columns).and_then(|mut e| {
        e.write_rows(rows)?;
        e.finish()
    });
    // Writing to a Vec cannot fail, and every serializer emits valid UTF-8.
    String::from_utf8_lossy(&result.unwrap_or_default()).into_owned()
}

/// Keywords that end the `FROM` clause.
const CLAUSE_ENDERS: [&str; 10] = [
    "WHERE",
    "GROUP",
    "ORDER",
    "LIMIT",
    "HAVING",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "OFFSET",
    "WINDOW",
];

/// Strips the quotes of a quoted identifier and unescapes doubled quotes.
/// A quoted part containing `.` yields `None`: the dotted result could not be
/// split back into parts unambiguously.
fn unquote_part(raw: &str, kind: TokenKind) -> Option<String> {
    if kind != TokenKind::QuotedIdentifier {
        return Some(raw.to_string());
    }
    let q = raw.chars().next()?;
    let inner = raw.get(1..raw.len().checked_sub(1)?)?;
    let name = inner.replace(&format!("{q}{q}"), &q.to_string());
    (!name.contains('.')).then_some(name)
}

/// Guesses the table a `SELECT` reads from: the identifier (with an optional
/// `schema.` prefix) after the only `FROM`, when there is no `JOIN` and no
/// comma in the `FROM` clause. Quoted parts come back unquoted (so they can
/// be fed to the SQL INSERT quoting); a quoted part containing `.` gives `None`.
pub fn guess_table(sql: &str, dialect: Dialect) -> Option<String> {
    let toks: Vec<_> = tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    let text = |i: usize| &sql[toks[i].start..toks[i].end];
    let is_kw =
        |i: usize, kw: &str| toks[i].kind == TokenKind::Keyword && text(i).eq_ignore_ascii_case(kw);
    let is_name = |i: usize| {
        matches!(
            toks[i].kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier
        )
    };
    let mut froms = (0..toks.len()).filter(|&i| is_kw(i, "FROM"));
    let from = froms.next()?;
    if froms.next().is_some() || (0..toks.len()).any(|i| is_kw(i, "JOIN")) {
        return None;
    }
    let first = from + 1;
    if first >= toks.len() || !is_name(first) {
        return None;
    }
    let mut end = first;
    if end + 2 < toks.len() && text(end + 1) == "." && is_name(end + 2) {
        end += 2;
    }
    // The whole FROM clause (paren depth 0) must have no comma: an alias
    // may sit between the table and the comma.
    let mut depth = 0usize;
    for (i, tok) in toks.iter().enumerate().skip(end + 1) {
        let t = text(i);
        match tok.kind {
            TokenKind::Semicolon => break,
            _ if t == "(" => depth += 1,
            _ if t == ")" => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            _ if depth == 0 && t == "," => return None,
            TokenKind::Keyword | TokenKind::Identifier
                if depth == 0 && CLAUSE_ENDERS.iter().any(|k| t.eq_ignore_ascii_case(k)) =>
            {
                break
            }
            _ => {}
        }
    }
    let parts: Option<Vec<String>> = [first, end]
        .iter()
        .take(if end > first { 2 } else { 1 })
        .map(|&i| unquote_part(text(i), toks[i].kind))
        .collect();
    Some(parts?.join("."))
}

fn join_csv<'a>(fields: impl Iterator<Item = std::borrow::Cow<'a, str>>) -> String {
    let mut line = fields.collect::<Vec<_>>().join(",");
    line.push('\n');
    line
}

fn csv_value(v: &Value) -> std::borrow::Cow<'_, str> {
    match v {
        Value::Null | Value::Missing => "".into(),
        other => csv_field(&other.full_text()).into_owned().into(),
    }
}

fn csv_field(s: &str) -> std::borrow::Cow<'_, str> {
    let needs = s.contains([',', '"', '\r', '\n']) || s.starts_with(' ') || s.ends_with(' ');
    if needs {
        format!("\"{}\"", s.replace('"', "\"\"")).into()
    } else {
        s.into()
    }
}

fn tsv_value(v: &Value) -> String {
    match v {
        Value::Null | Value::Missing => String::new(),
        other => tsv_field(&other.full_text()),
    }
}

fn tsv_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn md_field(s: &str) -> String {
    s.replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace(['\n', '\r'], "<br>")
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// JSON keys in column order; repeated names become `name_2`, `name_3`, ...
/// Each key is already quoted, as [`json_object`] takes them.
pub(crate) fn unique_keys(names: &[String]) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    names
        .iter()
        .map(|n| {
            let mut key = n.clone();
            let mut i = 2;
            while !used.insert(key.clone()) {
                key = format!("{n}_{i}");
                i += 1;
            }
            json_string(&key)
        })
        .collect()
}

pub(crate) fn json_string(s: &str) -> String {
    // Serializing a string cannot fail.
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// A row as one compact JSON object, as the JSON export writes it: `keys`
/// (quoted, from [`unique_keys`]) in column order, a [`Value::Missing`]
/// field left out.
pub(crate) fn json_object(keys: &[String], row: &[Value]) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (k, v) in keys.iter().zip(row) {
        // An absent field leaves the key out of the object.
        if matches!(v, Value::Missing) {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(k);
        out.push(':');
        out.push_str(&json_value(v));
    }
    out.push('}');
    out
}

/// Whether `s` is a valid JSON number literal.
fn is_json_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - start
    };
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            digits(&mut i);
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if digits(&mut i) == 0 {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

/// Removes whitespace outside JSON strings from already-validated JSON.
fn minify_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let (mut in_str, mut escaped) = (false, false);
    for c in s.chars() {
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if !c.is_whitespace() {
            out.push(c);
        }
    }
    out
}

/// Re-indents already-validated JSON (2 spaces) without touching its
/// content: key order, duplicate keys and number text are kept verbatim.
pub(crate) fn pretty_json(s: &str) -> String {
    fn newline(out: &mut String, depth: usize) {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    }
    let mut out = String::with_capacity(s.len() * 2);
    let (mut in_str, mut escaped) = (false, false);
    let mut depth = 0usize;
    // Last significant character written outside strings.
    let mut prev = '\0';
    for c in s.chars() {
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            c if c.is_whitespace() => continue,
            '"' => {
                if matches!(prev, '{' | '[') {
                    depth += 1;
                    newline(&mut out, depth);
                } else if prev == ',' {
                    newline(&mut out, depth);
                }
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                if prev == ',' {
                    newline(&mut out, depth);
                } else if matches!(prev, '{' | '[') {
                    depth += 1;
                    newline(&mut out, depth);
                }
                out.push(c);
            }
            '}' | ']' => {
                if matches!(prev, '{' | '[') {
                    // Empty container stays on one line.
                } else {
                    depth = depth.saturating_sub(1);
                    newline(&mut out, depth);
                }
                out.push(c);
            }
            ',' => out.push(c),
            ':' => out.push_str(": "),
            _ => {
                // A number, `true`, `false` or `null`.
                if matches!(prev, '{' | '[') {
                    depth += 1;
                    newline(&mut out, depth);
                } else if prev == ',' {
                    newline(&mut out, depth);
                }
                out.push(c);
                // Token continues: keep `prev` neutral so no break is added.
                prev = 'x';
                continue;
            }
        }
        prev = c;
    }
    out
}

fn json_value(v: &Value) -> String {
    match v {
        Value::Null | Value::Missing => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => serde_json::Number::from_f64(*f)
            .map_or_else(|| json_string(&v.full_text()), |n| n.to_string()),
        Value::Decimal(s) if is_json_number(s) => s.clone(),
        Value::Json(s) => json_or_string(s),
        other => json_string(&other.full_text()),
    }
}

/// `s` embedded as it is (minified) when it is valid JSON, else as a JSON
/// string. serde_json only validates: the original text is kept, so key
/// order and number precision are untouched.
pub(crate) fn json_or_string(s: &str) -> String {
    match serde_json::from_str::<serde::de::IgnoredAny>(s) {
        Ok(_) => minify_json(s),
        Err(_) => json_string(s),
    }
}

/// Quotes one identifier unless it is a plain lowercase non-keyword name.
fn quote_ident(name: &str, dialect: Dialect) -> String {
    let mut chars = name.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !is_keyword(name);
    if plain {
        return name.to_string();
    }
    let q = if dialect == Dialect::Mysql { '`' } else { '"' };
    let escaped = name.replace(q, &format!("{q}{q}"));
    format!("{q}{escaped}{q}")
}

fn quote_path(path: &str, dialect: Dialect) -> String {
    path.split('.')
        .map(|p| quote_ident(p, dialect))
        .collect::<Vec<_>>()
        .join(".")
}

fn sql_string(s: &str, dialect: Dialect) -> String {
    let mut body = s.replace('\'', "''");
    // MySQL treats backslash as an escape inside string literals.
    if dialect == Dialect::Mysql {
        body = body.replace('\\', "\\\\");
    }
    format!("'{body}'")
}

fn sql_value(v: &Value, dialect: Dialect) -> String {
    match v {
        Value::Null | Value::Missing => "NULL".into(),
        Value::Bool(true) => "TRUE".into(),
        Value::Bool(false) => "FALSE".into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => f.to_string(),
        Value::Decimal(s) if is_json_number(s) => s.clone(),
        Value::Bytes(b) => {
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            if dialect == Dialect::Postgres {
                format!("'\\x{hex}'")
            } else {
                format!("X'{hex}'")
            }
        }
        other => sql_string(&other.full_text(), dialect),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_writer_stops_over_budget() {
        let mut w = CappedWriter::new(5);
        w.write_all(b"abc").unwrap();
        assert!(w.write_all(b"def").is_err());
        assert_eq!(w.into_string(), "abc");
    }

    fn cols(names: &[&str]) -> Vec<Column> {
        names
            .iter()
            .map(|n| Column {
                name: (*n).into(),
                type_name: "TEXT".into(),
            })
            .collect()
    }

    fn fixture() -> (Vec<Column>, Vec<Vec<Value>>) {
        (
            cols(&["id", "name", "note"]),
            vec![
                vec![
                    Value::Int(1),
                    Value::Text("Ana".into()),
                    Value::Text("a,b".into()),
                ],
                vec![Value::Int(2), Value::Text("Bia \"B\"".into()), Value::Null],
            ],
        )
    }

    fn opts() -> ExportOptions {
        ExportOptions {
            headers: true,
            table: "people".into(),
            dialect: Dialect::Sqlite,
            documents: false,
        }
    }

    fn run(format: Format) -> String {
        let (c, r) = fixture();
        to_string(format, &opts(), &c, &r)
    }

    #[test]
    fn csv_exact() {
        assert_eq!(
            run(Format::Csv),
            "id,name,note\n1,Ana,\"a,b\"\n2,\"Bia \"\"B\"\"\",\n"
        );
    }

    #[test]
    fn tsv_exact() {
        assert_eq!(
            run(Format::Tsv),
            "id\tname\tnote\n1\tAna\ta,b\n2\tBia \"B\"\t\n"
        );
        let c = cols(&["x"]);
        let r = vec![vec![Value::Text("a\tb\\c\nd\re".into())]];
        assert_eq!(
            to_string(Format::Tsv, &opts(), &c, &r),
            "x\na\\tb\\\\c\\nd\\re\n"
        );
    }

    #[test]
    fn json_exact() {
        assert_eq!(
            run(Format::Json),
            "[\n  {\"id\":1,\"name\":\"Ana\",\"note\":\"a,b\"},\n  {\"id\":2,\"name\":\"Bia \\\"B\\\"\",\"note\":null}\n]\n"
        );
    }

    #[test]
    fn jsonl_exact() {
        assert_eq!(
            run(Format::JsonLines),
            "{\"id\":1,\"name\":\"Ana\",\"note\":\"a,b\"}\n{\"id\":2,\"name\":\"Bia \\\"B\\\"\",\"note\":null}\n"
        );
    }

    #[test]
    fn markdown_exact() {
        assert_eq!(
            run(Format::Markdown),
            "| id | name | note |\n| --- | --- | --- |\n| 1 | Ana | a,b |\n| 2 | Bia \"B\" | NULL |\n"
        );
        let c = cols(&["a"]);
        let r = vec![vec![Value::Text("x|y\nz".into())]];
        assert_eq!(
            to_string(Format::Markdown, &opts(), &c, &r),
            "| a |\n| --- |\n| x\\|y<br>z |\n"
        );
    }

    #[test]
    fn sql_insert_exact() {
        assert_eq!(
            run(Format::SqlInsert),
            "INSERT INTO people (id, name, note) VALUES (1, 'Ana', 'a,b');\nINSERT INTO people (id, name, note) VALUES (2, 'Bia \"B\"', NULL);\n"
        );
    }

    #[test]
    fn html_exact() {
        assert_eq!(
            run(Format::Html),
            "<table>\n  <thead>\n    <tr><th>id</th><th>name</th><th>note</th></tr>\n  </thead>\n  <tbody>\n    <tr><td>1</td><td>Ana</td><td>a,b</td></tr>\n    <tr><td>2</td><td>Bia &quot;B&quot;</td><td>NULL</td></tr>\n  </tbody>\n</table>\n"
        );
    }

    #[test]
    fn text_exact() {
        assert_eq!(
            run(Format::Text),
            " id | name    | note\n----+---------+------\n  1 | Ana     | a,b\n  2 | Bia \"B\" | NULL\n"
        );
    }

    #[test]
    fn missing_in_every_format() {
        let c = cols(&["a", "b"]);
        let missing = vec![vec![Value::Int(1), Value::Missing]];
        let empty = vec![vec![Value::Int(1), Value::Text(String::new())]];
        let render = |f: Format, r: &[Vec<Value>]| to_string(f, &opts(), &c, r);
        // JSON and JSON Lines omit the key.
        assert_eq!(render(Format::Json, &missing), "[\n  {\"a\":1}\n]\n");
        assert_eq!(render(Format::JsonLines, &missing), "{\"a\":1}\n");
        // SQL INSERT writes NULL.
        assert_eq!(
            render(Format::SqlInsert, &missing),
            "INSERT INTO people (a, b) VALUES (1, NULL);\n"
        );
        // The rest render as an empty cell.
        assert_eq!(render(Format::Csv, &missing), "a,b\n1,\n");
        assert_eq!(render(Format::Tsv, &missing), "a\tb\n1\t\n");
        for f in [
            Format::Csv,
            Format::Tsv,
            Format::Markdown,
            Format::Html,
            Format::Text,
        ] {
            assert_eq!(render(f, &missing), render(f, &empty), "{f:?}");
        }
        // Missing is not NULL: tabular NULL still shows its word.
        let null = vec![vec![Value::Int(1), Value::Null]];
        assert_ne!(
            render(Format::Markdown, &null),
            render(Format::Markdown, &missing)
        );
    }

    #[test]
    fn missing_edges_in_json() {
        let c = cols(&["a", "b"]);
        let render = |f: Format, r: &[Vec<Value>]| to_string(f, &opts(), &c, r);
        // A row whose only field is absent is an empty object.
        let only = vec![vec![Value::Missing]];
        let only_c = cols(&["a"]);
        assert_eq!(
            to_string(Format::Json, &opts(), &only_c, &only),
            "[\n  {}\n]\n"
        );
        assert_eq!(
            to_string(Format::JsonLines, &opts(), &only_c, &only),
            "{}\n"
        );
        // An absent first field leaves no leading comma.
        let first = vec![vec![Value::Missing, Value::Int(2)]];
        assert_eq!(render(Format::Json, &first), "[\n  {\"b\":2}\n]\n");
        assert_eq!(render(Format::JsonLines, &first), "{\"b\":2}\n");
    }

    #[test]
    fn late_columns_in_every_format() {
        let c = cols(&["a"]);
        let first = vec![vec![Value::Int(1)]];
        let later = vec![vec![Value::Int(2), Value::Text("x".into())]];
        for f in Format::ALL {
            let mut ex = Exporter::new(Vec::new(), f, opts(), &c).unwrap();
            ex.write_rows(&first).unwrap();
            let left_out = ex.add_columns(&cols(&["b"]));
            ex.write_rows(&later).unwrap();
            assert_eq!(ex.rows_written(), 2, "{f:?}");
            let out = String::from_utf8(ex.finish().unwrap()).unwrap();
            if matches!(f, Format::Json | Format::JsonLines) {
                // JSON keeps every column.
                assert_eq!(left_out, 0, "{f:?}");
                let all = to_string(
                    f,
                    &opts(),
                    &cols(&["a", "b"]),
                    &[
                        vec![Value::Int(1), Value::Missing],
                        vec![Value::Int(2), Value::Text("x".into())],
                    ],
                );
                assert_eq!(out, all, "{f:?}");
            } else {
                // The header is written: the new column is left out.
                assert_eq!(left_out, 1, "{f:?}");
                let header_only =
                    to_string(f, &opts(), &c, &[first[0].clone(), vec![Value::Int(2)]]);
                assert_eq!(out, header_only, "{f:?}");
            }
        }
        // Repeated names stay unique across the late columns.
        let mut ex = Exporter::new(Vec::new(), Format::JsonLines, opts(), &c).unwrap();
        assert_eq!(ex.add_columns(&cols(&["a"])), 0);
        ex.write_rows(&[vec![Value::Int(1), Value::Int(2)]])
            .unwrap();
        let out = String::from_utf8(ex.finish().unwrap()).unwrap();
        assert_eq!(out, "{\"a\":1,\"a_2\":2}\n");
    }

    #[test]
    fn json_export_of_documents_is_extended_json() {
        let columns = cols(&["_id", "at", "n", "far", "d", "u", "big", "nan", "gone"]);
        let row = vec![
            Value::Other("ObjectId(\"65a1b2c3d4e5f60718293a4b\")".into()),
            Value::Timestamp("2026-12-12T10:00:00.000Z".into()),
            Value::Int(1),
            Value::Other(r#"{"$date":{"$numberLong":"253402300800000"}}"#.into()),
            Value::Decimal("1.10".into()),
            Value::Uuid("6f1c1e2a-1b2c-4d3e-8f40-5a6b7c8d9e0f".into()),
            Value::Int(9_007_199_254_740_993),
            Value::Float(f64::NAN),
            Value::Missing,
        ];
        let opts = ExportOptions {
            headers: true,
            table: "t".into(),
            dialect: Dialect::Generic,
            documents: true,
        };
        let out = to_string(
            Format::JsonLines,
            &opts,
            &columns,
            std::slice::from_ref(&row),
        );
        assert_eq!(
            out.trim_end(),
            concat!(
                r#"{"_id":{"$oid":"65a1b2c3d4e5f60718293a4b"},"at":{"$date":"2026-12-12T10:00:00.000Z"},"#,
                r#""n":1,"far":{"$date":{"$numberLong":"253402300800000"}},"d":{"$numberDecimal":"1.10"},"#,
                r#""u":{"$uuid":"6f1c1e2a-1b2c-4d3e-8f40-5a6b7c8d9e0f"},"big":9007199254740993,"#,
                r#""nan":{"$numberDouble":"NaN"}}"#
            )
        );
        // Without `documents` the grid's text stays.
        let plain = ExportOptions {
            documents: false,
            ..opts
        };
        let out = to_string(
            Format::JsonLines,
            &plain,
            &columns[..1],
            &[row[..1].to_vec()],
        );
        assert!(
            out.contains(r#""ObjectId(\"65a1b2c3d4e5f60718293a4b\")""#),
            "{out}"
        );
    }

    #[test]
    fn json_documents_take_in_late_columns() {
        let opts = ExportOptions {
            documents: true,
            ..opts()
        };
        let mut ex = Exporter::new(Vec::new(), Format::Json, opts, &cols(&["_id"])).unwrap();
        ex.write_rows(&[vec![Value::Other(
            "ObjectId(\"65a1b2c3d4e5f60718293a4b\")".into(),
        )]])
        .unwrap();
        assert_eq!(ex.add_columns(&cols(&["n"])), 0);
        ex.write_rows(&[vec![Value::Missing, Value::Int(2)]])
            .unwrap();
        let out = String::from_utf8(ex.finish().unwrap()).unwrap();
        assert_eq!(
            out,
            "[\n  {\"_id\":{\"$oid\":\"65a1b2c3d4e5f60718293a4b\"}},\n  {\"n\":2}\n]\n"
        );
    }

    #[test]
    fn csv_and_text_without_headers() {
        let (c, r) = fixture();
        let o = ExportOptions {
            headers: false,
            ..opts()
        };
        assert_eq!(
            to_string(Format::Csv, &o, &c, &r),
            "1,Ana,\"a,b\"\n2,\"Bia \"\"B\"\"\",\n"
        );
        assert_eq!(
            to_string(Format::Text, &o, &c, &r),
            " 1 | Ana     | a,b\n 2 | Bia \"B\" | NULL\n"
        );
    }

    #[test]
    fn json_empty_is_empty_array() {
        let (c, _) = fixture();
        assert_eq!(to_string(Format::Json, &opts(), &c, &[]), "[]\n");
    }

    #[test]
    fn json_duplicate_columns_get_suffix() {
        let c = cols(&["a", "a"]);
        let r = vec![vec![Value::Int(1), Value::Int(2)]];
        assert_eq!(
            to_string(Format::JsonLines, &opts(), &c, &r),
            "{\"a\":1,\"a_2\":2}\n"
        );
    }

    #[test]
    fn json_embeds_valid_json_and_strings_invalid() {
        let c = cols(&["j"]);
        let r = vec![
            vec![Value::Json("{\"k\": [1]}".into())],
            vec![Value::Json("{oops".into())],
            vec![Value::Decimal("1.50".into())],
            vec![Value::Decimal("01".into())],
            vec![Value::Bool(true)],
        ];
        assert_eq!(
            to_string(Format::JsonLines, &opts(), &c, &r),
            "{\"j\":{\"k\":[1]}}\n{\"j\":\"{oops\"}\n{\"j\":1.50}\n{\"j\":\"01\"}\n{\"j\":true}\n"
        );
    }

    #[test]
    fn json_non_finite_float_is_string() {
        let c = cols(&["f"]);
        let r = vec![vec![Value::Float(f64::NAN)], vec![Value::Float(1.5)]];
        assert_eq!(
            to_string(Format::JsonLines, &opts(), &c, &r),
            "{\"f\":\"NaN\"}\n{\"f\":1.5}\n"
        );
    }

    #[test]
    fn sql_insert_quotes_identifiers_per_dialect() {
        let c = cols(&["order", "Total Value", "id"]);
        let r = vec![vec![
            Value::Bytes(vec![0xde, 0xad]),
            Value::Bool(true),
            Value::Text("it's".into()),
        ]];
        let mut o = ExportOptions {
            headers: true,
            table: "public.Orders".into(),
            dialect: Dialect::Sqlite,
            documents: false,
        };
        assert_eq!(
            to_string(Format::SqlInsert, &o, &c, &r),
            "INSERT INTO public.\"Orders\" (\"order\", \"Total Value\", id) VALUES (X'dead', TRUE, 'it''s');\n"
        );
        o.dialect = Dialect::Mysql;
        assert!(to_string(Format::SqlInsert, &o, &c, &r)
            .starts_with("INSERT INTO public.`Orders` (`order`, `Total Value`, id)"));
        o.dialect = Dialect::Postgres;
        assert!(to_string(Format::SqlInsert, &o, &c, &r).contains("VALUES ('\\xdead', TRUE"));
    }

    #[test]
    fn bytes_exported_in_full() {
        let c = cols(&["b"]);
        let r = vec![vec![Value::Bytes(vec![0xab; 40])]];
        let out = to_string(Format::Csv, &opts(), &c, &r);
        assert!(out.contains(&"ab".repeat(40)));
        assert!(!out.contains('…'));
    }

    #[test]
    fn text_aligns_wide_chars() {
        let c = cols(&["name", "n"]);
        let r = vec![
            vec![Value::Text("東京".into()), Value::Int(1)],
            vec![Value::Text("ab".into()), Value::Int(22)],
        ];
        assert_eq!(
            to_string(Format::Text, &opts(), &c, &r),
            " name | n\n------+----\n 東京 |  1\n ab   | 22\n"
        );
    }

    #[test]
    fn exporter_streams_in_batches() {
        let (c, r) = fixture();
        for format in Format::ALL {
            let mut e = Exporter::new(Vec::new(), format, opts(), &c).unwrap();
            e.write_rows(&r[..1]).unwrap();
            e.write_rows(&r[1..]).unwrap();
            assert_eq!(e.rows_written(), 2);
            let out = String::from_utf8(e.finish().unwrap()).unwrap();
            assert_eq!(out, to_string(format, &opts(), &c, &r), "{format:?}");
        }
    }

    #[test]
    fn format_metadata() {
        let ext: Vec<_> = Format::ALL.iter().map(|f| f.extension()).collect();
        assert_eq!(
            ext,
            ["csv", "tsv", "json", "jsonl", "md", "sql", "html", "txt"]
        );
        assert_eq!(Format::JsonLines.label(), "JSON Lines");
        assert_eq!(
            Format::Text.label(),
            crate::i18n::tr(crate::i18n::Msg::FormatText)
        );
    }

    #[test]
    fn guess_table_cases() {
        let g = |s| guess_table(s, Dialect::Generic);
        assert_eq!(
            g("select * from orders o where x = 1"),
            Some("orders".into())
        );
        assert_eq!(
            g("SELECT a FROM public.orders"),
            Some("public.orders".into())
        );
        assert_eq!(g("select * from a join b on true"), None);
        assert_eq!(g("select * from a, b"), None);
        assert_eq!(g("select 1"), None);
    }

    #[test]
    fn guess_table_looks_at_whole_from_clause() {
        let g = |s| guess_table(s, Dialect::Generic);
        assert_eq!(g("select * from orders o, b"), None);
        assert_eq!(g("select * from a as x, b"), None);
        assert_eq!(g("select * from t where x in (1,2)"), Some("t".into()));
        assert_eq!(g("select * from t as x"), Some("t".into()));
        assert_eq!(g("select * from t order by a, b"), Some("t".into()));
    }

    #[test]
    fn guess_table_unquotes_for_insert() {
        let sql = r#"select * from public."Orders""#;
        let t = guess_table(sql, Dialect::Postgres).unwrap();
        assert_eq!(t, "public.Orders");
        let (c, r) = fixture();
        let o = ExportOptions {
            table: t,
            dialect: Dialect::Postgres,
            ..opts()
        };
        assert!(to_string(Format::SqlInsert, &o, &c, &r)
            .starts_with("INSERT INTO public.\"Orders\" (id, name, note)"));
        assert_eq!(
            guess_table(r#"select * from "a""b""#, Dialect::Postgres),
            Some("a\"b".into())
        );
        assert_eq!(
            guess_table(r#"select * from "a.b""#, Dialect::Postgres),
            None
        );
    }

    #[test]
    fn json_embeds_original_text_minified() {
        let c = cols(&["j"]);
        let r = vec![
            vec![Value::Json(
                "{ \"b\": 1, \"a\": 12345678901234567890.5 }".into(),
            )],
            vec![Value::Json("[ \"a  \\\" b\" ]".into())],
        ];
        assert_eq!(
            to_string(Format::JsonLines, &opts(), &c, &r),
            "{\"j\":{\"b\":1,\"a\":12345678901234567890.5}}\n{\"j\":[\"a  \\\" b\"]}\n"
        );
    }

    #[test]
    fn sql_mysql_backslash_and_non_finite_float() {
        let c = cols(&["a", "f"]);
        let r = vec![vec![
            Value::Text("a\\b".into()),
            Value::Float(f64::INFINITY),
        ]];
        let mut o = ExportOptions {
            table: "t".into(),
            dialect: Dialect::Mysql,
            ..opts()
        };
        assert_eq!(
            to_string(Format::SqlInsert, &o, &c, &r),
            "INSERT INTO t (a, f) VALUES ('a\\\\b', 'inf');\n"
        );
        o.dialect = Dialect::Sqlite;
        assert!(to_string(Format::SqlInsert, &o, &c, &r).contains("('a\\b', 'inf')"));
    }
}
