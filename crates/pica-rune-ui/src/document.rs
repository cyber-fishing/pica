//! Rune-independent semantic snapshots of a Pica document.
//!
//! The [`DocumentSession`] remains the sole text and syntax owner. This module
//! adapts its existing viewport projection and block presentation into owned
//! elements; it neither parses Markdown nor creates an editable text model.
//!
//! The initial implementation projects **every** top-level block. It is not
//! virtualized and makes no long-document performance claim. Pointer hit
//! testing is deliberately absent: converting a visual position to a
//! [`BufferOffset`] requires real Rune text-layout output, not assumed glyph
//! widths. Runs still carry exact source ranges for keyboard-driven editing
//! and later layout-based hit testing.

use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{
    Container, DocumentSession, LeafKind, LinkTarget, PaneState, ProjectionPolicy, RunStyle,
    TokenClass, ViewportProjection, present_block,
};

/// An owned, read-only semantic view of one document revision.
///
/// `block_count` is the number of top-level CST blocks at this revision. The
/// current implementation fills `blocks` with all of them; a future viewport
/// implementation must retain these indices rather than renumbering from zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSnapshot {
    /// The session revision from which this snapshot was derived.
    pub revision: Revision,
    /// Whether the session text differs from its saved revision.
    pub dirty: bool,
    /// The projection used to produce visible runs.
    pub policy: ProjectionPolicy,
    /// The number of top-level CST blocks in the document.
    pub block_count: usize,
    /// Top-level semantic blocks in source order.
    pub blocks: Vec<BlockSnapshot>,
}

impl DocumentSnapshot {
    /// Concatenates the visible runs without inventing source coordinates.
    ///
    /// As defined by `present_block`, each leaf's final visible line ending is
    /// omitted, so this is presentation text rather than a lossless document
    /// serialization. Hidden delimiters are omitted in Live mode.
    #[cfg(test)]
    #[must_use]
    pub fn visible_text(&self) -> String {
        let capacity = self
            .blocks
            .iter()
            .flat_map(|block| &block.leaves)
            .flat_map(|leaf| &leaf.runs)
            .map(|run| run.text.len())
            .sum();
        let mut text = String::with_capacity(capacity);
        for run in self
            .blocks
            .iter()
            .flat_map(|block| &block.leaves)
            .flat_map(|leaf| &leaf.runs)
        {
            text.push_str(&run.text);
        }
        text
    }
}

/// Single top-level block byte threshold above which Pica activates its
/// non-blocking raw safety valve instead of running whole-block Live inline
/// projection (`DisplayMap` folds + `BlockCache`). Prevents accidental 2+ MB
/// minified JSON/base64 pastes from stalling the main thread while keeping
/// the underlying `Rope` 100% lossless.
pub const OVERSIZED_BLOCK_BYTES: usize = 64 * 1024;

/// Bounded UTF-8 preview window rendered inside an oversized single block.
const OVERSIZED_WINDOW_BYTES: usize = 8 * 1024;

/// One top-level CST block, keyed by its index at the snapshot's revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSnapshot {
    /// Stable top-level index within this document revision.
    pub index: usize,
    /// Exact UTF-8 source byte range of the top-level block.
    pub range: Range<BufferOffset>,
    /// Semantic leaves and their styled visible text.
    pub leaves: Vec<LeafSnapshot>,
    /// Set to the full byte length when the 64 KiB single-block safety valve
    /// engaged for this block (`None` for every normal Markdown block).
    pub oversized_bytes: Option<usize>,
}

/// One semantic leaf with its source ranges, containers and visible runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafSnapshot {
    /// Stable leaf index within the parent block at this revision.
    pub index: usize,
    /// Full source range, including leading container markers and line ending.
    pub range: Range<BufferOffset>,
    /// Source range of the leaf CST node after leading container markers.
    pub content_range: Range<BufferOffset>,
    /// Semantic kind supplied by Pica's block presentation.
    pub kind: LeafKind,
    /// Outermost-first quote, callout, list-item and footnote containers.
    pub containers: Vec<Container>,
    /// Visible text pieces with typed styles and exact source ranges.
    pub runs: Vec<TextRun>,
}

