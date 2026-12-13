//! A generic persistent B-tree whose nodes cache a monoidal summary.
//!
//! [`SumTree`] stores a sequence of [`Item`]s. Every node caches the sum of its
//! items' [`Summary`] values, which makes it possible to seek in O(log N) by
//! any [`Dimension`] derived from the summary: byte offset, row, UTF-16 offset,
//! display offset, pixel height, item count, and so on.
//!
//! Nodes are immutable and shared through `Arc`, so cloning a tree is O(1) and
//! every operation copies only the O(log N) nodes on the path it touches.
//! Mutating one clone never affects another.
//!
//! The rope stores text chunks in a `SumTree`; `pica-editor` reuses it for the
//! display-map fold tree and the block-height tree.
//!
//! ```
//! use pica_buffer::Bias;
//! use pica_buffer::sum_tree::{Dimension, Item, SumTree, Summary};
//!
//! #[derive(Clone)]
//! struct Block(u32);
//!
//! #[derive(Clone, Default)]
//! struct Height(u32);
//!
//! impl Summary for Height {
//!     fn add_summary(&mut self, other: &Self) {
//!         self.0 += other.0;
//!     }
//! }
//!
//! impl Item for Block {
//!     type Summary = Height;
//!     fn summary(&self) -> Height {
//!         Height(self.0)
//!     }
//! }
//!
//! #[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
//! struct Y(u32);
//!
//! impl Dimension<Height> for Y {
//!     fn accumulate(&mut self, summary: &Height) {
//!         self.0 += summary.0;
//!     }
//! }
//!
//! let tree: SumTree<Block> = [10, 20, 30].into_iter().map(Block).collect();
//! let mut cursor = tree.cursor();
//! cursor.seek(&Y(15), Bias::Right);
//! assert_eq!(cursor.item().map(|block| block.0), Some(20));
//! assert_eq!(cursor.start().0, 10);
//! ```

mod cursor;
mod node;

use std::fmt;
use std::mem::size_of;
use std::ops::Range;
use std::sync::Arc;

pub use cursor::{Cursor, Iter};
use node::{Kind, Node};

use crate::Bias;

/// A monoid cached at every node of a [`SumTree`].
///
/// `add_summary` must be associative and `Default` must be its identity:
/// the summary of a sequence must not depend on how it is grouped into nodes.
pub trait Summary: Clone + Default {
    /// Appends `other`, which describes the items immediately after `self`.
    fn add_summary(&mut self, other: &Self);
}

/// An element stored in a [`SumTree`].
pub trait Item: Clone {
    /// The summary describing this item.
    type Summary: Summary;

    /// Computes this item's summary. It is called once when the item enters
    /// the tree and cached afterwards.
    fn summary(&self) -> Self::Summary;
}

/// A quantity derived from a [`Summary`] that can be used to seek.
///
/// Accumulating summaries one at a time must give the same value as
/// accumulating their sum: `d.accumulate(a); d.accumulate(b)` equals
/// `d.accumulate(&(a + b))`. Seeking additionally requires `Ord` and that the
/// dimension never decreases as summaries are accumulated.
///
/// Every summary type is a dimension of itself.
pub trait Dimension<S: Summary>: Clone + Default {
    /// Advances this value past the items described by `summary`.
    fn accumulate(&mut self, summary: &S);

    /// Returns the value of this dimension at the end of `summary`.
    #[must_use]
    fn from_summary(summary: &S) -> Self {
        let mut dimension = Self::default();
        dimension.accumulate(summary);
        dimension
    }
}

impl<S: Summary> Dimension<S> for S {
    fn accumulate(&mut self, summary: &S) {
        self.add_summary(summary);
    }
}

/// A persistent, copy-on-write sequence of items with cached summaries.
///
/// See the [module documentation](self) for an overview.
pub struct SumTree<T: Item> {
    root: Arc<Node<T>>,
}

