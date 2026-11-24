//! Positioned, bidirectional traversal of a [`SumTree`].

use super::node::{Kind, Node, reaches, sum};
use super::{Dimension, Item, SumTree, Summary};
use crate::Bias;

/// One level of the root-to-leaf path a cursor is on.
struct Frame<'a, T: Item> {
    node: &'a Node<T>,
    /// The entry (child or item) of `node` the path goes through.
    index: usize,
    /// The summary of every item before `node`.
    start: T::Summary,
}

/// A position between or on the items of a [`SumTree`].
///
/// The cursor is either on an item (`item()` is `Some`) or past the end. It
/// tracks the summary of every item before the current one, so the value of
/// any [`Dimension`] at the current position is available through
/// [`Cursor::start`] without a second traversal.
pub struct Cursor<'a, T: Item> {
    root: &'a Node<T>,
    /// The path from the root to the current leaf. Empty when past the end.
    stack: Vec<Frame<'a, T>>,
    /// The summary of every item before the current one.
    position: T::Summary,
}

impl<'a, T: Item> Cursor<'a, T> {
    /// Creates a cursor on the first item of `tree`.
    pub(super) fn new(tree: &'a SumTree<T>) -> Self {
        let mut cursor = Self {
            root: &tree.root,
            stack: Vec::new(),
            position: T::Summary::default(),
        };
        cursor.descend_first(cursor.root);
        cursor
    }

