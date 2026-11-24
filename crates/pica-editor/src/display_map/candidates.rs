//! Fold candidates: what the rules find in a block, independent of `reveal`.

use std::ops::Range;
use std::sync::Arc;

use pica_markdown::GreenNode;

use super::FoldKind;
use super::block::FoldList;
use super::reveal::RevealSet;

/// A range the rules would fold, with the range of the syntax node it
/// belongs to. All coordinates are relative to the block start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) range: Range<usize>,
    pub(super) kind: FoldKind,
    /// The node whose syntax this belongs to. A candidate without an owner
    /// is revealed only when a reveal range touches the candidate itself.
    pub(super) owner: Option<Range<usize>>,
}

/// Everything the next build may reuse about one top-level block.
///
/// Valid for as long as the block's green node is the same and the document's
/// reference epoch (checked by the owning map) has not changed: the
/// candidates are read from the syntax tree only.
#[derive(Debug)]
pub(super) struct BlockCache {
    pub(super) green: Arc<GreenNode>,
    pub(super) candidates: Vec<Candidate>,
    /// The folds when nothing in the block is revealed.
    pub(super) default_folds: Arc<FoldList>,
}

impl BlockCache {
    pub(super) fn new(green: Arc<GreenNode>, candidates: Vec<Candidate>) -> Self {
        let default_folds = Arc::new(merge(candidates.iter()));
        Self {
            green,
            candidates,
            default_folds,
        }
    }

    /// Returns the folds left after dropping every candidate that `reveal`
    /// touches; `base` is the block's absolute start.
    pub(super) fn folds_without_revealed(&self, base: usize, reveal: &RevealSet) -> FoldList {
        merge(self.candidates.iter().filter(|candidate| {
            let span = candidate.owner.as_ref().unwrap_or(&candidate.range);
            !reveal.touches(base + span.start, base + span.end)
        }))
    }
}

/// Merges candidates that touch and share an owner into single folds.
/// Owner-less candidates are never merged: each is revealed on its own.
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
