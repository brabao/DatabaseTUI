//! The set of snippets in use: built-ins plus the user's `snippets.toml`.
//!
//! ```toml
//! [[snippet]]
//! prefix = "sel"
//! body = "SELECT ${2:*}\nFROM ${1:table}$0;"
//! description = "optional"
//! dialects = ["postgres"]   # optional: postgres, mysql, sqlite, clickhouse
//! ```
//!
//! A user snippet replaces the built-in with the same prefix only for the
//! dialects it applies to; later user snippets win over earlier ones.

use std::path::Path;

use serde::Deserialize;
use toml::Spanned;

use super::{builtins, parse_body, Snippet};
use crate::i18n::{trf, Msg};
use crate::sql::Dialect;

/// Built-in and user snippets.
pub struct SnippetStore {
    pub(super) snippets: Vec<Snippet>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    snippet: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    prefix: String,
    body: Spanned<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    dialects: Vec<Spanned<String>>,
}

/// A problem in the file: 1-based line and a bare reason.
struct Problem {
    line: usize,
    msg: String,
}

fn line_of(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text.as_bytes()[..end]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn dialect(name: &str) -> Option<Dialect> {
    match name {
        "postgres" => Some(Dialect::Postgres),
        "mysql" => Some(Dialect::Mysql),
        "sqlite" => Some(Dialect::Sqlite),
        "clickhouse" => Some(Dialect::Clickhouse),
        _ => None,
    }
}

fn parse_file(text: &str) -> Result<Vec<Snippet>, Problem> {
    let file: File = toml::from_str(text).map_err(|e| Problem {
        line: e.span().map_or(1, |s| line_of(text, s.start)),
        msg: e.message().to_string(),
    })?;
    let mut out: Vec<Snippet> = Vec::new();
    for entry in file.snippet {
        let span = entry.body.span();
        let body = parse_body(entry.body.get_ref()).map_err(|e| {
            // Counted only for an error: counting lines for every entry
            // would read the file once per snippet.
            let raw = text.get(span.clone()).unwrap_or_default();
            let body_line = line_of(text, span.start);
            Problem {
                // Only a multi-line string spans real file lines; a newline
                // written as `\n` stays on the line of the string.
                line: if raw.contains('\n') {
                    let trimmed = raw.starts_with("\"\"\"\n") || raw.starts_with("'''\n");
                    body_line + usize::from(trimmed) + e.line - 1
                } else {
                    body_line
                },
                msg: e.message,
            }
        })?;
        let mut dialects = Vec::new();
        for d in &entry.dialects {
            let parsed = dialect(d.get_ref()).ok_or_else(|| Problem {
                line: line_of(text, d.span().start),
                msg: trf(Msg::SnippetUnknownDialect, &[("value", d.get_ref())]),
            })?;
            dialects.push(parsed);
        }
        out.push(Snippet {
            prefix: entry.prefix,
            description: entry.description,
            body,
            dialects,
            builtin: false,
        });
    }
    Ok(out)
}

impl SnippetStore {
    /// Reads `path`. A missing file gives only the built-ins, silently; an
    /// unreadable or invalid one gives only the built-ins and a localized
    /// warning with the offending line.
    pub fn load(path: &Path) -> (SnippetStore, Option<String>) {
        let result = match std::fs::read_to_string(path) {
            Ok(text) => parse_file(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(Problem {
                line: 1,
                msg: e.to_string(),
            }),
        };
        match result {
            Ok(user) => (SnippetStore::merged(user), None),
            Err(p) => {
                let warning = trf(Msg::SnippetsInvalid, &[("line", &p.line), ("msg", &p.msg)]);
                (SnippetStore::builtin_only(), Some(warning))
            }
        }
    }

    /// Only the built-in snippets.
    pub fn builtin_only() -> SnippetStore {
        SnippetStore {
            snippets: builtins(),
        }
    }

    fn merged(user: Vec<Snippet>) -> SnippetStore {
        let mut snippets = builtins();
        snippets.extend(user);
        SnippetStore { snippets }
    }

    /// The snippets offered for dialect `d`, built-ins first. Per prefix, the
    /// last user snippet that applies to `d` wins; the built-in is used only
    /// when no user snippet applies.
    pub fn for_dialect(&self, d: Dialect) -> impl Iterator<Item = &Snippet> {
        self.snippets.iter().enumerate().filter_map(move |(i, s)| {
            let overridden = self.snippets[i + 1..]
                .iter()
                .any(|o| !o.builtin && o.prefix == s.prefix && o.applies_to(d));
            (s.applies_to(d) && !overridden).then_some(s)
        })
    }

    /// The snippet with exactly this `prefix` offered for `d`.
    pub fn get(&self, prefix: &str, d: Dialect) -> Option<&Snippet> {
        self.for_dialect(d).find(|s| s.prefix == prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{tr, trf, Msg};
    use crate::snippets::builtins;

    fn load(text: &str) -> (SnippetStore, Option<String>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snippets.toml");
        std::fs::write(&path, text).unwrap();
        SnippetStore::load(&path)
    }

    fn invalid(line: usize, msg: &str) -> String {
        trf(Msg::SnippetsInvalid, &[("line", &line), ("msg", &msg)])
    }

    fn unclosed() -> String {
        tr(Msg::SnippetUnclosed).to_string()
    }

    fn only_builtins(s: &SnippetStore) -> bool {
        s.snippets == builtins()
    }

    #[test]
    fn missing_file_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        let (s, warn) = SnippetStore::load(&dir.path().join("nope.toml"));
        assert!(warn.is_none());
        assert!(only_builtins(&s));
        assert!(only_builtins(&SnippetStore::builtin_only()));
    }

    #[test]
    fn user_overrides_builtin_and_filters_dialect() {
        let (s, warn) = load(
            r#"
[[snippet]]
prefix = "sel"
body = "SELECT $1 FROM ${2:t}"
description = "mine"

[[snippet]]
prefix = "pg"
body = "SELECT now()"
dialects = ["postgres"]

[[snippet]]
prefix = "pg"
body = "SELECT 2"
dialects = ["postgres", "sqlite"]
"#,
        );
        assert!(warn.is_none(), "{warn:?}");
        let sel = s.get("sel", Dialect::Postgres).unwrap();
        assert!(!sel.builtin);
        assert_eq!(sel.description, "mine");
        assert_eq!(
            s.for_dialect(Dialect::Mysql)
                .filter(|x| x.prefix == "sel")
                .count(),
            1
        );
        // Last duplicate wins.
        let pg = s.get("pg", Dialect::Postgres).unwrap();
        assert_eq!(pg.body.text, "SELECT 2");
        assert!(s.get("pg", Dialect::Sqlite).is_some());
        assert!(s.get("pg", Dialect::Mysql).is_none());
        assert!(s.get("pg", Dialect::Generic).is_some());
        // Other built-ins remain.
        assert!(s.get("ins", Dialect::Mysql).unwrap().builtin);
        assert_eq!(s.snippets.len(), builtins().len() + 3);
    }

    #[test]
    fn user_snippet_overrides_per_dialect() {
        let (s, warn) = load(
            r#"
[[snippet]]
prefix = "sel"
body = "SELECT mine"
dialects = ["postgres"]
"#,
        );
        assert!(warn.is_none(), "{warn:?}");
        // Postgres gets the user's `sel`, once.
        let pg: Vec<_> = s
            .for_dialect(Dialect::Postgres)
            .filter(|x| x.prefix == "sel")
            .collect();
        assert_eq!(pg.len(), 1);
        assert!(!pg[0].builtin);
        assert_eq!(
            s.get("sel", Dialect::Postgres).unwrap().body.text,
            "SELECT mine"
        );
        // MySQL still gets the built-in.
        let my: Vec<_> = s
            .for_dialect(Dialect::Mysql)
            .filter(|x| x.prefix == "sel")
            .collect();
        assert_eq!(my.len(), 1);
        assert!(my[0].builtin);
        assert!(s.get("sel", Dialect::Mysql).unwrap().builtin);
    }

    #[test]
    fn last_applicable_user_snippet_wins() {
        let (s, _) = load(
            r#"
[[snippet]]
prefix = "x"
body = "one"
dialects = ["postgres"]

[[snippet]]
prefix = "x"
body = "two"
dialects = ["mysql"]
"#,
        );
        assert_eq!(s.get("x", Dialect::Postgres).unwrap().body.text, "one");
        assert_eq!(s.get("x", Dialect::Mysql).unwrap().body.text, "two");
        assert!(s.get("x", Dialect::Sqlite).is_none());
    }

    #[test]
    fn bad_file_keeps_builtins_with_warning() {
        let (s, warn) = load("[[snippet]\nprefix = 1");
        assert!(only_builtins(&s));
        assert!(warn.unwrap().starts_with(&invalid(1, "")));

        let (s, warn) = load(
            "[[snippet]]\nprefix = \"a\"\nbody = \"ok\"\n\n[[snippet]]\nprefix = \"b\"\nbody = \"x\\n${1:y\"\n",
        );
        assert!(only_builtins(&s));
        assert_eq!(warn.unwrap(), invalid(7, &unclosed()));

        // A multi-line body reports the real line of the problem.
        let (s, warn) = load("[[snippet]]\nprefix = \"m\"\nbody = \"\"\"\nok\n${1:x\n\"\"\"\n");
        assert!(only_builtins(&s));
        assert_eq!(warn.unwrap(), invalid(5, &unclosed()));

        let (s, warn) =
            load("[[snippet]]\nprefix = \"a\"\nbody = \"x\"\ndialects = [\"oracle\"]\n");
        assert!(only_builtins(&s));
        assert!(warn.unwrap().contains("oracle"));

        let (s, warn) = load("[[snippet]]\nprefix = \"a\"\n");
        assert!(only_builtins(&s));
        assert!(warn.is_some());
    }
}
