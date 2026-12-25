//! Reading the Markdown documentation (`docs/en`, `docs/pt-BR`) for the
//! tests that keep it honest: pages, headings, anchors, links, frontmatter.

use std::path::{Path, PathBuf};

use regex::Regex;

/// The repository root.
pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

/// Every `.md` file of `docs/<lang>`, relative to that directory, sorted.
pub fn pages(lang: &str) -> Vec<PathBuf> {
    let root = repo().join("docs").join(lang);
    let mut all = Vec::new();
    collect(&root, &mut all);
    let mut rel: Vec<PathBuf> = all
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().to_path_buf())
        .collect();
    rel.sort();
    rel
}

/// The README, its pt-BR mirror and every page of both trees (absolute).
pub fn public_markdown() -> Vec<PathBuf> {
    let root = repo();
    let mut all = vec![root.join("README.md"), root.join("docs/README.pt-BR.md")];
    for lang in ["en", "pt-BR"] {
        all.extend(
            pages(lang)
                .into_iter()
                .map(|p| root.join("docs").join(lang).join(p)),
        );
    }
    all
}

pub fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

/// The lines of `md` outside fenced code blocks.
pub fn prose_lines(md: &str) -> Vec<&str> {
    let mut fence: Option<char> = None;
    let mut out = Vec::new();
    for line in md.lines() {
        let t = line.trim_start();
        let marker = if t.starts_with("```") {
            Some('`')
        } else if t.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        match (fence, marker) {
            (None, Some(m)) => fence = Some(m),
            (Some(f), Some(m)) if f == m => fence = None,
            (None, None) => out.push(line),
            _ => {}
        }
    }
    out
}

/// `md` without fenced code blocks and inline code spans.
pub fn strip_code(md: &str) -> String {
    let spans = Regex::new(r"`+[^`]*`+").unwrap();
    prose_lines(md)
        .iter()
        .map(|l| spans.replace_all(l, "").into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `(level, text)` of every ATX heading outside fenced code blocks.
pub fn headings(md: &str) -> Vec<(usize, String)> {
    prose_lines(md)
        .iter()
        .filter_map(|l| {
            let level = l.chars().take_while(|c| *c == '#').count();
            let rest = l.get(level..)?;
            ((1..=6).contains(&level) && rest.starts_with(' '))
                .then(|| (level, rest.trim().trim_end_matches('#').trim().to_string()))
        })
        .collect()
}

/// The GitHub anchor of a heading (github-slugger, without the `-1`
/// suffix of repeated headings, which [`anchors`] adds).
pub fn slug(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// The anchors of every heading of `md`; repeats get `-1`, `-2`, ...
pub fn anchors(md: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for (_, text) in headings(md) {
        let base = slug(&text);
        let mut candidate = base.clone();
        let mut n = 0;
        while seen.contains(&candidate) {
            n += 1;
            candidate = format!("{base}-{n}");
        }
        seen.push(candidate);
    }
    seen
}

/// The destinations of `[..](x)` and `![..](x)`, outside code and HTML
/// comments (a commented-out image is not rendered, so it is not a link).
pub fn links(md: &str) -> Vec<String> {
    let re = Regex::new(r#"\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)"#).unwrap();
    let comments = Regex::new(r"(?s)<!--.*?-->").unwrap();
    re.captures_iter(&comments.replace_all(&strip_code(md), ""))
        .map(|c| c[1].to_string())
        .collect()
}

/// The `key: value` pairs of the `---` block at the top of `md`.
pub fn frontmatter(md: &str) -> Option<Vec<(String, String)>> {
    let mut lines = md.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut pairs = Vec::new();
    for line in lines {
        if line.trim_end() == "---" {
            return Some(pairs);
        }
        let (k, v) = line.split_once(':')?;
        pairs.push((k.trim().to_string(), v.trim().to_string()));
    }
    None
}

/// The fenced code blocks of `md`, each with its language, in order.
pub fn code_blocks(md: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut lines = md.lines();
    while let Some(line) = lines.next() {
        let Some(language) = line.strip_prefix("```") else {
            continue;
        };
        let body: Vec<_> = lines.by_ref().take_while(|line| *line != "```").collect();
        out.push((language.to_owned(), body.join("\n")));
    }
    out
}