impl LeafSnapshot {
    /// Concatenates this leaf's visible runs; see
    /// [`DocumentSnapshot::visible_text`] for line-ending semantics.
    #[cfg(test)]
    #[must_use]
    pub fn visible_text(&self) -> String {
        visible_text(self.runs.iter())
    }
}

/// A visible run copied from a Pica presentation run and its Rope source.
///
/// Text is sliced only at the run's UTF-8 source boundaries. No Markdown
/// reparsing, character-width assumption or synthesized offset mapping occurs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRun {
    /// Exact UTF-8 source byte range backing `text`.
    pub range: Range<BufferOffset>,
    /// The source bytes selected by the existing projection.
    pub text: String,
    /// Typed inline presentation flags such as strong, emphasis, code and link.
    pub style: RunStyle,
    /// CST-derived semantic role, also available in Raw Source mode.
    pub class: TokenClass,
    /// The containing link, image or autolink, if any.
    pub link: Option<LinkTarget>,
}

/// Builds a bounded, O(window) raw snapshot for an oversized single top-level
/// block (> `OVERSIZED_BLOCK_BYTES`) without invoking whole-block inline
/// projection or fold caching.
fn oversized_block_snapshot(
    document: &DocumentSession,
    index: usize,
    range: Range<BufferOffset>,
    caret: Option<BufferOffset>,
) -> BlockSnapshot {
    let text = document.text();
    let total_bytes = range.end.get().saturating_sub(range.start.get());
    let win_start_raw = caret
        .filter(|&c| c >= range.start && c <= range.end)
        .map_or(range.start.get(), |c| {
            c.get()
                .saturating_sub(OVERSIZED_WINDOW_BYTES / 2)
                .max(range.start.get())
        });
    let max_start = range.end.get().saturating_sub(OVERSIZED_WINDOW_BYTES);
    let clamped_start = win_start_raw.min(max_start).max(range.start.get());
    let win_end_raw = (clamped_start + OVERSIZED_WINDOW_BYTES).min(range.end.get());
    let snap_floor = |raw: usize| -> BufferOffset {
        let mut pos = raw.min(text.len());
        while pos > 0 && !text.is_char_boundary(BufferOffset::new(pos)) {
            pos -= 1;
        }
        BufferOffset::new(pos)
    };
    let win_start = snap_floor(clamped_start);
    let win_end = snap_floor(win_end_raw).max(win_start);
    let win_range = win_start..win_end;
    let slice = source_text(text, &win_range);
    BlockSnapshot {
        index,
        range: range.clone(),
        leaves: vec![LeafSnapshot {
            index: 0,
            range: win_range.clone(),
            content_range: win_range.clone(),
            kind: LeafKind::Paragraph,
            containers: Vec::new(),
            runs: vec![TextRun {
                range: win_range,
                text: slice,
                style: RunStyle::empty(),
                class: TokenClass::Text,
                link: None,
            }],
        }],
        oversized_bytes: Some(total_bytes),
    }
}

/// Projects one top-level CST block on demand using a prebuilt incremental
/// [`ViewportProjection`], keeping 100k-line documents O(visible) without
/// reconstructing projection state per row.
#[must_use]
pub fn block_snapshot_projected(
    document: &DocumentSession,
    projection: &ViewportProjection,
    index: usize,
) -> Option<BlockSnapshot> {
    block_snapshot_projected_for_caret(document, projection, index, None)
}

/// Like [`block_snapshot_projected`], centering the bounded raw preview window
/// around `caret` when the 64 KiB single-block safety valve engages.
#[must_use]
pub fn block_snapshot_projected_for_caret(
    document: &DocumentSession,
    projection: &ViewportProjection,
    index: usize,
    caret: Option<BufferOffset>,
) -> Option<BlockSnapshot> {
    if let Some(top_range) = document.syntax().top_level_range(index)
        && top_range.end.get().saturating_sub(top_range.start.get()) > OVERSIZED_BLOCK_BYTES
    {
        return Some(oversized_block_snapshot(document, index, top_range, caret));
    }
    let block = present_block(document.text(), document.syntax(), projection, index)?;
    Some(BlockSnapshot {
        index,
        range: block.range,
        leaves: block
            .leaves
            .into_iter()
            .enumerate()
            .map(|(leaf_index, leaf)| LeafSnapshot {
                index: leaf_index,
                range: leaf.range,
                content_range: leaf.content_range,
                kind: leaf.kind,
                containers: leaf.containers,
                runs: leaf
                    .runs
                    .into_iter()
                    .map(|run| TextRun {
                        text: source_text(document.text(), &run.range),
                        range: run.range,
                        style: run.style,
                        class: run.class,
                        link: run.link,
                    })
                    .collect(),
            })
            .collect(),
        oversized_bytes: None,
    })
}

