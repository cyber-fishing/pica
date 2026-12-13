//! Recent edit ancestry for incremental consumers. Does not retain old trees.

use super::*;

impl SyntaxTree {
    /// Identifies this tree for [`changed_blocks_since`](Self::changed_blocks_since).
    #[must_use]
    pub fn id(&self) -> SyntaxId {
        self.id
    }

    /// The top-level blocks that differ between the tree `older` identifies
    /// and this one, composed from the reparses in between; `None` when
    /// `older` is not among this tree's recent ancestors. Blocks outside the
    /// returned ranges are the same green nodes. O(depth), independent of the
    /// document size.
    #[must_use]
    pub fn changed_blocks_since(&self, older: SyntaxId) -> Option<BlockChange> {
        if self.id == older {
            return Some(BlockChange {
                old: 0..0,
                new: 0..0,
            });
        }
        let mut composed: Option<BlockChange> = None;
        for step in self.lineage.iter() {
            let change = match &composed {
                Some(later) => step.change.then(later),
                None => step.change.clone(),
            };
            if step.from == older {
                return Some(change);
            }
            composed = Some(change);
        }
        None
    }

    /// Returns the byte hull of all edits since the recent ancestor
    /// identified by `older`. Unchanged bytes before and after the hull
    /// are identical even if the containing block was reparsed.
    ///
    /// Returns `None` when a full parse interrupted the lineage, the id
    /// belongs to a different branch, or the edits aged out.
    #[must_use]
    pub fn changed_bytes_since(&self, older: SyntaxId) -> Option<InputEdit> {
        if self.id == older {
            return Some(InputEdit {
                start: BufferOffset::ZERO,
                old_end: BufferOffset::ZERO,
                new_end: BufferOffset::ZERO,
            });
        }
        let mut composed = None;
        for step in self.lineage.iter() {
            let edit = step.edit?;
            let hull = composed.map_or(edit, |later| edit.then(later));
            if step.from == older {
                return Some(hull);
            }
            composed = Some(hull);
        }
        None
    }
}
