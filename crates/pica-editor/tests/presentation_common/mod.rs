//! Helpers shared by the `presentation*` integration tests.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Each test crate uses a different subset of the helpers.
#![allow(dead_code)]

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{
    BlockPresentation, Container, FoldSource, Leaf, LeafKind, ListMarker, ProjectionPolicy, Run,
    ViewportProjection, present_block,
};
use pica_markdown::{DialectFlags, SyntaxTree};

/// The policy and reveal ranges a presentation is built under.
#[derive(Clone, Copy)]
pub enum Mode<'a> {
    /// `LiveWysiwyg` with nothing revealed.
    Live,
    /// `RawSource`.
    Raw,
    /// `LiveWysiwyg` with these buffer ranges revealed.
    Reveal(&'a [Range<usize>]),
}

pub fn parse(text: &str) -> (Rope, SyntaxTree) {
    let rope = Rope::from(text);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    (rope, tree)
}

pub fn build_map(rope: &Rope, tree: &SyntaxTree, mode: Mode<'_>) -> ViewportProjection {
    let (policy, reveal) = match mode {
        Mode::Live => (ProjectionPolicy::LiveWysiwyg, Vec::new()),
        Mode::Raw => (ProjectionPolicy::RawSource, Vec::new()),
        Mode::Reveal(ranges) => (
            ProjectionPolicy::LiveWysiwyg,
            ranges
                .iter()
                .map(|r| BufferOffset::new(r.start)..BufferOffset::new(r.end))
                .collect(),
        ),
    };
    ViewportProjection::new(rope, tree, policy, &reveal, None)
}

/// Presents every top-level block of `text` and renders one line per leaf;
/// checks the tiling invariants of every leaf on the way.
pub fn render(text: &str, mode: Mode<'_>) -> Vec<String> {
    let (rope, tree) = parse(text);
    let map = build_map(&rope, &tree, mode);
    let mut lines = Vec::new();
    for block in 0..tree.top_level_count() {
        let presentation = present_block(&rope, &tree, &map, block).unwrap();
        assert_eq!(presentation.range, tree.top_level_range(block).unwrap());
        check_tiling(&rope, &map, &presentation);
        for leaf in &presentation.leaves {
            lines.push(render_leaf(&rope, leaf));
        }
    }
    assert!(present_block(&rope, &tree, &map, tree.top_level_count()).is_none());
    lines
}

/// Asserts `text` renders as `expected` under `mode`.
#[track_caller]
pub fn expect(text: &str, mode: Mode<'_>, expected: &[&str]) {
    let actual = render(text, mode);
    assert_eq!(actual, expected, "markdown: {text:?}");
}

/// Asserts `text` renders as `live` under `LiveWysiwyg` and as `raw` under
/// `RawSource`.
#[track_caller]
pub fn check(text: &str, live: &[&str], raw: &[&str]) {
    expect(text, Mode::Live, live);
    expect(text, Mode::Raw, raw);
}

/// Like [`check`], and also asserts `revealed` under `LiveWysiwyg` with
/// `reveal` revealed.
#[track_caller]
pub fn check_with_reveal(
    text: &str,
    reveal: Range<usize>,
    live: &[&str],
    raw: &[&str],
    revealed: &[&str],
) {
    check(text, live, raw);
    expect(text, Mode::Reveal(&[reveal]), revealed);
}

