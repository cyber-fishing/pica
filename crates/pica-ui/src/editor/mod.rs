//! The editor view: one document in one pane, painted by the canvas.

mod actions;
mod activity;
mod dirty;
mod drop;
mod edit;
pub(crate) mod formatter;
mod ime;
mod import;
mod import_insert;
mod import_job;
mod input;
mod island;
pub(crate) use island::PLUGIN as TABLE_PLUGIN;
mod metadata;
mod motion;
mod pointer;
mod position;
mod prepare;

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, CursorStyle, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    MouseButton, Pixels, Point, Render, Subscription, Task, Window, div, point, prelude::*, px,
    size,
};
use pica_buffer::{BufferOffset, Revision, SelectionSet};
use pica_editor::{PaneId, ProjectionPolicy, ViewportProjection};
use pica_markdown::DiagnosticSet;
use pica_workspace::DocumentId;

pub use actions::*;
pub use activity::AgentDecorationSnapshot;
pub use dirty::DirtyFlags;
pub(crate) use drop::{dropped_name, skipped_drop_message};
pub use import_job::ImportCancel;
pub use metadata::ToggleDraft;
pub use motion::Motion;
pub use position::ViewPosition;
pub use prepare::FrameStats;

use crate::canvas::{
    BlockLayout, BlockLayoutCache, EditorCanvasElement, PreparedFrame, ScrollbarGeometry,
};
use crate::fence::FenceStore;
use crate::highlight::{HighlightCacheStats, HighlightStore};
use crate::math::MathStore;
use crate::media::{MediaStore, PlayerStore};
use crate::model::{ModelEvent, WorkspaceModel};
use crate::official_plugins::{ActivePlugins, fence_renderers};
use crate::theme::Theme;

/// Why a view could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EditorError {
    /// The document is not open in the workspace.
    #[error("document {0:?} is not open")]
    UnknownDocument(DocumentId),
    /// The source pane is not attached to the document.
    #[error("pane {0:?} is not attached to the document")]
    UnknownPane(PaneId),
}

/// What an [`EditorView`] announces to the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    /// The text was changed through this view (typing, a command, paste, undo).
    Edited,
    /// The selections changed.
    SelectionChanged,
    /// A clipboard or other editor operation failed without changing text.
    OperationFailed {
        /// A user-readable explanation suitable for the status area.
        message: String,
    },
    /// A non-fatal notice, such as a plain-text clipboard fallback.
    Notice {
        /// A user-readable explanation suitable for the status area.
        message: String,
    },
    /// A large media import started; the workbench may offer to cancel it.
    ImportStarted {
        /// Cancels the import.
        cancel: ImportCancel,
    },
    /// The user cmd-clicked a link.
    LinkActivated {
        /// The resolved destination of the link.
        destination: String,
    },
    /// Files were dropped on a document that cannot import or link them.
    FilesDropped {
        /// The dropped paths, in drop order.
        paths: Vec<std::path::PathBuf>,
    },
}

impl EventEmitter<EditorEvent> for EditorView {}

/// The layout inputs a cached frame depends on besides the document; when
/// they change every measured height is stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutSignature {
    pub width_bits: u32,
    pub theme_epoch: u64,
    pub policy: ProjectionPolicy,
}

/// A restorable projection and the exact inputs it was built from.
#[derive(Clone)]
pub(crate) struct ViewportProjectionSnapshot {
    map: ViewportProjection,
    revision: Revision,
    reveal: Vec<std::ops::Range<BufferOffset>>,
}

/// The pointer's offset inside a dragged scrollbar thumb.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarDrag {
    pub grab_offset: f32,
}

