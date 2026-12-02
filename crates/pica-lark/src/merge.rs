//! Exact Base/Local/Remote decisions and conservative three-way text merge.
//!
//! This is a byte-preserving text operation, not another Markdown parser.

use std::fmt;
use std::ops::Range;

use pica_buffer::BufferOffset;
use similar::{DiffTag, TextDiff};

use crate::types::{ContentHash, MAX_CONTENT_BYTES};

const MAX_MERGE_LINES: usize = 200_000;
const MAX_HUNKS: usize = 8192;

/// One replacement in Base UTF-8 byte coordinates.
#[derive(Clone, PartialEq, Eq)]
pub struct ChangeHunk {
    /// Replaced Base range; empty for an insertion.
    pub range: Range<BufferOffset>,
    /// Exact replacement bytes as UTF-8.
    pub replacement: String,
}

impl fmt::Debug for ChangeHunk {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ChangeHunk")
            .field("range", &self.range)
            .field("replacement_bytes", &self.replacement.len())
            .finish_non_exhaustive()
    }
}

/// A pair of incompatible edits derived from the same Base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeConflict {
    /// Local edit.
    pub local: ChangeHunk,
    /// Remote edit.
    pub remote: ChangeHunk,
}

/// Result of a three-way text merge.
#[derive(Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// Both sides already equal Base.
    Unchanged,
    /// An exact, approved candidate body. No marker or normalization was added.
    Merged(String),
    /// At least one incompatible pair; no result body is fabricated.
    Conflict(Vec<MergeConflict>),
    /// The input exceeds the bounded merge budget.
    ResourceLimit,
}

impl fmt::Debug for MergeOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unchanged => formatter.write_str("Unchanged"),
            Self::Merged(body) => formatter
                .debug_struct("Merged")
                .field("content_bytes", &body.len())
                .field("content_hash", &ContentHash::from_bytes(body.as_bytes()))
                .finish_non_exhaustive(),
            Self::Conflict(conflicts) => {
                formatter.debug_tuple("Conflict").field(conflicts).finish()
            }
            Self::ResourceLimit => formatter.write_str("ResourceLimit"),
        }
    }
}

/// High-level synchronization decision.
#[derive(Clone, PartialEq, Eq)]
pub enum SyncDecision {
    /// Local and Remote both equal Base.
    UpToDate,
    /// Only Local differs; pushing its frozen body is a candidate operation.
    PushRequired,
    /// Only Remote differs; pulling its body is a candidate operation.
    PullRequired,
    /// Both sides differ, but a non-overlapping result is available.
    MergeRequired(String),
    /// Both sides independently converged to the same new body; only Base moves.
    Converged,
    /// Automatic merge is unsafe.
    Conflict(Vec<MergeConflict>),
    /// The bodies or merge complexity exceed a hard resource budget.
    ResourceLimit(&'static str),
    /// Inputs cannot participate in a valid bounded sync plan.
    RelinkRequired(&'static str),
}

impl fmt::Debug for SyncDecision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UpToDate => formatter.write_str("UpToDate"),
            Self::PushRequired => formatter.write_str("PushRequired"),
            Self::PullRequired => formatter.write_str("PullRequired"),
            Self::MergeRequired(body) => formatter
                .debug_struct("MergeRequired")
                .field("content_bytes", &body.len())
                .field("content_hash", &ContentHash::from_bytes(body.as_bytes()))
                .finish_non_exhaustive(),
            Self::Converged => formatter.write_str("Converged"),
            Self::Conflict(conflicts) => {
                formatter.debug_tuple("Conflict").field(conflicts).finish()
            }
            Self::ResourceLimit(reason) => formatter
                .debug_tuple("ResourceLimit")
                .field(reason)
                .finish(),
            Self::RelinkRequired(reason) => formatter
                .debug_tuple("RelinkRequired")
                .field(reason)
                .finish(),
        }
    }
}

