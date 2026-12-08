//! Query parameters: the placeholders that code copied into the editor
//! carries (`${expr}`, `#{name}`, `:name`, `$1`, `?`), filled in with the
//! user's text when the statement runs, so the editor's text never changes.
//!
//! A value goes in literally: `'paid'` for a string, `created_at` for a
//! column, `1, 2, 3` for a list.

use std::collections::HashMap;
use std::ops::Range;

use serde::Deserialize;

use super::lexer::braced_parameter_end;
use super::{tokenize, Dialect, TokenKind};

/// A placeholder format, as `[parameters]` in `config.toml` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub enum ParamFormat {
    /// `${expr}`: a template string of TypeScript or JavaScript; also inside
    /// quotes (`'%${q}%'`).
    #[serde(rename = "${}")]
    Template,
    /// `#{name}`: MyBatis (never in MySQL and MariaDB, where `#` starts a
    /// comment).
    #[serde(rename = "#{}")]
    Mybatis,
    /// `:name` and `:...name`: TypeORM, Knex, JDBC.
    #[serde(rename = ":name")]
    Named,
    /// `$1`, `$2`: node-postgres, postgres.js.
    #[serde(rename = "$1")]
    Numbered,
    /// `?` and SQLite's `?1` (never in PostgreSQL, where `?` is a JSON
    /// operator).
    #[serde(rename = "?")]
    Question,
}

impl ParamFormat {
    /// Every format, the default of `[parameters] formats`.
    pub const ALL: [ParamFormat; 5] = [
        ParamFormat::Template,
        ParamFormat::Mybatis,
        ParamFormat::Named,
        ParamFormat::Numbered,
        ParamFormat::Question,
    ];

    /// The format of a parameter token's text.
    fn of(text: &str) -> Option<ParamFormat> {
        match text.as_bytes() {
            [b'$', b'{', ..] => Some(ParamFormat::Template),
            [b'#', b'{', ..] => Some(ParamFormat::Mybatis),
            [b':', ..] => Some(ParamFormat::Named),
            [b'$', ..] => Some(ParamFormat::Numbered),
            [b'?', ..] => Some(ParamFormat::Question),
            _ => None,
        }
    }
}

/// The name a parameter is asked by: its text with the blanks inside
/// braces trimmed (`${ id }` is `${id}`), or `None` for a bare `?`, which
/// stands for its own value.
fn label_of(text: &str) -> Option<String> {
    if text == "?" {
        return None;
    }
    match text.find('{') {
        Some(open) if text.ends_with('}') => Some(format!(
            "{}{{{}}}",
            &text[..open],
            text[open + 1..text.len() - 1].trim()
        )),
        _ => Some(text.to_string()),
    }
}

/// The label of the `n`th bare `?` of a run (1-based).
fn question_label(n: usize) -> String {
    format!("? #{n}")
}