/// An editor for one document, owning one pane of its session.
///
/// One view has one [`FocusHandle`] and, once keyboard input lands, one input
/// handler. The text always lives in the session's `Rope`: the view only keeps
/// derived state (the display map, shaped layouts, the last frame) and reads
/// the document through the [`WorkspaceModel`] whenever it needs it.
pub struct EditorView {
    pub(crate) model: Entity<WorkspaceModel>,
    pub(crate) doc: DocumentId,
    pub(crate) pane: PaneId,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) dirty: DirtyFlags,
    pub(crate) map: Option<ViewportProjection>,
    map_revision: Option<Revision>,
    map_reveal: Vec<std::ops::Range<BufferOffset>>,
    inactive_map: Option<ViewportProjectionSnapshot>,
    inactive_cache: Option<(ProjectionPolicy, BlockLayoutCache<BlockLayout>)>,
    /// The measured extents that go with `inactive_cache`.
    inactive_lazy: Option<crate::canvas::LazyHeights>,
    pub(crate) cache: BlockLayoutCache<BlockLayout>,
    /// Measured extents of the huge blocks the cache holds windowed layouts of.
    pub(crate) lazy: crate::canvas::LazyHeights,
    pub(crate) math: Option<Rc<MathStore>>,
    checks_enabled: bool,
    metadata_enabled: bool,
    pub(crate) note_media_enabled: bool,
    pub(crate) note_media_epoch: u64,
    pub(crate) fences: Option<Rc<FenceStore>>,
    /// Test seam: keep async work queued instead of spawning it, so a test
    /// decides when it completes.
    pub(crate) hold_media_for_test: bool,
    pub(crate) hold_math_for_test: bool,
    pub(crate) hold_fence_for_test: bool,
    pub(crate) hold_highlight_for_test: bool,
    pub(crate) highlighting: Option<HighlightStore>,
    pub(crate) media: MediaStore,
    pub(crate) players: PlayerStore,
    /// Media imports still running; closing the view cancels them.
    imports: Vec<Arc<import_job::ImportJob>>,
    pub(crate) task_center: Option<gpui::WeakEntity<crate::task_center::TaskCenter>>,
    /// The progress or volume control a held mouse button drags.
    pub(crate) player_drag: Option<crate::media::PlayerDrag>,
    /// The slider under the pointer.
    pub(crate) player_hover: Option<(crate::media::MediaKey, crate::media::Slider)>,
    pub(crate) player_timer_running: bool,
    pub(crate) diagnostics: Arc<DiagnosticSet>,
    pub(crate) prepared: Option<Arc<PreparedFrame>>,
    table_menu: Option<island::TableMenu>,
    table_menu_focus: FocusHandle,
    pub(crate) signature: Option<LayoutSignature>,
    pub(crate) width_epoch: u64,
    pub(crate) caret_visible: bool,
    pub(crate) blink_reset: bool,
    pub(crate) drag_anchor: Option<BufferOffset>,
    pub(crate) drag_position: Point<Pixels>,
    pub(crate) autoscroll: Option<Task<()>>,
    pub(crate) scrollbar_drag: Option<ScrollbarDrag>,
    pub(crate) scrollbar_hovered: bool,
    wheel_motion: Option<input::WheelMotion>,
    wheel_frame_queued: bool,
    /// Whether a link is under the pointer while the primary modifier is held.
    pub(crate) link_hovered: bool,
    pub(crate) goal_x: Option<f32>,
    pub(crate) pending_reveal: Option<BufferOffset>,
    pub(crate) agent_decorations: Vec<activity::AgentDecoration>,
    pub(crate) started: Instant,
    pub(crate) stats: FrameStats,
    _subscriptions: Vec<Subscription>,
    _blink: Task<()>,
}

pub(crate) fn markdown_projection(mode: pica_settings::MarkdownViewMode) -> ProjectionPolicy {
    match mode {
        pica_settings::MarkdownViewMode::Live => ProjectionPolicy::LiveWysiwyg,
        pica_settings::MarkdownViewMode::Source => ProjectionPolicy::RawSource,
    }
}

impl Drop for EditorView {
    fn drop(&mut self) {
        self.cancel_imports();
    }
}

