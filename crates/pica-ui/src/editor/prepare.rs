//! Preparing a frame: the visible blocks, their shaped layouts, measured
//! heights written back, and the selection and caret geometry.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Bounds, Context, Pixels, Window};
use pica_buffer::{BufferOffset, Rope};
use pica_editor::{
    FoldSource, HeightState, ProjectionPolicy, ScrollAnchor, ViewportProjection, present_block,
};
use pica_markdown::SyntaxTree;

use super::{EditorView, LayoutSignature, estimator_of};
use crate::canvas::{
    BlockLayout, BlockLayoutCache, BlockOffset, BuildContext, DiagnosticUnderline, Focus,
    LayoutKey, LazyHeights, LazySource, Mode, PlacedBlock, PreparedFrame, Rect, Request,
    ScrollbarGeometry, Viewing, block_gap, caret_rect, clamp_anchor, compute, layout_block,
    layout_cached, scroll_by,
};
use crate::editor::DirtyFlags;
use crate::fence::FenceContext;
use crate::highlight::code_body_range;
use crate::math::MathContext;
use crate::media::MediaContext;
use crate::theme::Theme;

/// The ranges whose Markdown syntax must stay visible: every selection and
/// the whole IME composition. The composition's selected subrange is often
/// only its caret, so the marked range is added on its own — otherwise the
/// delimiters the composition touches fold while it is typed (#58).
fn reveal_ranges(pane: &pica_editor::PaneState) -> Vec<Range<BufferOffset>> {
    let mut reveal: Vec<Range<BufferOffset>> =
        pane.selections().iter().map(|s| s.range()).collect();
    if let Some(marked) = pane.marked_range() {
        reveal.push(marked);
    }
    reveal
}

/// How many times a reveal re-resolves the frame while it homes in.
const REVEAL_PASSES: usize = 3;
/// How many times a frame re-resolves after measured heights moved blocks.
const MEASURE_PASSES: usize = 4;

/// Counters of the last prepared frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameStats {
    /// Blocks that were laid out (shaped) because the cache missed.
    pub layouts: u64,
    /// Blocks served from the layout cache.
    pub cache_hits: u64,
    /// Visible blocks.
    pub visible_blocks: usize,
    /// Leaves of the visible blocks that were shaped; a huge block laid out
    /// by window shapes only the groups of leaves near the view.
    pub shaped_leaves: usize,
    /// Visible wavy diagnostic segments.
    pub diagnostic_underlines: usize,
    /// Visible transient Agent-decoration segments.
    pub agent_decorations: usize,
    /// The scroll position of the frame.
    pub scroll_top: f32,
    /// `true` when the previous frame's geometry was reused (a caret blink).
    pub reused: bool,
    /// Time spent preparing the frame.
    pub elapsed: Duration,
}

/// One pass over the visible blocks.
struct Pass {
    blocks: Vec<PlacedBlock>,
    scroll_top: f32,
    /// `(block, height)` pairs whose stored height is missing or wrong.
    updates: Vec<(usize, f32)>,
    /// The anchor, when it had to move into the scrollable range.
    clamped: Option<ScrollAnchor>,
}

impl Pass {
    fn empty() -> Self {
        Self {
            blocks: Vec::new(),
            scroll_top: 0.0,
            updates: Vec::new(),
            clamped: None,
        }
    }
}

/// What laying a block out reads: the document, the map and the shaper.
struct LayoutSource<'a> {
    build: BuildContext<'a>,
    text: &'a Rope,
    syntax: &'a SyntaxTree,
    map: &'a ViewportProjection,
    width_bits: u32,
    theme_epoch: u64,
    scale_bits: u32,
    document_path: Arc<str>,
}

/// The inputs of one frame's layout that do not change while measuring.
struct Metrics {
    width: f32,
    content_left: f32,
    padding_top: f32,
    viewport: f32,
    mode: Mode,
    theme_epoch: u64,
}

