//! Fuzzy matching of workspace-relative paths, for the quick-open palette.
//!
//! The query is matched as a subsequence of the path's characters (never its
//! bytes, so CJK text and emoji match whole characters). ASCII letters match
//! case-insensitively; every other character matches itself. Characters in the
//! file name outweigh those in its folders, matches that continue a run or
//! start a word score higher, and a query equal to the name or its prefix
//! outranks any mere subsequence. A shorter path wins a tie.

use crate::path::WorkspacePath;

/// Marks a cell that no alignment reaches.
const UNREACHABLE: i64 = i64::MIN / 4;
const MATCH: i64 = 16;
const CONSECUTIVE: i64 = 14;
const WORD_START: i64 = 10;
const IN_NAME: i64 = 8;
const NAME_START: i64 = 8;
const GAP: i64 = 1;
const NAME_PREFIX: i64 = 5_000;
const NAME_EXACT: i64 = 10_000;

/// How well a query matches one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Higher is better; only comparable between matches of one query.
    pub score: i64,
    /// The matched character indices of the path (not byte offsets), in
    /// ascending order. Empty for an empty query.
    pub positions: Vec<usize>,
}

fn fold(c: char) -> char {
    c.to_ascii_lowercase()
}

/// Matches `query` against the workspace-relative `path`, or `None` when the
/// query's characters (whitespace ignored) do not all occur in order.
#[must_use]
pub fn fuzzy_match(query: &str, path: &str) -> Option<FuzzyMatch> {
    Matcher::new(query).matched(path)
}

/// One query matched against many paths: the query is folded once and the
/// working buffers are reused from path to path.
struct Matcher {
    query: Vec<char>,
    folded: Vec<char>,
    cells: Vec<i64>,
    from: Vec<u32>,
}

impl Matcher {
    fn new(query: &str) -> Self {
        Self {
            query: query
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(fold)
                .collect(),
            folded: Vec::new(),
            cells: Vec::new(),
            from: Vec::new(),
        }
    }

    /// The score of `path` alone, without the matched positions.
    fn score(&mut self, path: &str) -> Option<i64> {
        self.align(path, false).map(|(score, _)| score)
    }

    fn matched(&mut self, path: &str) -> Option<FuzzyMatch> {
        let (score, positions) = self.align(path, true)?;
        Some(FuzzyMatch { score, positions })
    }

    fn align(&mut self, path: &str, want_positions: bool) -> Option<(i64, Vec<usize>)> {
        if self.query.is_empty() {
            return Some((0, Vec::new()));
        }
        let query_len = self.query.len();
        let mut target = self.query[0];
        let mut qi = 0_usize;
        let mut first_match = 0_usize;
        let mut name_start = 0_usize;
        self.folded.clear();
        for ch in path.chars() {
            let fc = fold(ch);
            let idx = self.folded.len();
            self.folded.push(fc);
            if fc == '/' {
                name_start = idx + 1;
            }
            if qi < query_len && fc == target {
                if qi == 0 {
                    first_match = idx;
                }
                qi += 1;
                if qi < query_len {
                    target = self.query[qi];
                }
            }
        }
        if qi < query_len {
            return None;
        }
        let (score, positions) = if query_len == 1 {
            let mut best_idx = first_match;
            let mut best_score = placement(&self.folded, first_match, name_start);
            for j in (first_match + 1)..self.folded.len() {
                if self.folded[j] == target {
                    let s = placement(&self.folded, j, name_start);
                    if s > best_score {
                        best_score = s;
                        best_idx = j;
                    }
                }
            }
            let pos = if want_positions {
                vec![best_idx]
            } else {
                Vec::new()
            };
            (best_score, pos)
        } else {
            self.best_alignment(name_start, first_match, want_positions)?
        };
        let total =
            score + name_bonus(&self.query, &self.folded[name_start..]) - self.folded.len() as i64;
        Some((total, positions))
    }

