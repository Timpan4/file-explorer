//! Ranking for recursive folder search. `file-explorer-fs` walks the tree and yields
//! candidates; this module orders them for a query.

use crate::fuzzy_score;
use std::cmp::Ordering;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    /// Descend into `.git`, `target` and `node_modules`. `.git` is also hidden, so it
    /// needs `include_hidden` too.
    pub include_ignored: bool,
    /// Include names that start with a dot.
    pub include_hidden: bool,
}

/// One entry found below the search root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchCandidate {
    /// Path from the root, `/`-separated, lossily decoded for display and ranking.
    pub rel_path: String,
    pub file_name: String,
    /// The real path on disk, for opening the entry.
    pub raw_path: PathBuf,
    /// `rel_path` of the parent folder; empty for entries directly in the root.
    pub parent_rel: String,
    /// A real directory. Symlinks are `false` and are never descended.
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub candidate: SearchCandidate,
    pub score: i32,
}

// Each match tier owns a band of scores, so every hit in a higher tier outranks every
// hit in a lower one whatever its in-tier score.
const BAND: i32 = 1_000_000;
const IN_BAND: i64 = (BAND / 2 - 1) as i64;
const EXACT: i32 = 5 * BAND;
const PREFIX: i32 = 4 * BAND;
const SUBSTRING: i32 = 3 * BAND;
const FUZZY_NAME: i32 = 2 * BAND;
const FUZZY_PATH: i32 = BAND;

/// Candidates that match `query`, best first.
///
/// Name matches are case-insensitive and tiered: exact, then prefix, then substring,
/// then a fuzzy match on the name, then a fuzzy match on the relative path. Ties
/// break by `rel_path`, then `raw_path`. An empty query keeps every candidate with
/// score 0 in path order.
pub fn rank_hits(query: &str, candidates: &[SearchCandidate]) -> Vec<SearchHit> {
    let needle = query.trim().to_lowercase();
    let mut hits: Vec<SearchHit> = candidates
        .iter()
        .filter_map(|candidate| {
            score(&needle, candidate).map(|score| SearchHit {
                candidate: candidate.clone(),
                score,
            })
        })
        .collect();
    hits.sort_by(compare_hits);
    hits
}

/// Stream ranked matches in bounded batches. Retaining only the current
/// best distinct paths lets multiple, potentially overlapping roots merge.
pub struct TopHits {
    needle: String,
    limit: usize,
    hits: Vec<SearchHit>,
    limited: bool,
}

impl TopHits {
    pub fn new(query: &str, limit: usize) -> Self {
        Self {
            needle: query.trim().to_lowercase(),
            limit,
            hits: Vec::new(),
            limited: false,
        }
    }

    pub fn consider(&mut self, candidate: SearchCandidate) {
        if let Some(score) = score(&self.needle, &candidate) {
            if self.limit == 0 {
                self.limited = true;
                return;
            }
            self.hits.push(SearchHit { candidate, score });
            if self.hits.len() >= self.limit.saturating_mul(2) {
                self.trim();
            }
        }
    }

    /// Merge ranking batches for the same normalized query and result limit.
    /// Returns an error before changing this batch if either parameter differs.
    pub fn merge(&mut self, other: Self) -> Result<(), &'static str> {
        if self.needle != other.needle || self.limit != other.limit {
            return Err("incompatible search batches");
        }
        self.limited |= other.limited;
        self.hits.extend(other.hits);
        self.trim();
        Ok(())
    }

    fn trim(&mut self) {
        self.hits.sort_by(compare_hits);
        let keep = {
            let mut seen = std::collections::HashSet::with_capacity(self.hits.len());
            self.hits
                .iter()
                .map(|hit| seen.insert(hit.candidate.raw_path.as_os_str()))
                .collect::<Vec<_>>()
        };
        let mut keep = keep.into_iter();
        self.hits.retain(|_| keep.next() == Some(true));
        self.limited |= self.hits.len() > self.limit;
        self.hits.truncate(self.limit);
    }

    pub fn finish(mut self) -> (Vec<SearchHit>, bool) {
        self.trim();
        (self.hits, self.limited)
    }
}