impl EditorView {
    /// Resolves the frame for `bounds`: reuses the last one when only the
    /// caret changed, otherwise recomputes the visible blocks.
    pub(crate) fn prepare(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Arc<PreparedFrame> {
        let started = Instant::now();
        let theme = Theme::current(cx);
        let mut dirty = std::mem::take(&mut self.dirty);
        if self
            .signature
            .is_some_and(|signature| signature.theme_epoch != theme.epoch)
        {
            dirty |= DirtyFlags::THEME;
        }
        if dirty.is_caret_only()
            && let Some(previous) = &self.prepared
            && previous.bounds == bounds
        {
            self.stats = FrameStats {
                reused: true,
                visible_blocks: previous.blocks.len(),
                shaped_leaves: previous.shaped_leaves,
                diagnostic_underlines: previous.diagnostics.len(),
                agent_decorations: previous.agent_decorations.len(),
                scroll_top: previous.scroll_top,
                elapsed: started.elapsed(),
                ..FrameStats::default()
            };
            return Arc::clone(previous);
        }
        let metrics = self.metrics(&theme, bounds, cx);
        self.sync_render_epoch(theme.epoch);
        if self.map.is_none() || dirty.needs_display_map() {
            self.rebuild_map(cx);
        }
        let before = self.cache.stats();
        self.cache.begin_frame();
        self.lazy.begin_frame();
        let mut resolved = self.resolve_blocks(&theme, &metrics, window, cx);
        if let Some(offset) = self.pending_reveal.take() {
            for _ in 0..REVEAL_PASSES {
                if !self.scroll_towards(offset, &theme, &metrics, &resolved, cx) {
                    break;
                }
                resolved = self.resolve_blocks(&theme, &metrics, window, cx);
            }
        }
        let (blocks, scroll_top) = resolved;
        self.cache.end_frame();
        self.lazy.end_frame();
        self.spawn_math(cx);
        self.spawn_media(cx);
        self.spawn_players(cx);
        self.spawn_fence(cx);
        self.spawn_highlighting(cx);
        if dirty.contains(DirtyFlags::DIAGNOSTICS) {
            let doc = self.doc;
            self.diagnostics = self
                .model
                .update(cx, |model, cx| model.diagnostics(doc, cx))
                .unwrap_or_default();
        }
        let frame = Arc::new(self.geometry(&theme, &metrics, bounds, blocks, scroll_top, cx));
        let after = self.cache.stats();
        self.stats = FrameStats {
            layouts: after.misses - before.misses,
            cache_hits: after.hits - before.hits,
            visible_blocks: frame.blocks.len(),
            shaped_leaves: frame.shaped_leaves,
            diagnostic_underlines: frame.diagnostics.len(),
            agent_decorations: frame.agent_decorations.len(),
            scroll_top: frame.scroll_top,
            reused: false,
            elapsed: started.elapsed(),
        };
        self.prepared = Some(Arc::clone(&frame));
        frame
    }

    /// The layout-wide numbers for `bounds`; a change of width, theme or
    /// projection starts a new width epoch and marks measured heights stale.
    fn metrics(
        &mut self,
        theme: &Theme,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) -> Metrics {
        let full = f32::from(bounds.size.width);
        let width =
            (full - 2.0 * theme.page_margin).clamp(120.0, theme.column_max_width.max(120.0));
        let policy = self.projection(cx);
        let signature = LayoutSignature {
            width_bits: width.to_bits(),
            theme_epoch: theme.epoch,
            policy,
        };
        if self.signature != Some(signature) {
            self.signature = Some(signature);
            self.width_epoch += 1;
            let (doc, pane, epoch) = (self.doc, self.pane, self.width_epoch);
            self.model.update(cx, |model, _| {
                model.configure_document(doc, |document| {
                    document.set_height_estimator(estimator_of(theme));
                    if let Some(state) = document.pane_mut(pane) {
                        state.mark_heights_stale_except(epoch);
                    }
                });
            });
        }
        let padding_top = if policy == ProjectionPolicy::RawSource {
            0.0
        } else {
            theme.page_padding_y
        };
        Metrics {
            width,
            content_left: ((full - width) / 2.0).max(0.0),
            padding_top,
            viewport: (f32::from(bounds.size.height) - padding_top).max(0.0),
            mode: Mode::of(policy),
            theme_epoch: theme.epoch,
        }
    }

    /// Rebuilds the display map when something it depends on changed since it
    /// was built; handlers call it before reading folds.
    pub(crate) fn sync_map(&mut self, cx: &mut Context<Self>) {
        if self.map.is_none() || self.dirty.needs_display_map() {
            self.rebuild_map(cx);
        }
    }

    /// The layout of top-level block `index` at the width of the last frame,
    /// from the cache or shaped now; vertical caret motion needs blocks that
    /// are not on screen. A huge block is shaped around `focus` only.
    pub(crate) fn block_layout(
        &mut self,
        (index, focus): (usize, Focus),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(BufferOffset, Arc<BlockLayout>)> {
        let width = self.prepared.as_ref()?.content_width;
        self.sync_map(cx);
        let theme = Theme::current(cx);
        let model = self.model.clone();
        let model = model.read(cx);
        let document = model.document(self.doc)?;
        let document_path = model.session().document_path(self.doc)?;
        let root = model.session().root();
        let map = self.map.as_ref()?;
        let reveal: Vec<Range<BufferOffset>> = document
            .pane(self.pane)
            .map(reveal_ranges)
            .unwrap_or_default();
        let scale = window.scale_factor();
        let source = LayoutSource {
            build: BuildContext {
                metadata_enabled: self.metadata_enabled,
                theme: &theme,
                text_system: window.text_system(),
                width,
                mode: Mode::of(map.policy()),
                math: MathContext {
                    store: self.math.as_deref(),
                    reveal: &reveal,
                    scale,
                },
                media: MediaContext {
                    store: &self.media,
                    playback_enabled: self.note_media_enabled,
                    players: &self.players,
                    reveal: &reveal,
                    root,
                    document: document_path.as_str(),
                },
                fences: self.fences.as_deref().map(|store| FenceContext {
                    store,
                    reveal: &reveal,
                    scale,
                }),
                highlighting: self.highlighting.as_ref(),
                revision: document.revision(),
                syntax: document.syntax(),
            },
            text: document.text(),
            syntax: document.syntax(),
            map,
            width_bits: width.to_bits(),
            theme_epoch: theme.epoch,
            scale_bits: scale.to_bits(),
            document_path: Arc::from(document_path.as_str()),
        };
        let last = index + 1 == document.syntax().top_level_count();
        layout_visible(
            (&mut self.cache, &mut self.lazy),
            &source,
            (index, last),
            &Viewing::Around(focus),
        )
        .map(|(origin, layout, _)| (origin, layout))
    }

    /// Moves the scroll anchor towards showing the caret at `offset`; `true`
    /// when it moved. A caret in a visible block is placed exactly; for any
    /// other block the estimated heights give a first approximation that the
    /// next pass refines.
    fn scroll_towards(
        &mut self,
        offset: BufferOffset,
        theme: &Theme,
        metrics: &Metrics,
        resolved: &(Vec<PlacedBlock>, f32),
        cx: &mut Context<Self>,
    ) -> bool {
        let (blocks, scroll_top) = resolved;
        let end = self
            .model
            .read(cx)
            .document(self.doc)
            .map_or(BufferOffset::ZERO, |document| document.text().end());
        let caret = caret_of(blocks, offset, end, theme.caret_width, 0.0);
        let delta = if let Some(caret) = caret {
            if caret.y < 0.0 {
                caret.y
            } else if caret.y + caret.h > metrics.viewport {
                caret.y + caret.h - metrics.viewport
            } else {
                return false;
            }
        } else {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return false;
            };
            let Some(heights) = document.pane(self.pane).map(|pane| pane.heights()) else {
                return false;
            };
            let Some(index) = heights.block_at_offset(offset) else {
                return false;
            };
            let top = heights.y_of_block(index).get();
            let height = heights.get(index).map_or(0.0, |block| block.height.get());
            let target = if top < *scroll_top {
                top
            } else {
                top + height - metrics.viewport
            };
            target - scroll_top
        };
        if delta == 0.0 || (caret.is_none() && delta.abs() < 0.5) {
            // Estimate-only approaches keep their small dead zone, but a laid
            // out caret must be fully visible even when fixed-point block
            // totals leave a fraction-of-a-pixel overflow.
            return false;
        }
        let (doc, pane, viewport) = (self.doc, self.pane, metrics.viewport);
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| {
                let anchor = scroll_by(state.heights(), state.scroll_anchor(), delta, viewport);
                state.set_scroll_anchor(anchor);
            });
        });
        true
    }

    /// Rebuilds the display map from the document, the projection and the
    /// reveal set (the selections plus the IME marked range), reusing
    /// unchanged blocks of the old map.
    fn rebuild_map(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.model.read(cx).document(self.doc) else {
            return;
        };
        let Some(pane) = document.pane(self.pane) else {
            return;
        };
        let policy = pane.projection();
        let revision = document.revision();
        let reveal: Vec<Range<BufferOffset>> = reveal_ranges(pane);
        if self.map.as_ref().is_some_and(|map| {
            map.policy() == policy
                && self.map_revision == Some(revision)
                && self.map_reveal == reveal
        }) {
            return;
        }
        if let Some(store) = &self.highlighting {
            store.advance_revision(revision);
        }
        let current_policy = self.map.as_ref().map(ViewportProjection::policy);
        if current_policy != Some(policy) {
            // The remembered heights belong to the layouts: they swap together.
            let inactive_lazy = self.inactive_lazy.take();
            let (cached, cached_lazy) = match self.inactive_cache.take() {
                Some((cached_policy, cache)) if cached_policy == policy => {
                    (Some(cache), inactive_lazy)
                }
                _ => (None, None),
            };
            let previous_cache = std::mem::replace(&mut self.cache, cached.unwrap_or_default());
            let previous_lazy = std::mem::replace(&mut self.lazy, cached_lazy.unwrap_or_default());
            if let Some(current_policy) = current_policy {
                self.inactive_cache = Some((current_policy, previous_cache));
                self.inactive_lazy = Some(previous_lazy);
            }
        }
        let current = self
            .map
            .take()
            .map(|map| super::ViewportProjectionSnapshot {
                map,
                revision: self.map_revision.take().unwrap_or(revision),
                reveal: std::mem::take(&mut self.map_reveal),
            });
        let mut inactive = self.inactive_map.take();
        let can_restore = inactive.as_ref().is_some_and(|snapshot| {
            snapshot.map.policy() == policy
                && snapshot.revision == revision
                && snapshot.reveal == reveal
        });
        if can_restore && let Some(snapshot) = inactive.take() {
            self.map = Some(snapshot.map);
            self.map_revision = Some(snapshot.revision);
            self.map_reveal = snapshot.reveal;
            self.inactive_map = current.filter(|snapshot| snapshot.revision == revision);
            return;
        }
        let previous = current
            .as_ref()
            .filter(|snapshot| snapshot.map.policy() == policy)
            .or_else(|| {
                inactive
                    .as_ref()
                    .filter(|snapshot| snapshot.map.policy() == policy)
            })
            .map(|snapshot| &snapshot.map);
        let map = ViewportProjection::new(
            document.text(),
            document.syntax(),
            policy,
            &reveal,
            previous,
        );
        self.inactive_map = match current {
            Some(snapshot) if snapshot.map.policy() != policy => Some(snapshot),
            _ => inactive.filter(|snapshot| snapshot.map.policy() != policy),
        }
        .filter(|snapshot| snapshot.revision == revision);
        self.map_revision = Some(revision);
        self.map_reveal = reveal;
        self.map = Some(map);
    }

    /// Lays out the visible blocks, writes measured heights back and repeats
    /// until the heights hold still; returns the blocks and the scroll top.
    fn resolve_blocks(
        &mut self,
        theme: &Theme,
        metrics: &Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<PlacedBlock>, f32) {
        let mut result = (Vec::new(), 0.0);
        for pass in 0..=MEASURE_PASSES {
            let Pass {
                blocks,
                scroll_top,
                updates,
                clamped,
            } = self.layout_pass(theme, metrics, window, cx);
            result = (blocks, scroll_top);
            if updates.is_empty() && clamped.is_none() {
                break;
            }
            let (doc, pane, epoch) = (self.doc, self.pane, self.width_epoch);
            self.model.update(cx, |model, _| {
                model.update_pane(doc, pane, |state| {
                    for (index, height) in updates {
                        state.set_block_measured(index, pica_editor::Pixels::new(height), epoch);
                    }
                    if let Some(anchor) = clamped {
                        state.set_scroll_anchor(anchor);
                    }
                });
            });
            if pass == MEASURE_PASSES {
                // Still moving after the last pass: finish on the next frame.
                self.dirty |= super::DirtyFlags::SCROLL;
                cx.notify();
            }
        }
        result
    }

    /// One pass: the frame for the current heights, every visible block laid
    /// out, and the heights that differ from the stored ones.
    fn layout_pass(
        &mut self,
        theme: &Theme,
        metrics: &Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pass {
        let model = self.model.clone();
        let model = model.read(cx);
        let epoch = self.width_epoch;
        let Some((document, pane)) = model
            .document(self.doc)
            .and_then(|d| Some((d, d.pane(self.pane)?)))
        else {
            return Pass::empty();
        };
        let Some(document_path) = model.session().document_path(self.doc) else {
            return Pass::empty();
        };
        let root = model.session().root();
        let Some(map) = self.map.as_ref() else {
            return Pass::empty();
        };
        let anchor = pane.scroll_anchor();
        let clamped = clamp_anchor(pane.heights(), anchor, metrics.viewport);
        let frame = compute(pane.heights(), clamped, metrics.viewport);
        let reveal: Vec<Range<BufferOffset>> = reveal_ranges(pane);
        let scale = window.scale_factor();
        let source = LayoutSource {
            build: BuildContext {
                metadata_enabled: self.metadata_enabled,
                theme,
                text_system: window.text_system(),
                width: metrics.width,
                mode: metrics.mode,
                math: MathContext {
                    store: self.math.as_deref(),
                    reveal: &reveal,
                    scale,
                },
                media: MediaContext {
                    store: &self.media,
                    playback_enabled: self.note_media_enabled,
                    players: &self.players,
                    reveal: &reveal,
                    root,
                    document: document_path.as_str(),
                },
                fences: self.fences.as_deref().map(|store| FenceContext {
                    store,
                    reveal: &reveal,
                    scale,
                }),
                highlighting: self.highlighting.as_ref(),
                revision: document.revision(),
                syntax: document.syntax(),
            },
            text: document.text(),
            syntax: document.syntax(),
            map,
            width_bits: metrics.width.to_bits(),
            theme_epoch: metrics.theme_epoch,
            scale_bits: scale.to_bits(),
            document_path: Arc::from(document_path.as_str()),
        };
        let block_count = document.syntax().top_level_count();
        let mut blocks = Vec::with_capacity(frame.blocks.len());
        let mut updates = Vec::new();
        let mut drift = 0.0;
        for visible in &frame.blocks {
            let last = visible.index + 1 == block_count;
            let view = -visible.top..metrics.viewport - visible.top;
            let Some((origin, layout, moved)) = layout_visible(
                (&mut self.cache, &mut self.lazy),
                &source,
                (visible.index, last),
                &Viewing::Window(view),
            ) else {
                continue;
            };
            if blocks.is_empty() {
                // Only the block at the top of the viewport can move content
                // that is on screen by laying out what lies above it.
                drift = moved;
            }
            let stale = pane.heights().get(visible.index).is_none_or(|block| {
                block.state != HeightState::Measured
                    || block.width_epoch != epoch
                    || (block.height.get() - layout.height).abs() > 0.01
            });
            if stale {
                updates.push((visible.index, layout.height));
            }
            blocks.push(PlacedBlock {
                index: visible.index,
                top: visible.top,
                origin,
                layout,
            });
        }
        // Keep what is on screen where it is while groups above the view of
        // a huge block turn from estimates into measurements.
        let settled = ScrollAnchor {
            viewport_offset_y: pica_editor::Pixels::new(clamped.viewport_offset_y.get() - drift),
            ..clamped
        };
        Pass {
            blocks,
            scroll_top: frame.scroll_top,
            updates,
            clamped: (settled != anchor).then_some(settled),
        }
    }

    /// Selection, IME and caret rectangles for the placed blocks.
    fn geometry(
        &self,
        theme: &Theme,
        metrics: &Metrics,
        bounds: Bounds<Pixels>,
        blocks: Vec<PlacedBlock>,
        scroll_top: f32,
        cx: &Context<Self>,
    ) -> PreparedFrame {
        let document = self.model.read(cx).document(self.doc);
        let pane = document.and_then(|document| document.pane(self.pane));
        let doc_end = document.map_or(BufferOffset::ZERO, |document| document.text().end());
        let mut selections = Vec::new();
        let mut agent_decorations = Vec::new();
        let mut diagnostics = Vec::new();
        let mut marked = Vec::new();
        let mut carets = Vec::new();
        if let Some(document) = document {
            for decoration in &self.agent_decorations {
                let Some(range) = document
                    .tracked(decoration.track)
                    .map(|selections| selections.primary().range())
                else {
                    continue;
                };
                if range.is_empty() {
                    agent_decorations.extend(caret_of(
                        &blocks,
                        range.start,
                        doc_end,
                        3.0,
                        metrics.content_left,
                    ));
                } else {
                    agent_decorations.extend(range_rects(&blocks, &range, metrics.content_left));
                }
            }
        }
        if let Some(pane) = pane {
            for selection in pane.selections().iter() {
                selections.extend(range_rects(
                    &blocks,
                    &selection.range(),
                    metrics.content_left,
                ));
                carets.extend(caret_of(
                    &blocks,
                    selection.head,
                    doc_end,
                    theme.caret_width,
                    metrics.content_left,
                ));
            }
            if let Some(range) = pane.marked_range() {
                marked = range_rects(&blocks, &range, metrics.content_left);
            }
            for diagnostic in self.diagnostics.iter() {
                diagnostics.extend(
                    range_rects(&blocks, &diagnostic.span, metrics.content_left)
                        .into_iter()
                        .filter(|rect| rect.w > 0.0)
                        .map(|rect| DiagnosticUnderline {
                            rect,
                            severity: diagnostic.severity,
                        }),
                );
            }
        }
        if blocks.is_empty() {
            carets.push(Rect {
                x: metrics.content_left,
                y: metrics.padding_top,
                w: theme.caret_width,
                h: theme.base_font_size * theme.line_height_ratio,
            });
        }
        let shift = |rects: Vec<Rect>| -> Vec<Rect> {
            rects
                .into_iter()
                .map(|r| r.translated(0.0, metrics.padding_top))
                .collect()
        };
        let scrollbar = pane.and_then(|pane| {
            ScrollbarGeometry::new(
                bounds,
                scroll_top,
                pane.heights().total_height(),
                metrics.viewport,
            )
        });
        let players = self.player_paints(&blocks, metrics.content_left, metrics.padding_top);
        let shaped_leaves = blocks
            .iter()
            .flat_map(|block| &block.layout.leaves)
            .filter(|leaf| !leaf.rows.is_empty() || leaf.grid.is_some())
            .count();
        PreparedFrame {
            bounds,
            content_left: metrics.content_left,
            content_width: metrics.width,
            padding_top: metrics.padding_top,
            scroll_top,
            blocks,
            shaped_leaves,
            agent_decorations: shift(agent_decorations),
            selections: shift(selections),
            diagnostics: diagnostics
                .into_iter()
                .map(|underline| DiagnosticUnderline {
                    rect: underline.rect.translated(0.0, metrics.padding_top),
                    ..underline
                })
                .collect(),
            marked: shift(marked),
            carets: shift(carets),
            scrollbar,
            players,
        }
    }
}

