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

/// Appends the [`fold`]ed form of `name` to `out`, calling `word` with the
/// byte of `out` where each word of `name` starts: its first char, and each
/// char that is not `_` nor a space and follows one, or is an uppercase
/// letter after a lowercase one (`customerId`).
pub fn fold_words(name: &str, out: &mut String, mut word: impl FnMut(usize)) {
    if name.is_ascii() {
        // Most names: fold the bytes in place, no char decoding.
        let start = out.len();
        let b = name.as_bytes();
        for (i, &c) in b.iter().enumerate() {
            let starts = i == 0
                || !is_separator_byte(c)
                    && (is_separator_byte(b[i - 1])
                        || b[i - 1].is_ascii_lowercase() && c.is_ascii_uppercase());
            if starts {
                word(start + i);
            }
        }
        out.push_str(name);
        out[start..].make_ascii_lowercase();
        return;
    }
    let mut prev: Option<char> = None;
    for ch in name.chars() {
        let starts = match prev {
            None => true,
            Some(p) => {
                !is_separator(ch) && (is_separator(p) || p.is_lowercase() && ch.is_uppercase())
            }
        };
        if starts {
            word(out.len());
        }
        out.extend(ch.to_lowercase().map(base));
        prev = Some(ch);
    }
}

/// Whether `c` separates the words of a name (see [`fold_words`]).
fn is_separator(c: char) -> bool {
    c == '_' || c == ' '
}

fn is_separator_byte(b: u8) -> bool {
    b == b'_' || b == b' '
}

