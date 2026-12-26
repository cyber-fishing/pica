//! Visual-row motion goals, queue, leaf projection, and geometry types.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, Rope};
use pica_editor::{DocumentSession, PaneId, ProjectionPolicy};
use pica_workspace::DocumentId;

use crate::state::{WorkbenchRead, WorkbenchState};

use super::logical::*;

/// Per-window remembered logical vertical goals across consecutive
/// `Up`/`Down`/`PageUp`/`PageDown` steps, retaining one independent column per
/// caret and scoped to the owning document and pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerticalGoalState {
    pub(super) document: DocumentId,
    pub(super) pane: PaneId,
    pub(super) dock_slot: crate::dock::PaneSlotId,
    pub(super) goals: Vec<VerticalGoal>,
}

/// Per-window remembered visual column (`window_x`) across consecutive measured
/// `Up`/`Down` steps, scoped to the exact document, pane, projection, revision,
/// layout geometry, and primary caret offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VisualGoal {
    /// Measured window-x coordinate of the goal column.
    pub(crate) x: f32,
    /// Document this visual goal was measured in.
    pub(crate) document: DocumentId,
    /// Pane this visual goal was measured in.
    pub(crate) pane: PaneId,
    /// Dock slot focused when this visual goal was measured.
    pub(crate) dock_slot: crate::dock::PaneSlotId,
    /// Projection policy (`RawSource` / `LiveWysiwyg` / `Reading`) active when measured.
    pub(crate) projection: ProjectionPolicy,
    /// Text revision active when measured.
    pub(crate) revision: Revision,
    /// Primary caret offset this goal belongs to.
    pub(crate) head: BufferOffset,
    /// Deterministic fingerprint of typography, scale, viewport width, and style.
    pub(crate) layout_fingerprint: u64,
}

impl VisualGoal {
    /// Returns `true` when this goal still matches the active visual context.
    pub(super) fn matches(&self, fence: &VisualFence, head: BufferOffset) -> bool {
        self.document == fence.document
            && self.pane == fence.pane
            && self.dock_slot == fence.dock_slot
            && self.projection == fence.projection
            && self.revision == fence.revision
            && self.layout_fingerprint == fence.layout_fingerprint
            && self.head == head
    }
}

/// Maximum queued vertical keypresses buffered behind an in-flight visual pick read.
pub(super) const MAX_QUEUED_VISUAL_STEPS: usize = 64;

/// One queued vertical key step waiting for the active visual pick read to land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueuedVisualStep {
    pub(crate) up: bool,
    pub(crate) extend: bool,
}

/// Coordinates in-flight async visual Up/Down pick reads so rapid consecutive
/// keypresses queue sequentially on the updated caret instead of racing on the
/// same `prep.head` and being silently dropped.
#[derive(Clone, Debug, Default)]
pub(crate) struct VisualMotionQueue {
    /// Active flight generation and `(document, pane, projection, revision)` key.
    pub(super) in_flight: Option<(u64, DocumentId, PaneId, ProjectionPolicy, Revision)>,
    pub(super) next_gen: u64,
    pub(super) pending: VecDeque<QueuedVisualStep>,
}

impl VisualMotionQueue {
    /// Cancels any active flight and discards pending vertical steps.
    pub(crate) fn cancel(&mut self) {
        self.in_flight = None;
        self.next_gen = self.next_gen.wrapping_add(1);
        self.pending.clear();
    }

    pub(super) fn is_in_flight_for(
        &self,
        document: DocumentId,
        pane: PaneId,
        projection: ProjectionPolicy,
        revision: Revision,
    ) -> bool {
        matches!(
            self.in_flight,
            Some((_, d, p, proj, rev))
                if d == document && p == pane && proj == projection && rev == revision
        )
    }

    pub(super) fn begin(
        &mut self,
        document: DocumentId,
        pane: PaneId,
        projection: ProjectionPolicy,
        revision: Revision,
    ) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        let flight = self.next_gen;
        self.in_flight = Some((flight, document, pane, projection, revision));
        flight
    }

    pub(super) fn enqueue(&mut self, up: bool, extend: bool) {
        if self.pending.len() < MAX_QUEUED_VISUAL_STEPS {
            self.pending.push_back(QueuedVisualStep { up, extend });
        }
    }

    pub(super) fn finish_and_pop(
        &mut self,
        flight_gen: u64,
        drop_direction: Option<bool>,
    ) -> Option<QueuedVisualStep> {
        if !matches!(self.in_flight, Some((g, ..)) if g == flight_gen) {
            return None;
        }
        self.in_flight = None;
        if let Some(dir) = drop_direction {
            while self.pending.front().is_some_and(|s| s.up == dir) {
                self.pending.pop_front();
            }
        }
        self.pending.pop_front()
    }

    pub(super) fn abort_if_matching(&mut self, flight_gen: u64) {
        if matches!(self.in_flight, Some((g, ..)) if g == flight_gen) {
            self.in_flight = None;
            self.pending.clear();
        }
    }
}