impl EditorView {
    /// Opens a view of `doc`: attaches a pane to the document and creates the
    /// view entity. The pane is detached again when the view is released.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::UnknownDocument`] when `doc` is not open.
    pub fn open(
        model: &Entity<WorkspaceModel>,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, EditorError> {
        Self::open_inner(model, doc, None, window, cx)
    }

    /// Opens a second view cloned from `source`: projection, selection, scroll
    /// and persistent heights start equal, then each pane changes independently.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::UnknownDocument`] or [`EditorError::UnknownPane`].
    pub fn open_split(
        model: &Entity<WorkspaceModel>,
        doc: DocumentId,
        source: PaneId,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, EditorError> {
        Self::open_inner(model, doc, Some(source), window, cx)
    }

    fn open_inner(
        model: &Entity<WorkspaceModel>,
        doc: DocumentId,
        source: Option<PaneId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, EditorError> {
        let theme = Theme::current(cx);
        let estimator = estimator_of(&theme);
        let default_view = crate::settings::SettingsManager::global(cx)
            .map(|settings| settings.read(cx).settings().editor.default_markdown_view)
            .unwrap_or_default();
        let attached = model
            .update(cx, |model, _| {
                let markdown = model
                    .session()
                    .document_path(doc)
                    .is_some_and(pica_workspace::WorkspacePath::is_markdown);
                model.configure_document(doc, |document| {
                    document.set_height_estimator(estimator);
                    let attached = match source {
                        Some(source) => document.attach_pane_from(source),
                        None => Some(document.attach_pane()),
                    };
                    if (!markdown || source.is_none())
                        && let Some(pane) = attached
                        && let Some(state) = document.pane_mut(pane)
                    {
                        state.set_projection(if markdown {
                            markdown_projection(default_view)
                        } else {
                            ProjectionPolicy::RawSource
                        });
                    }
                    attached
                })
            })
            .ok_or(EditorError::UnknownDocument(doc))?;
        let pane = match (attached, source) {
            (Some(pane), _) => pane,
            (None, Some(source)) => return Err(EditorError::UnknownPane(source)),
            (None, None) => return Err(EditorError::UnknownDocument(doc)),
        };
        let model = model.clone();
        Ok(cx.new(|cx| Self::new(model, doc, pane, window, cx)))
    }

    fn new(
        model: Entity<WorkspaceModel>,
        doc: DocumentId,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| match event {
            ModelEvent::DocumentChanged(id) if *id == this.doc => {
                this.cancel_wheel_motion();
                this.invalidate(DirtyFlags::LAYOUT | DirtyFlags::DIAGNOSTICS, cx);
                this.reconcile_players(cx);
            }
            ModelEvent::DiagnosticsChanged(id) if *id == this.doc => {
                if !this.diagnostics.is_empty() || this.model.read(cx).has_diagnostics(*id) {
                    this.invalidate(DirtyFlags::DIAGNOSTICS, cx);
                }
            }
            ModelEvent::AgentActivity(activity) if activity.document == this.doc => {
                this.show_agent_activity(activity, cx);
            }
            ModelEvent::LiveSessionEnded(_) => this.clear_agent_decorations(cx),
            _ => {}
        });
        let released = model.clone();
        cx.on_release(move |this, cx| {
            this.release_agent_decorations(cx);
            released.update(cx, |model, _| {
                model.configure_document(doc, |document| document.detach_pane(pane));
            });
        })
        .detach();
        let blink = cx.spawn_in(window, async move |this, cx| {
            let period = Duration::from_millis(
                cx.update(|_, cx| Theme::current(cx).caret_blink_ms)
                    .unwrap_or(530),
            );
            loop {
                cx.background_executor().timer(period).await;
                let alive = this
                    .update_in(cx, |this, window, cx| this.blink(window, cx))
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        let focus_handle = cx.focus_handle();
        let focus_in = cx.on_focus_in(&focus_handle, window, |_, _, cx| cx.notify());
        let blur = cx.on_focus_out(&focus_handle, window, |this, _, _, cx| {
            this.cancel_wheel_motion();
            cx.notify();
        });
        let table_menu_focus = cx.focus_handle();
        let table_menu_blur = cx.on_focus_out(&table_menu_focus, window, |this, _, _, cx| {
            if this.table_menu.take().is_some() {
                cx.notify();
            }
        });
        let renderers = fence_renderers(cx).collect::<Vec<_>>();
        let plugin_changes = cx.observe_global::<ActivePlugins>(Self::sync_render_plugins);
        Self {
            model,
            doc,
            pane,
            focus_handle,
            dirty: DirtyFlags::all(),
            imports: Vec::new(),
            task_center: None,
            map: None,
            map_revision: None,
            map_reveal: Vec::new(),
            inactive_map: None,
            inactive_cache: None,
            inactive_lazy: None,
            hold_media_for_test: false,
            hold_math_for_test: false,
            hold_fence_for_test: false,
            hold_highlight_for_test: false,
            cache: BlockLayoutCache::new(),
            lazy: crate::canvas::LazyHeights::default(),
            math: crate::math::active_store(cx),
            checks_enabled: crate::sidebar::CHECKS_PLUGIN.enabled(cx),
            metadata_enabled: crate::shell::desktop_plugins::WORKSPACE_TOOLS.enabled(cx),
            note_media_enabled: crate::media::PLUGIN.enabled(cx),
            note_media_epoch: 0,
            fences: (!renderers.is_empty()).then(|| Rc::new(FenceStore::new(renderers))),
            highlighting: crate::highlight::enabled(cx).then(HighlightStore::new),
            media: MediaStore::new(),
            players: PlayerStore::new(crate::media::backend_of(cx)),
            player_drag: None,
            player_hover: None,
            player_timer_running: false,
            diagnostics: Arc::default(),
            prepared: None,
            table_menu: None,
            table_menu_focus,
            signature: None,
            width_epoch: 0,
            caret_visible: true,
            blink_reset: false,
            drag_anchor: None,
            drag_position: Point::default(),
            autoscroll: None,
            scrollbar_drag: None,
            scrollbar_hovered: false,
            wheel_motion: None,
            wheel_frame_queued: false,
            link_hovered: false,
            goal_x: None,
            pending_reveal: None,
            agent_decorations: Vec::new(),
            started: Instant::now(),
            stats: FrameStats::default(),
            _subscriptions: vec![
                subscription,
                focus_in,
                blur,
                table_menu_blur,
                plugin_changes,
            ],
            _blink: blink,
        }
    }

    /// The document this view shows.
    #[must_use]
    pub fn document_id(&self) -> DocumentId {
        self.doc
    }

    /// Only Markdown documents expose structural Markdown commands and Live
    /// projection. Other UTF-8 files use the same buffer as plain source.
    pub(crate) fn is_markdown(&self, cx: &App) -> bool {
        self.model
            .read(cx)
            .session()
            .document_path(self.doc)
            .is_some_and(pica_workspace::WorkspacePath::is_markdown)
    }

    /// The pane this view owns in the document's session.
    #[must_use]
    pub fn pane_id(&self) -> PaneId {
        self.pane
    }

    /// The focus handle of the view; the future input handler hangs off it.
    #[must_use]
    pub fn focus(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Whether the caret is in the visible half of its blink cycle.
    #[must_use]
    pub fn caret_visible(&self) -> bool {
        self.caret_visible
    }

    /// What is waiting to be redone on the next frame.
    #[must_use]
    pub fn dirty(&self) -> DirtyFlags {
        self.dirty
    }

    /// Counters of the last prepared frame.
    #[must_use]
    pub fn stats(&self) -> FrameStats {
        self.stats
    }

    /// Cumulative block layout hits and misses for the active projection.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn layout_cache_stats(&self) -> crate::canvas::CacheStats {
        self.cache.stats()
    }

    /// Counters of the asynchronous fenced-code scope cache.
    #[must_use]
    pub fn highlight_stats(&self) -> HighlightCacheStats {
        self.highlighting
            .as_ref()
            .map_or_else(HighlightCacheStats::default, HighlightStore::stats)
    }

    /// The scrollbar geometry of the last prepared frame, when the document
    /// is taller than its viewport.
    #[must_use]
    pub fn scrollbar(&self) -> Option<ScrollbarGeometry> {
        self.prepared.as_ref()?.scrollbar
    }

    pub(crate) fn scrollbar_emphasis(&self) -> f32 {
        if self.scrollbar_drag.is_some() {
            0.82
        } else if self.scrollbar_hovered {
            0.60
        } else {
            0.34
        }
    }

    /// The scroll anchor shared by every view of this document pane.
    #[must_use]
    pub fn scroll_anchor(&self, cx: &App) -> pica_editor::ScrollAnchor {
        self.model
            .read(cx)
            .document(self.doc)
            .and_then(|document| document.pane(self.pane))
            .map_or_else(pica_editor::ScrollAnchor::top, |pane| pane.scroll_anchor())
    }

    /// The projection the view is drawn in.
    #[must_use]
    pub fn projection(&self, cx: &App) -> ProjectionPolicy {
        self.model
            .read(cx)
            .document(self.doc)
            .and_then(|document| document.pane(self.pane))
            .map_or_else(ProjectionPolicy::default, |pane| pane.projection())
    }

    /// Switches between Live WYSIWYG and raw source. Selections and the scroll
    /// anchor are addressed by buffer offset and stay put.
    pub fn set_projection(&mut self, policy: ProjectionPolicy, cx: &mut Context<Self>) {
        if !self.is_markdown(cx) && policy != ProjectionPolicy::RawSource {
            return;
        }
        self.cancel_wheel_motion();
        let (doc, pane) = (self.doc, self.pane);
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| state.set_projection(policy));
        });
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }

    /// The selections of the pane.
    #[must_use]
    pub fn selections(&self, cx: &App) -> SelectionSet {
        self.model
            .read(cx)
            .document(self.doc)
            .and_then(|document| document.pane(self.pane))
            .map_or_else(
                || SelectionSet::caret(BufferOffset::ZERO),
                |pane| pane.selections().clone(),
            )
    }

    /// The 1-based, half-open buffer line range covered by the last prepared
    /// viewport. `None` means that no painted frame is available yet.
    #[must_use]
    pub fn visible_line_range(&self, cx: &App) -> Option<Range<u64>> {
        let frame = self.prepared.as_ref()?;
        let first = frame.blocks.first()?;
        let last = frame.blocks.last()?;
        let start = first.layout.range.start.absolute(first.origin);
        let end = last.layout.range.end.absolute(last.origin);
        let model = self.model.read(cx);
        let text = model.document(self.doc)?.text();
        let first_line = u64::from(text.offset_to_point(start).row).saturating_add(1);
        let last_line = u64::from(text.offset_to_point(end).row).saturating_add(2);
        Some(first_line..last_line)
    }

    /// An immutable map a newly cloned pane can share. Any pending
    /// document/selection invalidation makes the view-specific map ineligible.
    pub(crate) fn display_map_for_new_pane(&self) -> Option<ViewportProjectionSnapshot> {
        if self.dirty.needs_display_map() {
            return None;
        }
        Some(ViewportProjectionSnapshot {
            map: self.map.clone()?,
            revision: self.map_revision?,
            reveal: self.map_reveal.clone(),
        })
    }

    /// Adopts the identical document/projection/selection map without changing
    /// this pane's independent layout, scroll or future invalidation state.
    pub(crate) fn adopt_display_map(&mut self, snapshot: ViewportProjectionSnapshot) {
        self.map_revision = Some(snapshot.revision);
        self.map_reveal = snapshot.reveal;
        self.map = Some(snapshot.map);
        self.dirty
            .remove(DirtyFlags::SELECTION | DirtyFlags::LAYOUT | DirtyFlags::THEME);
    }

    /// Test seam: hold back background work so a test completes it by hand.
    /// Either way the render queues stop sharing the process-wide gate:
    /// tests of one binary run in parallel, and a gate full of another
    /// test's tasks would leave this view's renders waiting on a retry timer
    /// that `run_until_parked` never fires.
    #[doc(hidden)]
    pub fn hold_async_for_test(&mut self, hold: bool) {
        if let Some(store) = &self.math {
            store.isolate_gate_for_test();
        }
        if let Some(store) = &self.fences {
            store.isolate_gate_for_test();
        }
        self.media.isolate_gate_for_test();
        self.hold_media_for_test = hold;
        self.hold_math_for_test = hold;
        self.hold_fence_for_test = hold;
        self.hold_highlight_for_test = hold;
    }

    /// Test seam: the cached layouts of the active and the inactive
    /// projection that wait for an async result, as `(active, inactive)`
    /// counts.
    #[doc(hidden)]
    #[must_use]
    pub fn waiting_layouts_for_test(&self) -> (usize, usize) {
        let waiting = |layout: &crate::canvas::BlockLayout| {
            layout.math.iter().any(|dep| dep.pending)
                || layout.media.iter().any(|dep| dep.pending)
                || layout.fences.iter().any(|dep| dep.pending)
                || layout.highlight.is_some()
        };
        let count = |cache: &crate::canvas::BlockLayoutCache<crate::canvas::BlockLayout>| {
            cache.entries().filter(|layout| waiting(layout)).count()
        };
        (
            count(&self.cache),
            self.inactive_cache.as_ref().map_or(0, |(_, c)| count(c)),
        )
    }

    /// Test seam: starts tracking the current selection like an import does.
    #[doc(hidden)]
    pub fn track_selection_for_test(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<pica_editor::TrackId> {
        let (doc, selections) = (self.doc, self.selections(cx));
        self.model.update(cx, |model, _| {
            model.configure_document(doc, |document| document.track(selections))
        })
    }

    /// Test seam: completes an import that tracked its selection earlier.
    #[doc(hidden)]
    pub fn complete_import_for_test(
        &mut self,
        markdown: &str,
        track: pica_editor::TrackId,
        cx: &mut Context<Self>,
    ) {
        self.insert_at_track(markdown, track, cx);
    }

    /// Replaces the selections; they must be valid for the document text.
    pub fn set_selections(&mut self, selections: SelectionSet, cx: &mut Context<Self>) {
        let (doc, pane) = (self.doc, self.pane);
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| state.set_selections(selections));
        });
        self.goal_x = None;
        self.reset_blink();
        self.invalidate(DirtyFlags::SELECTION | DirtyFlags::CARET, cx);
        cx.emit(EditorEvent::SelectionChanged);
    }