/// Matches `name` against `prefix`, already [`fold`]ed, by word-start
/// prefix: the folded `prefix` must start the folded whole `name` or one of
/// its words (see [`fold_words`]). Gives whether it starts the whole name,
/// and the char indices of `name` it covers at the first word it starts,
/// ascending.
pub fn word_prefix(prefix: &str, name: &str) -> Option<(bool, Vec<usize>)> {
    let mut folded = String::with_capacity(name.len());
    let mut starts = Vec::new();
    fold_words(name, &mut folded, |b| starts.push(b));
    let at = starts
        .into_iter()
        .find(|&b| folded[b..].starts_with(prefix))?;
    // The char of `name` each folded byte comes from.
    let mut origin = Vec::with_capacity(folded.len());
    for (i, ch) in name.chars().enumerate() {
        let len: usize = ch.to_lowercase().map(|c| base(c).len_utf8()).sum();
        origin.extend(std::iter::repeat_n(i, len));
    }
    let mut positions: Vec<usize> = origin[at..at + prefix.len()].to_vec();
    positions.dedup();
    Some((at == 0, positions))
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

/// Sentinel for "no alignment ends here" in the scoring table.
const NONE: i64 = i64::MIN;

/// Reusable fuzzy matcher: folds the query once and keeps its working
/// buffers between candidates, so scoring a long list allocates nothing per
/// candidate.
///
/// Besides the bonuses of [`score`], a lowercase-to-uppercase transition in
/// the original candidate (`customerId`) counts as a word start.
#[derive(Debug, Clone)]
pub struct Matcher {
    query: Vec<char>,
    /// Whether the folded query is ASCII, so that an ASCII candidate can be
    /// ruled out on its bytes before folding.
    ascii: bool,
    /// Folded candidate.
    cand: Vec<char>,
    /// For each folded candidate char, the char index in the original.
    origin: Vec<usize>,
    /// Word-start bonus (plus the base gain) per folded candidate char.
    gain: Vec<i64>,
    /// Scoring table, `query.len() * cand.len()`, row-major.
    table: Vec<i64>,
    /// Predecessor column for each table cell.
    back: Vec<u32>,
}

impl Matcher {
    /// Builds a matcher for `query` (folded; may be empty).
    pub fn new(query: &str) -> Matcher {
        let query: Vec<char> = fold(query).chars().collect();
        Matcher {
            ascii: query.iter().all(char::is_ascii),
            query,
            cand: Vec::new(),
            origin: Vec::new(),
            gain: Vec::new(),
            table: Vec::new(),
            back: Vec::new(),
        }
    }

    /// Whether the query is empty (and so matches every candidate).
    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    /// Scores the candidate; see [`score`].
    pub fn score(&mut self, candidate: &str) -> Option<u32> {
        self.run(candidate, false).map(|(s, _)| s)
    }

    /// Like [`Matcher::score`], plus the char indices (in the original
    /// `candidate`) of the best alignment, ascending.
    pub fn positions(&mut self, candidate: &str) -> Option<(u32, Vec<usize>)> {
        self.run(candidate, true)
    }

    fn run(&mut self, candidate: &str, want_positions: bool) -> Option<(u32, Vec<usize>)> {
        let n = self.query.len();
        if n == 0 {
            return Some((0, Vec::new()));
        }
        // An ASCII candidate folds to its lowercase bytes: rule out a miss
        // without folding it.
        if self.ascii && candidate.is_ascii() {
            let mut rest = candidate
                .bytes()
                .map(|b| char::from(b.to_ascii_lowercase()));
            if !self.query.iter().all(|q| rest.any(|c| c == *q)) {
                return None;
            }
        }
        self.cand.clear();
        self.origin.clear();
        self.gain.clear();
        let mut prev_lower = false;
        for (i, ch) in candidate.chars().enumerate() {
            let camel = prev_lower && ch.is_uppercase();
            prev_lower = ch.is_lowercase();
            let mut first = true;
            for lc in ch.to_lowercase() {
                self.cand.push(base(lc));
                self.origin.push(i);
                // Only the first folded char of an original char can start
                // a camelCase word.
                self.gain.push(if first && camel { WORD_START } else { 0 });
                first = false;
            }
        }
        let m = self.cand.len();
        // Most candidates of a long list do not match: rule them out in one
        // pass before filling the n × m table.
        if n > m || !is_subsequence(&self.query, &self.cand) {
            return None;
        }
        for j in 0..m {
            let mut g = CHAR + self.gain[j];
            if j == 0 {
                g += CANDIDATE_START + WORD_START;
            } else if !self.cand[j - 1].is_alphanumeric() {
                g += WORD_START;
            }
            self.gain[j] = g;
        }
        self.table.clear();
        self.table.resize(n * m, NONE);
        self.back.clear();
        self.back.resize(n * m, 0);
        for j in 0..m {
            if self.cand[j] == self.query[0] {
                self.table[j] = self.gain[j];
            }
        }
        for qi in 1..n {
            let (done, rest) = self.table.split_at_mut(qi * m);
            let prev = &done[(qi - 1) * m..];
            let row = &mut rest[..m];
            // Best of `prev[..j - 1]` so far, as (score, column).
            let mut top: (i64, u32) = (NONE, 0);
            for j in 1..m {
                if j >= 2 && prev[j - 2] > top.0 {
                    top = (prev[j - 2], (j - 2) as u32);
                }
                if self.cand[j] != self.query[qi] {
                    continue;
                }
                let mut pick = top;
                if prev[j - 1] != NONE && prev[j - 1] + CONSECUTIVE > pick.0 {
                    pick = (prev[j - 1] + CONSECUTIVE, (j - 1) as u32);
                }
                if pick.0 != NONE {
                    row[j] = pick.0 + self.gain[j];
                    self.back[qi * m + j] = pick.1;
                }
            }
        }
        let last = &self.table[(n - 1) * m..];
        let mut end = 0;
        let mut best = NONE;
        for (j, &v) in last.iter().enumerate() {
            if v > best {
                best = v;
                end = j;
            }
        }
        if best == NONE {
            return None;
        }
        if self.query == self.cand {
            best += EXACT;
        }
        // Prefer shorter candidates among equals.
        best -= (m - n).min(200) as i64 / 4;
        let score = u32::try_from(best.max(0)).unwrap_or(u32::MAX);
        let mut positions = Vec::new();
        if want_positions {
            let mut j = end;
            for qi in (0..n).rev() {
                positions.push(self.origin[j]);
                j = self.back[qi * m + j] as usize;
            }
            positions.reverse();
            positions.dedup();
        }
        Some((score, positions))
    }
}

/// Whether `needle` appears in `haystack` in order, not necessarily
/// adjacent.
fn is_subsequence(needle: &[char], haystack: &[char]) -> bool {
    let mut rest = haystack.iter();
    needle.iter().all(|c| rest.any(|h| h == c))
}

/// Scores `query` against `candidate`: `Some` when the folded query is a
/// subsequence of the folded candidate (an empty query always matches with
/// `Some(0)`), higher is better. The best alignment wins; matching at the
/// start of the candidate or of a word and matching consecutive characters
/// earn bonuses, and an exact (folded) match outscores everything else.
pub fn score(query: &str, candidate: &str) -> Option<u32> {
    Matcher::new(query).score(candidate)
}

/// Indices of the `items` that match `query`, best score first; ties keep
/// the original order.
pub fn rank<'a>(query: &str, items: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let mut matcher = Matcher::new(query);
    let mut hits: Vec<(usize, u32)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| matcher.score(s).map(|sc| (i, sc)))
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
    fn custid_matches_customer_id() {
        let a = score("custid", "customer_id").expect("matches");
        assert!(Some(a) > score("custid", "custodian_kind_id"));
    }

    #[test]
    fn camel_case_word_starts() {
        assert!(score("ci", "customerId") > score("ci", "cuxtomerid"));
        let (_, p) = Matcher::new("ci").positions("customerId").expect("matches");
        assert_eq!(p, vec![0, 8]);
    }

    #[test]
    fn positions_are_char_indices() {
        let (s, p) = Matcher::new("nm").positions("nome_ção_m").expect("matches");
        assert_eq!(p, vec![0, 9]);
        assert_eq!(Some(s), score("nm", "nome_ção_m"));
        let (_, p) = Matcher::new("cm").positions("ção_m").expect("matches");
        assert_eq!(p, vec![0, 4]);
        assert_eq!(Matcher::new("").positions("x"), Some((0, vec![])));
        assert!(Matcher::new("").is_empty());
    }

    #[test]
    fn matcher_equals_free_score() {
        let pairs = [
            ("rs", "Run statement"),
            ("xyz", "Run"),
            ("", "x"),
            ("conexao", "Escolher conexão"),
            ("con", "Choose connection"),
            ("con", "Second option"),
            ("save", "Save"),
            ("save", "Save as"),
            ("new", "New console"),
        ];
        let mut m;
        for (q, c) in pairs {
            m = Matcher::new(q);
            assert_eq!(m.score(c), score(q, c), "{q} / {c}");
        }
        // One matcher reused across candidates gives the same answers.
        let mut m = Matcher::new("con");
        for (_, c) in pairs {
            assert_eq!(m.score(c), score("con", c), "{c}");
        }
    }

    #[test]
    fn misses_are_ruled_out_before_scoring() {
        let mut m = Matcher::new("cid");
        assert_eq!(m.score("dic"), None);
        assert_eq!(m.positions("customer"), None);
        assert!(m.score("customer_id").is_some());
        assert!(m.score("CUSTOMER_ID").is_some());
        // Non-ASCII candidates fold before the check.
        assert!(m.score("Çidade").is_some());
        assert_eq!(m.score("Çadê"), None);
        let mut m = Matcher::new("ção");
        assert!(m.score("acao").is_some());
        assert!(is_subsequence(&['a', 'c'], &['a', 'b', 'c']));
        assert!(!is_subsequence(&['c', 'a'], &['a', 'b', 'c']));
        assert!(is_subsequence(&[], &[]));
    }

    #[test]
    fn word_starts() {
        let words = |name: &str| {
            let mut out = String::new();
            let mut at = Vec::new();
            fold_words(name, &mut out, |b| at.push(b));
            let words: Vec<String> = at.iter().map(|&b| out[b..].to_string()).collect();
            (out, words)
        };
        let (folded, w) = words("customer_id");
        assert_eq!(folded, "customer_id");
        assert_eq!(w, ["customer_id", "id"]);
        assert_eq!(words("customerId").1, ["customerid", "id"]);
        assert_eq!(words("_tmp__x y").1, ["_tmp__x y", "tmp__x y", "x y", "y"]);
        assert_eq!(words("NomeDaAção").1, ["nomedaacao", "daacao", "acao"]);
        assert_eq!(words("URLPath").1, ["urlpath"]);
        assert_eq!(fold("NomeDaAção"), words("NomeDaAção").0);
        // The ASCII path agrees with the general one.
        for name in [
            "customer_id",
            "customerId",
            "_tmp__x y",
            "URLPath",
            "aB_c D",
        ] {
            let (folded, w) = words(name);
            let (general, gw) = words(&format!("{name}ø"));
            assert_eq!(format!("{folded}ø"), general, "{name}");
            assert_eq!(w.len(), gw.len(), "{name}");
        }
    }

    #[test]
    fn word_prefix_matches() {
        assert_eq!(word_prefix("cu", "customer_id"), Some((true, vec![0, 1])));
        assert_eq!(word_prefix("id", "customer_id"), Some((false, vec![9, 10])));
        assert_eq!(word_prefix("ci", "customer_id"), None);
        assert_eq!(word_prefix("tom", "customer_id"), None);
        assert_eq!(word_prefix("id", "customerId"), Some((false, vec![8, 9])));
        assert_eq!(
            word_prefix("acao", "Nome_Ação"),
            Some((false, vec![5, 6, 7, 8]))
        );
        // A dotted capital I folds to two chars, both from one char.
        assert_eq!(word_prefix("i\u{307}d", "İd"), Some((true, vec![0, 1])));
        assert_eq!(word_prefix("", "x"), Some((true, vec![])));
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