    /// Keep the two adjacent score rows required by the recurrence. Only the
    /// handful of displayed paths need the predecessor table for highlighting.
    fn best_alignment(
        &mut self,
        name_start: usize,
        first_match: usize,
        want_positions: bool,
    ) -> Option<(i64, Vec<usize>)> {
        let (rows, columns) = (self.query.len(), self.folded.len());
        self.cells.clear();
        self.cells.resize(rows.min(2) * columns, UNREACHABLE);
        if want_positions {
            self.from.clear();
            self.from.resize(rows.checked_mul(columns)?, 0);
        }
        let q0 = self.query[0];
        let row0_end = columns.saturating_sub(rows - 1);
        for j in first_match..row0_end {
            if self.folded[j] == q0 {
                self.cells[j] = placement(&self.folded, j, name_start);
            }
        }
        for i in 1..rows {
            let (even, odd) = self.cells.split_at_mut(columns);
            let (previous, row) = if i % 2 == 1 { (even, odd) } else { (odd, even) };
            row.fill(UNREACHABLE);
            let qi = self.query[i];
            let end_j = columns - (rows - 1 - i);
            // The best earlier placement at least two characters back,
            // already charged for the characters it skips.
            let mut carry = (UNREACHABLE, 0_usize);
            for j in i..end_j {
                if j >= 2 {
                    let k = j - 2;
                    let pk = previous[k];
                    if pk > carry.0 {
                        carry = (pk, k);
                    }
                    carry.0 -= GAP;
                }
                if self.folded[j] != qi {
                    continue;
                }
                let mut best = carry;
                if j >= 1 {
                    let prev = previous[j - 1];
                    if prev > UNREACHABLE / 2 {
                        let run = prev + CONSECUTIVE;
                        if run > best.0 {
                            best = (run, j - 1);
                        }
                    }
                }
                if best.0 > UNREACHABLE / 2 {
                    row[j] = best.0 + placement(&self.folded, j, name_start);
                    if want_positions {
                        self.from[i * columns + j] = u32::try_from(best.1).ok()?;
                    }
                }
            }
        }
        let start = ((rows - 1) % 2) * columns;
        let last = &self.cells[start..start + columns];
        let mut end = rows - 1;
        let mut score = last[end];
        for (j, &s) in last.iter().enumerate().skip(rows) {
            if s > score {
                score = s;
                end = j;
            }
        }
        if score <= UNREACHABLE / 2 {
            return None;
        }
        if !want_positions {
            return Some((score, Vec::new()));
        }
        let mut positions = vec![0; rows];
        let mut at = end;
        for i in (0..rows).rev() {
            positions[i] = at;
            at = self.from[i * columns + at] as usize;
        }
        Some((score, positions))
    }
}

/// The bonus for a query that is the whole file name, its stem, or a prefix
/// of the name.
fn name_bonus(query: &[char], name: &[char]) -> i64 {
    let stem = name
        .iter()
        .rposition(|&c| c == '.')
        .filter(|&dot| dot > 0)
        .map_or(name, |dot| &name[..dot]);
    if query == name || query == stem {
        NAME_EXACT
    } else if name.starts_with(query) {
        NAME_PREFIX
    } else {
        0
    }
}

/// The score a match at `at` earns before any run bonus.
fn placement(chars: &[char], at: usize, name_start: usize) -> i64 {
    let word_start = at == 0 || !chars[at - 1].is_alphanumeric();
    let mut score = MATCH;
    if word_start {
        score += WORD_START;
    }
    if at >= name_start {
        score += IN_NAME;
    }
    if at == name_start {
        score += NAME_START;
    }
    score
}

/// One ranked candidate of [`rank_paths`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedPath {
    /// The candidate's index in the slice that was ranked.
    pub index: usize,
    /// How it matched.
    pub matched: FuzzyMatch,
}

/// The best `limit` of `paths` for `query`, best first; equal scores keep the
/// slice's order. An empty query ranks nothing: the caller decides the order
/// of an unfiltered list.
#[must_use]
pub fn rank_paths(query: &str, paths: &[WorkspacePath], limit: usize) -> Vec<RankedPath> {
    rank_paths_cancellable(query, paths, limit, &crate::ScanCancel::new())
}

