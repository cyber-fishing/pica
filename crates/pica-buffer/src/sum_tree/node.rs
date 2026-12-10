//! B-tree nodes and the structural algorithms (build, concatenate, split).
//!
//! Every node is immutable once built and shared through `Arc`; operations
//! copy only the O(log N) nodes on the path they touch.
//!
//! Balance invariants (checked by the unit tests):
//! - all leaves sit at the same depth;
//! - every node holds at most [`MAX_CHILDREN`] entries;
//! - every non-root node holds at least [`MIN_CHILDREN`] entries;
//! - an internal root has at least two children, and only an empty tree's
//!   root leaf has zero items.
//!
//! A tree satisfying these is called *valid*. [`concat`] and [`split`] map
//! valid trees to valid trees, which is what keeps every operation O(log N).

use std::sync::Arc;

use super::{Dimension, Item, Summary};
use crate::Bias;

/// Minimum number of entries in a non-root node. Unit tests use a tiny base
/// so that small inputs already build deep trees.
#[cfg(not(test))]
pub(super) const MIN_CHILDREN: usize = 12;
#[cfg(test)]
pub(super) const MIN_CHILDREN: usize = 2;

/// Maximum number of entries in any node.
pub(super) const MAX_CHILDREN: usize = MIN_CHILDREN * 2;

pub(super) struct Node<T: Item> {
    pub(super) summary: T::Summary,
    pub(super) kind: Kind<T>,
}

pub(super) enum Kind<T: Item> {
    Leaf {
        items: Vec<T>,
        summaries: Vec<T::Summary>,
    },
    Internal {
        height: usize,
        children: Vec<Arc<Node<T>>>,
    },
}

impl<T: Item> Node<T> {
    pub(super) fn empty_leaf() -> Self {
        Self {
            summary: T::Summary::default(),
            kind: Kind::Leaf {
                items: Vec::new(),
                summaries: Vec::new(),
            },
        }
    }

    fn leaf(items: Vec<T>, summaries: Vec<T::Summary>) -> Self {
        Self {
            summary: sum(summaries.iter()),
            kind: Kind::Leaf { items, summaries },
        }
    }

    fn internal(height: usize, children: Vec<Arc<Self>>) -> Self {
        Self {
            summary: sum(children.iter().map(|child| &child.summary)),
            kind: Kind::Internal { height, children },
        }
    }

    pub(super) fn height(&self) -> usize {
        match &self.kind {
            Kind::Leaf { .. } => 0,
            Kind::Internal { height, .. } => *height,
        }
    }

    /// Number of items (leaf) or children (internal).
    pub(super) fn len(&self) -> usize {
        match &self.kind {
            Kind::Leaf { items, .. } => items.len(),
            Kind::Internal { children, .. } => children.len(),
        }
    }

    /// Returns the summary of entry `index` (item or child).
    pub(super) fn entry_summary(&self, index: usize) -> Option<&T::Summary> {
        match &self.kind {
            Kind::Leaf { summaries, .. } => summaries.get(index),
            Kind::Internal { children, .. } => children.get(index).map(|child| &child.summary),
        }
    }
}

/// Sums a sequence of summaries.
pub(super) fn sum<'a, S: Summary + 'a>(summaries: impl Iterator<Item = &'a S>) -> S {
    let mut total = S::default();
    for summary in summaries {
        total.add_summary(summary);
    }
    total
}

/// Returns `true` when a position that ends at `end` is where a seek for
/// `target` with `bias` stops.
pub(super) fn reaches<D: Ord>(end: &D, target: &D, bias: Bias) -> bool {
    match bias {
        Bias::Left => end >= target,
        Bias::Right => end > target,
    }
}

/// Splits `entries` into the fewest groups of at most [`MAX_CHILDREN`],
/// sized as evenly as possible. When more than one group is needed every
/// group holds at least [`MIN_CHILDREN`] entries.
fn balanced_groups<E>(entries: Vec<E>) -> Vec<Vec<E>> {
    let total = entries.len();
    let group_count = total.div_ceil(MAX_CHILDREN).max(1);
    let base = total / group_count;
    let extra = total % group_count;
    let mut groups = Vec::with_capacity(group_count);
    let mut iter = entries.into_iter();
    for index in 0..group_count {
        let size = base + usize::from(index < extra);
        groups.push(iter.by_ref().take(size).collect());
    }
    groups
}