/// Lays out (or fetches from the cache) top-level block `index`; returns where
/// it starts in the buffer, its layout and how far the content above the view
/// moved when a huge block was laid out by window.
fn layout_visible(
    (cache, lazy): (&mut BlockLayoutCache<BlockLayout>, &mut LazyHeights),
    source: &LayoutSource<'_>,
    (index, last): (usize, bool),
    viewing: &Viewing,
) -> Option<(BufferOffset, Arc<BlockLayout>, f32)> {
    let node = source.syntax.top_level_block(index)?;
    let range = node.range();
    let gap = block_gap(source.build.theme, source.build.mode, source.syntax, index);
    let key = LayoutKey {
        green: Arc::clone(node.green()),
        width_bits: source.width_bits,
        theme_epoch: source.theme_epoch,
        fold_state: fold_state(source.map, &range, last, gap.cache_key()),
        reference_epoch: source.syntax.reference_epoch(),
        document_path: Arc::clone(&source.document_path),
    };
    let reveal = source.build.math.reveal;
    let code_body = source
        .build
        .highlighting
        .and_then(|_| code_body_range(&node));
    let current = |layout: &BlockLayout| layout.is_current(range.start, reveal, source.scale_bits);
    let eager = || {
        present_block(source.text, source.syntax, source.map, index)
            .map(|presentation| {
                layout_block(
                    &source.build,
                    source.text,
                    range.start,
                    &presentation,
                    last,
                    code_body.clone(),
                    gap,
                )
            })
            .unwrap_or_else(|| empty_layout(&range))
    };
    let (layout, drift) = layout_cached(
        cache,
        lazy,
        Request {
            source: LazySource {
                build: &source.build,
                text: source.text,
                map: source.map,
                index,
                origin: range.start,
                at_document_end: last,
                gap,
                reveal,
            },
            key,
            viewing,
            is_current: &current,
            eager: &eager,
        },
    );
    Some((range.start, layout, drift))
}