/// Derives a full semantic snapshot using Pica's existing projection pipeline.
///
/// Selections and the IME marked range reveal their source syntax exactly as
/// they do in the established editor. `ViewportProjection` still resolves
/// blocks on demand internally, but this function asks for every block; it is
/// therefore a correct first Rune slice, not viewport virtualization.
#[must_use]
pub fn snapshot(
    document: &DocumentSession,
    pane: &PaneState,
    policy: ProjectionPolicy,
) -> DocumentSnapshot {
    let mut reveal: Vec<_> = pane
        .selections()
        .iter()
        .map(|selection| selection.range())
        .collect();
    reveal.extend(pane.marked_range());
    let projection =
        ViewportProjection::new(document.text(), document.syntax(), policy, &reveal, None);
    let block_count = document.syntax().top_level_count();
    let primary_caret = pane.selections().primary().head;
    let blocks = (0..block_count)
        .map(|index| {
            if let Some(top_range) = document.syntax().top_level_range(index)
                && top_range.end.get().saturating_sub(top_range.start.get()) > OVERSIZED_BLOCK_BYTES
            {
                return oversized_block_snapshot(document, index, top_range, Some(primary_caret));
            }
            let Some(block) = present_block(document.text(), document.syntax(), &projection, index)
            else {
                unreachable!("every top-level CST index is accepted by present_block");
            };
            debug_assert_eq!(
                block.range,
                document.syntax().top_level_range(index).unwrap_or_default()
            );
            BlockSnapshot {
                index,
                range: block.range,
                leaves: block
                    .leaves
                    .into_iter()
                    .enumerate()
                    .map(|(index, leaf)| LeafSnapshot {
                        index,
                        range: leaf.range,
                        content_range: leaf.content_range,
                        kind: leaf.kind,
                        containers: leaf.containers,
                        runs: leaf
                            .runs
                            .into_iter()
                            .map(|run| TextRun {
                                text: source_text(document.text(), &run.range),
                                range: run.range,
                                style: run.style,
                                class: run.class,
                                link: run.link,
                            })
                            .collect(),
                    })
                    .collect(),
                oversized_bytes: None,
            }
        })
        .collect();
    DocumentSnapshot {
        revision: document.revision(),
        dirty: document.is_dirty(),
        policy,
        block_count,
        blocks,
    }
}

fn source_text(text: &Rope, range: &Range<BufferOffset>) -> String {
    debug_assert!(text.check_range(range).is_ok());
    text.slice(range.clone()).into_owned()
}

/// Offset-invariant element key of a document leaf: `leaf-b{block}-{leaf}`.
///
/// Using top-level block index + intra-block leaf index instead of absolute UTF-8
/// byte offsets keeps every unchanged block's Rune identity and `memo` cache
/// intact when typing in an earlier paragraph.
#[must_use]
pub(crate) fn indexed_leaf_key(block_index: usize, leaf_index: usize) -> String {
    format!("leaf-b{block_index}-{leaf_index}")
}

/// Range-clipped element key of a leaf: `leaf-{start}-{end}-{index}` over UTF-8
/// buffer offsets (still used by active 2D table cell editors and tests).
#[allow(dead_code)]
#[must_use]
pub(crate) fn leaf_key(leaf: &LeafSnapshot) -> String {
    format!(
        "leaf-{}-{}-{}",
        leaf.range.start.get(),
        leaf.range.end.get(),
        leaf.index
    )
}