/// Builds the leaves for a run of items.
pub(super) fn build_leaves<T: Item>(items: Vec<T>) -> Vec<Arc<Node<T>>> {
    if items.is_empty() {
        return Vec::new();
    }
    balanced_groups(items)
        .into_iter()
        .map(|group| {
            let summaries = group.iter().map(Item::summary).collect();
            Arc::new(Node::leaf(group, summaries))
        })
        .collect()
}

/// Builds the smallest balanced tree above `nodes`, which all share one height.
pub(super) fn build_root<T: Item>(mut nodes: Vec<Arc<Node<T>>>) -> Arc<Node<T>> {
    loop {
        match nodes.len() {
            0 => return Arc::new(Node::empty_leaf()),
            1 => {
                if let Some(root) = nodes.pop() {
                    return root;
                }
            }
            _ => {
                let height = nodes.first().map_or(0, |node| node.height()) + 1;
                nodes = balanced_groups(nodes)
                    .into_iter()
                    .map(|group| Arc::new(Node::internal(height, group)))
                    .collect();
            }
        }
    }
}

/// Re-groups the merged entries of two same-height siblings into one or two
/// nodes. Returns `None` if the nodes are not of the same kind.
fn regroup<T: Item>(left: &Node<T>, right: &Node<T>) -> Option<Vec<Arc<Node<T>>>> {
    match (&left.kind, &right.kind) {
        (
            Kind::Leaf {
                items: left_items,
                summaries: left_summaries,
            },
            Kind::Leaf {
                items: right_items,
                summaries: right_summaries,
            },
        ) => {
            let entries: Vec<(T, T::Summary)> = left_items
                .iter()
                .cloned()
                .zip(left_summaries.iter().cloned())
                .chain(
                    right_items
                        .iter()
                        .cloned()
                        .zip(right_summaries.iter().cloned()),
                )
                .collect();
            Some(
                balanced_groups(entries)
                    .into_iter()
                    .map(|group| {
                        let (items, summaries) = group.into_iter().unzip();
                        Arc::new(Node::leaf(items, summaries))
                    })
                    .collect(),
            )
        }
        (
            Kind::Internal {
                children: left_children,
                ..
            },
            Kind::Internal {
                children: right_children,
                ..
            },
        ) => {
            let children: Vec<_> = left_children
                .iter()
                .chain(right_children.iter())
                .cloned()
                .collect();
            Some(group_children(left.height(), children))
        }
        _ => None,
    }
}

fn group_children<T: Item>(height: usize, children: Vec<Arc<Node<T>>>) -> Vec<Arc<Node<T>>> {
    balanced_groups(children)
        .into_iter()
        .map(|group| Arc::new(Node::internal(height, group)))
        .collect()
}

/// Joins two sibling nodes of the same height. Siblings that are both at
/// least half full are kept as they are; otherwise their entries are merged
/// so that no underfull node survives the join.
fn join_siblings<T: Item>(left: &Arc<Node<T>>, right: &Arc<Node<T>>) -> Vec<Arc<Node<T>>> {
    if left.len() >= MIN_CHILDREN && right.len() >= MIN_CHILDREN {
        return vec![Arc::clone(left), Arc::clone(right)];
    }
    // Callers only pair nodes of equal height, so `regroup` never sees a leaf
    // next to an internal node; keeping both untouched is a lossless fallback.
    regroup(left, right).unwrap_or_else(|| vec![Arc::clone(left), Arc::clone(right)])
}

/// Concatenates two non-empty valid trees. Returns one or two nodes whose
/// height is the larger of the two input heights.
///
/// When two nodes are returned both hold at least [`MIN_CHILDREN`] entries,
/// so [`build_root`] can put them under a new root; a single returned node
/// holds at least two entries or is a leaf, so it is a valid root. When one
/// input is a valid non-root node, every returned node holds at least
/// [`MIN_CHILDREN`] entries, which is the property the recursion relies on.
pub(super) fn concat<T: Item>(left: &Arc<Node<T>>, right: &Arc<Node<T>>) -> Vec<Arc<Node<T>>> {
    let (left_height, right_height) = (left.height(), right.height());
    if left_height > right_height {
        if let Kind::Internal { children, .. } = &left.kind
            && let Some((last, init)) = children.split_last()
        {
            let mut merged = init.to_vec();
            merged.extend(concat(last, right));
            return group_children(left_height, merged);
        }
    } else if right_height > left_height
        && let Kind::Internal { children, .. } = &right.kind
        && let Some((first, rest)) = children.split_first()
    {
        let mut merged = concat(left, first);
        merged.extend(rest.iter().cloned());
        return group_children(right_height, merged);
    }
    join_siblings(left, right)
}

