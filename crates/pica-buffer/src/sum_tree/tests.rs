//! Unit and property tests for [`SumTree`] with a non-text summary.

use proptest::prelude::*;

use super::*;

/// A block of some height, standing in for e.g. a rendered layout block.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Block(u32);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Stats {
    count: usize,
    height: u64,
    max: u32,
}

impl Summary for Stats {
    fn add_summary(&mut self, other: &Self) {
        self.count += other.count;
        self.height += other.height;
        self.max = self.max.max(other.max);
    }
}

impl Item for Block {
    type Summary = Stats;

    fn summary(&self) -> Stats {
        Stats {
            count: 1,
            height: u64::from(self.0),
            max: self.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Count(usize);

impl Dimension<Stats> for Count {
    fn accumulate(&mut self, summary: &Stats) {
        self.0 += summary.count;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Height(u64);

impl Dimension<Stats> for Height {
    fn accumulate(&mut self, summary: &Stats) {
        self.0 += summary.height;
    }
}

fn tree_of(values: &[u32]) -> SumTree<Block> {
    values.iter().copied().map(Block).collect()
}

fn values(tree: &SumTree<Block>) -> Vec<u32> {
    tree.iter().map(|block| block.0).collect()
}

fn model_summary(values: &[u32]) -> Stats {
    Stats {
        count: values.len(),
        height: values.iter().copied().map(u64::from).sum(),
        max: values.iter().copied().max().unwrap_or(0),
    }
}

fn assert_valid(tree: &SumTree<Block>, expected: &[u32]) {
    check_invariants(tree).unwrap();
    assert_eq!(values(tree), expected);
    assert_eq!(*tree.summary(), model_summary(expected));
    assert_eq!(tree.is_empty(), expected.is_empty());
    assert_eq!(tree.first().map(|block| block.0), expected.first().copied());
    assert_eq!(tree.last().map(|block| block.0), expected.last().copied());
}

/// Reference implementation of the seek rule: index of the first item whose
/// end reaches `target` in the height dimension.
fn model_seek(values: &[u32], target: u64, bias: Bias) -> usize {
    let mut end = 0;
    for (index, value) in values.iter().enumerate() {
        end += u64::from(*value);
        let reached = match bias {
            Bias::Left => end >= target,
            Bias::Right => end > target,
        };
        if reached {
            return index;
        }
    }
    values.len()
}

#[test]
fn empty_tree_behaves() {
    let tree = SumTree::<Block>::new();
    assert_valid(&tree, &[]);
    let mut cursor = tree.cursor();
    assert!(cursor.item().is_none());
    assert!(!cursor.prev());
    cursor.seek(&Count(3), Bias::Left);
    assert!(cursor.item().is_none());
    let (left, right) = tree.split(&Count(0), Bias::Left);
    assert!(left.is_empty() && right.is_empty());
}

#[test]
fn clone_is_isolated() {
    let original = tree_of(&(0..100).collect::<Vec<_>>());
    let mut copy = original.clone();
    copy.splice(Count(10)..Count(90), Bias::Left, [Block(7)]);
    copy.push(Block(1));
    assert_eq!(values(&original), (0..100).collect::<Vec<_>>());
    assert_eq!(copy.summary().count, 22);
}

#[test]
fn cursor_walks_both_ways_and_tracks_start() {
    let source: Vec<u32> = (1..=50).collect();
    let tree = tree_of(&source);
    let mut cursor = tree.cursor();
    let mut seen = Vec::new();
    while let Some(block) = cursor.item() {
        assert_eq!(cursor.start().count, seen.len());
        seen.push(block.0);
        cursor.next();
    }
    assert_eq!(seen, source);
    assert_eq!(*cursor.start(), *tree.summary());
    let mut backwards = Vec::new();
    while cursor.prev() {
        let block = cursor.item().unwrap();
        assert_eq!(Count::from_summary(cursor.start()).0, block.0 as usize - 1);
        assert_eq!(cursor.end().count, block.0 as usize);
        backwards.push(block.0);
    }
    backwards.reverse();
    assert_eq!(backwards, source);
}

fn values_strategy() -> impl Strategy<Value = Vec<u32>> {
    prop::collection::vec(0u32..6, 0..120)
}

#[derive(Clone, Debug)]
enum Op {
    Push(u32),
    Append(Vec<u32>),
    Splice(usize, usize, Vec<u32>),
    SplitKeepLeft(u64, Bias),
    SplitKeepRight(u64, Bias),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    let bias = prop_oneof![Just(Bias::Left), Just(Bias::Right)];
    prop_oneof![
        (0u32..6).prop_map(Op::Push),
        values_strategy().prop_map(Op::Append),
        (
            0usize..150,
            0usize..150,
            prop::collection::vec(0u32..6, 0..30)
        )
            .prop_map(|(a, b, items)| Op::Splice(a, b, items)),
        (0u64..400, bias.clone()).prop_map(|(at, bias)| Op::SplitKeepLeft(at, bias)),
        (0u64..400, bias).prop_map(|(at, bias)| Op::SplitKeepRight(at, bias)),
    ]
}

proptest! {
    #[test]
    fn building_matches_the_model(source in values_strategy()) {
        let tree = tree_of(&source);
        assert_valid(&tree, &source);

        let mut pushed = SumTree::new();
        for value in &source {
            pushed.push(Block(*value));
            check_invariants(&pushed).unwrap();
        }
        assert_valid(&pushed, &source);
    }

    #[test]
    fn seek_matches_the_model(source in values_strategy(), target in 0u64..400) {
        let tree = tree_of(&source);
        for bias in [Bias::Left, Bias::Right] {
            let index = model_seek(&source, target, bias);
            let mut cursor = tree.cursor();
            cursor.seek(&Height(target), bias);
            prop_assert_eq!(cursor.item().map(|block| block.0), source.get(index).copied());
            prop_assert_eq!(cursor.start().clone(), model_summary(&source[..index]));

            let (left, right) = tree.split(&Height(target), bias);
            assert_valid(&left, &source[..index]);
            assert_valid(&right, &source[index..]);
        }
    }

    #[test]
    fn slice_matches_the_model(source in values_strategy(), a in 0usize..130, b in 0usize..130) {
        let tree = tree_of(&source);
        let sliced = tree.slice(Count(a)..Count(b), Bias::Right);
        let start = a.min(source.len());
        let end = b.min(source.len());
        let expected = if start <= end { &source[start..end] } else { &[][..] };
        assert_valid(&sliced, expected);
    }

    #[test]
    fn random_operations_match_the_model(
        source in values_strategy(),
        ops in prop::collection::vec(op_strategy(), 1..25),
    ) {
        let mut tree = tree_of(&source);
        let mut model = source;
        for op in ops {
            match op {
                Op::Push(value) => {
                    tree.push(Block(value));
                    model.push(value);
                }
                Op::Append(values) => {
                    tree.append(tree_of(&values));
                    model.extend(values);
                }
                Op::Splice(a, b, items) => {
                    let start = a.min(model.len());
                    let end = b.min(model.len()).max(start);
                    tree.splice(Count(a)..Count(b), Bias::Right, items.iter().copied().map(Block));
                    model.splice(start..end, items);
                }
                Op::SplitKeepLeft(at, bias) => {
                    tree = tree.split(&Height(at), bias).0;
                    model.truncate(model_seek(&model, at, bias));
                }
                Op::SplitKeepRight(at, bias) => {
                    tree = tree.split(&Height(at), bias).1;
                    model.drain(..model_seek(&model, at, bias));
                }
            }
            assert_valid(&tree, &model);
        }
    }

    #[test]
    fn concatenating_trees_of_different_heights_stays_balanced(
        left in prop::collection::vec(0u32..6, 0..400),
        right in prop::collection::vec(0u32..6, 0..400),
    ) {
        let mut tree = tree_of(&left);
        tree.append(tree_of(&right));
        let mut expected = left;
        expected.extend(right);
        assert_valid(&tree, &expected);
    }
}