impl<T: Item> SumTree<T> {
    pub(crate) fn same_root(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.root, &other.root)
    }

    /// Creates an empty tree.
    #[must_use]
    pub fn new() -> Self {
        Self {
            root: Arc::new(Node::empty_leaf()),
        }
    }

    /// Creates a tree holding a single item.
    #[must_use]
    pub fn from_item(item: T) -> Self {
        Self::from_iter([item])
    }

    /// Returns `true` when the tree holds no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.root.len() == 0
    }

    /// Returns the summary of all items. O(1).
    #[must_use]
    pub fn summary(&self) -> &T::Summary {
        &self.root.summary
    }

    /// Returns the value of dimension `D` at the end of the tree. O(1).
    #[must_use]
    pub fn extent<D: Dimension<T::Summary>>(&self) -> D {
        D::from_summary(self.summary())
    }

    /// Returns a cursor on the first item.
    #[must_use]
    pub fn cursor(&self) -> Cursor<'_, T> {
        Cursor::new(self)
    }

    /// Iterates over the items in order.
    #[must_use]
    pub fn iter(&self) -> Iter<'_, T> {
        Iter::new(self)
    }

    /// Heap bytes retained by this persistent tree, including Arc headers and
    /// Vec capacities but excluding any resources owned internally by `T`.
    /// Shared nodes are counted once.
    #[doc(hidden)]
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        fn visit<T: Item>(
            node: &Arc<Node<T>>,
            seen: &mut std::collections::HashSet<usize>,
        ) -> usize {
            if !seen.insert(Arc::as_ptr(node) as usize) {
                return 0;
            }
            let mut bytes = 2 * size_of::<usize>() + size_of::<Node<T>>();
            match &node.kind {
                Kind::Leaf { items, summaries } => {
                    bytes += items.capacity() * size_of::<T>();
                    bytes += summaries.capacity() * size_of::<T::Summary>();
                }
                Kind::Internal { children, .. } => {
                    bytes += children.capacity() * size_of::<Arc<Node<T>>>();
                    for child in children {
                        bytes += visit(child, seen);
                    }
                }
            }
            bytes
        }
        visit(&self.root, &mut std::collections::HashSet::new())
    }

    /// Returns the first item. O(log N).
    #[must_use]
    pub fn first(&self) -> Option<&T> {
        self.cursor().item()
    }

    /// Returns the last item. O(log N).
    #[must_use]
    pub fn last(&self) -> Option<&T> {
        let mut node: &Node<T> = &self.root;
        loop {
            match &node.kind {
                Kind::Leaf { items, .. } => return items.last(),
                Kind::Internal { children, .. } => node = children.last()?,
            }
        }
    }

    /// Appends one item. O(log N).
    pub fn push(&mut self, item: T) {
        self.append(Self::from_item(item));
    }

    /// Appends every item of `other`. O(log N) in the larger tree.
    pub fn append(&mut self, other: Self) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            *self = other;
            return;
        }
        self.root = node::build_root(node::concat(&self.root, &other.root));
    }

    /// Splits the tree at the cut where [`Cursor::seek`] with the same
    /// `target` and `bias` would stop: the first returned tree holds every
    /// item before that position, the second holds the item there and
    /// everything after it. O(log N); both halves share structure with
    /// `self`.
    ///
    /// With [`Bias::Right`] the left half receives every item whose end is at
    /// or before `target`; with [`Bias::Left`] only items ending strictly
    /// before `target`. An item straddling `target` always goes right.
    #[must_use]
    pub fn split<D>(&self, target: &D, bias: Bias) -> (Self, Self)
    where
        D: Dimension<T::Summary> + Ord,
    {
        let (left, right) = node::split(&self.root, D::default(), target, bias);
        (Self::from_half(left), Self::from_half(right))
    }

    /// Returns the items between the cuts at `range.start` and `range.end`
    /// (as defined by [`SumTree::split`] with `bias`). A range whose end lies
    /// before its start yields an empty tree. O(log N).
    #[must_use]
    pub fn slice<D>(&self, range: Range<D>, bias: Bias) -> Self
    where
        D: Dimension<T::Summary> + Ord,
    {
        if range.end < range.start {
            return Self::new();
        }
        // The head shares its origin with `self`, so `range.start` keeps its
        // meaning there; a generic `D` could not be rebased onto the tail.
        let (head, _) = self.split(&range.end, bias);
        let (_, middle) = head.split(&range.start, bias);
        middle
    }

    /// Replaces the items between the cuts at `range.start` and `range.end`
    /// (as defined by [`SumTree::split`] with `bias`) with `items`. A range
    /// whose end lies before its start removes nothing. O(log N + M) for M
    /// new items.
    pub fn splice<D, I>(&mut self, range: Range<D>, bias: Bias, items: I)
    where
        D: Dimension<T::Summary> + Ord,
        I: IntoIterator<Item = T>,
    {
        let (mut result, _) = self.split(&range.start, bias);
        let end = if range.end < range.start {
            &range.start
        } else {
            &range.end
        };
        let (_, tail) = self.split(end, bias);
        result.append(items.into_iter().collect());
        result.append(tail);
        *self = result;
    }

    fn from_half(half: Option<Arc<Node<T>>>) -> Self {
        half.map_or_else(Self::new, |root| Self { root })
    }
}