/// One contiguous non-omitted run slice in a leaf's rendered text, mapping
/// leaf-local rendered UTF-8 bytes `[rendered_start, rendered_start + len)` to
/// source `BufferOffset` range `[buffer_start, buffer_start + len)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RenderedSegment {
    pub(super) rendered_start: usize,
    pub(super) rendered_len: usize,
    pub(super) buffer_start: BufferOffset,
    pub(super) buffer_end: BufferOffset,
    pub(super) identity: bool,
}

/// A leaf's presentation identity for visual motion: its element key, optional
/// virtualized row key, rendered-to-source segment table, and line height.
#[derive(Clone)]
pub(super) struct VisualLeaf {
    /// Top-level block index for document blocks, or `None` for the synthetic trailing line.
    pub(super) block_index: Option<usize>,
    /// The `leaf-b{block}-{leaf}` (or trailing caret) key the view painted it with.
    pub(super) key: String,
    /// The focused-pane `El::virtual_rows` row key when the document is virtualized.
    pub(super) vrow_key: Option<String>,
    /// Non-omitted rendered runs in presentation order (skipping ready inline math
    /// and unrevealed footnote widgets just like `leaf_display` and `pointer::resolve`).
    pub(super) segments: Vec<RenderedSegment>,
    /// Total rendered UTF-8 bytes handed to Rune; probes clamp to this.
    pub(super) rendered_len: usize,
    /// Source offset used when a leaf has zero rendered text bytes (empty line,
    /// trailing empty line, or widget-only inline-math leaf).
    pub(super) fallback_buffer: BufferOffset,
    /// Line box height in points from the leaf's active `TextStyle::line_px()`.
    pub(super) line_px: f32,
    /// Minimum number of visual rows from explicit hard newlines inside this leaf (`>= 1`).
    pub(super) hard_lines: usize,
    /// `true` for decorative non-text blocks in rendered modes (e.g. Live `ThematicBreak`
    /// hairline) that multi-hop vertical seeking should skip across while keeping `goal_x`.
    pub(super) non_text_island: bool,
}

impl VisualLeaf {
    /// Converts a Rune leaf-local rendered UTF-8 byte offset back to a source
    /// [`BufferOffset`] on a valid grapheme boundary.
    pub(super) fn rendered_to_buffer(&self, text: &Rope, rendered_byte: usize) -> BufferOffset {
        let local = rendered_byte.min(self.rendered_len);
        for seg in &self.segments {
            let end = seg.rendered_start + seg.rendered_len;
            if local <= end {
                let raw = if seg.identity {
                    let delta = local
                        .saturating_sub(seg.rendered_start)
                        .min(seg.rendered_len);
                    BufferOffset::new(seg.buffer_start.get() + delta)
                } else {
                    let mid = seg.rendered_start + (seg.rendered_len / 2);
                    if local <= mid {
                        seg.buffer_start
                    } else {
                        seg.buffer_end
                    }
                };
                return snap_to_grapheme(text, raw);
            }
        }
        snap_to_grapheme(text, self.fallback_buffer)
    }
}

/// Lifecycle fence captured synchronously when an async visual motion starts and
/// verified in every callback and fallback branch so stale reads can never mutate
/// a newly focused window, document, split pane, projection, or edited revision.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct VisualFence {
    /// Originating Rune window key.
    pub(super) window_key: String,
    /// Active document at key-press time.
    pub(super) document: DocumentId,
    /// Active pane at key-press time.
    pub(super) pane: PaneId,
    /// Active dock slot at key-press time.
    pub(super) dock_slot: crate::dock::PaneSlotId,
    /// Active projection policy at key-press time.
    pub(super) projection: ProjectionPolicy,
    /// Document text revision at key-press time.
    pub(super) revision: Revision,
    /// Layout/typography/viewport fingerprint at key-press time.
    pub(super) layout_fingerprint: u64,
}

