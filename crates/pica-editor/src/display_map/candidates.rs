//! Fold candidates: what the rules find in a block, independent of `reveal`.

use std::ops::Range;
use std::sync::Arc;

use super::FoldKind;
use super::block::FoldList;
use super::reveal::RevealSet;
use pica_markdown::ReferenceSnapshot;

/// A range the rules would fold, with the range of the syntax node it
/// belongs to. All coordinates are relative to the block start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) range: Range<usize>,
    pub(super) kind: FoldKind,
    /// The node whose syntax this belongs to; a reveal range touching it
    /// drops the candidate. A candidate without an owner is a container
    /// marker (quote, list, task or continuation prefix): it is never
    /// revealed, the canvas draws those from structure.
    pub(super) owner: Option<Range<usize>>,
}

/// Everything the next build may reuse about one top-level block.
///
/// Valid for as long as the block's green node is the same (the owning map
/// only keeps it for untouched blocks) and every exact reference snapshot
/// still matches. Unrelated definition edits do not invalidate this block.
#[derive(Debug)]
pub(super) struct BlockCache {
    pub(super) candidates: Vec<Candidate>,
    /// The folds when nothing in the block is revealed.
    pub(super) default_folds: Arc<FoldList>,
    /// One exact snapshot per resolved inline node in this block.
    pub(super) references: Vec<ReferenceSnapshot>,
}

impl BlockCache {
    pub(super) fn new(candidates: Vec<Candidate>, references: Vec<ReferenceSnapshot>) -> Self {
        let default_folds = Arc::new(merge(candidates.iter()));
        Self {
            candidates,
            default_folds,
            references,
        }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + self.candidates.capacity() * size_of::<Candidate>()
            + self.default_folds.retained_bytes()
            + self.references.capacity() * size_of::<ReferenceSnapshot>()
            + self
                .references
                .iter()
                .map(ReferenceSnapshot::retained_bytes)
                .sum::<usize>()
    }

    /// Returns the folds left after dropping every candidate whose owner
    /// `reveal` activates; `base` is the block's absolute start. Owner-less
    /// container markers always stay.
    pub(super) fn folds_without_revealed(&self, base: usize, reveal: &RevealSet) -> FoldList {
        merge(self.candidates.iter().filter(|candidate| {
            candidate.owner.as_ref().is_none_or(|span| {
                let start = base + span.start;
                let end = base + span.end;
                let revealed = match candidate.kind {
                    FoldKind::InlineDelimiter | FoldKind::LinkTarget | FoldKind::Escape => {
                        reveal.touches_inline(start, end)
                    }
                    FoldKind::BlockMarker | FoldKind::CodeFence => reveal.touches_block(start, end),
                };
                !revealed
            })
        }))
    }
}

/// Merges candidates that touch and share an owner into single folds.
/// Owner-less candidates are never merged: each marker folds on its own.
fn merge<'a>(candidates: impl Iterator<Item = &'a Candidate>) -> FoldList {
    let mut merged: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        match merged.last_mut() {
            Some(last)
                if last.owner.is_some()
                    && last.owner == candidate.owner
                    && last.range.end == candidate.range.start =>
            {
                last.range.end = candidate.range.end;
            }
            _ => merged.push(candidate.clone()),
        }
    }
    FoldList::new(
        merged
            .into_iter()
            .map(|candidate| (candidate.range, 0, candidate.kind)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(range: Range<usize>, owner: Option<Range<usize>>) -> Candidate {
        Candidate {
            range,
            kind: FoldKind::InlineDelimiter,
            owner,
        }
    }

    #[test]
    fn same_owner_neighbours_merge_but_ownerless_do_not() {
        let list = merge(
            [
                candidate(0..1, Some(0..5)),
                candidate(1..2, Some(0..5)),
                candidate(2..3, Some(2..4)),
                candidate(3..4, None),
                candidate(4..5, None),
            ]
            .iter(),
        );
        let ranges: Vec<_> = (0..list.len())
            .filter_map(|i| list.get(i).map(|f| f.start..f.end))
            .collect();
        assert_eq!(ranges, vec![0..2, 2..3, 3..4, 4..5]);
    }
}