/// The two halves produced by splitting a tree. `None` means "no items".
pub(super) type SplitHalves<T> = (Option<Arc<Node<T>>>, Option<Arc<Node<T>>>);

/// Splits the valid tree rooted at `node` at the cut where a seek for
/// `target` with `bias` stops. `position` is the dimension value before
/// `node`.
///
/// The split is join-based: at every level the untouched siblings on each
/// side of the cut are re-attached to the recursively split child with
/// [`concat`]. Because `concat` turns any two valid trees into a valid tree,
/// both halves satisfy every balance invariant listed at the top of this
/// file. The heights of the trees joined on one side form a telescoping
/// sequence, so the whole split costs O(log N) node copies.
pub(super) fn split<T: Item, D: Dimension<T::Summary> + Ord>(
    node: &Arc<Node<T>>,
    mut position: D,
    target: &D,
    bias: Bias,
) -> SplitHalves<T> {
    match &node.kind {
        Kind::Leaf { items, summaries } => {
            let mut cut = items.len();
            for (index, summary) in summaries.iter().enumerate() {
                position.accumulate(summary);
                if reaches(&position, target, bias) {
                    cut = index;
                    break;
                }
            }
            if cut == 0 {
                return (None, Some(Arc::clone(node)));
            }
            if cut == items.len() {
                return (Some(Arc::clone(node)), None);
            }
            let (left_items, right_items) = items.split_at(cut);
            let (left_summaries, right_summaries) = summaries.split_at(cut);
            (
                Some(Arc::new(Node::leaf(
                    left_items.to_vec(),
                    left_summaries.to_vec(),
                ))),
                Some(Arc::new(Node::leaf(
                    right_items.to_vec(),
                    right_summaries.to_vec(),
                ))),
            )
        }
        Kind::Internal { height, children } => {
            let mut cut = None;
            for (index, child) in children.iter().enumerate() {
                let mut end = position.clone();
                end.accumulate(&child.summary);
                if reaches(&end, target, bias) {
                    cut = Some(index);
                    break;
                }
                position = end;
            }
            let Some((before, cut_child, after)) = cut.and_then(|cut| {
                let (before, from_cut) = children.split_at(cut);
                from_cut
                    .split_first()
                    .map(|(cut_child, after)| (before, cut_child, after))
            }) else {
                return (Some(Arc::clone(node)), None);
            };
            let (child_left, child_right) = split(cut_child, position, target, bias);
            if before.is_empty() && child_left.is_none() {
                return (None, Some(Arc::clone(node)));
            }
            if after.is_empty() && child_right.is_none() {
                return (Some(Arc::clone(node)), None);
            }
            (
                join(subtree(*height, before), child_left),
                join(child_right, subtree(*height, after)),
            )
        }
    }
}

/// Wraps a run of sibling subtrees as one valid tree of `height`. Each
/// sibling is a valid non-root node, so a single sibling is itself a valid
/// tree and two or more form a valid root.
fn subtree<T: Item>(height: usize, children: &[Arc<Node<T>>]) -> Option<Arc<Node<T>>> {
    match children {
        [] => None,
        [only] => Some(Arc::clone(only)),
        _ => Some(Arc::new(Node::internal(height, children.to_vec()))),
    }
}

/// Concatenates two optional valid trees into one valid tree.
fn join<T: Item>(left: Option<Arc<Node<T>>>, right: Option<Arc<Node<T>>>) -> Option<Arc<Node<T>>> {
    match (left, right) {
        (None, tree) | (tree, None) => tree,
        (Some(left), Some(right)) => Some(build_root(concat(&left, &right))),
    }
}
