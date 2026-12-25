//! Fuzzy subsequence matching for the command palette and GoTo completion.

/// Scores how well `query` matches `candidate` as a case-insensitive subsequence.
///
/// Returns `None` when some query character has no match in order. Higher scores
/// are better: matches at the start, after a separator or at a lower-to-upper case
/// change earn a bonus, consecutive matches earn more, and skipped characters cost a
/// little so tighter matches win. An empty query matches everything with score 0.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i64> {
    Matcher::new(query).score(candidate)
}

/// A query prepared for scoring many candidates. Reuses its buffers between calls.
pub(crate) struct Matcher {
    query: Vec<char>,
    original: Vec<char>,
    lower: Vec<char>,
    best: Vec<Option<i64>>,
    next: Vec<Option<i64>>,
}

impl Matcher {
    pub(crate) fn new(query: &str) -> Self {
        Self {
            query: query
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(fold)
                .collect(),
            original: Vec::new(),
            lower: Vec::new(),
            best: Vec::new(),
            next: Vec::new(),
        }
    }

    /// Whether `score` returns a value. Much cheaper than scoring, and most candidates
    /// in a large search do not match.
    pub(crate) fn matches(&self, candidate: &str) -> bool {
        if candidate.is_ascii() {
            let mut bytes = candidate.bytes();
            return self
                .query
                .iter()
                .all(|&want| bytes.any(|b| char::from(b.to_ascii_lowercase()) == want));
        }
        let mut chars = candidate.chars().map(fold);
        self.query.iter().all(|&want| chars.any(|c| c == want))
    }

    pub(crate) fn score(&mut self, candidate: &str) -> Option<i64> {
        if self.query.is_empty() {
            return Some(0);
        }
        if !self.matches(candidate) {
            return None;
        }
        let Self {
            query,
            original,
            lower,
            best,
            next,
        } = self;
        original.clear();
        original.extend(candidate.chars());
        // Folding one char to one char keeps `lower[j]` aligned with `original[j]`.
        lower.clear();
        lower.extend(original.iter().copied().map(fold));

        // best[j]: best score with the current query char matched exactly at candidate
        // position j. Rolling over query chars keeps memory at O(candidate).
        best.clear();
        best.resize(lower.len(), None);
        for (i, &q) in query.iter().enumerate() {
            next.clear();
            next.resize(lower.len(), None);
            // Best previous-row score ending strictly before j, already charged for the
            // gap up to j.
            let mut carry: Option<i64> = None;
            for j in 0..lower.len() {
                if i > 0 && j > 0 {
                    carry = carry.map(|score| score - GAP);
                    if let Some(previous) = best[j - 1] {
                        carry = Some(carry.map_or(previous, |c| c.max(previous)));
                    }
                }
                if lower[j] != q {
                    continue;
                }
                let bonus = position_bonus(original, j);
                next[j] = if i == 0 {
                    Some(bonus - LEADING_GAP * j as i64)
                } else {
                    let consecutive = j
                        .checked_sub(1)
                        .and_then(|k| best[k])
                        .map(|score| score + bonus + CONSECUTIVE);
                    let gapped = carry.map(|score| score + bonus);
                    consecutive.max(gapped)
                };
            }
            std::mem::swap(best, next);
        }
        let last = lower.len() - 1;
        best.iter()
            .enumerate()
            .filter_map(|(j, score)| score.map(|s| s - TRAILING * (last - j) as i64))
            .max()
            .map(|score| score + MATCH)
    }
}

/// Indices of `candidates` that match `query`, best first. Ties keep input order.
pub fn fuzzy_rank<'a>(query: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let mut scored: Vec<(usize, i64)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(index, candidate)| fuzzy_score(query, candidate).map(|s| (index, s)))
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    scored.into_iter().map(|(index, _)| index).collect()
}

const MATCH: i64 = 100;
const CONSECUTIVE: i64 = 15;
const START: i64 = 30;
const WORD_START: i64 = 20;
const GAP: i64 = 1;
const LEADING_GAP: i64 = 1;
const TRAILING: i64 = 1;

/// Both sides fold the same way, so a char whose lowercase form expands (`İ`)
/// still matches itself.
pub(crate) fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn position_bonus(chars: &[char], j: usize) -> i64 {
    let Some(previous) = j.checked_sub(1).map(|k| chars[k]) else {
        return START;
    };
    if matches!(previous, ' ' | '/' | '-' | '_' | '.' | '~')
        || (previous.is_lowercase() && chars[j].is_uppercase())
    {
        WORD_START
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::{fuzzy_rank, fuzzy_score};

    #[test]
    fn subsequence_matches_ignoring_case() {
        assert!(fuzzy_score("ntf", "New folder").is_none());
        assert!(fuzzy_score("nfo", "New folder").is_some());
        assert!(fuzzy_score("NEW", "new tab").is_some());
        assert!(fuzzy_score("xyz", "new tab").is_none());
        assert!(fuzzy_score("tabs", "tab").is_none());
    }

    #[test]
    fn expanding_lowercase_matches_itself() {
        assert!(fuzzy_score("İ", "İ").is_some());
        assert!(fuzzy_score("İst", "İstanbul").is_some());
        assert!(fuzzy_score("ist", "İstanbul").is_some());
    }

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert_eq!(fuzzy_score("  ", ""), Some(0));
    }

    #[test]
    fn word_starts_and_runs_rank_first() {
        let names = ["Toggle hidden files", "Go to folder", "Go forward"];
        assert_eq!(fuzzy_rank("gf", names), vec![2, 1, 0]);
        let names = ["Rename", "Refresh", "Close tab"];
        assert_eq!(fuzzy_rank("ref", names), vec![1]);
        let names = ["src-tauri", "src", "resources"];
        assert_eq!(fuzzy_rank("src", names)[0], 1);
    }

    #[test]
    fn prefix_beats_inner_match() {
        let names = ["mydev", "dev"];
        assert_eq!(fuzzy_rank("dev", names), vec![1, 0]);
    }

    #[test]
    fn ties_keep_input_order() {
        let names = ["alpha", "alpha", "alpha"];
        assert_eq!(fuzzy_rank("a", names), vec![0, 1, 2]);
    }
}