    /// Selects the whole document.
    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        let end = self
            .model
            .read(cx)
            .document(self.doc)
            .map_or(BufferOffset::ZERO, |document| document.text().end());
        self.set_selections(
            SelectionSet::single(pica_buffer::Selection::new(BufferOffset::ZERO, end)),
            cx,
        );
    }

    /// Scrolls the least needed to bring the caret rectangle at `offset` into
    /// view. The scroll happens while the next frame is prepared, when the
    /// block's layout is known.
    pub fn reveal(&mut self, offset: BufferOffset, cx: &mut Context<Self>) {
        self.cancel_wheel_motion();
        self.pending_reveal = Some(offset);
        self.invalidate(DirtyFlags::SCROLL, cx);
    }

    /// Marks work to redo and schedules a repaint.
    pub fn invalidate(&mut self, flags: DirtyFlags, cx: &mut Context<Self>) {
        self.dirty |= flags;
        cx.notify();
    }

    fn sync_render_plugins(&mut self, cx: &mut Context<Self>) {
        let note_media_enabled = crate::media::PLUGIN.enabled(cx);
        let note_media_changed = note_media_enabled != self.note_media_enabled;
        if note_media_changed {
            self.note_media_enabled = note_media_enabled;
            self.note_media_epoch = self.note_media_epoch.wrapping_add(1);
            if !note_media_enabled {
                self.cancel_imports();
                self.players = PlayerStore::new(crate::media::backend_of(cx));
                self.player_drag = None;
                self.player_hover = None;
            }
        }
        let metadata_enabled = crate::shell::desktop_plugins::WORKSPACE_TOOLS.enabled(cx);
        let metadata_changed = metadata_enabled != self.metadata_enabled;
        self.metadata_enabled = metadata_enabled;
        if !crate::shell::desktop_plugins::AGENT_REVIEW.enabled(cx) {
            self.clear_agent_decorations(cx);
        }
        let renderers = fence_renderers(cx).collect::<Vec<_>>();
        let previous = self
            .fences
            .as_ref()
            .map_or(&[][..], |store| store.renderers.as_slice());
        let fence_changed = previous != renderers;
        let highlighting = crate::highlight::enabled(cx);
        let checks_enabled = crate::sidebar::CHECKS_PLUGIN.enabled(cx);
        if checks_enabled != self.checks_enabled {
            self.checks_enabled = checks_enabled;
            self.invalidate(DirtyFlags::DIAGNOSTICS, cx);
        }
        let math_changed = crate::math::PLUGIN.enabled(cx) != self.math.is_some();
        if math_changed {
            self.math = crate::math::active_store(cx);
            if self.hold_math_for_test
                && let Some(store) = &self.math
            {
                store.isolate_gate_for_test();
            }
        }
        let islands_changed =
            fence_changed || math_changed || note_media_changed || metadata_changed;
        if !islands_changed && highlighting == self.highlighting.is_some() {
            return;
        }
        if fence_changed {
            self.fences = (!renderers.is_empty()).then(|| {
                let store = Rc::new(FenceStore::new(renderers));
                if self.hold_fence_for_test {
                    store.isolate_gate_for_test();
                }
                store
            });
        }
        if islands_changed {
            self.signature = None;
            self.lazy = crate::canvas::LazyHeights::default();
            self.inactive_lazy = None;
        }
        if highlighting != self.highlighting.is_some() {
            self.highlighting = highlighting.then(HighlightStore::new);
        }
        self.prepared = None;
        self.cache.clear();
        if let Some((_, cache)) = &mut self.inactive_cache {
            cache.clear();
        }
        self.invalidate(DirtyFlags::LAYOUT, cx);
    }

    /// Makes the caret visible and restarts its blink period.
    pub(crate) fn reset_blink(&mut self) {
        self.caret_visible = true;
        self.blink_reset = true;
    }

    fn blink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.expire_agent_decorations(cx);
        if self.drag_anchor.is_some() || !self.focus_handle.is_focused(window) {
            return;
        }
        if self.blink_reset {
            self.blink_reset = false;
            return;
        }
        self.caret_visible = !self.caret_visible;
        self.invalidate(DirtyFlags::CARET, cx);
    }

    /// The buffer offset under a window point, snapped to a grapheme boundary;
    /// `None` before the first frame.
    #[must_use]
    pub fn offset_at_point(&self, position: Point<Pixels>, cx: &App) -> Option<BufferOffset> {
        let document = self.model.read(cx).document(self.doc)?;
        let Some((block, x, y)) = self.block_at(position) else {
            return self.prepared.as_ref().map(|_| BufferOffset::ZERO);
        };
        Some(crate::canvas::offset_at(
            &block.layout,
            block.origin,
            document.text(),
            x,
            y,
        ))
    }

    /// The window rectangle of a caret at `offset`, when its block is visible;
    /// the input method positions its candidate window with it.
    #[must_use]
    pub fn caret_bounds(&self, offset: BufferOffset) -> Option<Bounds<Pixels>> {
        let frame = self.prepared.as_ref()?;
        let ends =
            |block: &&crate::canvas::PlacedBlock| block.origin + block.layout.range.end.get();
        let block = frame
            .blocks
            .iter()
            .find(|block| offset >= block.origin && offset < ends(block))
            .or_else(|| frame.blocks.last().filter(|block| ends(block) == offset))?;
        let rect = crate::canvas::caret_rect(&block.layout, block.origin, offset, 1.0)?;
        Some(Bounds::new(
            point(
                frame.bounds.origin.x + px(frame.content_left + rect.x),
                frame.bounds.origin.y + px(frame.padding_top + block.top + rect.y),
            ),
            size(px(rect.w), px(rect.h)),
        ))
    }
}