/// What the key handler learns synchronously, before any pick read.
#[derive(Clone)]
pub(super) struct VisualPrep {
    /// Full context fence verified in every async callback and fallback.
    pub(super) fence: VisualFence,
    /// Permanent split-pane element key prefix (`""` or `"pane-N-"`, #549).
    pub(super) key_prefix: String,
    /// `true` for Up, `false` for Down.
    pub(super) up: bool,
    /// Whether the selection anchor stays (Shift).
    pub(super) extend: bool,
    /// The primary anchor, kept when `extend` holds.
    pub(super) anchor: BufferOffset,
    /// The primary head at key time. Landing re-checks it: a newer key press
    /// or pointer hit that moved the caret while the reads were in flight
    /// makes this move stale, and the stale move must not clobber it.
    pub(super) head: BufferOffset,
    /// The remembered column when it still belongs to this exact context and caret.
    pub(super) goal: Option<f32>,
    /// Measured visual line midpoint when the caret sits at a soft-wrap boundary
    /// with [`crate::state::CaretAffinity::Upstream`].
    pub(super) upstream_row_y: Option<f32>,
    /// The leaf that presents the caret.
    pub(super) leaf: VisualLeaf,
    /// The leaf visually above, when any.
    pub(super) previous: Option<VisualLeaf>,
    /// The leaf visually below, when any.
    pub(super) next: Option<VisualLeaf>,
    /// Number of multi-hop virtual scroll / non-text skip rounds attempted so far (`<= MAX_SEEK_HOPS`).
    pub(super) seek_hops: u8,
    /// Virtual row key already scrolled into view for the current seek candidate so
    /// an unmounted leaf inside a mounted non-text row advances to the next block.
    pub(super) seek_scrolled_vrow: Option<String>,
    /// Generation token linking this flight back to [`VisualMotionQueue`].
    pub(super) flight_gen: u64,
}

impl VisualPrep {
    pub(super) fn scroll_key(&self) -> String {
        format!("{}document-scroll", self.key_prefix)
    }
}

/// How the synchronous preparation decided to serve the key.
pub(super) enum VisualOutcome {
    /// No active document: the key is not ours to claim.
    NoDocument,
    /// Measured layout cannot serve this move (multiple carets or a caret past
    /// the last painted leaf): logical rows take over.
    Legacy,
    /// Ready to queue the layout reads. Boxed so the outcome variants stay
    /// small while the prep carries the neighbour leaves.
    Prepared(Box<VisualPrep>),
}

/// Adaptive micro-step context for same-leaf vertical probes across
/// variable-height lines (e.g. a wrapped line containing tall inline math).
#[derive(Clone, Copy)]
pub(super) struct AdaptiveProbe {
    pub(super) leaf_rect: [f32; 4],
    pub(super) step_px: f32,
    pub(super) attempts: u8,
}

/// Visual row metadata captured when a vertical probe hits the trailing edge
/// of a soft-wrapped visual line, so [`super::visual_land::land`] can preserve
/// [`crate::state::CaretAffinity::Upstream`] on soft-wrap boundaries.
#[derive(Clone, Copy)]
pub(super) struct UpstreamProbeHint {
    pub(super) row_y: f32,
    pub(super) right_dx: f32,
}

/// One probe step: queue this point, reveal an unmounted virtualized neighbour,
/// or skip the probe for an already-known target.
pub(super) enum Probe {
    /// Queue `text_offset_at` at this point in this leaf's text.
    At {
        /// The leaf to probe.
        leaf: VisualLeaf,
        /// Measured window rect `[x, y, w, h]` of `leaf`.
        leaf_rect: [f32; 4],
        /// Window-x of the goal column.
        x: f32,
        /// Window-y of the target row's middle.
        y: f32,
        /// Present for same-leaf vertical probes so variable-height lines can
        /// micro-step if the initial probe lands back on the starting line.
        adaptive: Option<AdaptiveProbe>,
    },
    /// The target neighbour exists logically but is not mounted (e.g. past
    /// virtualized overscan or non-leaf island): reveal/re-measure or fall back.
    UnmountedNeighbour(VisualLeaf),
    /// No probe needed: the target is already known.
    Resolved(VisualTarget),
}

