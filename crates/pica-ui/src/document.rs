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
    /// Converts this leaf's owned [`TextRun`]s into `pica_editor::Run` records
    /// for table and inline-math scanners.
    #[must_use]
    pub(crate) fn to_editor_runs(&self) -> Vec<pica_editor::Run> {
        self.runs
            .iter()
            .map(|r| pica_editor::Run {
                range: r.range.clone(),
                style: r.style,
                class: r.class,
                link: r.link.clone(),
            })
            .collect()
    }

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
    let mut rebuilt = 0usize;
    let mut blocks = prev.blocks.clone();
    for (index, slot) in blocks.iter_mut().enumerate() {
        let range = &slot.range;
        let is_oversized = slot.oversized_bytes.is_some();
        if (is_oversized
            || range_touches_reveal(range, prev_reveal)
            || range_touches_reveal(range, new_reveal))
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
#[cfg(test)]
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

/// Returns `true` when any active reveal range touches `range` (inclusive of
/// endpoints for collapsed carets, strict overlap for non-empty selections).
#[must_use]
pub(crate) fn range_touches_reveal(
    range: &Range<BufferOffset>,
    reveal: &[Range<BufferOffset>],
) -> bool {
    reveal.iter().any(|sel| {
        if sel.is_empty() {
            sel.start >= range.start && sel.start <= range.end
        } else {
            sel.start < range.end && sel.end > range.start
        }
    })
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

/// Stable monotonic element key of a document leaf: `leaf-s{stable_id}-{leaf}`.
///
/// Bound to `DocStableIds` monotonic IDs rather than raw `block_index` so
/// inserting or deleting blocks above never shifts surviving leaf keys or
/// triggers Rune exit fade-outs / duplicate key collisions (#599 G1 / #591).
#[must_use]
pub(crate) fn stable_leaf_key(stable_id: u64, leaf_index: usize) -> String {
    format!("leaf-s{stable_id}-{leaf_index}")
}

/// Legacy offset-invariant indexed element key of a document leaf: `leaf-b{block}-{leaf}`.
#[cfg(test)]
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
#[path = "document_tests.rs"]
mod tests;
