//! An incrementally spliced display map behaves exactly like a fresh one, and
//! shares the blocks an edit did not touch.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod display_map_common;

use std::sync::Arc;

use display_map_common::{assert_same_behaviour, offsets};
use pica_buffer::{BufferOffset, InputEdit, Rope};
use pica_editor::{DisplayMap, ProjectionPolicy};
use pica_markdown::{DialectFlags, SyntaxTree};
use proptest::prelude::*;

/// Fragments that hit blocks, inline syntax, reference definitions, CRLF, CJK
/// and emoji.
const FRAGMENTS: &[&str] = &[
    "# ",
    "> ",
    "- ",
    "1. ",
    "[ ] ",
    "**",
    "*",
    "`",
    "```\n",
    "$$\n",
    "[",
    "]",
    "](/u)",
    "][a]",
    "[a]",
    "[a]: /u\n",
    "[b]: /v \"t\"\n",
    "[^1]: n\n",
    "\n",
    "\r\n",
    "\n\n",
    "\r",
    "标题",
    "中文**粗**",
    "🙂",
    "👨‍👩‍👧 x",
    "word ",
    "| a | b |\n| - | - |\n",
];

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(FRAGMENTS), 1..40).prop_map(|parts| parts.concat())
}

#[derive(Clone, Debug)]
struct Step {
    at: u16,
    remove: u8,
    insert: Vec<&'static str>,
    reveal_a: Vec<(u16, u16)>,
    reveal_b: Vec<(u16, u16)>,
    /// Build the maps after this step (otherwise several edits pile up).
    build: bool,
    /// Build `RawSource` instead of `LiveWysiwyg`.
    raw: bool,
}

fn step() -> impl Strategy<Value = Step> {
    (
        any::<u16>(),
        0u8..24,
        prop::collection::vec(prop::sample::select(FRAGMENTS), 0..4),
        prop::collection::vec((0u16..1000, 0u16..1000), 0..3),
        prop::collection::vec((0u16..1000, 0u16..1000), 0..3),
        prop::bool::weighted(0.7),
        prop::bool::weighted(0.1),
    )
        .prop_map(
            |(at, remove, insert, reveal_a, reveal_b, build, raw)| Step {
                at,
                remove,
                insert,
                reveal_a,
                reveal_b,
                build,
                raw,
            },
        )
}

/// A reveal range that is a caret.
fn caret(at: usize) -> Vec<std::ops::Range<BufferOffset>> {
    let range = at..at;
    offsets(&[range])
}

fn snap(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn reveal_of(text: &str, fractions: &[(u16, u16)]) -> Vec<std::ops::Range<BufferOffset>> {
    let ranges: Vec<_> = fractions
        .iter()
        .map(|&(a, b)| {
            let (a, b) = (
                snap(text, text.len() * usize::from(a) / 1000),
                snap(text, text.len() * usize::from(b) / 1000),
            );
            a.min(b)..a.max(b)
        })
        .collect();
    offsets(&ranges)
}

fn build(
    rope: &Rope,
    tree: &SyntaxTree,
    raw: bool,
    reveal: &[std::ops::Range<BufferOffset>],
    previous: Option<&DisplayMap>,
) -> DisplayMap {
    let policy = if raw {
        ProjectionPolicy::RawSource
    } else {
        ProjectionPolicy::LiveWysiwyg
    };
    DisplayMap::build(rope, tree, policy, reveal, previous)
}

fn config() -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var("PROPTEST_CASES").is_err() {
        config.cases = 256;
    }
    config
}

proptest! {
    #![proptest_config(config())]

    /// Two panes of one document follow random edits, reveal changes,
    /// skipped frames and Raw/Live switches; each chained map equals a fresh
    /// build at every coordinate.
    #[test]
    fn chained_maps_equal_fresh_maps(
        initial in text(),
        steps in prop::collection::vec(step(), 1..25),
    ) {
        let mut source = initial;
        let mut rope = Rope::from(source.as_str());
        let mut tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let mut panes: [Option<DisplayMap>; 2] = [None, None];
        for step in steps {
            let start = snap(&source, usize::from(step.at) % (source.len() + 1));
            let end = snap(&source, start + usize::from(step.remove));
            let inserted = step.insert.concat();
            source.replace_range(start..end, &inserted);
            rope.replace(BufferOffset::new(start)..BufferOffset::new(end), &inserted).unwrap();
            let edit = InputEdit {
                start: BufferOffset::new(start),
                old_end: BufferOffset::new(end),
                new_end: BufferOffset::new(start + inserted.len()),
            };
            tree = tree.reparse(&rope, edit);
            if !step.build {
                continue;
            }
            for (pane, fractions) in panes.iter_mut().zip([&step.reveal_a, &step.reveal_b]) {
                let reveal = reveal_of(&source, fractions);
                let chained = build(&rope, &tree, step.raw, &reveal, pane.as_ref());
                let fresh = build(&rope, &tree, step.raw, &reveal, None);
                assert_same_behaviour(&chained, &fresh, source.len());
                *pane = Some(chained);
            }
        }
    }
}