/// The probe-resolved target of one visual step.
pub(super) enum VisualTarget {
    /// Land at this rendered UTF-8 byte inside this leaf, with optional
    /// soft-wrap upstream affinity metadata when the probe hit a visual line end.
    Byte(VisualLeaf, usize, Option<UpstreamProbeHint>),
    /// Land directly at a resolved buffer offset (e.g. a 2D table cell matched by `goal_x`),
    /// along with its optional virtual row key for scroll-reveal.
    Buffer(BufferOffset, Option<String>),
    /// No visual row lies in this direction: the move goes to the document
    /// start (Up) or end (Down), like the logical fallback and platform
    /// text fields.
    Edge,
}

/// The rects `read_layout` returns for the caret and the probe candidates;
/// the last pending read resolves the probe.
#[derive(Default)]
pub(super) struct Geometry {
    pub(super) caret: Option<[f32; 4]>,
    pub(super) leaf: Option<[f32; 4]>,
    pub(super) previous: Option<[f32; 4]>,
    pub(super) next: Option<[f32; 4]>,
    pub(super) pending: usize,
}

/// Which rect a queued `read_layout` fills.
#[derive(Clone, Copy)]
pub(super) enum Slot {
    Caret,
    Leaf,
    Previous,
    Next,
}

/// Computes a deterministic fingerprint of horizontal layout geometry and
/// typography so font, size, letter-spacing, page width, scale, or split-pane
/// width changes invalidate any cached visual `goal_x`.
pub(super) fn visual_layout_fingerprint(state: &impl WorkbenchRead) -> u64 {
    let window = state.window();
    let mut hasher = DefaultHasher::new();
    window.display_scale.to_bits().hash(&mut hasher);
    window
        .editor_scroll_rect
        .map(|r| (r[0].to_bits(), r[2].to_bits()))
        .hash(&mut hasher);
    window
        .last_window_size
        .map(|s| s[0].to_bits())
        .hash(&mut hasher);
    window.sub.dock.active_pane.hash(&mut hasher);
    window.settings_panel.with_applied(|settings| {
        let t = &settings.typography;
        t.font_size.to_bits().hash(&mut hasher);
        t.line_height.to_bits().hash(&mut hasher);
        t.paragraph_spacing.to_bits().hash(&mut hasher);
        t.leaf_spacing.to_bits().hash(&mut hasher);
        t.letter_spacing.to_bits().hash(&mut hasher);
        t.page_margin.to_bits().hash(&mut hasher);
        t.max_line_width.to_bits().hash(&mut hasher);
        t.live_line_numbers.hash(&mut hasher);
        t.heading_badge.hash(&mut hasher);
        t.font_family.hash(&mut hasher);
        t.mono_font_family.hash(&mut hasher);
    });
    let sheet = crate::settings_host::applied_stylesheet(state, window.last_system_dark.get());
    let theme = crate::settings_host::applied_theme(state, window.last_system_dark.get());
    theme.source.size.to_bits().hash(&mut hasher);
    theme.source.line_px().to_bits().hash(&mut hasher);
    sheet.paragraph.font.size.to_bits().hash(&mut hasher);
    sheet.paragraph.font.line_px().to_bits().hash(&mut hasher);
    sheet.heading(1).font.size.to_bits().hash(&mut hasher);
    sheet.heading(1).font.line_px().to_bits().hash(&mut hasher);
    sheet.code_block.font.size.to_bits().hash(&mut hasher);
    sheet.quote.font.size.to_bits().hash(&mut hasher);
    hasher.finish()
}