/// Ranks paths with cancellation between candidates.
#[must_use]
pub fn rank_paths_cancellable(
    query: &str,
    paths: &[WorkspacePath],
    limit: usize,
    cancel: &crate::ScanCancel,
) -> Vec<RankedPath> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    if limit == 0 || cancel.is_cancelled() {
        return Vec::new();
    }
    let mut matcher = Matcher::new(query);
    if matcher.query.is_empty() {
        return Vec::new();
    }
    // Worst surviving path at the root. Equal scores retain listing order.
    let mut best = BinaryHeap::with_capacity(limit.min(paths.len()));
    for (index, path) in paths.iter().enumerate() {
        if cancel.is_cancelled() {
            return Vec::new();
        }
        let Some(score) = matcher.score(path.as_str()) else {
            continue;
        };
        let item = (Reverse(score), index);
        if best.len() < limit {
            best.push(item);
        } else if let Some(mut worst) = best.peek_mut()
            && item < *worst
        {
            *worst = item;
        }
    }
    best.into_sorted_vec()
        .into_iter()
        .take_while(|_| !cancel.is_cancelled())
        .filter_map(|(_, index)| {
            Some(RankedPath {
                index,
                matched: matcher.matched(paths[index].as_str())?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn score(query: &str, path: &str) -> i64 {
        fuzzy_match(query, path)
            .unwrap_or_else(|| panic!("{query} matches {path}"))
            .score
    }

    #[test]
    fn exact_name_beats_prefix_beats_subsequence() {
        let exact = score("notes", "notes.md");
        let prefix = score("notes", "notes-2024.md");
        let subsequence = score("notes", "nice-old-text-essays.md");
        assert!(exact > prefix, "{exact} {prefix}");
        assert!(prefix > subsequence, "{prefix} {subsequence}");
    }

    #[test]
    fn a_name_match_beats_the_same_letters_in_a_folder() {
        assert!(score("todo", "work/todo.md") > score("todo", "todo-archive/readme.md"));
    }

    #[test]
    fn a_shorter_path_wins_a_tie() {
        assert!(score("log", "log.md") > score("log", "deep/folder/log.md"));
    }

    #[test]
    fn non_matching_queries_yield_nothing() {
        assert_eq!(fuzzy_match("xyz", "notes.md"), None);
        assert_eq!(fuzzy_match("notesx", "notes.md"), None);
        assert_eq!(fuzzy_match("sn", "notes.md"), None);
    }

    #[test]
    fn ascii_is_case_insensitive_and_whitespace_is_ignored() {
        assert!(fuzzy_match("README", "docs/readme.md").is_some());
        assert!(fuzzy_match("rd me", "docs/ReadMe.md").is_some());
        assert_eq!(fuzzy_match("  ", "a.md").map(|m| m.score), Some(0));
    }

    #[test]
    fn cjk_queries_match_characters_not_bytes() {
        let matched = fuzzy_match("笔记", "读书笔记.md").expect("matches");
        assert_eq!(matched.positions, [2, 3]);
        assert!(fuzzy_match("记笔", "读书笔记.md").is_none());
        let in_folder = fuzzy_match("日记", "日记 本/2024年1月.md").expect("matches");
        assert_eq!(in_folder.positions, [0, 1]);
    }

    #[test]
    fn emoji_match_as_single_characters() {
        let matched = fuzzy_match("🙂note", "ideas/🙂 note.md").expect("matches");
        assert_eq!(matched.positions, [6, 8, 9, 10, 11]);
        assert!(fuzzy_match("🙃", "ideas/🙂 note.md").is_none());
    }

    #[test]
    fn positions_index_characters_and_prefer_the_file_name() {
        let matched = fuzzy_match("ab", "ab/ab.md").expect("matches");
        assert_eq!(matched.positions, [3, 4]);
    }

    #[test]
    fn ranking_orders_truncates_and_keeps_ties_stable() {
        let paths: Vec<WorkspacePath> = ["a/notes-old.md", "notes.md", "n/o/t/e/s.md", "zzz.md"]
            .iter()
            .map(|p| WorkspacePath::from_normalized((*p).to_owned()))
            .collect();
        let ranked = rank_paths("notes", &paths, 2);
        let order: Vec<usize> = ranked.iter().map(|r| r.index).collect();
        assert_eq!(order, [1, 0]);
        assert!(rank_paths("", &paths, 5).is_empty());
    }

    #[test]
    fn bounded_ranking_agrees_with_full_match_scores_and_reuses_two_rows() {
        let paths: Vec<_> = (0..540)
            .map(|i| {
                WorkspacePath::from_normalized(format!(
                    "拾遗/😀-{}-notes/笔记-{}-notes.md",
                    i % 7,
                    i % 16
                ))
            })
            .collect();
        for query in ["笔记", "n o t e", "😀笔记", "notes.md", "n1o", "no-match"] {
            let mut full: Vec<_> = paths
                .iter()
                .enumerate()
                .filter_map(|(index, path)| {
                    Some(RankedPath {
                        index,
                        matched: fuzzy_match(query, path.as_str())?,
                    })
                })
                .collect();
            full.sort_by_key(|hit| (std::cmp::Reverse(hit.matched.score), hit.index));
            for limit in [0, 1, 5, 50, 550] {
                assert_eq!(
                    rank_paths(query, &paths, limit),
                    full[..limit.min(full.len())]
                );
            }
        }
        let mut matcher = Matcher::new(&"a".repeat(100));
        assert!(matcher.score(&"a".repeat(200)).is_some());
        assert!(matcher.from.is_empty());
        assert_eq!(matcher.cells.len(), 400);
    }

    #[test]
    fn twenty_thousand_paths_rank_quickly() {
        let paths: Vec<WorkspacePath> = (0..20_000)
            .map(|i| {
                WorkspacePath::from_normalized(format!(
                    "projects/area-{}/笔记本 {}/meeting-notes-{i}.md",
                    i % 40,
                    i % 400
                ))
            })
            .collect();
        for query in ["m", "notes", "笔记 meeting 19", "zq"] {
            let started = Instant::now();
            let ranked = rank_paths(query, &paths, 50);
            let elapsed = started.elapsed();
            eprintln!("{query:?}: {} hits in {elapsed:?}", ranked.len());
            // Unoptimised builds run this about ten times slower, and the
            // debug bound leaves room for a machine busy with parallel
            // builds; it still catches an accidental quadratic matcher.
            let bound = if cfg!(debug_assertions) { 1_500 } else { 30 };
            assert!(
                elapsed.as_millis() < bound,
                "{query:?} took {elapsed:?} for 20k paths"
            );
        }
    }
}