/// The parameters of `sql` under `dialect` in the formats `formats`, in
/// order: each placeholder's byte range and its label (`None`: a bare `?`).
/// Strings and comments hold none, except `${...}` inside quotes.
pub fn find(
    sql: &str,
    dialect: Dialect,
    formats: &[ParamFormat],
) -> Vec<(Range<usize>, Option<String>)> {
    let template = formats.contains(&ParamFormat::Template);
    let mut out = Vec::new();
    for t in tokenize(sql, dialect) {
        let text = &sql[t.start..t.end];
        match t.kind {
            TokenKind::Parameter => {
                if ParamFormat::of(text).is_some_and(|f| formats.contains(&f)) {
                    out.push((t.start..t.end, label_of(text)));
                }
            }
            // Not in a dollar-quoted body (a function's).
            TokenKind::String | TokenKind::QuotedIdentifier
                if template && !text.starts_with('$') =>
            {
                let b = text.as_bytes();
                let mut i = 0;
                while let Some(at) = text[i..].find("${").map(|p| p + i) {
                    match braced_parameter_end(b, at + 1) {
                        Some(end) => {
                            out.push((t.start + at..t.start + end, label_of(&text[at..end])));
                            i = end;
                        }
                        None => i = at + 2,
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The values the user gave for the parameters of a run of `statements`
/// (as written), by label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoundParams {
    /// The statements the values are for: a run of other statements asks
    /// again.
    pub statements: Vec<String>,
    /// Each parameter's value, by label.
    pub values: HashMap<String, String>,
}

/// The parameters of a run's statements.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunParams {
    /// The labels to ask for, each once, in the order they first appear;
    /// bare `?` numbered through the run (`? #1`, `? #2`…).
    pub labels: Vec<String>,
    /// Each statement's placeholders: range and label.
    found: Vec<Vec<(Range<usize>, String)>>,
}

impl RunParams {
    /// The parameters of `statements` (lexed with `dialect`) in `formats`.
    pub fn scan(statements: &[String], dialect: Dialect, formats: &[ParamFormat]) -> RunParams {
        let mut labels: Vec<String> = Vec::new();
        let mut questions = 0;
        let found = statements
            .iter()
            .map(|sql| {
                find(sql, dialect, formats)
                    .into_iter()
                    .map(|(range, label)| {
                        let label = label.unwrap_or_else(|| {
                            questions += 1;
                            question_label(questions)
                        });
                        if !labels.contains(&label) {
                            labels.push(label.clone());
                        }
                        (range, label)
                    })
                    .collect()
            })
            .collect();
        RunParams { labels, found }
    }

    /// Whether the run has no parameter.
    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }

    /// `statements` (those [`RunParams::scan`] read) with each placeholder
    /// replaced by its value in `values` (a missing one stays as written),
    /// each with its [`Origin`] when anything changed.
    pub fn substitute(
        &self,
        statements: &[String],
        values: &HashMap<String, String>,
    ) -> Vec<(String, Option<Origin>)> {
        statements
            .iter()
            .enumerate()
            .map(|(i, sql)| {
                let found = self.found.get(i).map_or(&[][..], Vec::as_slice);
                if found.is_empty() {
                    return (sql.clone(), None);
                }
                let mut out = String::with_capacity(sql.len());
                let mut spans = Vec::with_capacity(found.len());
                let mut from = 0;
                for (range, label) in found {
                    out.push_str(&sql[from..range.start]);
                    let value = values
                        .get(label)
                        .map_or(&sql[range.clone()], String::as_str);
                    let start = out.len();
                    out.push_str(value);
                    spans.push(Span {
                        new: start..out.len(),
                        old: range.clone(),
                    });
                    from = range.end;
                }
                out.push_str(&sql[from..]);
                let origin = Origin {
                    sql: sql.clone(),
                    spans,
                };
                (out, Some(origin))
            })
            .collect()
    }
}

/// One replaced placeholder: where its value is in the statement that ran
/// and where the placeholder is in the statement as written.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    new: Range<usize>,
    old: Range<usize>,
}

/// A statement as written in the editor, before its parameters were
/// filled in, and how to map a position of the statement that ran back to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// The statement as written.
    pub sql: String,
    spans: Vec<Span>,
}

impl Origin {
    /// The byte offset in [`Origin::sql`] of byte `pos` of the statement
    /// that ran: inside a value, the placeholder's start.
    pub fn position(&self, pos: usize) -> usize {
        let mut shift: isize = 0;
        for s in &self.spans {
            if pos < s.new.start {
                break;
            }
            if pos < s.new.end {
                return s.old.start;
            }
            shift = s.old.end as isize - s.new.end as isize;
        }
        pos.saturating_add_signed(shift).min(self.sql.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(sql: &str, d: Dialect) -> Vec<String> {
        RunParams::scan(&[sql.to_string()], d, &ParamFormat::ALL).labels
    }

    #[test]
    fn labels_are_asked_once_in_order() {
        let sql = "select * from t where a = ${ id } and b = ${id} and c = :c and d = $1 \
                   and e = #{e} and f = :c";
        assert_eq!(
            labels(sql, Dialect::Postgres),
            ["${id}", ":c", "$1", "#{e}"]
        );
        // Bare `?` are numbered through the run; `?1` is named.
        let run = RunParams::scan(
            &["select ?, ?1".to_string(), "select ?, ?1".to_string()],
            Dialect::Sqlite,
            &ParamFormat::ALL,
        );
        assert_eq!(run.labels, ["? #1", "?1", "? #2"]);
    }

    #[test]
    fn templates_inside_quotes_but_not_in_function_bodies() {
        let sql = "select '%${q}%', \"${col}\", $f$ ${body} $f$, '${ }' -- ${c}";
        assert_eq!(labels(sql, Dialect::Postgres), ["${q}", "${col}"]);
    }

    #[test]
    fn formats_turned_off_are_left_alone() {
        let run = RunParams::scan(
            &["select ${a}, :b, ?".to_string()],
            Dialect::Mysql,
            &[ParamFormat::Named],
        );
        assert_eq!(run.labels, [":b"]);
        assert!(RunParams::scan(&["select ${a}".to_string()], Dialect::Mysql, &[]).is_empty());
    }

    #[test]
    fn substitutes_literally_and_maps_positions_back() {
        let statements = vec![
            "select * from t where s = ${status} order by ${col}".to_string(),
            "select 1".to_string(),
        ];
        let run = RunParams::scan(&statements, Dialect::Postgres, &ParamFormat::ALL);
        let values = HashMap::from([
            ("${status}".to_string(), "'paid'".to_string()),
            ("${col}".to_string(), "created_at".to_string()),
        ]);
        let out = run.substitute(&statements, &values);
        assert_eq!(
            out[0].0,
            "select * from t where s = 'paid' order by created_at"
        );
        assert_eq!(out[1], ("select 1".to_string(), None));
        let origin = out[0].1.as_ref().unwrap();
        assert_eq!(origin.sql, statements[0]);
        // Before, inside and after the values.
        let ran = &out[0].0;
        assert_eq!(
            origin.position(ran.find("from").unwrap()),
            statements[0].find("from").unwrap()
        );
        assert_eq!(
            origin.position(ran.find("aid").unwrap()),
            statements[0].find("${status}").unwrap()
        );
        assert_eq!(
            origin.position(ran.find("order").unwrap()),
            statements[0].find("order").unwrap()
        );
        assert_eq!(
            origin.position(ran.find("at").unwrap() + 2),
            statements[0].find("${col}").unwrap()
        );
        assert_eq!(origin.position(ran.len()), statements[0].len());
    }

    #[test]
    fn a_missing_value_keeps_the_placeholder() {
        let statements = vec!["select :a, :b".to_string()];
        let run = RunParams::scan(&statements, Dialect::Mysql, &ParamFormat::ALL);
        let values = HashMap::from([(":a".to_string(), "1".to_string())]);
        assert_eq!(run.substitute(&statements, &values)[0].0, "select 1, :b");
    }
}