/// Builds a [`VisualLeaf`] for a projected `LeafSnapshot`, omitting ready inline
/// math and unrevealed footnote spans identically to `leaf_display` and
/// `pointer::resolve`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_visual_leaf(
    state: &WorkbenchState,
    window: &crate::state::WindowState,
    key_prefix: &str,
    document: &DocumentSession,
    id: DocumentId,
    block_index: usize,
    block_count: usize,
    leaf: &crate::document::LeafSnapshot,
    policy: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    math_enabled: bool,
    theme: crate::theme::WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
) -> VisualLeaf {
    let is_live = policy.is_rendered();
    let in_quote = leaf
        .containers
        .iter()
        .any(|c| matches!(c, pica_editor::Container::Quote));
    let line_px = crate::view::leaf_font(leaf, is_live, in_quote, theme, sheet).line_px();
    let omitted = crate::pointer::omitted_inline_spans_for_leaf(
        state,
        document,
        block_index,
        leaf,
        policy,
        reveal,
        math_enabled,
        sheet,
        scale,
    );
    let inline_annotations = if is_live
        && !matches!(
            leaf.kind,
            pica_editor::LeafKind::CodeBlock { .. }
                | pica_editor::LeafKind::MathBlock
                | pica_editor::LeafKind::Frontmatter
                | pica_editor::LeafKind::HtmlBlock
                | pica_editor::LeafKind::Table
                | pica_editor::LeafKind::Blank
        ) {
        let ann = crate::view::collect_inline_rich_annotations(
            document.syntax(),
            document.text(),
            block_index,
            &leaf.range,
            reveal,
            policy.is_read_only(),
        );
        (!ann.replacements.is_empty()).then_some(ann)
    } else {
        None
    };
    let mut segments = Vec::with_capacity(leaf.runs.len());
    let mut rendered_len = 0usize;
    let mut hard_newlines = 0usize;
    for run in &leaf.runs {
        if omitted
            .iter()
            .any(|m| m.start <= run.range.start && run.range.end <= m.end)
        {
            continue;
        }
        if let Some(ann) = inline_annotations.as_ref()
            && let Some(proj) = crate::view::RunProjection::build(
                &run.range,
                &run.text,
                rendered_len,
                &ann.replacements,
            )
        {
            hard_newlines += proj
                .rendered_text
                .as_bytes()
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            for piece in proj.pieces {
                match piece {
                    crate::view::ProjectedPiece::Identity { src, dst } => {
                        segments.push(RenderedSegment {
                            rendered_start: dst.start,
                            rendered_len: dst.len(),
                            buffer_start: src.start,
                            buffer_end: src.end,
                            identity: true,
                        });
                    }
                    crate::view::ProjectedPiece::Replaced { src, dst } => {
                        if dst.start < dst.end {
                            segments.push(RenderedSegment {
                                rendered_start: dst.start,
                                rendered_len: dst.len(),
                                buffer_start: src.start,
                                buffer_end: src.end,
                                identity: false,
                            });
                        }
                    }
                }
            }
            rendered_len = proj.rendered_range.end;
            continue;
        }
        let len = run.text.len();
        hard_newlines += run.text.as_bytes().iter().filter(|&&b| b == b'\n').count();
        segments.push(RenderedSegment {
            rendered_start: rendered_len,
            rendered_len: len,
            buffer_start: run.range.start,
            buffer_end: run.range.end,
            identity: true,
        });
        rendered_len += len;
    }
    let non_text_island = is_live
        && ((matches!(leaf.kind, pica_editor::LeafKind::ThematicBreak)
            && !crate::document::leaf_touches_reveal(&leaf.range, document.text(), reveal))
            || (matches!(
                leaf.kind,
                pica_editor::LeafKind::Definition | pica_editor::LeafKind::HtmlBlock
            ) && leaf.runs.is_empty()));
    let stable_id = window
        .virtual_height_table
        .borrow()
        .stable_id(id, block_index);
    VisualLeaf {
        block_index: Some(block_index),
        key: format!(
            "{key_prefix}{}",
            crate::document::stable_leaf_key(stable_id, leaf.index)
        ),
        vrow_key: crate::view::virtual_row_key_stable(id, Some(stable_id), block_count)
            .map(|k| format!("{key_prefix}{k}")),
        segments,
        rendered_len,
        fallback_buffer: leaf.content_range.start,
        line_px,
        hard_lines: hard_newlines + 1,
        non_text_island,
    }
}

/// Builds the synthetic trailing empty line leaf presented after a final newline
/// (or in an empty document).
pub(super) fn build_trailing_visual_leaf(
    key_prefix: &str,
    id: DocumentId,
    block_count: usize,
    text_end: BufferOffset,
    policy: ProjectionPolicy,
    theme: crate::theme::WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
) -> VisualLeaf {
    let trailing_line_px = if !policy.is_rendered() {
        theme.source.line_px()
    } else {
        sheet.paragraph.font.line_px()
    };
    VisualLeaf {
        block_index: None,
        key: format!("{key_prefix}{}", crate::view::TRAILING_CARET_KEY),
        vrow_key: crate::view::virtual_row_key_stable(id, None, block_count)
            .map(|k| format!("{key_prefix}{k}")),
        segments: Vec::new(),
        rendered_len: 0,
        fallback_buffer: text_end,
        line_px: trailing_line_px,
        hard_lines: 1,
        non_text_island: false,
    }
}