/// Compares exact bodies and derives the required operation.
#[must_use]
pub fn decide(base: &str, local: &str, remote: &str) -> SyncDecision {
    if [base, local, remote]
        .into_iter()
        .any(|text| text.len() > MAX_CONTENT_BYTES)
    {
        return SyncDecision::ResourceLimit("sync body exceeds the size limit");
    }
    let local_changed = local != base;
    let remote_changed = remote != base;
    match (local_changed, remote_changed) {
        (false, false) => SyncDecision::UpToDate,
        (true, false) => SyncDecision::PushRequired,
        (false, true) => SyncDecision::PullRequired,
        (true, true) if local == remote => SyncDecision::Converged,
        (true, true) => match three_way_merge(base, local, remote) {
            MergeOutcome::Merged(result) => SyncDecision::MergeRequired(result),
            MergeOutcome::Conflict(conflicts) => SyncDecision::Conflict(conflicts),
            MergeOutcome::Unchanged => SyncDecision::UpToDate,
            MergeOutcome::ResourceLimit => {
                SyncDecision::ResourceLimit("merge input exceeds the line or hunk budget")
            }
        },
    }
}

/// Merges non-overlapping replacements relative to `base`.
///
/// Identical edits are deduplicated. Different insertions at the same point,
/// insertions at a changed range's boundary, and overlapping ranges conflict.
/// No line-ending or Unicode normalization is performed.
#[must_use]
pub fn three_way_merge(base: &str, local: &str, remote: &str) -> MergeOutcome {
    if [base, local, remote]
        .into_iter()
        .any(|text| text.len() > MAX_CONTENT_BYTES)
    {
        return MergeOutcome::ResourceLimit;
    }
    if local == base && remote == base {
        return MergeOutcome::Unchanged;
    }
    if remote == base {
        return MergeOutcome::Merged(local.to_owned());
    }
    if local == base {
        return MergeOutcome::Merged(remote.to_owned());
    }
    if local == remote {
        return MergeOutcome::Merged(local.to_owned());
    }

    let Some(local_hunks) = change_hunks(base, local) else {
        return MergeOutcome::ResourceLimit;
    };
    let Some(remote_hunks) = change_hunks(base, remote) else {
        return MergeOutcome::ResourceLimit;
    };
    let mut combined = Vec::with_capacity(local_hunks.len() + remote_hunks.len());
    let (mut left, mut right) = (0, 0);
    while left < local_hunks.len() && right < remote_hunks.len() {
        let local_hunk = &local_hunks[left];
        let remote_hunk = &remote_hunks[right];
        if local_hunk == remote_hunk {
            combined.push(local_hunk.clone());
            left += 1;
            right += 1;
        } else if conflicts(local_hunk, remote_hunk) {
            return MergeOutcome::Conflict(vec![MergeConflict {
                local: local_hunk.clone(),
                remote: remote_hunk.clone(),
            }]);
        } else if local_hunk.range.start < remote_hunk.range.start {
            combined.push(local_hunk.clone());
            left += 1;
        } else {
            combined.push(remote_hunk.clone());
            right += 1;
        }
    }
    combined.extend_from_slice(&local_hunks[left..]);
    combined.extend_from_slice(&remote_hunks[right..]);
    if combined.len() > MAX_HUNKS * 2 {
        return MergeOutcome::ResourceLimit;
    }
    combined.sort_by_key(|hunk| (hunk.range.start, hunk.range.end));

    let mut result = String::with_capacity(base.len().max(local.len()).max(remote.len()));
    let mut cursor = BufferOffset::ZERO;
    for hunk in combined {
        if hunk.range.start < cursor {
            return MergeOutcome::ResourceLimit;
        }
        result.push_str(slice(base, cursor..hunk.range.start));
        result.push_str(&hunk.replacement);
        cursor = hunk.range.end;
    }
    result.push_str(slice(base, cursor..BufferOffset::new(base.len())));
    if result.len() > MAX_CONTENT_BYTES {
        MergeOutcome::ResourceLimit
    } else {
        MergeOutcome::Merged(result)
    }
}