fn long_document(blocks: usize) -> String {
    (0..blocks)
        .map(|i| format!("## 标题 {i}\r\n\r\n段落 **粗体{i}** [链接](u{i}) 🙂\r\n\r\n"))
        .collect()
}

fn insert(
    source: &mut String,
    rope: &mut Rope,
    tree: &SyntaxTree,
    at: usize,
    text: &str,
) -> SyntaxTree {
    source.insert_str(at, text);
    rope.replace(BufferOffset::new(at)..BufferOffset::new(at), text)
        .unwrap();
    tree.reparse(
        rope,
        InputEdit {
            start: BufferOffset::new(at),
            old_end: BufferOffset::new(at),
            new_end: BufferOffset::new(at + text.len()),
        },
    )
}

#[test]
fn a_single_edit_shares_almost_every_block() {
    let blocks = 2_000;
    let mut source = long_document(blocks);
    let mut rope = Rope::from(source.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let at = source.find("粗体1000").unwrap() + "粗体1000".len();
    let before = caret(at);
    let first = build(&rope, &tree, false, &before, None);
    let edited = insert(&mut source, &mut rope, &tree, at, "*x*");
    let after = caret(at + 3);
    let chained = build(&rope, &edited, false, &after, Some(&first));
    let total = edited.top_level_count();
    let shared = chained.shared_block_count(&first);
    assert!(shared + 4 >= total && shared < total, "{shared} of {total}");
    assert_same_behaviour(
        &chained,
        &build(&rope, &edited, false, &after, None),
        source.len(),
    );
}

#[test]
fn a_reveal_only_change_rebuilds_nothing() {
    let source = long_document(500);
    let rope = Rope::from(source.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let at = source.find("粗体100").unwrap() + "粗体".len();
    let first = build(&rope, &tree, false, &caret(at), None);
    let far = source.find("粗体400").unwrap() + "粗体".len();
    let reveal = caret(far);
    let moved = build(&rope, &tree, false, &reveal, Some(&first));
    assert_eq!(moved.shared_block_count(&first), tree.top_level_count());
    assert_same_behaviour(
        &moved,
        &build(&rope, &tree, false, &reveal, None),
        source.len(),
    );
}

#[test]
fn lineage_spans_compose_and_leave_the_rest_shared() {
    let mut source = long_document(300);
    let mut rope = Rope::from(source.as_str());
    let base = SyntaxTree::parse(&rope, DialectFlags::pica());
    let mut tree = base.clone();
    for (needle, text) in [
        ("粗体250", "\n\nnew block\n\n"),
        ("粗体20", "*y*"),
        ("粗体150", "z"),
    ] {
        let at = source.find(needle).unwrap() + "粗体".len();
        tree = insert(&mut source, &mut rope, &tree, at, text);
    }
    let change = tree.changed_blocks_since(base.id()).unwrap();
    let delta = change.new.len() as isize - change.old.len() as isize;
    assert_eq!(
        base.top_level_count() as isize + delta,
        tree.top_level_count() as isize
    );
    for index in (0..change.old.start).chain(change.old.end..base.top_level_count()) {
        let moved = if index < change.old.start {
            index
        } else {
            (index as isize + delta) as usize
        };
        let (before, after) = (
            base.top_level_green(index).unwrap(),
            tree.top_level_green(moved).unwrap(),
        );
        assert!(Arc::ptr_eq(before, after), "block {index}");
    }
    assert_eq!(tree.changed_blocks_since(tree.id()).unwrap().old, 0..0);
    assert!(
        SyntaxTree::parse(&rope, DialectFlags::pica())
            .changed_blocks_since(base.id())
            .is_none()
    );
}
