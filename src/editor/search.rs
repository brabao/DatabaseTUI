//! Search engine of the editor's find bar.
//!
//! Every search goes through a [`regex::Regex`]: a literal pattern is
//! escaped first, so the options (case, whole word) work the same way in
//! both modes. Offsets are byte offsets into the searched text.

use std::ops::Range;

use regex::Regex;

/// What to look for and how.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    /// Text (or regex) to find.
    pub pattern: String,
    /// Match letter case exactly.
    pub case_sensitive: bool,
    /// Only match whole words.
    pub whole_word: bool,
    /// Treat `pattern` as a regular expression.
    pub regex: bool,
}

/// Why a search could not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    /// The pattern is not a valid regular expression (one-line reason).
    #[error("{0}")]
    InvalidRegex(String),
}

/// Builds the regex of `q`, or `None` for an empty pattern.
///
/// A literal pattern is escaped; `(?i)` makes it case-insensitive and
/// `\b(?:…)\b` restricts it to whole words (both Unicode-aware). `^` and
/// `$` match at line boundaries, as expected in an editor.
fn build(q: &SearchQuery) -> Result<Option<Regex>, SearchError> {
    if q.pattern.is_empty() {
        return Ok(None);
    }
    let core = if q.regex {
        // Validate the pattern alone first: wrapping it for whole words
        // could turn an invalid pattern (`a)|(b`) into a valid one.
        compile(&q.pattern)?;
        q.pattern.clone()
    } else {
        regex::escape(&q.pattern)
    };
    let core = if q.whole_word {
        format!(r"\b(?:{core})\b")
    } else {
        core
    };
    let flags = if q.case_sensitive { "(?m)" } else { "(?mi)" };
    compile(&format!("{flags}{core}")).map(Some)
}

/// The regex `q` searches with (see [`find_limited`] for how the options
/// apply), or `None` for an empty pattern. For callers that walk the
/// matches themselves (vim's `n`) without collecting them all.
pub fn regex_for(q: &SearchQuery) -> Result<Option<Regex>, SearchError> {
    build(q)
}

fn compile(pattern: &str) -> Result<Regex, SearchError> {
    Regex::new(pattern).map_err(|e| SearchError::InvalidRegex(one_line(&e)))
}

/// A one-line reason for a regex error: syntax errors come as a multi-line
/// diagram ending with `error: <reason>`.
fn one_line(e: &regex::Error) -> String {
    let full = e.to_string();
    let last = full
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default();
    last.strip_prefix("error: ").unwrap_or(last).to_string()
}

/// Up to `limit` matches of `q` in `text` (byte ranges, non-overlapping, in
/// order, without zero-length matches), plus whether more exist.
pub fn find_limited(
    text: &str,
    q: &SearchQuery,
    limit: usize,
) -> Result<(Vec<Range<usize>>, bool), SearchError> {
    let Some(re) = build(q)? else {
        return Ok((Vec::new(), false));
    };
    let mut out = Vec::new();
    for m in re.find_iter(text).filter(|m| !m.is_empty()) {
        if out.len() == limit {
            return Ok((out, true));
        }
        out.push(m.range());
    }
    Ok((out, false))
}

/// All matches of `q` in `text`, as byte ranges: non-overlapping, in order,
/// without zero-length matches. An empty pattern finds nothing.
pub fn find_all(text: &str, q: &SearchQuery) -> Result<Vec<Range<usize>>, SearchError> {
    find_limited(text, q, usize::MAX).map(|(v, _)| v)
}

/// `text` with every match of `q` replaced by `replacement` (expanded as in
/// [`expand_replacement`]), plus the number of replacements.
pub fn replace_all(
    text: &str,
    q: &SearchQuery,
    replacement: &str,
) -> Result<(String, usize), SearchError> {
    let Some(re) = build(q)? else {
        return Ok((text.to_string(), 0));
    };
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut n = 0;
    for caps in re.captures_iter(text) {
        // Group 0 always participates in a match.
        let Some(m) = caps.get(0).filter(|m| !m.is_empty()) else {
            continue;
        };
        out.push_str(&text[last..m.start()]);
        if q.regex {
            caps.expand(replacement, &mut out);
        } else {
            out.push_str(replacement);
        }
        last = m.end();
        n += 1;
    }
    out.push_str(&text[last..]);
    Ok((out, n))
}