fn empty_layout(range: &Range<BufferOffset>) -> BlockLayout {
    BlockLayout {
        height: 0.0,
        leaves: Vec::new(),
        range: BlockOffset::ZERO..BlockOffset::relative(range.start, range.end),
        math: Vec::new(),
        media: Vec::new(),
        fences: Vec::new(),
        highlight: None,
        windowed: false,
    }
}

/// A digest of everything about a block's folds that shapes its layout,
/// independent of where the block sits.
fn fold_state(
    map: &ViewportProjection,
    range: &Range<BufferOffset>,
    last: bool,
    gap: (u8, u32),
) -> u64 {
    let mut hasher = DefaultHasher::new();
    map.policy().hash(&mut hasher);
    last.hash(&mut hasher);
    gap.hash(&mut hasher);
    for fold in map.folds_in(range) {
        fold.range.start.bytes_since(range.start).hash(&mut hasher);
        fold.range.end.bytes_since(range.start).hash(&mut hasher);
        fold.display_len.hash(&mut hasher);
        fold.kind.hash(&mut hasher);
    }
    hasher.finish()
}

/// The rectangles of `range` over every visible block, relative to the
/// content area, with `left` added to x.
fn range_rects(blocks: &[PlacedBlock], range: &Range<BufferOffset>, left: f32) -> Vec<Rect> {
    let mut out = Vec::new();
    if range.start >= range.end {
        return out;
    }
    for block in blocks {
        let end = block.origin + block.layout.range.end.get();
        if range.end <= block.origin || range.start >= end {
            continue;
        }
        let local = BlockOffset::relative(block.origin, range.start)
            ..BlockOffset::relative(block.origin, range.end);
        for leaf in &block.layout.leaves {
            out.extend(
                leaf.selection_rects(&local)
                    .into_iter()
                    .map(|rect| rect.translated(left, block.top)),
            );
        }
    }
    out
}

/// The caret rectangle at `head`, when its block is visible.
fn caret_of(
    blocks: &[PlacedBlock],
    head: BufferOffset,
    doc_end: BufferOffset,
    width: f32,
    left: f32,
) -> Option<Rect> {
    let block = blocks.iter().find(|block| {
        let end = block.origin + block.layout.range.end.get();
        head >= block.origin && (head < end || (head == end && end == doc_end))
    })?;
    caret_rect(&block.layout, block.origin, head, width)
        .map(|rect| rect.translated(left, block.top))
}
