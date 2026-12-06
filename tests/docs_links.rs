//! Keeps `docs/en` and `docs/pt-BR` honest: same pages and structure in both
//! languages, frontmatter, plain Markdown and working relative links.

mod common;

use common::docs::{
    anchors, frontmatter, headings, links, pages, public_markdown, read, repo, strip_code,
};

fn page(lang: &str, rel: &std::path::Path) -> String {
    read(&repo().join("docs").join(lang).join(rel))
}

#[test]
fn both_languages_have_the_same_pages() {
    assert!(!pages("en").is_empty(), "docs/en has no pages");
    assert_eq!(pages("en"), pages("pt-BR"), "docs/en and docs/pt-BR differ");
}

#[test]
fn both_languages_have_the_same_headings() {
    for rel in pages("en") {
        let levels = |lang: &str| -> Vec<usize> {
            headings(&page(lang, &rel)).iter().map(|h| h.0).collect()
        };
        assert_eq!(
            levels("en"),
            levels("pt-BR"),
            "{}: heading levels differ between en and pt-BR",
            rel.display()
        );
    }
}

#[test]
fn pages_have_title_and_description() {
    for lang in ["en", "pt-BR"] {
        for rel in pages(lang) {
            let fm = frontmatter(&page(lang, &rel)).unwrap_or_else(|| {
                panic!("docs/{lang}/{}: no frontmatter", rel.display());
            });
            for key in ["title", "description"] {
                assert!(
                    fm.iter().any(|(k, v)| k == key && !v.is_empty()),
                    "docs/{lang}/{}: empty or missing {key:?}",
                    rel.display()
                );
            }
        }
    }
}

/// The site parses the frontmatter as YAML, where an unquoted value cannot hold `: ` or ` #`
/// nor start with an indicator character; such values must be quoted.
#[test]
fn frontmatter_values_are_valid_yaml() {
    for lang in ["en", "pt-BR"] {
        for rel in pages(lang) {
            let fm = frontmatter(&page(lang, &rel)).unwrap_or_default();
            for (key, value) in fm {
                let quoted = value.len() >= 2
                    && ((value.starts_with('"') && value.ends_with('"'))
                        || (value.starts_with('\'') && value.ends_with('\'')));
                let plain_ok = !value.contains(": ")
                    && !value.contains(" #")
                    && !value.starts_with(|c| "-?:,[]{}#&*!|>'\"%@`".contains(c));
                assert!(
                    quoted || plain_ok,
                    "docs/{lang}/{}: quote the {key:?} value, it is not valid unquoted YAML",
                    rel.display()
                );
            }
        }
    }
}

#[test]
fn relative_links_resolve() {
    for file in public_markdown() {
        let md = read(&file);
        let name = file.strip_prefix(repo()).unwrap().display().to_string();
        for link in links(&md) {
            if link.starts_with("http:")
                || link.starts_with("https:")
                || link.starts_with("mailto:")
            {
                continue;
            }
            let (path, anchor) = match link.split_once('#') {
                Some((p, a)) => (p, Some(a)),
                None => (link.as_str(), None),
            };
            let target = if path.is_empty() {
                file.clone()
            } else {
                file.parent().unwrap().join(path)
            };
            assert!(
                target.exists(),
                "{name}: link {link:?} points to a missing file"
            );
            if let Some(a) = anchor {
                assert!(
                    anchors(&read(&target)).iter().any(|x| x == a),
                    "{name}: link {link:?} has no matching heading"
                );
            }
        }
    }
}

#[test]
fn pages_are_plain_markdown() {
    for lang in ["en", "pt-BR"] {
        for rel in pages(lang) {
            for line in strip_code(&page(lang, &rel)).lines() {
                let component = line
                    .strip_prefix('<')
                    .and_then(|r| r.chars().next())
                    .is_some_and(char::is_uppercase);
                assert!(
                    !(line.starts_with("import ")
                        || line.starts_with("export ")
                        || line.starts_with(":::")
                        || component),
                    "docs/{lang}/{}: not plain Markdown: {line:?}",
                    rel.display()
                );
            }
        }
    }
}

#[test]
fn public_texts_name_no_other_tool() {
    let banned = [
        "datagrip",
        "most complete",
        "mais completo",
        "never seen",
        "nunca visto",
    ];
    let mut texts: Vec<(String, String)> = public_markdown()
        .into_iter()
        .map(|f| {
            let name = f.strip_prefix(repo()).unwrap().display().to_string();
            (name, read(&f))
        })
        .collect();
    for file in [
        "Cargo.toml",
        "site/src/data/features.ts",
        "site/src/i18n/landing.ts",
    ] {
        texts.push((file.into(), read(&repo().join(file))));
    }
    for (name, text) in texts {
        let lower = text.to_lowercase();
        for word in banned {
            assert!(!lower.contains(word), "{name}: mentions {word:?}");
        }
    }
}