/// The text that replaces the match `m` of `q` in `text`. With `q.regex`,
/// `$1` and `${name}` expand to the match's groups; otherwise
/// `replacement` is literal (as it is when `m` is not a match of `q`).
pub fn expand_replacement(
    text: &str,
    m: Range<usize>,
    q: &SearchQuery,
    replacement: &str,
) -> Result<String, SearchError> {
    let re = build(q)?;
    let caps = match &re {
        Some(re) if q.regex && m.start <= text.len() => re.captures_at(text, m.start),
        _ => None,
    };
    match caps.filter(|c| c.get(0).is_some_and(|g| g.range() == m)) {
        Some(c) => {
            let mut out = String::new();
            c.expand(replacement, &mut out);
            Ok(out)
        }
        None => Ok(replacement.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(pattern: &str) -> SearchQuery {
        SearchQuery {
            pattern: pattern.into(),
            ..SearchQuery::default()
        }
    }

    fn re(pattern: &str) -> SearchQuery {
        SearchQuery {
            regex: true,
            ..q(pattern)
        }
    }

    #[test]
    fn plain_case_and_word() {
        let text = "Select sel selection SEL";
        assert_eq!(
            find_all(text, &q("sel")).unwrap(),
            vec![0..3, 7..10, 11..14, 21..24]
        );
        let cased = SearchQuery {
            case_sensitive: true,
            ..q("sel")
        };
        assert_eq!(find_all(text, &cased).unwrap(), vec![7..10, 11..14]);
        let word = SearchQuery {
            whole_word: true,
            ..q("sel")
        };
        assert_eq!(find_all(text, &word).unwrap(), vec![7..10, 21..24]);
        let both = SearchQuery {
            case_sensitive: true,
            ..word
        };
        assert_eq!(find_all(text, &both).unwrap(), vec![7..10]);
    }

    #[test]
    fn whole_word_unicode() {
        let text = "ação acaoX ação";
        let word = SearchQuery {
            whole_word: true,
            ..q("ação")
        };
        assert_eq!(find_all(text, &word).unwrap(), vec![0..6, 13..19]);
        // Case folding covers accented letters.
        assert_eq!(find_all("AÇÃO", &q("ação")).unwrap(), vec![0..6]);
        let cased = SearchQuery {
            case_sensitive: true,
            ..q("ação")
        };
        assert!(find_all("AÇÃO", &cased).unwrap().is_empty());
    }

    #[test]
    fn regex_captures_and_invalid() {
        let caps = re(r"(\w+)@x");
        assert_eq!(
            replace_all("a@x b@x", &caps, "$1!").unwrap(),
            ("a! b!".to_string(), 2)
        );
        assert_eq!(
            expand_replacement("a@x b@x", 4..7, &caps, "${1}?").unwrap(),
            "b?"
        );
        let named = re(r"(?P<user>\w+)@x");
        assert_eq!(
            expand_replacement("a@x b@x", 0..3, &named, "<${user}>").unwrap(),
            "<a>"
        );
        assert!(matches!(
            find_all("f(x)", &re("(")),
            Err(SearchError::InvalidRegex(_))
        ));
        assert!(matches!(
            replace_all("f(x)", &re("("), "y"),
            Err(SearchError::InvalidRegex(_))
        ));
        // The reason is a single line, fit for the find bar.
        let Err(SearchError::InvalidRegex(msg)) = find_all("", &re("(")) else {
            panic!("expected an error");
        };
        assert!(!msg.is_empty() && !msg.contains('\n'), "{msg:?}");
        // A pattern only valid once wrapped for whole words is still invalid.
        let tricky = SearchQuery {
            whole_word: true,
            ..re("a)|(b")
        };
        assert!(find_all("a b", &tricky).is_err());
        // Without `regex` the pattern and the replacement are literal.
        assert_eq!(find_all("f(x)", &q("(")).unwrap(), vec![1..2]);
        assert_eq!(
            replace_all("a@x", &q("a"), "$1").unwrap(),
            ("$1@x".to_string(), 1)
        );
        assert_eq!(
            expand_replacement("a@x", 0..1, &q("a"), "${1}").unwrap(),
            "${1}"
        );
    }

    #[test]
    fn zero_length_and_empty() {
        for p in ["^", "a*", "$", r"\b", "(?:)"] {
            assert!(find_all("bbb", &re(p)).unwrap().is_empty(), "{p}");
            assert_eq!(
                replace_all("bbb", &re(p), "x").unwrap(),
                ("bbb".to_string(), 0),
                "{p}"
            );
        }
        // Zero-length candidates between real matches are skipped.
        assert_eq!(find_all("baab", &re("a*")).unwrap(), vec![1..3]);
        for query in [q(""), re("")] {
            assert!(find_all("bbb", &query).unwrap().is_empty());
            assert_eq!(
                replace_all("bbb", &query, "x").unwrap(),
                ("bbb".to_string(), 0)
            );
        }
    }

    #[test]
    fn regex_anchors_work_per_line() {
        assert_eq!(find_all("ab\nab", &re("^a")).unwrap(), vec![0..1, 3..4]);
    }
}