pub(crate) fn conflicts(left: &ChangeHunk, right: &ChangeHunk) -> bool {
    let left_empty = left.range.is_empty();
    let right_empty = right.range.is_empty();
    match (left_empty, right_empty) {
        (true, true) => left.range.start == right.range.start,
        (true, false) => {
            left.range.start >= right.range.start && left.range.start <= right.range.end
        }
        (false, true) => {
            right.range.start >= left.range.start && right.range.start <= left.range.end
        }
        (false, false) => left.range.start < right.range.end && right.range.start < left.range.end,
    }
}

pub(crate) fn change_hunks(base: &str, changed: &str) -> Option<Vec<ChangeHunk>> {
    let base_offsets = line_offsets(base);
    let changed_offsets = line_offsets(changed);
    if base_offsets.len() > MAX_MERGE_LINES + 1 || changed_offsets.len() > MAX_MERGE_LINES + 1 {
        return None;
    }
    let diff = TextDiff::from_lines(base, changed);
    let mut hunks = Vec::new();
    let mut current: Option<ChangeHunk> = None;
    for operation in diff.ops() {
        let (tag, old, new) = operation.as_tag_tuple();
        if tag == DiffTag::Equal {
            if let Some(hunk) = current.take() {
                hunks.push(hunk);
            }
            continue;
        }
        let range = BufferOffset::new(*base_offsets.get(old.start)?)
            ..BufferOffset::new(*base_offsets.get(old.end)?);
        let new_start = *changed_offsets.get(new.start)?;
        let new_end = *changed_offsets.get(new.end)?;
        if let Some(hunk) = &mut current {
            if hunk.range.end != range.start {
                return None;
            }
            hunk.range.end = range.end;
        } else {
            current = Some(ChangeHunk {
                range,
                replacement: String::new(),
            });
        }
        let hunk = current.as_mut()?;
        hunk.replacement.push_str(changed.get(new_start..new_end)?);
    }
    if let Some(hunk) = current {
        hunks.push(hunk);
    }
    if hunks.len() > MAX_HUNKS {
        None
    } else {
        Some(hunks)
    }
}

/// Matches `similar::from_lines`: LF, CRLF and lone CR are terminators, and
/// every terminator stays in its line. UTF-8 non-ASCII bytes are never split.
fn line_offsets(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut offsets = vec![0];
    for (index, byte) in bytes.iter().copied().enumerate() {
        if byte == b'\n' || (byte == b'\r' && bytes.get(index + 1) != Some(&b'\n')) {
            offsets.push(index + 1);
        }
    }
    if offsets.last().copied() != Some(text.len()) {
        offsets.push(text.len());
    }
    offsets
}