    /// Returns the current item, or `None` past the end.
    #[must_use]
    pub fn item(&self) -> Option<&'a T> {
        let frame = self.stack.last()?;
        match &frame.node.kind {
            Kind::Leaf { items, .. } => items.get(frame.index),
            Kind::Internal { .. } => None,
        }
    }

    /// Returns the summary of the current item, or `None` past the end.
    #[must_use]
    pub fn item_summary(&self) -> Option<&'a T::Summary> {
        let frame = self.stack.last()?;
        match &frame.node.kind {
            Kind::Leaf { summaries, .. } => summaries.get(frame.index),
            Kind::Internal { .. } => None,
        }
    }

    /// Returns the summary of every item before the current one. Past the
    /// end this is the summary of the whole tree.
    #[must_use]
    pub fn start(&self) -> &T::Summary {
        &self.position
    }

    /// Returns the summary of every item up to and including the current one.
    #[must_use]
    pub fn end(&self) -> T::Summary {
        let mut end = self.position.clone();
        if let Some(summary) = self.item_summary() {
            end.add_summary(summary);
        }
        end
    }

    /// Moves to the first item whose end reaches `target`.
    ///
    /// With [`Bias::Right`] the cursor stops on the first item whose end is
    /// strictly greater than `target` (the item *containing* `target`, past
    /// any items ending exactly at it). With [`Bias::Left`] it stops on the
    /// first item whose end is greater than or equal to `target`. When no
    /// item qualifies the cursor moves past the end. Runs in O(log N).
    pub fn seek<D>(&mut self, target: &D, bias: Bias)
    where
        D: Dimension<T::Summary> + Ord,
    {
        self.stack.clear();
        self.position = T::Summary::default();
        let mut dimension = D::default();
        let mut node = self.root;
        loop {
            let frame_start = self.position.clone();
            let mut found = None;
            for index in 0..node.len() {
                let Some(summary) = node.entry_summary(index) else {
                    break;
                };
                let mut end = dimension.clone();
                end.accumulate(summary);
                if reaches(&end, target, bias) {
                    found = Some(index);
                    break;
                }
                dimension = end;
                self.position.add_summary(summary);
            }
            let Some(index) = found else {
                self.move_past_end();
                return;
            };
            self.stack.push(Frame {
                node,
                index,
                start: frame_start,
            });
            match &node.kind {
                Kind::Leaf { .. } => return,
                Kind::Internal { children, .. } => match children.get(index) {
                    Some(child) => node = child,
                    None => {
                        self.move_past_end();
                        return;
                    }
                },
            }
        }
    }

    /// Advances to the next item (or past the end). Does nothing when already
    /// past the end.
    pub fn next(&mut self) {
        let Some(leaf) = self.stack.last_mut() else {
            return;
        };
        if let Some(summary) = leaf.node.entry_summary(leaf.index) {
            self.position.add_summary(summary);
        }
        leaf.index += 1;
        if leaf.index < leaf.node.len() {
            return;
        }
        self.stack.pop();
        while let Some(frame) = self.stack.last_mut() {
            frame.index += 1;
            let node: &'a Node<T> = frame.node;
            if let Kind::Internal { children, .. } = &node.kind
                && let Some(child) = children.get(frame.index)
            {
                self.descend_first(child);
                return;
            }
            self.stack.pop();
        }
    }

    /// Moves to the previous item. From past the end it moves to the last
    /// item. Returns `false`, leaving the cursor unchanged, when it is on the
    /// first item or the tree is empty.
    pub fn prev(&mut self) -> bool {
        if self.stack.is_empty() {
            if self.root.len() == 0 {
                return false;
            }
            self.descend_last(self.root, T::Summary::default());
            return true;
        }
        let Some(level) = self.stack.iter().rposition(|frame| frame.index > 0) else {
            return false;
        };
        self.stack.truncate(level + 1);
        let Some(frame) = self.stack.last_mut() else {
            return false;
        };
        frame.index -= 1;
        let node: &'a Node<T> = frame.node;
        let index = frame.index;
        let mut entry_start = frame.start.clone();
        entry_start.add_summary(&prefix_sum(node, index));
        match &node.kind {
            Kind::Leaf { .. } => self.position = entry_start,
            Kind::Internal { children, .. } => {
                if let Some(child) = children.get(index) {
                    self.descend_last(child, entry_start);
                }
            }
        }
        true
    }

    /// Pushes the leftmost path below `node`; the position must already be
    /// the summary before `node`.
    fn descend_first(&mut self, mut node: &'a Node<T>) {
        loop {
            if node.len() == 0 {
                // Only an empty tree's root has no entries.
                self.stack.clear();
                return;
            }
            self.stack.push(Frame {
                node,
                index: 0,
                start: self.position.clone(),
            });
            match &node.kind {
                Kind::Leaf { .. } => return,
                Kind::Internal { children, .. } => match children.first() {
                    Some(child) => node = child,
                    None => return,
                },
            }
        }
    }

    /// Pushes the rightmost path below `node`, which starts at `start`.
    fn descend_last(&mut self, mut node: &'a Node<T>, mut start: T::Summary) {
        loop {
            let Some(index) = node.len().checked_sub(1) else {
                self.move_past_end();
                return;
            };
            let mut entry_start = start.clone();
            entry_start.add_summary(&prefix_sum(node, index));
            self.stack.push(Frame { node, index, start });
            match &node.kind {
                Kind::Leaf { .. } => {
                    self.position = entry_start;
                    return;
                }
                Kind::Internal { children, .. } => match children.get(index) {
                    Some(child) => {
                        node = child;
                        start = entry_start;
                    }
                    None => return,
                },
            }
        }
    }

    fn move_past_end(&mut self) {
        self.stack.clear();
        self.position = self.root.summary.clone();
    }
}

/// Sums the first `count` entries of `node`.
fn prefix_sum<T: Item>(node: &Node<T>, count: usize) -> T::Summary {
    sum((0..count).filter_map(|index| node.entry_summary(index)))
}

/// An iterator over the items of a [`SumTree`] in order.
pub struct Iter<'a, T: Item> {
    cursor: Cursor<'a, T>,
}

impl<'a, T: Item> Iter<'a, T> {
    pub(super) fn new(tree: &'a SumTree<T>) -> Self {
        Self {
            cursor: Cursor::new(tree),
        }
    }
}

impl<'a, T: Item> Iterator for Iter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        let item = self.cursor.item()?;
        self.cursor.next();
        Some(item)
    }
}
