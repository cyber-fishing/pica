//! Top-level block positions without constructing or expanding red nodes.

use super::*;

impl SyntaxTree {
    /// Returns the byte range of the top-level block at `index`.
    #[must_use]
    pub fn top_level_range(&self, index: usize) -> Option<Range<BufferOffset>> {
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockIndex(index), Bias::Right);
        let len = cursor.item()?.child.text_len() as usize;
        let start = cursor.start().text_len as usize;
        Some(BufferOffset::new(start)..BufferOffset::new(start + len))
    }

    /// Returns the index of the top-level block containing `offset`; the end
    /// of the document belongs to the last block.
    #[must_use]
    pub fn top_level_index_at(&self, offset: BufferOffset) -> Option<usize> {
        if self.top_level_count() == 0 || offset.get() > self.green.text_len() as usize {
            return None;
        }
        if offset.get() == self.green.text_len() as usize {
            return self.top_level_count().checked_sub(1);
        }
        self.index_at(offset.get())
    }

    /// The syntax kind at `index`, without constructing a red node.
    #[must_use]
    pub fn top_level_kind(&self, index: usize) -> Option<SyntaxKind> {
        self.child(index).map(|node| node.kind())
    }

    /// Walks the top-level blocks from `index` in source order. A single cursor
    /// seek positions both the block and its absolute byte offset. Traversing
    /// the remaining blocks neither populates the expansion cache nor retains
    /// a red node for each paragraph.
    pub fn top_level_spans_from(
        &self,
        index: usize,
    ) -> impl Iterator<Item = (SyntaxKind, Range<BufferOffset>)> + '_ {
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockIndex(index), Bias::Right);
        std::iter::from_fn(move || {
            let child = &cursor.item()?.child;
            let start = BufferOffset::new(cursor.start().text_len as usize);
            let span = start..start + child.text_len() as usize;
            let kind = child.as_node()?.kind();
            cursor.next();
            Some((kind, span))
        })
    }
}