pub fn render_leaf(rope: &Rope, leaf: &Leaf) -> String {
    let containers = if leaf.containers.is_empty() {
        "-".to_owned()
    } else {
        leaf.containers
            .iter()
            .map(container_name)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let runs = leaf
        .runs
        .iter()
        .map(|run| render_run(rope, run))
        .collect::<Vec<_>>()
        .join(" ");
    let head = format!("{containers} | {}", kind_name(&leaf.kind));
    if runs.is_empty() {
        head
    } else {
        format!("{head} | {runs}")
    }
}

fn container_name(container: &Container) -> String {
    match container {
        Container::Quote => "Q".to_owned(),
        Container::Callout { kind, .. } => format!("C:{kind}"),
        Container::ListItem { marker, first } => {
            let marker = match marker {
                ListMarker::Bullet => "b".to_owned(),
                ListMarker::Ordered { number, .. } => format!("o{number}"),
                ListMarker::Task { checked, at } => {
                    format!("t{}@{}", if *checked { '+' } else { '-' }, at.get())
                }
            };
            format!("L:{marker}{}", if *first { "^" } else { "" })
        }
        Container::Footnote { id, first } => {
            format!("F:{id}{}", if *first { "^" } else { "" })
        }
    }
}

fn kind_name(kind: &LeafKind) -> String {
    match kind {
        LeafKind::CalloutTitle { .. } => "CalloutTitle".to_owned(),
        LeafKind::Heading { level } => format!("Heading{level}"),
        LeafKind::CodeBlock { language: None } => "Code".to_owned(),
        LeafKind::CodeBlock {
            language: Some(language),
        } => format!("Code({language})"),
        other => format!("{other:?}"),
    }
}

fn render_run(rope: &Rope, run: &Run) -> String {
    let style = if run.style.is_empty() {
        "_".to_owned()
    } else {
        run.style
            .iter_names()
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
            .join("|")
    };
    let link = run
        .link
        .as_ref()
        .map(|link| format!("->{}", link.destination))
        .unwrap_or_default();
    format!("{style}:{:?}{link}", rope.slice(run.range.clone()))
}

/// The tiling rules of `present_block`: the leaves are contiguous and cover
/// the block; the runs of a leaf spell exactly its text minus the folds and
/// minus one trailing line ending, in order, on character boundaries, never
/// spanning a fold, and a line ending is a run of its own. Hence, over the
/// whole block, the runs spell the block's text minus the folds minus the
/// last visible line ending of each leaf.
#[track_caller]
pub fn check_tiling(rope: &Rope, map: &impl FoldSource, presentation: &BlockPresentation) {
    let mut expected_block = String::new();
    let mut actual_block = String::new();
    let mut at = presentation.range.start;
    for leaf in &presentation.leaves {
        let full = leaf.range.clone();
        assert_eq!(full.start, at, "leaves are not contiguous");
        at = full.end;
        let content = &leaf.content_range;
        assert!(full.start <= content.start && content.end <= full.end);
        if !std::ptr::eq(leaf, presentation.leaves.last().unwrap()) {
            assert_eq!(content.end, full.end, "only the last leaf takes a tail");
        }
        // The visible pieces of the leaf, in order: its range minus the folds.
        let mut pieces: Vec<Range<BufferOffset>> = Vec::new();
        let mut cut = full.start;
        for fold in map.folds_in(&full) {
            let start = fold.range.start.max(full.start);
            if cut < start {
                pieces.push(cut..start);
            }
            cut = cut.max(fold.range.end);
        }
        if cut < full.end {
            pieces.push(cut..full.end);
        }
        // The last visible line ending is a whole line ending token at the
        // end of the last piece: `\r\n` is one token, a lone `\r` or `\n` is
        // another. Judge it by that piece alone, never by the joined text:
        // a `\r`, a fold and a `\n` are two endings, not one.
        if let Some(last) = pieces.last_mut() {
            let piece = rope.slice(last.clone());
            let ending = ["\r\n", "\n", "\r"]
                .into_iter()
                .find(|ending| piece.ends_with(ending));
            if let Some(ending) = ending {
                last.end = BufferOffset::new(last.end.get() - ending.len());
            }
        }
        let expected: String = pieces
            .iter()
            .map(|piece| rope.slice(piece.clone()).to_string())
            .collect();
        let mut actual = String::new();
        let mut previous_end = full.start;
        for run in &leaf.runs {
            let range = &run.range;
            assert!(range.start < range.end, "empty run in {leaf:?}");
            assert!(range.start >= previous_end, "runs overlap in {leaf:?}");
            assert!(range.end <= full.end, "run outside its leaf in {leaf:?}");
            assert!(rope.is_char_boundary(range.start) && rope.is_char_boundary(range.end));
            assert_eq!(
                map.folds_in(range).count(),
                0,
                "run spans a fold in {leaf:?}"
            );
            let piece = rope.slice(range.clone());
            if piece.contains(['\n', '\r']) {
                assert!(
                    matches!(&*piece, "\n" | "\r\n" | "\r"),
                    "line ending shares a run: {piece:?}"
                );
            }
            actual.push_str(&piece);
            previous_end = range.end;
        }
        assert_eq!(actual, expected, "tiling of {leaf:?}");
        expected_block.push_str(&expected);
        actual_block.push_str(&actual);
    }
    assert_eq!(at, presentation.range.end, "leaves do not cover the block");
    assert_eq!(actual_block, expected_block);
}

/// The structural rules of the leaves of one block, beyond tiling:
///
/// - every leaf starts at a line start and, but for the last, is non-empty and
///   ends at one (a `\r\n` is never split), so leaves start on distinct lines;
/// - the bytes before a leaf's content hold no line ending;
/// - a list item or footnote has exactly one `first` leaf, the first of the
///   item, and deeper items opened on that line are `first` as well;
/// - an item that is not `first` continues the item of the previous leaf, with
///   the same containers around it, so the stack only pops and pushes at the
///   tail (sibling bullets look alike, so a `first` leaf is never doubted).
#[track_caller]
pub fn check_structure(rope: &Rope, presentation: &BlockPresentation) {
    let leaves = &presentation.leaves;
    for (index, leaf) in leaves.iter().enumerate() {
        let start = leaf.range.start.get();
        let end = leaf.range.end.get();
        let last = index + 1 == leaves.len();
        if !last {
            assert!(start < end, "empty leaf in the middle: {leaf:?}");
        }
        // The markers in front of the content sit on the content's own line:
        // a line ending there is a line without a leaf of its own.
        assert!(
            !rope
                .slice(leaf.range.start..leaf.content_range.start)
                .contains(['\n', '\r']),
            "a line before the content has no leaf: {leaf:?}"
        );
        for (name, at, needed) in [("start", start, true), ("end", end, !last)] {
            if !needed || at == presentation.range.start.get() && name == "start" {
                continue;
            }
            let before = rope.slice(BufferOffset::new(at - 1)..BufferOffset::new(at));
            assert!(
                matches!(&*before, "\n" | "\r"),
                "leaf {name} is not at a line start: {leaf:?}"
            );
            let after =
                rope.slice(BufferOffset::new(at)..BufferOffset::new((at + 1).min(rope.len())));
            assert!(
                !(&*before == "\r" && &*after == "\n"),
                "leaf {name} splits a CRLF: {leaf:?}"
            );
        }
        for (depth, container) in leaf.containers.iter().enumerate() {
            let Some(first) = first_flag(container) else {
                continue;
            };
            let previous = index
                .checked_sub(1)
                .and_then(|p| leaves[p].containers.get(depth));
            let continues = previous.is_some_and(|before| {
                same_item(before, container)
                    && leaves[index - 1].containers[..depth]
                        .iter()
                        .zip(&leaf.containers[..depth])
                        .all(|(a, b)| same_item(a, b))
            });
            if first {
                // A deeper item opened on the same line is new as well.
                for deeper in &leaf.containers[depth + 1..] {
                    assert_ne!(first_flag(deeper), Some(false), "old item in new: {leaf:?}");
                }
            } else {
                assert!(continues, "item continues from nowhere: {leaf:?}");
            }
        }
    }
}

/// The `first` flag of an item or footnote; `None` for a quote or callout.
fn first_flag(container: &Container) -> Option<bool> {
    match container {
        Container::ListItem { first, .. } | Container::Footnote { first, .. } => Some(*first),
        Container::Quote | Container::Callout { .. } => None,
    }
}

/// Whether two containers are equal but for their `first` flag.
fn same_item(a: &Container, b: &Container) -> bool {
    match (a, b) {
        (Container::ListItem { marker: x, .. }, Container::ListItem { marker: y, .. }) => x == y,
        (Container::Footnote { id: x, .. }, Container::Footnote { id: y, .. }) => x == y,
        _ => a == b,
    }
}

/// Two presentations of one block under different projection policies have
/// the same shape: as many leaves, with equal ranges, kinds and containers.
#[track_caller]
pub fn check_same_shape(live: &BlockPresentation, raw: &BlockPresentation) {
    assert_eq!(live.range, raw.range);
    assert_eq!(live.leaves.len(), raw.leaves.len(), "leaf counts differ");
    for (a, b) in live.leaves.iter().zip(&raw.leaves) {
        assert_eq!(a.range, b.range);
        assert_eq!(a.content_range, b.content_range);
        assert_eq!(a.kind, b.kind);
        assert_eq!(a.containers, b.containers);
    }
}