impl<T: Item> Clone for SumTree<T> {
    /// O(1): the clone shares every node with `self`.
    fn clone(&self) -> Self {
        Self {
            root: Arc::clone(&self.root),
        }
    }
}

impl<T: Item> Default for SumTree<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Item> FromIterator<T> for SumTree<T> {
    /// Builds a balanced tree in O(N).
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let items: Vec<T> = iter.into_iter().collect();
        Self {
            root: node::build_root(node::build_leaves(items)),
        }
    }
}

impl<T: Item> Extend<T> for SumTree<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        self.append(iter.into_iter().collect());
    }
}

impl<'a, T: Item> IntoIterator for &'a SumTree<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T: Item + fmt::Debug> fmt::Debug for SumTree<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

#[cfg(test)]
mod tests;

/// Walks the tree and checks the balance invariants listed in `node.rs`.
#[cfg(test)]
pub(crate) fn check_invariants<T: Item>(tree: &SumTree<T>) -> Result<(), String>
where
    T::Summary: PartialEq + fmt::Debug,
{
    fn walk<T: Item>(
        node: &Node<T>,
        is_root: bool,
        depth: usize,
        leaf_depth: &mut Option<usize>,
    ) -> Result<(), String>
    where
        T::Summary: PartialEq + fmt::Debug,
    {
        if node.len() > node::MAX_CHILDREN {
            return Err(format!("node with {} entries", node.len()));
        }
        if !is_root && node.len() < node::MIN_CHILDREN {
            return Err(format!("non-root node with {} entries", node.len()));
        }
        if is_root && node.height() > 0 && node.len() < 2 {
            return Err("internal root with a single child".into());
        }
        let expected = node::sum((0..node.len()).filter_map(|index| node.entry_summary(index)));
        if expected != node.summary {
            return Err(format!("stale summary {:?} != {expected:?}", node.summary));
        }
        match &node.kind {
            Kind::Leaf { items, summaries } => {
                for (item, summary) in items.iter().zip(summaries) {
                    if item.summary() != *summary {
                        return Err("stale item summary".into());
                    }
                }
                match leaf_depth {
                    Some(expected) if *expected != depth => {
                        Err(format!("leaf at depth {depth}, expected {expected}"))
                    }
                    _ => {
                        *leaf_depth = Some(depth);
                        Ok(())
                    }
                }
            }
            Kind::Internal { height, children } => {
                if children.is_empty() {
                    return Err("internal node without children".into());
                }
                for child in children {
                    if child.height() + 1 != *height {
                        return Err("child height mismatch".into());
                    }
                    walk(child, false, depth + 1, leaf_depth)?;
                }
                Ok(())
            }
        }
    }
    walk(&tree.root, true, 0, &mut None)
}