/// The height estimate matching a theme, so unmeasured blocks are guessed at
/// the right scale.
fn estimator_of(theme: &Theme) -> pica_editor::HeightEstimator {
    pica_editor::HeightEstimator {
        line_height: pica_editor::Pixels::new(theme.base_font_size * theme.line_height_ratio),
        bytes_per_line: 80,
        block_spacing: pica_editor::Pixels::new(theme.block_spacing),
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EditorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = Theme::current(cx).editor_background;
        let cursor = if self.scrollbar_hovered || self.scrollbar_drag.is_some() {
            CursorStyle::Arrow
        } else if self.link_hovered || self.player_hover.is_some() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        };
        let table_overlay = (self.table_menu.is_some() || island::PLUGIN.enabled(cx))
            .then(|| Self::table_overlay(cx.entity()));
        let root = div()
            .key_context(actions::KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(background)
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_drag_move(cx.listener(Self::on_file_drag))
            .on_drop(cx.listener(Self::on_file_drop))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .child(EditorCanvasElement::new(cx.entity()))
            .children(self.frontmatter_island(cx));
        let root = actions::register(root, cx);
        let root = crate::official_plugins::editor_actions(root, cx);
        div()
            .size_full()
            .overflow_hidden()
            .child(root)
            .children(table_overlay)
    }
}