fn score(needle: &str, candidate: &SearchCandidate) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let name = candidate.file_name.to_lowercase();
    if name == needle {
        // Shallower exact matches first.
        let depth = candidate.rel_path.matches('/').count() as i64;
        return Some(EXACT + clamp(-depth));
    }
    if name.starts_with(needle) {
        return Some(PREFIX + clamp(-(name.chars().count() as i64)));
    }
    if name.contains(needle) {
        let fit = fuzzy_score(needle, &candidate.file_name).unwrap_or(0);
        return Some(SUBSTRING + clamp(fit));
    }
    if let Some(fit) = fuzzy_score(needle, &candidate.file_name) {
        return Some(FUZZY_NAME + clamp(fit));
    }
    fuzzy_score(needle, &candidate.rel_path).map(|fit| FUZZY_PATH + clamp(fit))
}

fn clamp(value: i64) -> i32 {
    // IN_BAND is below i32::MAX, so the cast is lossless.
    value.clamp(-IN_BAND, IN_BAND) as i32
}

fn compare_hits(a: &SearchHit, b: &SearchHit) -> Ordering {
    b.score
        .cmp(&a.score)
        .then_with(|| a.candidate.rel_path.cmp(&b.candidate.rel_path))
        .then_with(|| a.candidate.raw_path.cmp(&b.candidate.raw_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_limit_and_incompatible_merges_preserve_the_result_contract() {
        let mut top = TopHits::new("one", 0);
        top.consider(candidate("one"));
        assert!(top.merge(TopHits::new("one", 1)).is_err());
        assert!(top.merge(TopHits::new("other", 0)).is_err());
        assert!(top.merge(TopHits::new(" ONE ", 0)).is_ok());
        let (hits, limited) = top.finish();
        assert!(limited && hits.is_empty());
    }

    fn candidate(rel_path: &str) -> SearchCandidate {
        let (parent_rel, file_name) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
        SearchCandidate {
            rel_path: rel_path.into(),
            file_name: file_name.into(),
            raw_path: PathBuf::from("/root").join(rel_path),
            parent_rel: parent_rel.into(),
            is_dir: false,
        }
    }

    fn order(query: &str, paths: &[&str]) -> Vec<String> {
        let candidates: Vec<_> = paths.iter().map(|path| candidate(path)).collect();
        rank_hits(query, &candidates)
            .into_iter()
            .map(|hit| hit.candidate.rel_path)
            .collect()
    }

    #[test]
    fn tiers_rank_exact_prefix_substring_then_fuzzy() {
        let paths = [
            "x/my_main_thing.rs",
            "deep/a/main",
            "main.rs",
            "main",
            "m_a_i_n.txt",
            "mai/n.txt",
            "unrelated.rs",
        ];
        assert_eq!(
            order("Main", &paths),
            [
                "main",
                "deep/a/main",
                "main.rs",
                "x/my_main_thing.rs",
                "m_a_i_n.txt",
                "mai/n.txt",
            ]
        );
    }

    #[test]
    fn substring_outranks_a_fuzzy_match_with_a_higher_raw_score() {
        // Fuzzy scoring rewards word starts, so "Rd Me" beats the inner "readme"
        // match on raw score, but a substring still ranks first.
        let substring = "notreadme";
        let fuzzy = "Read_Me_Doc";
        assert!(fuzzy_score("readme", fuzzy) > fuzzy_score("readme", substring));
        assert_eq!(order("readme", &[fuzzy, substring]), [substring, fuzzy]);
    }

    #[test]
    fn ties_break_by_relative_then_raw_path() {
        let mut first = candidate("b/same");
        let mut second = candidate("a/same");
        let mut third = candidate("a/same");
        first.raw_path = PathBuf::from("/z/b/same");
        second.raw_path = PathBuf::from("/y/a/same");
        third.raw_path = PathBuf::from("/x/a/same");
        let hits = rank_hits("same", &[first, second, third]);
        let raw: Vec<_> = hits
            .iter()
            .map(|hit| hit.candidate.raw_path.clone())
            .collect();
        assert_eq!(
            raw,
            [
                PathBuf::from("/x/a/same"),
                PathBuf::from("/y/a/same"),
                PathBuf::from("/z/b/same"),
            ]
        );
    }

    #[test]
    fn empty_query_keeps_everything_in_path_order() {
        let hits = rank_hits(" ", &[candidate("b"), candidate("a")]);
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| hit.score == 0));
        assert_eq!(hits[0].candidate.rel_path, "a");
    }

    #[test]
    fn no_match_is_dropped() {
        assert!(order("zzz", &["main.rs", "lib.rs"]).is_empty());
    }
}
