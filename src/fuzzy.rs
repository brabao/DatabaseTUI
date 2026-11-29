//! Fuzzy matching shared by the command palette and the Output search.
//!
//! Matching is case- and accent-insensitive: both sides go through [`fold`]
//! first.

/// Lowercases `s` and strips common Latin diacritics (`á ã ç ñ` …) to their
/// ASCII base letter; other characters are left intact.
pub fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).map(base).collect()
}

/// Appends the [`fold`]ed form of `chars` to `out` (no allocation of its
/// own, for hot loops that reuse one buffer).
pub fn fold_into(chars: impl Iterator<Item = char>, out: &mut String) {
    out.extend(chars.flat_map(char::to_lowercase).map(base));
}

/// Marks the rows to show when filtering a tree given in display order:
/// every `matched` row plus the nearest shallower row before it, and so on
/// up to the top (`depths[i]` is row `i`'s nesting level).
pub fn with_ancestors(depths: &[usize], matched: &[bool]) -> Vec<bool> {
    let mut keep = matched.to_vec();
    // The rows above the current one, one per depth, shallowest first.
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..keep.len() {
        while stack.last().is_some_and(|&t| depths[t] >= depths[i]) {
            stack.pop();
        }
        if matched[i] {
            for &a in &stack {
                keep[a] = true;
            }
        }
        stack.push(i);
    }
    keep
}

fn base(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        other => other,
    }
}

const CHAR: i64 = 1;
const CONSECUTIVE: i64 = 16;
const WORD_START: i64 = 10;
const CANDIDATE_START: i64 = 15;
const EXACT: i64 = 10_000;

/// Scores `query` against `candidate`: `Some` when the folded query is a
/// subsequence of the folded candidate (an empty query always matches with
/// `Some(0)`), higher is better. The best alignment wins; matching at the
/// start of the candidate or of a word and matching consecutive characters
/// earn bonuses, and an exact (folded) match outscores everything else.
pub fn score(query: &str, candidate: &str) -> Option<u32> {
    let q: Vec<char> = fold(query).chars().collect();
    if q.is_empty() {
        return Some(0);
    }
    let c: Vec<char> = fold(candidate).chars().collect();
    if q.len() > c.len() {
        return None;
    }
    let gain = |j: usize| {
        let mut g = CHAR;
        if j == 0 {
            g += CANDIDATE_START + WORD_START;
        } else if !c[j - 1].is_alphanumeric() {
            g += WORD_START;
        }
        g
    };
    // best[j]: best score with the current query char matched at candidate
    // position j.
    let mut best: Vec<Option<i64>> = (0..c.len())
        .map(|j| (c[j] == q[0]).then(|| gain(j)))
        .collect();
    for &qc in &q[1..] {
        let mut next = vec![None; c.len()];
        for j in 1..c.len() {
            if c[j] != qc {
                continue;
            }
            let mut top: Option<i64> = None;
            for (k, prev) in best.iter().enumerate().take(j) {
                if let Some(p) = prev {
                    let s = p + if k + 1 == j { CONSECUTIVE } else { 0 };
                    top = Some(top.map_or(s, |t| t.max(s)));
                }
            }
            next[j] = top.map(|t| t + gain(j));
        }
        best = next;
    }
    let mut s = best.into_iter().flatten().max()?;
    if q == c {
        s += EXACT;
    }
    // Prefer shorter candidates among equals.
    s -= (c.len() - q.len()).min(200) as i64 / 4;
    Some(u32::try_from(s.max(0)).unwrap_or(u32::MAX))
}

/// Indices of the `items` that match `query`, best score first; ties keep
/// the original order.
pub fn rank<'a>(query: &str, items: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let mut hits: Vec<(usize, u32)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| score(query, s).map(|sc| (i, sc)))
        .collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    hits.into_iter().map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_strips_accents() {
        assert_eq!(fold("Conexão AÇÃO"), "conexao acao");
    }

    #[test]
    fn subsequence_and_misses() {
        assert!(score("rs", "Run statement").is_some());
        assert!(score("xyz", "Run").is_none());
        assert_eq!(score("", "x"), Some(0));
        assert!(score("conexao", "Escolher conexão").is_some());
    }

    #[test]
    fn word_start_beats_middle() {
        assert!(score("con", "Choose connection") > score("con", "Second option"));
    }

    #[test]
    fn exact_beats_longer_match() {
        assert!(score("save", "Save") > score("save", "Save as"));
    }

    #[test]
    fn rank_orders_and_filters() {
        assert_eq!(
            rank("new", ["Cancel run", "New console", "Next tab"]),
            vec![1]
        );
        assert_eq!(rank("", ["a", "b"]), vec![0, 1]);
    }

    #[test]
    fn with_ancestors_keeps_every_parent() {
        // src(0) sub(1) report.sql(2) rep.sql(1): both parents of the deep
        // match stay although a shallower match follows.
        let d = [0, 1, 2, 1];
        assert_eq!(
            with_ancestors(&d, &[false, false, true, true]),
            [true, true, true, true]
        );
        // No match, no ancestors.
        assert_eq!(with_ancestors(&d, &[false; 4]), [false; 4]);
        // A match only keeps its own chain.
        assert_eq!(
            with_ancestors(&[0, 1, 0, 1], &[false, false, false, true]),
            [false, false, true, true]
        );
    }
}