fn slice(text: &str, range: Range<BufferOffset>) -> &str {
    text.get(range.start.get()..range.end.get())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(base: &str, local: &str, remote: &str) -> String {
        match three_way_merge(base, local, remote) {
            MergeOutcome::Merged(result) => result,
            other => panic!("expected merge, got {other:?}"),
        }
    }

    #[test]
    fn all_one_sided_and_unchanged_cases_are_exact() {
        let base = "中文\r\n🙂\n尾";
        assert_eq!(three_way_merge(base, base, base), MergeOutcome::Unchanged);
        assert_eq!(merged(base, "local", base), "local");
        assert_eq!(merged(base, base, "remote"), "remote");
        assert_eq!(decide(base, base, base), SyncDecision::UpToDate);
        assert_eq!(decide(base, "local", base), SyncDecision::PushRequired);
        assert_eq!(decide(base, base, "remote"), SyncDecision::PullRequired);
        assert_eq!(decide(base, "same", "same"), SyncDecision::Converged);
    }

    #[test]
    fn disjoint_multiple_hunks_merge_without_newline_normalization() {
        let base = "zero\r\none\r\ntwo\r\nthree\r\nfour";
        let local = "ZERO\r\none\r\ntwo\r\nTHREE\r\nfour";
        let remote = "zero\r\nONE\r\ntwo\r\nthree\r\nFOUR";
        let result = merged(base, local, remote);
        assert_eq!(result, "ZERO\r\nONE\r\ntwo\r\nTHREE\r\nFOUR");
        assert!(!result.contains("zero\n"));
    }

    #[test]
    fn cjk_emoji_and_long_lines_preserve_utf8_boundaries() {
        let long = "界🙂".repeat(20_000);
        let base = format!("开始\r\n{long}\r\n结束");
        let local = base.replacen("开始", "本地", 1);
        let remote = base.replacen("结束", "远端🙂", 1);
        let result = merged(&base, &local, &remote);
        assert!(result.starts_with("本地\r\n"));
        assert!(result.ends_with("远端🙂"));
        assert!(result.contains(&long));
    }

    #[test]
    fn debug_is_body_safe_and_resource_limits_are_not_relink_errors() {
        let body = "private merged body 中文 🙂\r\n";
        for debug in [
            format!("{:?}", MergeOutcome::Merged(body.to_owned())),
            format!("{:?}", SyncDecision::MergeRequired(body.to_owned())),
        ] {
            assert!(!debug.contains("private merged body"), "{debug}");
            assert!(debug.contains("content_hash"), "{debug}");
        }
        let oversized = "x".repeat(MAX_CONTENT_BYTES + 1);
        assert!(matches!(
            decide(&oversized, "", ""),
            SyncDecision::ResourceLimit(_)
        ));
    }

    #[test]
    fn lone_cr_lines_use_the_same_tokenization_as_the_differ() {
        let base = "a\rb\nc\nd\n";
        let local = "A\rb\nc\nd\n";
        let remote = "a\rb\nC\nd\n";
        assert_eq!(merged(base, local, remote), "A\rb\nC\nd\n");
    }

    #[test]
    fn overlapping_changes_and_different_same_point_insertions_conflict() {
        for (base, local, remote) in [
            ("one\ntwo\n", "one\nTWO local\n", "one\nTWO remote\n"),
            ("ab", "aLOCALb", "aREMOTEb"),
            ("ab", "aXb", "aYb"),
        ] {
            assert!(
                matches!(
                    three_way_merge(base, local, remote),
                    MergeOutcome::Conflict(_)
                ),
                "{base:?} {local:?} {remote:?}"
            );
        }
    }

    #[test]
    fn identical_edits_are_deduplicated() {
        assert_eq!(merged("ab", "aXb", "aXb"), "aXb");
        assert_eq!(merged("one\ntwo", "ONE\ntwo", "ONE\ntwo"), "ONE\ntwo");
    }

    #[test]
    fn merge_result_is_idempotent_as_a_new_base() {
        let base = "a\nb\nc\n";
        let result = merged(base, "A\nb\nc\n", "a\nb\nC\n");
        assert_eq!(result, "A\nb\nC\n");
        assert_eq!(decide(&result, &result, &result), SyncDecision::UpToDate);
    }

    proptest::proptest! {
        #[test]
        fn disjoint_single_line_replacements_always_merge(
            lines in proptest::collection::vec(
                proptest::strategy::Strategy::prop_map(0_u8..8, |value| value),
                2..24,
            ),
            left_index in 0_usize..2,
            right_index in 0_usize..2,
        ) {
            proptest::prop_assume!(left_index != right_index);
            proptest::prop_assume!(left_index < lines.len() && right_index < lines.len());
            let make = |replacements: &[(usize, &str)]| {
                let mut text = String::new();
                for (index, value) in lines.iter().enumerate() {
                    if let Some((_, replacement)) = replacements.iter().find(|(at, _)| *at == index) {
                        text.push_str(replacement);
                    } else {
                        text.push_str(&format!("行{value}🙂"));
                    }
                    text.push_str(if index % 2 == 0 { "\r\n" } else { "\n" });
                }
                text
            };
            let base = make(&[]);
            let local = make(&[(left_index, "LOCAL界")]);
            let remote = make(&[(right_index, "REMOTE🙂")]);
            let result = three_way_merge(&base, &local, &remote);
            let MergeOutcome::Merged(result) = result else {
                proptest::prop_assert!(false, "unexpected {result:?}");
                return Ok(());
            };
            proptest::prop_assert!(result.contains("LOCAL界"));
            proptest::prop_assert!(result.contains("REMOTE🙂"));
        }
    }
}
