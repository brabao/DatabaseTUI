//! What the text says of the documents that run through a pipeline: their collection and the
//! fields the stages before the cursor name.

use std::collections::HashSet;

use crate::lang::token::{Token, TokenKind};

use super::context::{literal, CollRef};

/// The documents at one point of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Documents {
    /// The collection they come from.
    pub(super) coll: CollRef,
    /// The fields the statement gives them, in the order it names them, each once.
    pub(super) named: Vec<String>,
    /// Whether they still have the fields of their collection.
    pub(super) source: bool,
}

impl Documents {
    /// The documents of `coll`, as they are stored.
    pub(super) fn of(coll: CollRef) -> Documents {
        Documents {
            coll,
            named: Vec::new(),
            source: true,
        }
    }

    /// Runs them through the stages `toks` holds: the elements of a pipeline before the
    /// cursor's one.
    ///
    /// `$group`, `$bucket`, `$bucketAuto`, `$sortByCount`, `$count`, `$replaceRoot`,
    /// `$replaceWith` and `$facet` replace the documents, so only the fields they and the
    /// stages after them name are left; `$project`, `$addFields`, `$set`, `$lookup`,
    /// `$graphLookup`, `$setWindowFields`, `$geoNear` and `$unwind` add theirs. Anything else, an element
    /// that is not a stage written out included, changes nothing.
    pub(super) fn pass(&mut self, src: &str, toks: &[Token]) {
        for element in elements(src, toks) {
            let Some(stage) = object(src, element) else {
                continue;
            };
            if let [(name, spec), ..] = entries(src, stage)[..] {
                self.stage(src, name, spec);
            }
        }
        let mut seen = HashSet::new();
        self.named.retain(|name| seen.insert(name.clone()));
    }

    /// Runs them through the stage `name`, whose value is the tokens `spec`.
    fn stage(&mut self, src: &str, name: &str, spec: &[Token]) {
        let fields = entries(src, object(src, spec).unwrap_or_default());
        let string = |key: &str| {
            let (_, value) = fields.iter().find(|(k, _)| *k == key)?;
            text(src, value)
        };
        let keys_of = |key: &str| {
            let (_, value) = fields.iter().find(|(k, _)| *k == key)?;
            object(src, value).map(|toks| entries(src, toks))
        };
        match name {
            "$group" | "$facet" | "$replaceWith" => {
                self.replace();
                self.add_keys(&fields);
            }
            "$replaceRoot" => {
                self.replace();
                self.add_keys(&keys_of("newRoot").unwrap_or_default());
            }
            "$bucket" | "$bucketAuto" => {
                self.replace();
                self.add("_id");
                match keys_of("output") {
                    Some(output) => self.add_keys(&output),
                    None => self.add("count"),
                }
            }
            "$sortByCount" => {
                self.replace();
                self.add("_id");
                self.add("count");
            }
            "$count" => {
                self.replace();
                self.add(text(src, spec).unwrap_or_default());
            }
            "$project" | "$addFields" | "$set" => self.add_keys(&fields),
            "$lookup" | "$graphLookup" => self.add(string("as").unwrap_or_default()),
            "$setWindowFields" => self.add_keys(&keys_of("output").unwrap_or_default()),
            "$geoNear" => self.add(string("distanceField").unwrap_or_default()),
            "$unwind" => {
                let path = text(src, spec).or_else(|| string("path"));
                self.add(path.and_then(|p| p.strip_prefix('$')).unwrap_or_default());
                self.add(string("includeArrayIndex").unwrap_or_default());
            }
            _ => {}
        }
    }

    /// None of the fields so far is left.
    fn replace(&mut self) {
        self.named.clear();
        self.source = false;
    }

    /// Names field `name` (nothing when it is empty or an operator).
    fn add(&mut self, name: &str) {
        if !name.is_empty() && !name.starts_with('$') {
            self.named.push(name.to_string());
        }
    }

    /// Names the keys of `entries`.
    fn add_keys(&mut self, entries: &[(&str, &[Token])]) {
        for (key, _) in entries {
            self.add(key);
        }
    }
}

/// The value of `key` when the entries `toks` of an object give it as a string.
pub(super) fn string_of<'s>(src: &'s str, toks: &[Token], key: &str) -> Option<&'s str> {
    let entries = entries(src, toks);
    let (_, value) = entries.into_iter().find(|(k, _)| *k == key)?;
    text(src, value)
}

/// The key that `t` is before a `:`: a name, a keyword, a number or a string (one without a
/// backslash).
pub(super) fn key<'s>(src: &'s str, t: &Token) -> Option<&'s str> {
    match t.kind {
        TokenKind::Identifier | TokenKind::Keyword | TokenKind::Number => {
            Some(&src[t.start..t.end])
        }
        _ => literal(src, t),
    }
}

/// The string that `toks` are, when they are just one.
fn text<'s>(src: &'s str, toks: &[Token]) -> Option<&'s str> {
    match toks {
        [t] => literal(src, t),
        _ => None,
    }
}

/// The tokens between the braces when `toks` start with `{` and end with `}`.
fn object<'t>(src: &str, toks: &'t [Token]) -> Option<&'t [Token]> {
    let is = |t: &Token, brace| t.kind == TokenKind::Punct && &src[t.start..t.end] == brace;
    match toks {
        [open, inner @ .., close] if is(open, "{") && is(close, "}") => Some(inner),
        _ => None,
    }
}

/// The keys and values of the inside of an object, in order (`{total}` has no value); a
/// spread, a computed key or a method is left out.
pub(super) fn entries<'s, 't>(src: &'s str, toks: &'t [Token]) -> Vec<(&'s str, &'t [Token])> {
    let is_colon = |t: &Token| t.kind == TokenKind::Punct && &src[t.start..t.end] == ":";
    elements(src, toks)
        .into_iter()
        .filter_map(|entry| match entry {
            [name] if name.kind == TokenKind::Identifier => Some((key(src, name)?, &entry[1..])),
            [name, colon, value @ ..] if is_colon(colon) => Some((key(src, name)?, value)),
            _ => None,
        })
        .collect()
}

/// `toks` cut at the commas outside every bracket, without the empty pieces.
fn elements<'t>(src: &str, toks: &'t [Token]) -> Vec<&'t [Token]> {
    let mut depth = 0usize;
    toks.split(|t| {
        if t.kind == TokenKind::Punct {
            match &src[t.start..t.end] {
                "(" | "[" | "{" | "${" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                "," => return depth == 0,
                _ => {}
            }
        }
        false
    })
    .filter(|piece| !piece.is_empty())
    .collect()
}