#[cfg(test)]
fn visible_text<'a>(runs: impl IntoIterator<Item = &'a TextRun>) -> String {
    let mut text = String::new();
    for run in runs {
        text.push_str(&run.text);
    }
    text
}

#[cfg(test)]
mod tests {
    // Assertions should abort the test rather than being rewritten for clippy.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use pica_buffer::{BufferMetadata, BufferOffset, Selection, SelectionSet};
    use pica_workspace::WorkspaceConfig;

    use super::*;

    fn session(source: &str) -> (DocumentSession, pica_editor::PaneId) {
        let mut document = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = document.attach_pane();
        (document, pane)
    }

    fn project(
        document: &DocumentSession,
        pane: pica_editor::PaneId,
        policy: ProjectionPolicy,
    ) -> DocumentSnapshot {
        snapshot(
            document,
            document.pane(pane).expect("attached pane"),
            policy,
        )
    }

    fn assert_run_sources(document: &DocumentSession, snapshot: &DocumentSnapshot) {
        assert_eq!(snapshot.block_count, document.syntax().top_level_count());
        assert_eq!(snapshot.blocks.len(), snapshot.block_count);
        for (block_index, block) in snapshot.blocks.iter().enumerate() {
            assert_eq!(block.index, block_index);
            assert_eq!(
                block.range,
                document.syntax().top_level_range(block_index).unwrap()
            );
            let mut leaf_start = block.range.start;
            for (leaf_index, leaf) in block.leaves.iter().enumerate() {
                assert_eq!(leaf.index, leaf_index);
                assert_eq!(leaf.range.start, leaf_start);
                assert!(leaf.content_range.start >= leaf.range.start);
                assert!(leaf.content_range.end <= leaf.range.end);
                leaf_start = leaf.range.end;
                for run in &leaf.runs {
                    assert!(run.range.start >= leaf.range.start);
                    assert!(run.range.end <= leaf.range.end);
                    assert!(document.text().is_char_boundary(run.range.start));
                    assert!(document.text().is_char_boundary(run.range.end));
                    assert_eq!(run.text, document.text().slice(run.range.clone()));
                }
            }
            assert_eq!(leaf_start, block.range.end);
        }
    }

    #[test]
    fn raw_source_preserves_cjk_emoji_and_crlf_from_rope_runs() {
        let source = "前🙂 *强调*\r\n后 **粗体**\r\n尾";
        let (document, pane) = session(source);
        let snapshot = project(&document, pane, ProjectionPolicy::RawSource);

        assert_eq!(snapshot.policy, ProjectionPolicy::RawSource);
        assert_eq!(snapshot.revision, document.revision());
        assert!(!snapshot.dirty);
        assert_eq!(snapshot.visible_text(), source);
        assert!(
            snapshot.blocks[0].leaves[0]
                .runs
                .iter()
                .any(|run| run.text == "\r\n")
        );
        assert!(
            snapshot.blocks[0].leaves[0]
                .runs
                .iter()
                .any(|run| run.style.contains(RunStyle::EMPHASIS))
        );
        assert!(
            snapshot.blocks[0].leaves[0]
                .runs
                .iter()
                .any(|run| run.style.contains(RunStyle::STRONG))
        );
        assert_run_sources(&document, &snapshot);
    }

    #[test]
    fn live_uses_presentation_folds_and_preserves_multibyte_text() {
        let source = "前🙂 *强调*\r\n后 **粗体**\r\n尾";
        let (document, pane) = session(source);
        let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

        let emphasis_at = BufferOffset::new(source.find("强调").unwrap());
        assert_eq!(snapshot.visible_text(), "前🙂 强调\r\n后 粗体\r\n尾");
        assert!(snapshot.blocks[0].leaves[0].runs.iter().any(|run| {
            run.text == "强调"
                && run.range == (emphasis_at..emphasis_at + "强调".len())
                && run.style.contains(RunStyle::EMPHASIS)
        }));
        let strong_at = BufferOffset::new(source.find("粗体").unwrap());
        assert!(snapshot.blocks[0].leaves[0].runs.iter().any(|run| {
            run.text == "粗体"
                && run.range == (strong_at..strong_at + "粗体".len())
                && run.style.contains(RunStyle::STRONG)
        }));
        assert_run_sources(&document, &snapshot);
    }

