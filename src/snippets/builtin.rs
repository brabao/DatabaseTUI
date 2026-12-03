//! The built-in snippets.

use super::{parse_body, Snippet};
use crate::i18n::{tr, Msg};

/// Built-in snippets: prefix, body source and description message.
pub(super) const SOURCES: &[(&str, &str, Msg)] = &[
    (
        "sel",
        "SELECT ${2:*}\nFROM ${1:table}$0;",
        Msg::SnippetDescSel,
    ),
    (
        "selw",
        "SELECT ${3:*}\nFROM ${1:table}\nWHERE ${2:condition}$0;",
        Msg::SnippetDescSelw,
    ),
    (
        "selc",
        "SELECT count(*)\nFROM ${1:table}$0;",
        Msg::SnippetDescSelc,
    ),
    (
        "cnt",
        "SELECT count(*)\nFROM ${1:table}\nWHERE ${2:condition}$0;",
        Msg::SnippetDescCnt,
    ),
    (
        "ins",
        "INSERT INTO ${1:table} (${2:columns})\nVALUES (${3:values})$0;",
        Msg::SnippetDescIns,
    ),
    (
        "upd",
        "UPDATE ${1:table}\nSET ${2:column} = ${3:value}\nWHERE ${4:condition}$0;",
        Msg::SnippetDescUpd,
    ),
    (
        "del",
        "DELETE FROM ${1:table}\nWHERE ${2:condition}$0;",
        Msg::SnippetDescDel,
    ),
    (
        "cte",
        "WITH ${1:name} AS (\n\t${2:SELECT 1}\n)\nSELECT ${3:*}\nFROM $1$0;",
        Msg::SnippetDescCte,
    ),
    (
        "join",
        "JOIN ${1:table} ${2:t} ON $2.${3:id} = ${4:other}$0",
        Msg::SnippetDescJoin,
    ),
    (
        "ljoin",
        "LEFT JOIN ${1:table} ${2:t} ON $2.${3:id} = ${4:other}$0",
        Msg::SnippetDescLjoin,
    ),
    (
        "grp",
        "SELECT ${2:column}, count(*)\nFROM ${1:table}\nGROUP BY $2$0;",
        Msg::SnippetDescGrp,
    ),
    (
        "ord",
        "ORDER BY ${1:column} ${2:DESC}$0",
        Msg::SnippetDescOrd,
    ),
    (
        "case",
        "CASE\n\tWHEN ${1:condition} THEN ${2:value}\n\tELSE ${3:other}\nEND$0",
        Msg::SnippetDescCase,
    ),
];

/// The built-in snippets, with descriptions in the current language.
pub fn builtins() -> Vec<Snippet> {
    SOURCES
        .iter()
        .filter_map(|(prefix, body, desc)| {
            // The bodies are constants checked by `all_builtins_parse`; one
            // that failed to parse would simply be missing.
            let body = parse_body(body).ok()?;
            Some(Snippet {
                prefix: (*prefix).to_string(),
                description: tr(*desc).to_string(),
                body,
                dialects: Vec::new(),
                builtin: true,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{text, Locale};
    use crate::snippets::parse_body;

    #[test]
    fn all_builtins_parse() {
        let all = builtins();
        let prefixes: Vec<&str> = all.iter().map(|s| s.prefix.as_str()).collect();
        assert_eq!(
            prefixes,
            "sel selw selc cnt ins upd del cte join ljoin grp ord case"
                .split(' ')
                .collect::<Vec<_>>()
        );
        for s in &all {
            assert!(s.builtin && s.dialects.is_empty());
            assert!(!s.description.is_empty());
            assert_eq!(parse_body(&source(&s.prefix)).as_ref(), Ok(&s.body));
        }
        for l in [Locale::En, Locale::PtBr] {
            for (_, msg) in SOURCES.iter().map(|(p, _, m)| (p, m)) {
                assert!(!text(l, *msg).is_empty());
            }
        }
    }

    fn source(prefix: &str) -> String {
        SOURCES
            .iter()
            .find(|(p, _, _)| *p == prefix)
            .unwrap()
            .1
            .to_string()
    }
}
