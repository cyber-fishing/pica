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
/// projection (`ViewportProjection` folds + `BlockCache`). Prevents accidental 2+ MB
/// minified JSON/base64 pastes from stalling the main thread while keeping
/// the underlying `Rope` 100% lossless.
pub const OVERSIZED_BLOCK_BYTES: usize = 64 * 1024;

/// Bounded UTF-8 preview window rendered inside an oversized single block.
const OVERSIZED_WINDOW_BYTES: usize = 8 * 1024;

/// Maximum bytes an oversized preview window edge may shift to avoid splitting
/// an ordinary extended grapheme cluster (CJK, ZWJ emoji, regional indicators,
/// combining marks, or `\r\n`). Clusters larger than this trigger bounded
/// UTF-8 degradation while pointer resolution still snaps to whole graphemes.
const OVERSIZED_GRAPHEME_SLACK: usize = 1024;

/// Hard upper bound on the byte length of one oversized preview slice.
const MAX_OVERSIZED_WINDOW_BYTES: usize = OVERSIZED_WINDOW_BYTES + 2 * OVERSIZED_GRAPHEME_SLACK;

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
///
/// Window start and end offsets align to UAX #29 extended grapheme cluster and
/// CRLF (`\r\n`) boundaries whenever the boundary cluster fits within
/// [`OVERSIZED_GRAPHEME_SLACK`]. For pathological single clusters exceeding the
/// window (for example tens of thousands of combining marks), the slice falls
/// back to a strictly bounded UTF-8 window (never splitting `\r\n`) while
/// pointer resolution snaps hits back to legal document grapheme boundaries.
fn oversized_block_snapshot(
    document: &DocumentSession,
    index: usize,
    range: Range<BufferOffset>,
    caret: Option<BufferOffset>,
) -> BlockSnapshot {
    let text = document.text();
    let total_bytes = range.end.get().saturating_sub(range.start.get());
    let active_caret = caret.filter(|&c| c >= range.start && c <= range.end);
    let win_start_raw = active_caret.map_or(range.start.get(), |c| {
        c.get()
            .saturating_sub(OVERSIZED_WINDOW_BYTES / 2)
            .max(range.start.get())
    });
    let max_start = range.end.get().saturating_sub(OVERSIZED_WINDOW_BYTES);
    let clamped_start = win_start_raw.min(max_start).max(range.start.get());
    let snap_char_floor_no_crlf = |raw: usize| -> BufferOffset {
        let mut pos = raw.min(text.len());
        while pos > 0 && !text.is_char_boundary(BufferOffset::new(pos)) {
            pos -= 1;
        }
        if pos > range.start.get()
            && pos < text.len()
            && text.slice(BufferOffset::new(pos - 1)..BufferOffset::new(pos)) == "\r"
            && text.slice(BufferOffset::new(pos)..BufferOffset::new(pos + 1)) == "\n"
        {
            pos -= 1;
        }
        BufferOffset::new(pos)
    };
    let raw_start_off = BufferOffset::new(clamped_start);
    let floor_start = crate::editor_motion::snap_to_grapheme(text, raw_start_off).max(range.start);
    let win_start = if clamped_start.saturating_sub(floor_start.get()) <= OVERSIZED_GRAPHEME_SLACK {
        floor_start
    } else {
        let ceil_start =
            crate::editor_motion::snap_to_grapheme_ceil(text, raw_start_off).min(range.end);
        let nominal_end = (clamped_start + OVERSIZED_WINDOW_BYTES).min(range.end.get());
        let caret_ok = active_caret.is_none_or(|c| ceil_start <= c);
        if ceil_start.get() < nominal_end && caret_ok {
            ceil_start
        } else {
            snap_char_floor_no_crlf(clamped_start).max(range.start)
        }
    };
    let win_end_raw = (clamped_start + OVERSIZED_WINDOW_BYTES)
        .max(active_caret.map_or(0, BufferOffset::get))
        .min(range.end.get());
    let raw_end_off = BufferOffset::new(win_end_raw);
    let ceil_end = crate::editor_motion::snap_to_grapheme_ceil(text, raw_end_off).min(range.end);
    let floor_end = crate::editor_motion::snap_to_grapheme(text, raw_end_off).max(win_start);
    let caret_inside_floor = active_caret.is_none_or(|c| floor_end >= c);
    let win_end = if ceil_end > win_start
        && ceil_end.get().saturating_sub(win_start.get()) <= MAX_OVERSIZED_WINDOW_BYTES
    {
        ceil_end
    } else if floor_end > win_start && caret_inside_floor {
        floor_end
    } else {
        snap_char_floor_no_crlf(win_end_raw).max(win_start)
    };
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

/// Computes the effective buffer ranges that reveal folded Markdown syntax in
/// `LiveWysiwyg` mode.
///
/// Reveal contract:
/// - `RawSource` and `Reading` (read-only) never reveal syntax folds (`Vec::new()`).
/// - In `LiveWysiwyg`, **collapsed carets** and an active **IME marked range**
///   reveal the syntax nodes they touch so editing delimiters works naturally.
/// - **Non-empty selections** (pointer drag, double/triple-click, Shift+click,
///   Shift+Arrow, Select All) do NOT reveal syntax, keeping unedited glyphs and
///   line wrapping completely stable while selecting.
/// - While a pointer press/drag gesture holds `frozen_reveal`, those frozen
///   ranges remain active until release so even `pointer_down` on syntax does
///   not shift glyphs before drag motion begins.
#[must_use]
pub(crate) fn effective_reveal_ranges(
    pane: &PaneState,
    policy: ProjectionPolicy,
    frozen_reveal: Option<&[Range<BufferOffset>]>,
) -> Vec<Range<BufferOffset>> {
    if !policy.is_rendered() || policy.is_read_only() {
        return Vec::new();
    }
    if let Some(frozen) = frozen_reveal {
        return frozen.to_vec();
    }
    pane.selections()
        .iter()
        .filter(|selection| selection.is_empty())
        .map(|selection| selection.range())
        .chain(pane.marked_range())
        .collect()
}

/// Projects all top-level blocks into a [`DocumentSnapshot`] using an already
/// built [`ViewportProjection`] (avoiding duplicate projection construction).
#[must_use]
pub(crate) fn snapshot_with_viewport(
    document: &DocumentSession,
    projection: &ViewportProjection,
    policy: ProjectionPolicy,
    primary_caret: BufferOffset,
) -> DocumentSnapshot {
    let block_count = document.syntax().top_level_count();
    let blocks = (0..block_count)
        .map(|index| {
            let Some(block) = block_snapshot_projected_for_caret(
                document,
                projection,
                index,
                Some(primary_caret),
            ) else {
                unreachable!("every top-level CST index is accepted by present_block");
            };
            block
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

/// Incrementally updates a cached [`DocumentSnapshot`] at the same revision
/// and policy when only `reveal` changed, re-projecting solely the blocks whose
/// ranges touch `prev_reveal` or `new_reveal` (plus any oversized block holding
/// `primary_caret`). Returns `(updated_snapshot, blocks_rebuilt)`.
#[must_use]
pub(crate) fn update_snapshot_for_reveal(
    document: &DocumentSession,
    projection: &ViewportProjection,
    prev: &DocumentSnapshot,
    prev_reveal: &[Range<BufferOffset>],
    new_reveal: &[Range<BufferOffset>],
    primary_caret: BufferOffset,
) -> (DocumentSnapshot, usize) {
    let touches = |range: &Range<BufferOffset>, list: &[Range<BufferOffset>]| -> bool {
        list.iter().any(|r| {
            if r.is_empty() {
                r.start >= range.start && r.start <= range.end
            } else {
                r.start < range.end && r.end > range.start
            }
        })
    };
    let mut rebuilt = 0usize;
    let mut blocks = prev.blocks.clone();
    for (index, slot) in blocks.iter_mut().enumerate() {
        let range = &slot.range;
        let is_oversized = slot.oversized_bytes.is_some();
        if (is_oversized || touches(range, prev_reveal) || touches(range, new_reveal))
            && let Some(fresh) =
                block_snapshot_projected_for_caret(document, projection, index, Some(primary_caret))
        {
            *slot = fresh;
            rebuilt += 1;
        }
    }
    (
        DocumentSnapshot {
            revision: document.revision(),
            dirty: document.is_dirty(),
            policy: prev.policy,
            block_count: prev.block_count,
            blocks,
        },
        rebuilt,
    )
}

/// Derives a full semantic snapshot using Pica's existing projection pipeline.
///
/// Collapsed carets and the IME marked range reveal their source syntax in
/// `LiveWysiwyg` mode, while non-empty selections keep glyphs unshifted.
/// `ViewportProjection` still resolves blocks on demand internally, but this
/// function asks for every block; it is therefore a correct first Rune slice,
/// not viewport virtualization.
#[must_use]
pub fn snapshot(
    document: &DocumentSession,
    pane: &PaneState,
    policy: ProjectionPolicy,
) -> DocumentSnapshot {
    let reveal = effective_reveal_ranges(pane, policy, None);
    let projection =
        ViewportProjection::new(document.text(), document.syntax(), policy, &reveal, None);
    let primary_caret = pane.selections().primary().head;
    snapshot_with_viewport(document, &projection, policy, primary_caret)
}

fn source_text(text: &Rope, range: &Range<BufferOffset>) -> String {
    debug_assert!(text.check_range(range).is_ok());
    text.slice(range.clone()).into_owned()
}

/// Returns `true` when `range` inside `text` is non-empty and ends with a line
/// ending (`\n` or `\r`).
#[must_use]
pub(crate) fn range_ends_with_line_ending(text: &Rope, range: &Range<BufferOffset>) -> bool {
    if range.end <= range.start || range.end > text.end() {
        return false;
    }
    let prev = BufferOffset::new(range.end.get() - 1);
    text.is_char_boundary(prev) && matches!(text.slice(prev..range.end).as_ref(), "\n" | "\r")
}

/// Returns `true` when any active reveal range touches `leaf_range`, respecting
/// trailing line-ending boundaries so a caret at column 0 of the following line
/// does not reveal the previous leaf.
#[must_use]
pub(crate) fn leaf_touches_reveal(
    leaf_range: &Range<BufferOffset>,
    text: &Rope,
    reveal: &[Range<BufferOffset>],
) -> bool {
    let ends_with_eol = range_ends_with_line_ending(text, leaf_range);
    reveal.iter().any(|sel| {
        if sel.is_empty() {
            if ends_with_eol {
                sel.start >= leaf_range.start && sel.start < leaf_range.end
            } else {
                sel.start >= leaf_range.start && sel.start <= leaf_range.end
            }
        } else {
            sel.start < leaf_range.end && sel.end > leaf_range.start
        }
    })
}

/// Returns `true` when `text` is non-empty and ends with a line ending
/// (`\n` or `\r`), meaning `text.end()` begins a distinct trailing empty line
/// after the final leaf's stripped line ending.
#[must_use]
pub(crate) fn ends_with_line_ending(text: &Rope) -> bool {
    range_ends_with_line_ending(text, &(BufferOffset::ZERO..text.end()))
}

/// Returns `true` when the document requires a dedicated navigable, hit-testable
/// trailing empty visual line at `text.end()` (editable Live and Raw Source
/// modes when the document ends with a line ending; Read-Only stays compact).
#[must_use]
pub(crate) fn has_trailing_empty_line(text: &Rope, policy: ProjectionPolicy) -> bool {
    !policy.is_read_only() && ends_with_line_ending(text)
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
        let emphasis_end = emphasis_start + "强调🙂".len();
        // Collapsed caret reveals surrounding delimiters for editing.
        document
            .pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::single(Selection::caret(emphasis_start)));
        let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

        assert!(snapshot.visible_text().starts_with("before *强调🙂* after"));
        assert!(snapshot.visible_text().contains("next other"));
        assert_run_sources(&document, &snapshot);

        // Non-empty range selection keeps delimiters folded so glyphs never jump.
        document
            .pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::single(Selection::new(
                emphasis_start,
                emphasis_end,
            )));
        let selected_snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);
        assert!(
            selected_snapshot
                .visible_text()
                .starts_with("before 强调🙂 after")
        );
        assert!(selected_snapshot.visible_text().contains("next other"));
        assert_run_sources(&document, &selected_snapshot);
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

    #[test]
    fn oversized_window_aligns_start_and_end_to_grapheme_zwj_flag_cjk_and_crlf_boundaries() {
        // Construct a >64 KiB single paragraph packed with combining marks, ZWJ family
        // emoji, regional-indicator flags, CJK characters, and CRLF line breaks.
        let unit = "中文e\u{0301}👨‍👩‍👧‍👦🇨🇳🇺🇸\r\n";
        let repeat = (OVERSIZED_BLOCK_BYTES / unit.len()) + 200;
        let source = unit.repeat(repeat);
        assert!(source.len() > OVERSIZED_BLOCK_BYTES);

        let (document, _pane) = session(&source);
        let vp = ViewportProjection::new(
            document.text(),
            document.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        let total_len = document.text().len();
        for caret_raw in [
            0,
            unit.len() * 3,
            total_len / 2,
            total_len.saturating_sub(unit.len() * 2),
            total_len,
        ] {
            let caret = crate::editor_motion::snap_to_grapheme(
                document.text(),
                BufferOffset::new(caret_raw),
            );
            let block = block_snapshot_projected_for_caret(&document, &vp, 0, Some(caret))
                .expect("oversized block snapshot");
            assert!(block.oversized_bytes.is_some());
            let leaf = &block.leaves[0];
            let win_start = leaf.range.start;
            let win_end = leaf.range.end;
            assert!(
                document.text().is_grapheme_boundary(win_start),
                "window start {win_start:?} must align to grapheme/CRLF boundary (caret={caret:?})"
            );
            assert!(
                document.text().is_grapheme_boundary(win_end),
                "window end {win_end:?} must align to grapheme/CRLF boundary (caret={caret:?})"
            );
            assert!(
                win_end.get() - win_start.get() <= MAX_OVERSIZED_WINDOW_BYTES,
                "window length {} exceeded hard cap {}",
                win_end.get() - win_start.get(),
                MAX_OVERSIZED_WINDOW_BYTES
            );
            assert!(
                caret >= win_start && caret <= win_end,
                "caret {caret:?} must sit inside rendered window {win_start:?}..{win_end:?}"
            );
        }
    }

    #[test]
    fn oversized_giant_combining_cluster_degrades_with_strict_byte_cap_at_start_and_end() {
        // Exact Issue #474 pathological input: "a" + 40,000 U+0301 COMBINING ACUTE (>64 KiB,
        // one single extended grapheme cluster).
        let mut giant = String::with_capacity(80_010);
        giant.push('a');
        for _ in 0..40_000 {
            giant.push('\u{0301}');
        }
        assert!(giant.len() > OVERSIZED_BLOCK_BYTES);

        // 1. Pure giant grapheme: caret at start and caret at end must remain bounded.
        let (doc_pure, _) = session(&giant);
        let vp_pure = ViewportProjection::new(
            doc_pure.text(),
            doc_pure.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        for caret in [BufferOffset::ZERO, doc_pure.text().end()] {
            let blk = block_snapshot_projected_for_caret(&doc_pure, &vp_pure, 0, Some(caret))
                .expect("oversized snapshot");
            let leaf = &blk.leaves[0];
            let win_len = leaf.range.end.get() - leaf.range.start.get();
            assert!(win_len > 0 && win_len <= MAX_OVERSIZED_WINDOW_BYTES);
            assert!(doc_pure.text().is_char_boundary(leaf.range.start));
            assert!(doc_pure.text().is_char_boundary(leaf.range.end));
            assert!(caret >= leaf.range.start && caret <= leaf.range.end);
        }

        // 2. Giant grapheme followed by normal text: caret at tail snaps window start cleanly
        //    to the grapheme boundary right before "tail_words".
        let with_tail = format!("{giant}tail_words");
        let (doc_tail, _) = session(&with_tail);
        let vp_tail = ViewportProjection::new(
            doc_tail.text(),
            doc_tail.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        let tail_blk =
            block_snapshot_projected_for_caret(&doc_tail, &vp_tail, 0, Some(doc_tail.text().end()))
                .expect("tail snapshot");
        let tail_leaf = &tail_blk.leaves[0];
        assert!(doc_tail.text().is_grapheme_boundary(tail_leaf.range.start));
        assert!(doc_tail.text().is_grapheme_boundary(tail_leaf.range.end));
        assert_eq!(tail_leaf.visible_text(), "tail_words");

        // 3. Normal text followed by giant grapheme: caret at start snaps window end cleanly
        //    to the grapheme boundary right after "head_words".
        let with_head = format!("head_words{giant}");
        let (doc_head, _) = session(&with_head);
        let vp_head = ViewportProjection::new(
            doc_head.text(),
            doc_head.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        let head_blk =
            block_snapshot_projected_for_caret(&doc_head, &vp_head, 0, Some(BufferOffset::ZERO))
                .expect("head snapshot");
        let head_leaf = &head_blk.leaves[0];
        assert!(doc_head.text().is_grapheme_boundary(head_leaf.range.start));
        assert!(doc_head.text().is_grapheme_boundary(head_leaf.range.end));
        assert_eq!(head_leaf.visible_text(), "head_words");
    }
}