    #[test]
    fn links_and_math_keep_typed_semantic_data() {
        let source = "[链接🙂](https://example.com/文档) and $x^2$\r\n\r\n$$\r\nx^2\r\n$$";
        let (document, pane) = session(source);
        let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

        assert!(snapshot.blocks[0].leaves[0].runs.iter().any(|run| {
            run.style.contains(RunStyle::LINK)
                && run
                    .link
                    .as_ref()
                    .is_some_and(|target| target.destination.contains("example.com"))
        }));
        assert!(
            snapshot.blocks[0].leaves[0]
                .runs
                .iter()
                .any(|run| run.style.contains(RunStyle::MATH))
        );
        assert!(
            snapshot
                .blocks
                .iter()
                .flat_map(|block| &block.leaves)
                .any(|leaf| matches!(leaf.kind, LeafKind::MathBlock))
        );
        assert_run_sources(&document, &snapshot);
    }

    #[test]
    fn selections_reveal_live_source_delimiters() {
        let source = "before *强调🙂* after\n\nnext **other**";
        let (mut document, pane) = session(source);
        let emphasis_start = BufferOffset::new(source.find("强调").unwrap());
        document
            .pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::single(Selection::caret(emphasis_start)));
        let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

        assert!(snapshot.visible_text().starts_with("before *强调🙂* after"));
        assert!(snapshot.visible_text().contains("next other"));
        assert_run_sources(&document, &snapshot);
    }

    #[test]
    fn marked_range_reveals_live_source_delimiters() {
        let source = "before *强调🙂* after";
        let (mut document, pane) = session(source);
        let start = BufferOffset::new(source.find('*').unwrap());
        let end = BufferOffset::new(source.rfind('*').unwrap() + 1);
        document
            .pane_mut(pane)
            .unwrap()
            .set_marked_range(Some(start..end));
        let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

        assert_eq!(snapshot.visible_text(), source);
        assert_run_sources(&document, &snapshot);
    }

    #[test]
    fn snapshots_are_revision_tagged_and_never_own_document_history() {
        let (mut document, pane) = session("first");
        let before = project(&document, pane, ProjectionPolicy::RawSource);
        let edit =
            pica_buffer::TextEdit::replace(BufferOffset::new(5)..BufferOffset::new(5), " 🙂");
        document
            .commit(
                Some(pane),
                &pica_buffer::Transaction::new(vec![edit]),
                Some(before.revision),
                pica_buffer::Timestamp::from_millis(0),
            )
            .unwrap();

        assert!(!before.dirty);
        assert_eq!(before.visible_text(), "first");
        assert_ne!(before.revision, document.revision());
        let after = project(&document, pane, ProjectionPolicy::RawSource);
        assert!(after.dirty);
        assert_eq!(after.visible_text(), "first 🙂");
        assert_run_sources(&document, &after);
    }

    #[test]
    fn nested_blocks_keep_their_semantics_and_exact_source_ranges() {
        let source = "# 标题🙂\r\n\r\n> 引用 **粗体**\r\n> 第二行 🙂\r\n\r\n```rust\r\nlet 值 = \"🙂\";\r\n```";
        let (document, pane) = session(source);
        let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

        assert!(snapshot.blocks.len() >= 3);
        assert!(matches!(
            snapshot.blocks[0].leaves[0].kind,
            LeafKind::Heading { level: 1 }
        ));
        assert_eq!(snapshot.blocks[0].leaves[0].visible_text(), "# 标题🙂");
        assert!(
            snapshot
                .blocks
                .iter()
                .flat_map(|block| &block.leaves)
                .flat_map(|leaf| &leaf.containers)
                .any(|container| matches!(container, Container::Quote))
        );
        assert!(
            snapshot
                .blocks
                .iter()
                .any(|block| block.leaves.iter().any(|leaf| matches!(
                    leaf.kind,
                    LeafKind::CodeBlock { language: Some(ref language) } if language == "rust"
                )))
        );
        assert_run_sources(&document, &snapshot);
    }
}
