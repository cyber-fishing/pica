//! Headless editing state for the Rune workbench.
//!
//! Pica's workspace, document sessions and panes own the text, history,
//! selections and composition ranges. Rune receives only derived snapshots;
//! its widgets are never a second editable document buffer.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::ops::{Deref, DerefMut, Range};
use std::path::Path;

#[cfg(test)]
use pica_buffer::Revision;
use pica_buffer::{BufferOffset, Selection, SelectionSet, TextSource, Timestamp, Transaction};
use pica_editor::{
    Direction, DocumentSession, PaneId, PaneState, ProjectionPolicy, SessionError,
    ViewportProjection, commands,
};
use pica_workbench::{TabStrip, WorkspacePane, WorkspacePaneError};

pub(crate) const MAIN_WINDOW_KEY: &str = "main";
use pica_workspace::{
    DocumentId, WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession,
};

use crate::commands::Palette;
use crate::find::{FindPanel, FindStep};
use crate::search_host::SearchHost;
use crate::workspace_search::OpenRequest;

/// A workspace operation that the Rune workbench could not complete.
#[derive(Debug)]
pub enum WorkbenchError {
    /// The workspace rejected or failed the operation.
    Workspace(WorkspaceError),
    /// The document session rejected an edit or history operation.
    Session(SessionError),
    /// The resolved workspace path does not name a Markdown document.
    NotMarkdown {
        /// The normalized workspace-relative path.
        path: WorkspacePath,
    },
    /// A host-side operation failed without a domain error.
    Host(String),
    /// Closing would discard unsaved edits.
    UnsavedChanges {
        /// The normalized workspace-relative path.
        path: WorkspacePath,
    },
}

impl fmt::Display for WorkbenchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(error) => error.fmt(formatter),
            Self::Session(error) => error.fmt(formatter),
            Self::NotMarkdown { path } => {
                write!(formatter, "not a Markdown document: {path}")
            }
            Self::Host(message) => formatter.write_str(message),
            Self::UnsavedChanges { path } => {
                write!(formatter, "save changes before closing: {path}")
            }
        }
    }
}

impl Error for WorkbenchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Workspace(error) => Some(error),
            Self::Session(error) => Some(error),
            Self::NotMarkdown { .. } | Self::Host(_) | Self::UnsavedChanges { .. } => None,
        }
    }
}

impl From<WorkspaceError> for WorkbenchError {
    fn from(error: WorkspaceError) -> Self {
        Self::Workspace(error)
    }
}

impl From<SessionError> for WorkbenchError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

/// Ephemeral IME composition for one active pane.
struct Composition {
    document: DocumentId,
    pane: PaneId,
    text: String,
}

/// Revision-bound document CST metadata (`GlossaryIndex` + display-math numbering)
/// cached across cursor moves, selection drags, and scroll frames whenever `revision`
/// and workspace glossary length are unchanged.
#[derive(Clone)]
pub(crate) struct CachedDocMetadata {
    pub(crate) ws_glossary_len: usize,
    pub(crate) glossary: std::rc::Rc<pica_markdown::GlossaryIndex>,
    pub(crate) glossary_base_sig: u64,
    pub(crate) math_block_numbers: std::rc::Rc<std::collections::BTreeMap<usize, String>>,
    pub(crate) math_num_sig: u64,
    pub(crate) custom_syntax_sig: u64,
    pub(crate) compiled_custom_syntax: std::rc::Rc<pica_markdown::CompiledSyntaxRules>,
    pub(crate) custom_blocks: std::rc::Rc<Vec<pica_markdown::CustomBlockMatch>>,
    pub(crate) protected_ranges: std::rc::Rc<Vec<Range<usize>>>,
}

/// Maximum projected `BlockSnapshot` entries retained inside one virtualized
/// [`CachedSnapshot::block_cache`]; scrolling past this bound evicts the blocks
/// farthest from the active viewport so large documents stay memory-bounded.
pub(crate) const MAX_BLOCK_CACHE_ENTRIES: usize = 256;

/// Target size after trimming [`CachedSnapshot::block_cache`] to keep eviction
/// amortized across continuous scrolling.
const BLOCK_CACHE_TRIM_TARGET: usize = 192;

/// Cached semantic document projection keyed by `(document, revision, policy, reveal)`
/// so chrome repaints and unrelated state updates skip redundant CST projection.
/// For large virtualized documents (> 64 blocks), `snapshot` stays `None` and
/// blocks are projected lazily through `viewport` + `block_cache`.
pub(crate) struct CachedSnapshot {
    pub(crate) id: DocumentId,
    pub(crate) revision: u64,
    pub(crate) syntax: pica_markdown::SyntaxTree,
    pub(crate) policy: ProjectionPolicy,
    pub(crate) reveal: Vec<Range<BufferOffset>>,
    /// Whether this document revision contains any oversized (> 64 KiB) block
    /// whose rendered preview window depends on the active caret position.
    pub(crate) has_oversized: bool,
    /// Caret offset used to center oversized block preview windows in `snapshot`.
    pub(crate) oversized_caret: Option<BufferOffset>,
    pub(crate) snapshot: Option<crate::document::DocumentSnapshot>,
    pub(crate) viewport: pica_editor::ViewportProjection,
    pub(crate) block_cache: std::cell::RefCell<
        std::collections::HashMap<usize, std::sync::Arc<crate::document::BlockSnapshot>>,
    >,
    /// Exact [`crate::document::BlockSnapshot`] rendered on the last presented
    /// frame for each oversized top-level block (shared across virtualized and
    /// non-virtualized views so pointer hit-testing decodes the exact window).
    pub(crate) rendered_oversized: std::cell::RefCell<
        std::collections::HashMap<usize, std::sync::Arc<crate::document::BlockSnapshot>>,
    >,
    pub(crate) doc_meta: std::cell::RefCell<Option<CachedDocMetadata>>,
}

impl CachedSnapshot {
    /// Inserts a projected virtual block snapshot, evicting the blocks farthest from
    /// `index` whenever the cache reaches [`MAX_BLOCK_CACHE_ENTRIES`].
    pub(crate) fn insert_block(
        &self,
        index: usize,
        block: std::sync::Arc<crate::document::BlockSnapshot>,
    ) {
        let mut cache = self.block_cache.borrow_mut();
        if cache.len() >= MAX_BLOCK_CACHE_ENTRIES && !cache.contains_key(&index) {
            let evict_count = cache.len().saturating_sub(BLOCK_CACHE_TRIM_TARGET) + 1;
            let mut by_distance: Vec<(usize, usize)> =
                cache.keys().map(|&k| (k.abs_diff(index), k)).collect();
            by_distance.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
            for (_, key) in by_distance.into_iter().take(evict_count) {
                cache.remove(&key);
            }
        }
        cache.insert(index, block);
    }
}

/// Visual affinity of the primary caret at a soft-wrap boundary.
///
/// On a soft-wrapped paragraph, the end of visual line `k` and the start of
/// visual line `k + 1` share the same [`BufferOffset`]. `Upstream` keeps the
/// caret visually attached to the end of line `k` (e.g. after pressing
/// `Cmd+Right` / `End`), while `Downstream` (default) attaches to line `k + 1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaretAffinity {
    #[default]
    Downstream,
    Upstream,
}

/// Scoped caret affinity metadata bound to one exact `(document, pane, revision, head)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CaretAffinityState {
    pub affinity: CaretAffinity,
    pub document: DocumentId,
    pub pane: PaneId,
    pub revision: pica_buffer::Revision,
    pub head: BufferOffset,
    /// Measured window-y midpoint of the visual line when `affinity == Upstream`.
    pub upstream_row_y: f32,
    /// Horizontal offset (points) from leaf left edge to trailing edge for
    /// non-space (`wrap_anywhere`) soft-wrap carets.
    pub upstream_right_dx: f32,
}

/// Layout environment stamp scoping measured virtual row heights so width,
/// block count, theme, or projection changes automatically drop stale entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HeightEnvStamp {
    pub block_count: usize,
    pub width_bucket: i32,
    pub theme_epoch: u64,
    pub policy: ProjectionPolicy,
}

/// Per-document table of actual laid-out virtual block heights fed back from
/// `El::on_layout_any` with zero `view()` rebuilds, matching OpenCode Rune's
/// `HeightTable` feedback loop.
#[derive(Default)]
pub(crate) struct VirtualHeightTable {
    docs: std::collections::HashMap<
        DocumentId,
        (HeightEnvStamp, std::collections::HashMap<usize, f32>),
    >,
}

impl VirtualHeightTable {
    /// Records the measured logical height `height` for `block_index` of `doc`
    /// under `stamp`. Resets the document's entries if `stamp` changed.
    pub(crate) fn record(
        &mut self,
        doc: DocumentId,
        stamp: HeightEnvStamp,
        index: usize,
        height: f32,
    ) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        let entry = self
            .docs
            .entry(doc)
            .or_insert_with(|| (stamp, std::collections::HashMap::new()));
        if entry.0 != stamp {
            entry.0 = stamp;
            entry.1.clear();
        }
        entry.1.insert(index, height);
    }

    /// Returns the measured height for `(doc, stamp, index)`, if already recorded.
    #[must_use]
    pub(crate) fn get(&self, doc: DocumentId, stamp: HeightEnvStamp, index: usize) -> Option<f32> {
        let (stored_stamp, heights) = self.docs.get(&doc)?;
        (*stored_stamp == stamp).then(|| heights.get(&index).copied())?
    }

    /// Drops cached heights for `doc` (e.g. when the document closes).
    pub(crate) fn remove_doc(&mut self, doc: DocumentId) {
        self.docs.remove(&doc);
    }

    /// Number of measured block heights currently stored for `doc`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn measured_count(&self, doc: DocumentId) -> usize {
        self.docs.get(&doc).map_or(0, |(_, h)| h.len())
    }
}

/// UI-local state for one native window over the shared workspace.
pub(crate) struct WindowState {
    pub(crate) pane: WorkspacePane,
    pub(crate) find: FindPanel,
    pub(crate) palette: Palette,
    pub(crate) vertical_goal: Option<crate::editor_motion::VerticalGoalState>,
    /// The remembered visual column of consecutive Up/Down presses, scoped by
    /// document, pane, projection, revision, layout geometry, and primary head
    /// so switching tabs, splits, projections, or typography never reuses an
    /// incompatible x coordinate.
    pub(crate) visual_goal: Option<crate::editor_motion::VisualGoal>,
    /// Active soft-wrap caret visual affinity (`Upstream` on wrapped `LineEnd`).
    pub(crate) caret_affinity: Option<CaretAffinityState>,
    /// Tracks an in-flight 2-frame visual vertical motion and queues rapid
    /// consecutive `Up`/`Down` presses so key repeats never race or drop.
    pub(crate) visual_motion_queue: crate::editor_motion::VisualMotionQueue,
    composition: Option<Composition>,
    pub(crate) status: Option<String>,
    pub(crate) notice: Option<String>,
    /// Explicit error severity flag for `status` / `notice` (replacing fragile prefix heuristics).
    pub(crate) status_is_error: bool,
    pub(crate) next_window: u64,
    /// Whether the workspace search section is visible in this window's sidebar.
    pub(crate) search_open: bool,
    /// This window's search/outline tasks and their background scheduling.
    pub(crate) search_host: SearchHost,
    /// This window's settings draft; the shared session holds at most one
    /// preview and this window's drop releases only its own.
    pub(crate) settings_panel: crate::settings::SettingsPanel,
    /// The drag anchor of an in-progress pointer selection: `Some` only
    /// between a primary press that hit a document leaf and the next press.
    /// The anchor itself lives in the pane's selection; this is the
    /// drag-active marker that keeps a drag starting on empty paper from
    /// extending a stale selection.
    pub(crate) pointer_anchor: Option<pica_buffer::BufferOffset>,
    /// True while a primary pointer press inside the editor surface is held down
    /// (cleared on `Phase::Up`, pointer cancel, blur, or keyboard input).
    pub(crate) pointer_pressing: bool,
    /// Monotonic generation bumped on every primary press inside the editor so
    /// delayed async pick reads from a released click cannot arm a stale drag.
    pub(crate) pointer_press_gen: u64,
    /// Frozen syntax reveal ranges held from `pointer_down` until `pointer_up`
    /// so starting or extending a drag selection never expands Markdown syntax
    /// or shifts glyphs mid-gesture.
    pub(crate) pointer_reveal_frozen: Option<Vec<Range<BufferOffset>>>,
    /// Tracks recent primary press time, window position, and multi-click count (1..=3).
    pub(crate) last_pointer_press: Option<(std::time::Instant, [f32; 2], u8)>,
    /// Whether the OS window hosting this workbench currently has focus.
    pub(crate) window_focused: bool,
    /// Whether the main editor surface currently has keyboard focus (for caret hiding/blink).
    pub(crate) editor_focused: bool,
    /// Rune clock timestamp of the last caret activity (typing, navigation, click, focus).
    pub(crate) caret_activity_at: f64,
    /// Current caret blink phase (`true` = visible; always `true` in headless mode).
    pub(crate) caret_blink_visible: bool,
    /// Live GPU fill color for `EDITOR_CARET` so blinking updates without rebuilding `view()`.
    pub(crate) caret_fill: rune::Live<rune::Color>,
    /// Whether `EDITOR_CARET` is currently visible inside the scroll viewport (`El::on_visible`).
    pub(crate) caret_onscreen: std::rc::Rc<std::cell::Cell<bool>>,
    /// Measured window rect `[x, y, w, h]` of the document scroll viewport for drag autoscroll and paging.
    pub(crate) editor_scroll_rect: Option<[f32; 4]>,
    /// Current vertical scroll offset of `"document-scroll"` for drag autoscroll.
    pub(crate) editor_scroll_y: std::rc::Rc<std::cell::Cell<f32>>,
    /// Monotonic counter bumped by `on_scroll_offset` whenever the document scroll
    /// moves, letting `poll_all` coalesce background island commits until scrolling settles.
    pub(crate) scroll_tick: std::rc::Rc<std::cell::Cell<u64>>,
    /// Last `scroll_tick` observed by `poll_all`.
    pub(crate) last_polled_scroll_tick: u64,
    /// Rune clock timestamp after which scrolling is considered settled (`now >= scroll_settle_at`).
    pub(crate) scroll_settle_at: f64,
    /// Whether the pointer is hovering a link while `Mod` (Cmd/Ctrl) is held.
    pub(crate) mod_hovering_link: bool,
    /// Index of the last `F6`-focused embedded media player in the active document.
    pub(crate) media_player_focus_index: Option<usize>,
    /// Display scale factor reported by Rune (`tx.scale()`), used for HiDPI math rasterization.
    pub(crate) display_scale: f32,
    /// Last `cx.system_dark()` observed during `view()`, so pointer hit-testing resolves
    /// the exact same inline-math theme cache key as the rendered frame.
    pub(crate) last_system_dark: std::cell::Cell<bool>,
    /// Whether the right-side collapsible Outline inspector rail is open.
    pub(crate) outline_inspector_open: bool,
    /// User-resizable width in points of the right-side Outline inspector rail.
    pub(crate) outline_inspector_width: f32,
    /// Live Taffy width driving left sidebar resize at 120fps without `view()` rebuilds.
    pub(crate) sidebar_width_live: rune::Live<f32>,
    /// Live Taffy width driving right Outline inspector resize at 120fps without `view()` rebuilds.
    pub(crate) outline_width_live: rune::Live<f32>,
    /// Last OS window title sent via `tx.set_title(...)` to avoid redundant platform calls.
    pub(crate) last_window_title: String,
    /// Last recorded window dimensions `[width, height]` for debounced `AppState` window frame saves.
    pub(crate) last_window_size: Option<[f32; 2]>,
    /// Whether the native OS window is currently in compact Launcher dimensions
    /// (`LAUNCHER_WINDOW_SIZE`) rather than full workbench dimensions.
    pub(crate) compact_launcher_window: bool,
    /// Tracks the last code block copied via its one-click header button
    /// `(document_id, block_index, copied_until_clock)` for brief feedback.
    pub(crate) copied_code_block: Option<(DocumentId, usize, f64)>,
    /// Transient live width preview while dragging an inline image's resize handle
    /// `(document_id, node_range, live_width_pt)`.
    pub(crate) image_resize_preview:
        Option<(DocumentId, std::ops::Range<pica_buffer::BufferOffset>, f32)>,
    /// Whether the right-side interactive Style Studio inspector sidebar is open.
    pub(crate) style_studio_sidebar_open: bool,
    /// When `style_studio_sidebar_open` is active, whether the main stage displays
    /// the built-in 15-module showcase document (`true`) or the user's open note (`false`).
    pub(crate) style_studio_show_sample_doc: bool,
    /// Cached derived document snapshots & `ViewportProjection`s keyed by `PaneId` so
    /// split panes showing the same document each maintain independent cache hits.
    pub(crate) snapshot_cache: RefCell<BTreeMap<PaneId, CachedSnapshot>>,
    /// Number of non-virtualized snapshot cache misses (for regression testing).
    pub(crate) snapshot_rebuild_count: std::cell::Cell<u64>,
    /// Total top-level blocks re-projected on non-virtualized cache misses.
    pub(crate) snapshot_blocks_rebuilt: std::cell::Cell<u64>,
    /// Measured virtual block heights fed back from `El::on_layout_any` (`tx.live_only()`).
    pub(crate) virtual_height_table: std::rc::Rc<std::cell::RefCell<VirtualHeightTable>>,
    /// Full-parity workbench subsystems (Files, Folders, PDF, Resource, Problems,
    /// Review, Git, Publish, Export, Site, Feishu, Tasks, Toasts, Persistence, Dock).
    pub(crate) sub: crate::workbench_host::WindowSubsystems,
}

impl WindowState {
    fn new(
        workspace: &WorkspaceSession,
        key: &str,
        settings: crate::settings::SharedSettings,
        keybindings: crate::keybindings::SharedKeybindings,
        isolated: bool,
        auxiliary: bool,
    ) -> Result<Self, WorkbenchError> {
        Self::new_with_mode(
            workspace,
            key,
            settings,
            keybindings,
            isolated,
            auxiliary,
            crate::workbench_host::WindowSessionMode::Workspace,
        )
    }

    fn new_with_mode(
        workspace: &WorkspaceSession,
        key: &str,
        settings: crate::settings::SharedSettings,
        keybindings: crate::keybindings::SharedKeybindings,
        isolated: bool,
        auxiliary: bool,
        mode: crate::workbench_host::WindowSessionMode,
    ) -> Result<Self, WorkbenchError> {
        let applied = settings.borrow().applied().clone();
        Ok(Self {
            pane: WorkspacePane::new(),
            find: FindPanel::new(),
            palette: Palette::default(),
            vertical_goal: None,
            visual_goal: None,
            caret_affinity: None,
            visual_motion_queue: crate::editor_motion::VisualMotionQueue::default(),
            composition: None,
            status: None,
            notice: None,
            status_is_error: false,
            next_window: 1,
            search_open: false,
            search_host: SearchHost::new(),
            settings_panel: crate::settings::SettingsPanel::new_with_keybindings(
                key,
                settings,
                keybindings,
            ),
            pointer_anchor: None,
            pointer_pressing: false,
            pointer_press_gen: 0,
            pointer_reveal_frozen: None,
            last_pointer_press: None,
            window_focused: true,
            editor_focused: true,
            caret_activity_at: 0.0,
            caret_blink_visible: true,
            caret_fill: rune::Live::new(crate::theme::WorkbenchTheme::new(false).accent),
            caret_onscreen: std::rc::Rc::new(std::cell::Cell::new(true)),
            editor_scroll_rect: None,
            editor_scroll_y: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            scroll_tick: std::rc::Rc::new(std::cell::Cell::new(0)),
            last_polled_scroll_tick: 0,
            scroll_settle_at: 0.0,
            mod_hovering_link: false,
            media_player_focus_index: None,
            display_scale: 1.0,
            last_system_dark: std::cell::Cell::new(false),
            outline_inspector_open: mode.is_workspace(),
            outline_inspector_width: 224.0,
            sidebar_width_live: rune::Live::new(applied.layout.sidebar_width.clamp(
                pica_settings::SIDEBAR_WIDTH_MIN,
                pica_settings::SIDEBAR_WIDTH_MAX,
            )),
            outline_width_live: rune::Live::new(224.0),
            last_window_title: String::new(),
            last_window_size: None,
            compact_launcher_window: false,
            copied_code_block: None,
            image_resize_preview: None,
            style_studio_sidebar_open: false,
            style_studio_show_sample_doc: true,
            snapshot_cache: RefCell::new(BTreeMap::new()),
            snapshot_rebuild_count: std::cell::Cell::new(0),
            snapshot_blocks_rebuilt: std::cell::Cell::new(0),
            virtual_height_table: std::rc::Rc::new(std::cell::RefCell::new(
                VirtualHeightTable::default(),
            )),
            sub: crate::workbench_host::WindowSubsystems::new_with_mode(
                workspace, &applied, isolated, auxiliary, mode,
            ),
        })
    }

    /// Clears any active pointer press/drag selection gesture and releases
    /// frozen syntax reveal ranges.
    pub(crate) fn clear_pointer_gesture(&mut self) {
        self.pointer_pressing = false;
        self.pointer_anchor = None;
        self.pointer_reveal_frozen = None;
    }

    /// Cancels any active drag gesture AND invalidates any in-flight async
    /// pointer pick-read (`elements_at` / gap-snap / `text_offset_at`) so
    /// subsequent keyboard input, blur, or outside presses can never be
    /// overwritten by a stale click callback.
    pub(crate) fn cancel_pending_pointer_hits(&mut self) {
        self.clear_pointer_gesture();
        self.pointer_press_gen = self.pointer_press_gen.wrapping_add(1);
    }

    /// Document currently holding an active IME preedit, if any.
    pub(crate) fn composition_doc(&self) -> Option<DocumentId> {
        self.composition.as_ref().map(|c| c.document)
    }

    /// Resolves the active [`DocumentId`] in the focused split pane, falling back
    /// to `self.pane.tabs().active()` for single-pane callers.
    #[must_use]
    pub(crate) fn active_document_id(&self) -> Option<DocumentId> {
        match self.sub.dock.active_tab() {
            Some(crate::dock::PaneTab::Document(id)) => Some(*id),
            Some(_) => None,
            None => self.pane.tabs().active(),
        }
    }

    /// Resolves the independent [`PaneId`] for `id` in the focused split pane,
    /// falling back to `self.pane.pane(id)` for legacy single-pane callers.
    #[must_use]
    pub(crate) fn active_pane_id(&self, id: DocumentId) -> Option<PaneId> {
        self.sub
            .dock
            .active()
            .and_then(|p| p.editor_panes.get(&id).copied())
            .or_else(|| self.pane.pane(id))
    }

    /// Resolves the independent [`PaneId`] for `id` inside a specific split slot `slot`.
    #[must_use]
    pub(crate) fn pane_id_for_slot(
        &self,
        slot: Option<crate::dock::PaneSlotId>,
        id: DocumentId,
    ) -> Option<PaneId> {
        slot.and_then(|s| self.sub.dock.panes.get(&s))
            .and_then(|p| p.editor_panes.get(&id).copied())
            .or_else(|| self.active_pane_id(id))
    }

    /// Detaches any extra split-pane `PaneId`s owned by `self.sub.dock` (outside `self.pane`).
    pub(crate) fn detach_extra_split_panes(&mut self, workspace: &mut WorkspaceSession) {
        for dock_pane in self.sub.dock.panes.values_mut() {
            let entries: Vec<(DocumentId, PaneId)> = dock_pane
                .editor_panes
                .iter()
                .map(|(&doc, &pane)| (doc, pane))
                .collect();
            dock_pane.editor_panes.clear();
            for (doc_id, pane_id) in entries {
                if self.pane.pane(doc_id) == Some(pane_id) {
                    continue;
                }
                if let Some(doc) = workspace.document_mut(doc_id) {
                    doc.detach_pane(pane_id);
                    if doc.pane_ids().next().is_none() {
                        drop(workspace.close_document(doc_id));
                    }
                }
            }
        }
    }
}

/// The open workspace and its Markdown document tabs.
///
/// Document text remains owned by each workspace `DocumentSession`. Snapshots
/// returned by this type are derived for painting and are not editable state.
pub struct WorkbenchState {
    pub(crate) workspace: crate::ipc_mcp_host::LiveWorkspace,
    /// `false` when launched without a workspace folder (renders the Welcome screen).
    pub(crate) has_workspace: bool,
    /// Temporary empty directory kept alive only while `has_workspace == false`.
    welcome_placeholder: Option<std::path::PathBuf>,
    /// Known canonical workspace roots opened in this application session (multi-workspace pool).
    pub(crate) workspace_pool: std::collections::BTreeSet<std::path::PathBuf>,
    pub(crate) windows: BTreeMap<String, WindowState>,
    pub(crate) next_timestamp: u64,
    /// The waker from `AppSpec::setup`, shared by every window's background hosts.
    search_waker: Option<rune::Waker>,
    /// The one settings session shared by every window's panel. Only its
    /// `save` persists; previews apply in memory across all windows.
    settings: crate::settings::SharedSettings,
    /// Whether this instance is isolated from user config/IPC (for tests).
    pub(crate) isolated: bool,
    /// Shared application-wide subsystems (islands, GitHub, MCP, IPC, locale, quit).
    pub(crate) app: crate::workbench_host::AppSubsystems,
}

impl Drop for WorkbenchState {
    fn drop(&mut self) {
        if let Some(placeholder) = self.welcome_placeholder.take() {
            let _ = std::fs::remove_dir_all(placeholder);
        }
    }
}

/// Read-only state selected by Rune's native window key.
pub(crate) struct WindowView<'a> {
    pub(crate) workspace: &'a WorkspaceSession,
    pub(crate) window: &'a WindowState,
    pub(crate) has_workspace: bool,
}

impl WindowView<'_> {
    /// Returns the shared document session, independent [`PaneState`], and [`PaneId`]
    /// bound to `slot` (or the focused split pane when `slot` is `None`).
    pub(crate) fn document_and_pane_in_slot(
        &self,
        slot: Option<crate::dock::PaneSlotId>,
        id: DocumentId,
    ) -> Option<(&DocumentSession, &PaneState, PaneId)> {
        let document = self.workspace.document(id)?;
        let pane_id = self.window.pane_id_for_slot(slot, id)?;
        Some((document, document.pane(pane_id)?, pane_id))
    }
}

/// Process-wide monotonic wall-clock timestamp source in elapsed milliseconds,
/// used by `UndoHistory` (`COALESCE_WINDOW = 1000ms`) so rapid typing coalesces
/// within 1 second while pauses > 1s naturally start a new undo step.
pub(crate) fn monotonic_now_timestamp() -> Timestamp {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    static LAST_MS: AtomicU64 = AtomicU64::new(1);
    let epoch = EPOCH.get_or_init(std::time::Instant::now);
    let elapsed = u64::try_from(epoch.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    let mut prev = LAST_MS.load(Ordering::Relaxed);
    loop {
        let next = elapsed.max(prev);
        match LAST_MS.compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Timestamp::from_millis(next),
            Err(actual) => prev = actual,
        }
    }
}

/// A mutable window-local editing view over the one shared workspace.
pub(crate) struct WindowViewMut<'a> {
    pub(crate) workspace: &'a mut WorkspaceSession,
    pub(crate) window: &'a mut WindowState,
    pub(crate) has_workspace: bool,
    next_timestamp: &'a mut u64,
    inline_review: Option<&'a mut crate::agent_inline_review::InlineReviewStore>,
    highlight: Option<&'a crate::rich_islands::HighlightStore>,
}

/// Routes declarative Rune handlers to the window that emitted the event.
pub(crate) trait WindowHost: 'static {
    /// Returns the window selected by Rune, without rerouting unknown keys.
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>>;
    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel>;
    fn palette_mut(&mut self, key: &str) -> Option<&mut Palette>;
    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch>;
    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel>;
    fn command_effect(&mut self, effect: crate::commands::CommandEffect, tx: &mut rune::Tx);
    /// Follows an inline Markdown link target (`http(s)://` or workspace-relative path).
    fn follow_link(&mut self, _target: &str, _tx: &mut rune::Tx) {}
    /// Cycles keyboard focus across embedded audio/video players (`F6`/`Shift+F6`).
    fn cycle_media_player(&mut self, _reverse: bool, _tx: &mut rune::Tx) -> bool {
        false
    }
    /// Returns whether an inline math body is already rasterized and replacing
    /// its raw `$...$` runs in the presented frame.
    fn math_inline_ready(
        &self,
        _source: &str,
        _display: bool,
        _font_size: f32,
        _color: rune::Color,
        _scale: f32,
    ) -> bool {
        false
    }
    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R>;

    fn event_key(tx: &rune::Tx) -> &str {
        tx.window_key().unwrap_or(MAIN_WINDOW_KEY)
    }
}

impl WindowHost for WorkbenchState {
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>> {
        let window = self.windows.get(key.unwrap_or(MAIN_WINDOW_KEY))?;
        Some(WindowView {
            workspace: &self.workspace,
            window,
            has_workspace: self.has_workspace,
        })
    }

    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel> {
        Some(&mut self.windows.get_mut(key)?.find)
    }

    fn palette_mut(&mut self, key: &str) -> Option<&mut Palette> {
        Some(&mut self.windows.get_mut(key)?.palette)
    }

    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch> {
        Some(self.windows.get_mut(key)?.search_host.search_mut())
    }

    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel> {
        Some(&mut self.windows.get_mut(key)?.settings_panel)
    }

    fn command_effect(&mut self, effect: crate::commands::CommandEffect, tx: &mut rune::Tx) {
        let key = Self::event_key(tx).to_owned();
        crate::workbench_host::dispatch_command_effect(self, &key, effect, tx);
    }

    fn follow_link(&mut self, target: &str, tx: &mut rune::Tx) {
        let key = Self::event_key(tx).to_owned();
        crate::workbench_host::follow_document_link(self, &key, target, tx);
    }

    fn cycle_media_player(&mut self, reverse: bool, tx: &mut rune::Tx) -> bool {
        let key = Self::event_key(tx).to_owned();
        crate::workbench_host::cycle_embedded_media_player(self, &key, reverse, tx)
    }

    fn math_inline_ready(
        &self,
        source: &str,
        display: bool,
        font_size: f32,
        color: rune::Color,
        scale: f32,
    ) -> bool {
        self.app
            .islands
            .math
            .is_inline_sized_ready(source, display, font_size, color, scale)
    }

    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R> {
        let window = self.windows.get_mut(key)?;
        Some(operation(&mut WindowViewMut {
            workspace: &mut self.workspace,
            window,
            has_workspace: self.has_workspace,
            next_timestamp: &mut self.next_timestamp,
            inline_review: Some(&mut self.app.inline_review),
            highlight: Some(&self.app.islands.highlight),
        }))
    }
}

impl WorkbenchState {
    /// Routes unified post-commit mutation notification (`autosave`, `recovery`,
    /// `problems`, `files_panel`, preview tab promotion, `inline_review`, and
    /// `table_menu`) for `id` in `window_key`, and keeps secondary windows in sync.
    pub(crate) fn notify_document_mutated(&mut self, window_key: &str, id: DocumentId) {
        self.route(window_key, |w| {
            w.note_document_mutated(id);
        });
        let live_mermaid_offsets = self
            .windows
            .iter()
            .any(|(key, w)| key != window_key && w.sub.mermaid_zoom.has_document(id))
            .then(|| {
                self.workspace.document(id).map(|doc| {
                    crate::rich_islands::mermaid::collect_mermaid_block_offsets(
                        doc.syntax(),
                        doc.text(),
                    )
                })
            })
            .flatten();
        for (key, window) in &mut self.windows {
            if key == window_key {
                continue;
            }
            window
                .sub
                .problems
                .notify_document_changed(Some(id), &self.workspace);
            window.sub.files_panel.sync_open_documents(&self.workspace);
            if let Some(live) = live_mermaid_offsets.as_ref() {
                window.sub.mermaid_zoom.prune_document_offsets(id, live);
            }
            let doc_tab = crate::dock::PaneTab::Document(id);
            for dock_pane in window.sub.dock.panes.values_mut() {
                dock_pane.keep_preview(&doc_tab);
            }
        }
    }
}

/// Common read-only queries used by both single and shared native windows.
pub(crate) trait WorkbenchRead {
    fn workspace(&self) -> &WorkspaceSession;
    fn window(&self) -> &WindowState;

    fn has_workspace(&self) -> bool {
        true
    }
    fn is_workspace_mode(&self) -> bool {
        self.has_workspace() && self.window().sub.session_mode.is_workspace()
    }

    fn tabs(&self) -> &TabStrip<DocumentId> {
        self.window().pane.tabs()
    }
    fn active_document(&self) -> Option<DocumentId> {
        self.tabs().active()
    }
    fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.workspace().document_path(id)
    }
    fn document_is_dirty(&self, id: DocumentId) -> Option<bool> {
        self.workspace().document(id).map(DocumentSession::is_dirty)
    }
    /// The live revision of an open document, for revision-freshness checks
    /// (outline tracking, search publication).
    #[cfg(test)]
    fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace().document(id).map(DocumentSession::revision)
    }
    #[cfg(test)]
    fn is_dirty(&self) -> bool {
        self.active_document()
            .and_then(|id| self.document_is_dirty(id))
            .unwrap_or(false)
    }
    fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace().document(id)?;
        let pane_id = self.window().active_pane_id(id)?;
        Some((document, document.pane(pane_id)?))
    }
    fn projection(&self) -> Option<ProjectionPolicy> {
        self.document_and_pane(self.active_document()?)
            .map(|(_, pane)| pane.projection())
    }
    fn composition_text(&self) -> Option<&str> {
        self.window()
            .composition
            .as_ref()
            .map(|value| value.text.as_str())
    }
    fn status(&self) -> Option<&str> {
        self.window().status.as_deref()
    }
    #[cfg(test)]
    fn selected_text(&self) -> Option<String> {
        let (document, pane) = self.document_and_pane(self.active_document()?)?;
        let mut selected = String::new();
        for selection in pane.selections().iter() {
            if !selection.is_empty() {
                selected.push_str(&document.text().slice(selection.range()));
            }
        }
        (!selected.is_empty()).then_some(selected)
    }
    #[cfg(test)]
    fn document_text(&self, id: DocumentId) -> Option<String> {
        self.workspace()
            .document(id)
            .map(|document| document.text().to_string())
    }
    #[cfg(test)]
    fn document_saved_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace()
            .document(id)
            .map(DocumentSession::saved_revision)
    }
}

impl WorkbenchRead for WindowView<'_> {
    fn workspace(&self) -> &WorkspaceSession {
        self.workspace
    }
    fn window(&self) -> &WindowState {
        self.window
    }
    fn has_workspace(&self) -> bool {
        self.has_workspace
    }
}

impl WorkbenchRead for WorkbenchState {
    fn workspace(&self) -> &WorkspaceSession {
        &self.workspace
    }
    fn window(&self) -> &WindowState {
        self.windows
            .get(MAIN_WINDOW_KEY)
            .unwrap_or_else(|| unreachable!("main window exists"))
    }
    fn has_workspace(&self) -> bool {
        self.has_workspace
    }
}

impl WorkbenchState {
    #[cfg(test)]
    pub(crate) fn route_open(
        &mut self,
        key: &str,
        relative: &str,
    ) -> Result<DocumentId, WorkbenchError> {
        self.route(key, |window| window.open_markdown(relative))
            .unwrap_or_else(|| {
                Err(WorkspaceError::InvalidPath {
                    path: relative.into(),
                    reason: "unknown Rune window",
                }
                .into())
            })
    }

    /// Opens a workspace rooted at an existing directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace root or its configuration cannot be
    /// loaded.
    #[allow(dead_code)]
    pub fn open(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(root, crate::settings::user_settings(), false, None)
    }

    /// Opens a workspace rooted at an existing directory using a pre-acquired
    /// single-instance IPC listener (so startup never double-binds the socket).
    pub(crate) fn open_with_ipc(
        root: impl AsRef<Path>,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(
            root,
            crate::settings::user_settings(),
            false,
            single_instance,
        )
    }

    /// Shared application settings session across all open windows.
    pub(crate) fn settings_session(&self) -> &crate::settings::SharedSettings {
        &self.settings
    }

    /// Allocates a strictly monotonic real-time millisecond commit timestamp.
    pub(crate) fn next_timestamp(&mut self) -> Timestamp {
        let now_ms = monotonic_now_timestamp().as_millis();
        let ms = now_ms.max(self.next_timestamp);
        self.next_timestamp = ms;
        Timestamp::from_millis(ms)
    }

    /// Fast-forwards the logical clock floor in deterministic undo-coalescing unit tests.
    #[cfg(test)]
    pub(crate) fn advance_clock_for_tests(&mut self, delta_ms: u64) {
        let now_ms = monotonic_now_timestamp()
            .as_millis()
            .max(self.next_timestamp);
        self.next_timestamp = now_ms.saturating_add(delta_ms);
    }

    /// Opens a workspace over an isolated in-memory settings session, so tests
    /// and benchmarks never touch the platform user configuration.
    pub(crate) fn open_for_tests(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(root, crate::settings::in_memory_session(), true, None)
    }

    /// Opens an unwatched isolated workspace for deterministic headless perf tests,
    /// avoiding delayed OS FSEvents delivery for fixture files created immediately
    /// before opening the workspace.
    #[cfg(test)]
    pub(crate) fn open_unwatched_for_tests(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        Self::open_with_settings_mode_and_watch(
            root,
            crate::settings::in_memory_session(),
            true,
            None,
            crate::workbench_host::WindowSessionMode::Workspace,
            true,
            None,
            false,
        )
    }

    /// Opens a workspace over a settings session backed by one explicit file,
    /// so save-persistence tests verify the durable write without touching the
    /// platform user configuration.
    #[cfg(test)]
    pub(crate) fn open_with_settings_for_tests(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
    ) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(root, settings, true, None)
    }

    /// Opens the no-workspace Welcome screen backed by user `AppState` recents.
    #[allow(dead_code)]
    pub fn open_welcome() -> Result<Self, WorkbenchError> {
        Self::open_welcome_inner(crate::settings::user_settings(), false, None)
    }

    /// Opens the no-workspace Welcome screen using a pre-acquired IPC listener.
    pub(crate) fn open_welcome_with_ipc(
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_welcome_inner(crate::settings::user_settings(), false, single_instance)
    }

    /// Opens an isolated no-workspace Welcome screen for headless tests.
    #[cfg(test)]
    pub(crate) fn open_welcome_for_tests() -> Result<Self, WorkbenchError> {
        Self::open_welcome_inner(crate::settings::in_memory_session(), true, None)
    }

    fn open_welcome_inner(
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        let placeholder = std::env::temp_dir().join(format!(
            "pica-welcome-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&placeholder);
        let applied = settings.borrow().applied().clone();
        let workspace = crate::ipc_mcp_host::LiveWorkspace::open_unwatched(
            &placeholder,
            WorkspaceConfig::default(),
            crate::ipc_mcp_host::map_write_mode(applied.mcp.write_mode),
            applied.mcp.allow_agent_review,
        )?;
        let app = crate::workbench_host::AppSubsystems::new(&applied, isolated, single_instance);
        let mut window = WindowState::new(
            &workspace,
            MAIN_WINDOW_KEY,
            settings.clone(),
            app.keybindings.clone(),
            isolated,
            false,
        )?;
        if !isolated {
            window.sub.session_persistence =
                crate::persistence::SessionPersistence::load_user_welcome();
            window.sub.pending_startup_session = None;
        }
        window.compact_launcher_window = true;
        Ok(Self {
            workspace,
            has_workspace: false,
            welcome_placeholder: Some(placeholder),
            workspace_pool: std::collections::BTreeSet::new(),
            windows: BTreeMap::from([(MAIN_WINDOW_KEY.to_owned(), window)]),
            next_timestamp: 0,
            search_waker: None,
            settings,
            isolated,
            app,
        })
    }

    /// Opens a single standalone file in lightweight Single-File mode (no host-folder pollution).
    pub(crate) fn open_single_file_with_ipc(
        file: &Path,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_single_file_inner(
            file,
            crate::settings::user_settings(),
            false,
            single_instance,
        )
    }

    /// Opens a single standalone file in isolated test mode.
    #[cfg(test)]
    pub(crate) fn open_single_file_for_tests(file: &Path) -> Result<Self, WorkbenchError> {
        Self::open_single_file_inner(file, crate::settings::in_memory_session(), true, None)
    }

    fn open_single_file_inner(
        file: &Path,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        let canonical = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        let parent = canonical
            .parent()
            .ok_or_else(|| {
                WorkbenchError::Workspace(pica_workspace::WorkspaceError::InvalidPath {
                    path: canonical.clone(),
                    reason: "file has no parent directory",
                })
            })?
            .to_path_buf();
        let file_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                WorkbenchError::Workspace(pica_workspace::WorkspaceError::InvalidPath {
                    path: canonical.clone(),
                    reason: "file name is not valid UTF-8",
                })
            })?
            .to_owned();
        let mode = crate::workbench_host::WindowSessionMode::SingleFile {
            file_rel: file_name.clone(),
        };
        let mut state = Self::open_with_settings_and_mode(
            parent,
            settings,
            isolated,
            single_instance,
            mode,
            false,
            Some(canonical),
        )?;
        if let Some(w) = state.windows.get_mut(MAIN_WINDOW_KEY) {
            w.sub.pending_initial_file = Some(file_name);
        }
        Ok(state)
    }

    /// Opens a fresh blank Quick Note in the configured Inbox directory.
    pub(crate) fn open_quick_note_with_ipc(
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        let settings = crate::settings::user_settings();
        let custom_inbox = settings.borrow().applied().general.inbox_directory.clone();
        let inbox_dir = pica_workspace::resolve_inbox_dir(&custom_inbox);
        Self::open_quick_note_inner(&inbox_dir, settings, false, single_instance)
    }

    /// Opens an isolated Quick Note rooted at `inbox_dir` for unit/headless tests.
    #[cfg(test)]
    pub(crate) fn open_quick_note_for_tests(inbox_dir: &Path) -> Result<Self, WorkbenchError> {
        Self::open_quick_note_inner(inbox_dir, crate::settings::in_memory_session(), true, None)
    }

    fn open_quick_note_inner(
        inbox_dir: &Path,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        std::fs::create_dir_all(inbox_dir).map_err(|source| {
            WorkbenchError::Workspace(pica_workspace::WorkspaceError::Io {
                path: inbox_dir.to_path_buf(),
                source,
            })
        })?;
        let note_rel = pica_workspace::next_quick_note_filename(inbox_dir);
        let note_abs = inbox_dir.join(&note_rel);
        std::fs::write(&note_abs, "").map_err(|source| {
            WorkbenchError::Workspace(pica_workspace::WorkspaceError::Io {
                path: note_abs.clone(),
                source,
            })
        })?;
        let mode = crate::workbench_host::WindowSessionMode::QuickNote {
            note_rel: note_rel.clone(),
            touched: false,
        };
        let mut state = Self::open_with_settings_and_mode(
            inbox_dir,
            settings,
            isolated,
            single_instance,
            mode,
            false,
            None,
        )?;
        let id = state.open_markdown(&note_rel)?;
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
            if let Some(pane) = w.window.sub.dock.active_mut() {
                pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
            }
        });
        Ok(state)
    }

    fn open_with_settings(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_with_settings_and_mode(
            root,
            settings,
            isolated,
            single_instance,
            crate::workbench_host::WindowSessionMode::Workspace,
            true,
            None,
        )
    }

    fn open_with_settings_and_mode(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
        mode: crate::workbench_host::WindowSessionMode,
        record_folder_recent: bool,
        record_file_recent: Option<std::path::PathBuf>,
    ) -> Result<Self, WorkbenchError> {
        Self::open_with_settings_mode_and_watch(
            root,
            settings,
            isolated,
            single_instance,
            mode,
            record_folder_recent,
            record_file_recent,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_with_settings_mode_and_watch(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
        isolated: bool,
        single_instance: Option<crate::ipc_mcp_host::SingleInstanceHost>,
        mode: crate::workbench_host::WindowSessionMode,
        record_folder_recent: bool,
        record_file_recent: Option<std::path::PathBuf>,
        watch: bool,
    ) -> Result<Self, WorkbenchError> {
        let applied = settings.borrow().applied().clone();
        let workspace = if watch {
            crate::ipc_mcp_host::LiveWorkspace::open(
                root.as_ref(),
                WorkspaceConfig::default(),
                crate::ipc_mcp_host::map_write_mode(applied.mcp.write_mode),
                applied.mcp.allow_agent_review,
            )?
        } else {
            crate::ipc_mcp_host::LiveWorkspace::open_unwatched(
                root.as_ref(),
                WorkspaceConfig::default(),
                crate::ipc_mcp_host::map_write_mode(applied.mcp.write_mode),
                applied.mcp.allow_agent_review,
            )?
        };
        let app = crate::workbench_host::AppSubsystems::new(&applied, isolated, single_instance);
        let mut window = WindowState::new_with_mode(
            &workspace,
            MAIN_WINDOW_KEY,
            settings.clone(),
            app.keybindings.clone(),
            isolated,
            false,
            mode.clone(),
        )?;
        if !isolated {
            if record_folder_recent {
                window.sub.session_persistence.record_recent(
                    workspace.root().to_path_buf(),
                    pica_settings::RecentKind::Folder,
                );
            }
            if let Some(file_path) = record_file_recent {
                window
                    .sub
                    .session_persistence
                    .record_recent(file_path, pica_settings::RecentKind::File);
            }
        }
        let mut pool = std::collections::BTreeSet::new();
        if mode.is_workspace() {
            pool.insert(workspace.root().to_path_buf());
        }
        Ok(Self {
            workspace,
            has_workspace: true,
            welcome_placeholder: None,
            workspace_pool: pool,
            windows: BTreeMap::from([(MAIN_WINDOW_KEY.to_owned(), window)]),
            next_timestamp: 0,
            search_waker: None,
            settings,
            isolated,
            app,
        })
    }

    /// Switches the active workspace directory cleanly when no unsaved edits exist.
    pub(crate) fn switch_workspace(&mut self, folder: &Path) -> Result<(), WorkbenchError> {
        if let Some((_id, path)) = self.workspace.open_documents().find_map(|(id, path)| {
            self.workspace
                .document(id)
                .is_some_and(DocumentSession::is_dirty)
                .then(|| (id, path.clone()))
        }) {
            return Err(WorkbenchError::UnsavedChanges { path });
        }
        self.force_switch_workspace(folder)
    }

    /// Switches the active workspace directory unconditionally (after dirty prompt resolution).
    pub(crate) fn force_switch_workspace(&mut self, folder: &Path) -> Result<(), WorkbenchError> {
        self.force_switch_workspace_with_mode(
            folder,
            crate::workbench_host::WindowSessionMode::Workspace,
            true,
            None,
        )
    }

    /// Switches the active workspace root with an explicit [`crate::workbench_host::WindowSessionMode`],
    /// controlling whether the folder or a standalone file is recorded in user recents.
    pub(crate) fn force_switch_workspace_with_mode(
        &mut self,
        folder: &Path,
        mode: crate::workbench_host::WindowSessionMode,
        record_folder_recent: bool,
        record_file_recent: Option<std::path::PathBuf>,
    ) -> Result<(), WorkbenchError> {
        let applied = self.settings.borrow().applied().clone();
        let next_workspace = crate::ipc_mcp_host::LiveWorkspace::open(
            folder,
            WorkspaceConfig::default(),
            crate::ipc_mcp_host::map_write_mode(applied.mcp.write_mode),
            applied.mcp.allow_agent_review,
        )?;
        if let Some(placeholder) = self.welcome_placeholder.take() {
            let _ = std::fs::remove_dir_all(placeholder);
        }
        self.workspace = next_workspace;
        self.has_workspace = true;
        if mode.is_workspace() {
            self.workspace_pool
                .insert(self.workspace.root().to_path_buf());
        }
        self.app.islands.clear_all();
        let keys: Vec<String> = self.windows.keys().cloned().collect();
        for key in keys {
            let prev_compact = self
                .windows
                .get(&key)
                .is_some_and(|w| w.compact_launcher_window);
            let auxiliary = key != MAIN_WINDOW_KEY;
            let mut next_win = WindowState::new_with_mode(
                &self.workspace,
                &key,
                self.settings.clone(),
                self.app.keybindings.clone(),
                self.isolated,
                auxiliary,
                mode.clone(),
            )?;
            next_win.compact_launcher_window = prev_compact;
            if !self.isolated && !auxiliary {
                if record_folder_recent {
                    next_win.sub.session_persistence.record_recent(
                        self.workspace.root().to_path_buf(),
                        pica_settings::RecentKind::Folder,
                    );
                }
                if let Some(file_path) = record_file_recent.as_ref() {
                    next_win
                        .sub
                        .session_persistence
                        .record_recent(file_path.clone(), pica_settings::RecentKind::File);
                }
            }
            if let Some(waker) = self.search_waker.clone() {
                next_win.search_host.install_waker(waker.clone());
                next_win.settings_panel.install_waker(waker.clone());
                next_win.sub.install_waker(waker);
            }
            self.windows.insert(key, next_win);
        }
        Ok(())
    }

    /// Returns the window to the Workspace Launcher (Welcome) screen.
    pub(crate) fn return_to_launcher(&mut self) -> Result<(), WorkbenchError> {
        let placeholder = std::env::temp_dir().join(format!(
            "pica-welcome-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&placeholder);
        let applied = self.settings.borrow().applied().clone();
        let next_workspace = crate::ipc_mcp_host::LiveWorkspace::open_unwatched(
            &placeholder,
            WorkspaceConfig::default(),
            crate::ipc_mcp_host::map_write_mode(applied.mcp.write_mode),
            applied.mcp.allow_agent_review,
        )?;
        if let Some(old_placeholder) = self.welcome_placeholder.replace(placeholder) {
            let _ = std::fs::remove_dir_all(old_placeholder);
        }
        self.workspace = next_workspace;
        self.has_workspace = false;
        self.app.islands.clear_all();
        let keys: Vec<String> = self.windows.keys().cloned().collect();
        for key in keys {
            let prev_compact = self
                .windows
                .get(&key)
                .is_some_and(|w| w.compact_launcher_window);
            let auxiliary = key != MAIN_WINDOW_KEY;
            let mut next_win = WindowState::new_with_mode(
                &self.workspace,
                &key,
                self.settings.clone(),
                self.app.keybindings.clone(),
                self.isolated,
                auxiliary,
                crate::workbench_host::WindowSessionMode::Workspace,
            )?;
            next_win.compact_launcher_window = prev_compact;
            if !self.isolated {
                next_win.sub.session_persistence =
                    crate::persistence::SessionPersistence::load_user_welcome();
                next_win.sub.pending_startup_session = None;
            }
            if let Some(waker) = self.search_waker.clone() {
                next_win.search_host.install_waker(waker.clone());
                next_win.settings_panel.install_waker(waker.clone());
                next_win.sub.install_waker(waker);
            }
            self.windows.insert(key, next_win);
        }
        Ok(())
    }

    pub(crate) fn add_window(&mut self, key: &str) -> Result<(), WorkbenchError> {
        if self.windows.contains_key(key) {
            return Ok(());
        }
        if !self.has_workspace {
            return Err(WorkbenchError::Host(
                "open a workspace folder before opening an auxiliary window".to_owned(),
            ));
        }
        let main_mode = self
            .windows
            .get(MAIN_WINDOW_KEY)
            .map(|w| w.sub.session_mode.clone())
            .unwrap_or(crate::workbench_host::WindowSessionMode::Workspace);
        if !main_mode.is_workspace() {
            return Err(WorkbenchError::Host(
                "auxiliary shared windows are only available in Workspace mode".to_owned(),
            ));
        }
        let settings = self.settings.clone();
        self.windows.insert(
            key.to_owned(),
            WindowState::new(
                &self.workspace,
                key,
                settings,
                self.app.keybindings.clone(),
                self.isolated,
                true,
            )?,
        );
        if let Some(waker) = self.search_waker.clone()
            && let Some(window) = self.windows.get_mut(key)
        {
            window.search_host.install_waker(waker.clone());
            window.settings_panel.install_waker(waker.clone());
            window.sub.install_waker(waker);
        }
        Ok(())
    }

    pub(crate) fn allocate_window_key(&mut self, source: &str) -> String {
        let mut id = self
            .windows
            .values()
            .map(|window| window.next_window)
            .max()
            .unwrap_or(1);
        let key = loop {
            let key = format!("workspace-{id}");
            if !self.windows.contains_key(&key) {
                break key;
            }
            id += 1;
        };
        if let Some(window) = self.windows.get_mut(source) {
            window.next_window = id + 1;
        }
        key
    }

    /// Detaches only the closing window's panes (including split panes) and releases unused documents.
    pub(crate) fn remove_window(&mut self, key: &str) {
        if key != MAIN_WINDOW_KEY
            && let Some(mut window) = self.windows.remove(key)
        {
            window.detach_extra_split_panes(&mut self.workspace);
            window.pane.detach_all(&mut self.workspace);
            self.app.islands.remove_window(key);
        }
    }

    pub(crate) fn window_is_dirty(&self, key: &str) -> Option<bool> {
        let view = self.view(Some(key))?;
        Some(
            view.tabs()
                .tabs()
                .iter()
                .copied()
                .any(|id| view.document_is_dirty(id).unwrap_or(false)),
        )
    }

    /// Checks every window before an application-level quit.
    /// Focuses the first dirty tab in this window and explains a refused close.
    pub(crate) fn refuse_unsaved_close(&mut self, key: &str) -> bool {
        let Some(dirty) = self.view(Some(key)).map(|view| {
            view.tabs()
                .tabs()
                .iter()
                .copied()
                .filter(|&id| view.document_is_dirty(id).unwrap_or(false))
                .collect::<Vec<_>>()
        }) else {
            return false;
        };
        if dirty.is_empty() {
            self.route(key, |window| window.window.notice = None);
            return false;
        }
        let paths = dirty
            .iter()
            .filter_map(|&id| self.document_path(id))
            .map(|path| path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        self.route(key, |window| {
            window.activate(dirty[0]);
            window.window.notice = Some(format!(
                "Save unsaved changes in {paths} before closing this window."
            ));
        });
        true
    }

    /// Checks every window before closing the primary host, which ends the app.
    /// Returns the window that needs its unsaved changes saved first.
    pub(crate) fn refuse_unsaved_workspace_close(&mut self) -> Option<String> {
        let key = self
            .windows
            .keys()
            .find(|key| self.window_is_dirty(key).unwrap_or(false))
            .cloned()?;
        self.refuse_unsaved_close(&key);
        Some(key)
    }

    fn main(&mut self) -> WindowViewMut<'_> {
        let Self {
            workspace,
            has_workspace,
            welcome_placeholder: _,
            workspace_pool: _,
            windows,
            next_timestamp,
            search_waker: _,
            settings: _,
            isolated: _,
            app,
        } = self;
        WindowViewMut {
            workspace,
            window: windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap_or_else(|| unreachable!("main window exists")),
            has_workspace: *has_workspace,
            next_timestamp,
            inline_review: Some(&mut app.inline_review),
            highlight: Some(&app.islands.highlight),
        }
    }

    /// Opens a path through the main window's workspace pane.
    ///
    /// # Errors
    /// Returns sandbox, document identity, I/O or Markdown-type errors.
    pub fn open_markdown(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.main().open_markdown(relative)
    }
}

#[cfg(test)]
impl WorkbenchState {
    fn test_main(&mut self) -> WindowViewMut<'_> {
        self.main()
    }

    fn test_read(&self) -> WindowView<'_> {
        WindowView {
            workspace: &self.workspace,
            window: WorkbenchRead::window(self),
            has_workspace: self.has_workspace,
        }
    }

    pub(crate) fn tabs(&self) -> &TabStrip<DocumentId> {
        WorkbenchRead::tabs(self)
    }
    pub(crate) fn active_document(&self) -> Option<DocumentId> {
        WorkbenchRead::active_document(self)
    }
    pub(crate) fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        WorkbenchRead::document_path(self, id)
    }
    pub(crate) fn document_is_dirty(&self, id: DocumentId) -> Option<bool> {
        WorkbenchRead::document_is_dirty(self, id)
    }
    pub(crate) fn is_dirty(&self) -> bool {
        WorkbenchRead::is_dirty(self)
    }
    pub(crate) fn document_and_pane(
        &self,
        id: DocumentId,
    ) -> Option<(&DocumentSession, &PaneState)> {
        WorkbenchRead::document_and_pane(self, id)
    }
    pub(crate) fn projection(&self) -> Option<ProjectionPolicy> {
        WorkbenchRead::projection(self)
    }
    pub(crate) fn composition_text(&self) -> Option<&str> {
        WorkbenchRead::composition_text(self)
    }
    pub(crate) fn status(&self) -> Option<&str> {
        WorkbenchRead::status(self)
    }
    pub(crate) fn activate(&mut self, id: DocumentId) -> bool {
        self.test_main().activate(id)
    }
    pub(crate) fn close(&mut self, id: DocumentId) -> Result<Option<DocumentId>, WorkbenchError> {
        self.test_main().close(id)
    }
    pub(crate) fn save_active(&mut self) -> Result<(), WorkbenchError> {
        self.test_main().save_active()
    }
    pub(crate) fn clear_status(&mut self) {
        self.test_main().clear_status();
    }
    pub(crate) fn insert_text(&mut self, text: &str) -> bool {
        self.test_main().insert_text(text)
    }
    pub(crate) fn enter(&mut self) -> bool {
        self.test_main().enter()
    }
    pub(crate) fn backspace(&mut self) -> bool {
        self.test_main().backspace()
    }
    pub(crate) fn delete_forward(&mut self) -> bool {
        self.test_main().delete_forward()
    }
    pub(crate) fn undo(&mut self) -> bool {
        self.test_main().undo()
    }
    pub(crate) fn redo(&mut self) -> bool {
        self.test_main().redo()
    }
    pub(crate) fn move_caret(&mut self, direction: Direction, extend: bool) -> bool {
        self.test_main().move_caret(direction, extend)
    }
    pub(crate) fn select_all(&mut self) -> bool {
        self.test_main().select_all()
    }
    pub(crate) fn select_buffer_range(&mut self, range: Range<BufferOffset>, extend: bool) -> bool {
        self.test_main().select_buffer_range(range, extend)
    }
    pub(crate) fn selected_text(&self) -> Option<String> {
        self.test_read().selected_text()
    }
    pub(crate) fn cut_selection(&mut self) -> bool {
        self.test_main().cut_selection()
    }
    pub(crate) fn set_projection(&mut self, policy: ProjectionPolicy) -> bool {
        self.test_main().set_projection(policy)
    }
    pub(crate) fn ime_preedit(&mut self, text: String) {
        self.test_main().ime_preedit(text);
    }
    pub(crate) fn ime_commit(&mut self, text: String) -> bool {
        self.test_main().ime_commit(text)
    }
    pub(crate) fn document_text(&self, id: DocumentId) -> Option<String> {
        self.test_read().document_text(id)
    }
    pub(crate) fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.test_read().document_revision(id)
    }
    pub(crate) fn document_saved_revision(&self, id: DocumentId) -> Option<Revision> {
        self.test_read().document_saved_revision(id)
    }
}

impl Deref for WindowViewMut<'_> {
    type Target = WindowState;
    fn deref(&self) -> &Self::Target {
        self.window
    }
}

impl DerefMut for WindowViewMut<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.window
    }
}

impl WorkbenchRead for WindowViewMut<'_> {
    fn workspace(&self) -> &WorkspaceSession {
        self.workspace
    }
    fn window(&self) -> &WindowState {
        self.window
    }
    fn has_workspace(&self) -> bool {
        self.has_workspace
    }
}

impl WindowViewMut<'_> {
    pub(crate) fn report(&mut self, error: WorkbenchError) {
        self.window.status = Some(error.to_string());
    }

    /// Opens and activates a Markdown document inside this window.
    /// Reopening an already open document activates its existing tab.
    ///
    /// # Errors
    ///
    /// Returns an error when the path escapes the workspace, is not Markdown,
    /// or cannot be opened as a document.
    pub fn open_markdown(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.clear_vertical_goal();
        let id = self
            .window
            .pane
            .open_markdown(self.workspace, relative)
            .map_err(|error| match error {
                WorkspacePaneError::Workspace(error) => error.into(),
                WorkspacePaneError::NotMarkdown { path } => WorkbenchError::NotMarkdown { path },
            })?;
        self.window.status = None;
        let primary_pane_id = self.window.pane.pane(id);
        if let Some(pane) = self.window.sub.dock.active_mut() {
            if let Some(pid) = primary_pane_id {
                pane.editor_panes.entry(id).or_insert(pid);
            }
            pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
        }
        self.window
            .sub
            .problems
            .set_active_document(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        if let (Some(rel), Some(doc)) = (
            self.workspace.document_path(id),
            self.workspace.document(id),
        ) {
            let rel_path = rel.as_str().to_owned();
            if self.window.sub.local_history.is_disk_backed() {
                self.window
                    .sub
                    .local_history
                    .ensure_baseline_rope_async(&rel_path, doc.text().clone());
            } else {
                let content = doc.text().to_string();
                self.window
                    .sub
                    .local_history
                    .ensure_baseline(&rel_path, &content);
            }
        }
        self.sync_table_menu(id);
        Ok(id)
    }

    /// Opens any valid UTF-8 plain-text or source file inside this window in `RawSource` mode.
    ///
    /// # Errors
    /// Returns workspace sandbox, I/O, or UTF-8 decoding errors.
    pub fn open_text_document(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.clear_vertical_goal();
        let id = self.window.pane.open_document(self.workspace, relative)?;
        self.window.status = None;
        let primary_pane_id = self.window.pane.pane(id);
        if let Some(pane) = self.window.sub.dock.active_mut() {
            if let Some(pid) = primary_pane_id {
                pane.editor_panes.entry(id).or_insert(pid);
            }
            pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
        }
        self.window
            .sub
            .problems
            .set_active_document(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        self.sync_table_menu(id);
        Ok(id)
    }

    /// Attaches an already-open workspace document to a pane in this window.
    /// Does not modify `dock` tabs — callers such as `finish_attaching_markdown_doc`
    /// open the `PaneTab` with the requested `preview` flag.
    pub fn attach_open_document(&mut self, id: DocumentId) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.clear_vertical_goal();
        let id = self.window.pane.attach_open_document(self.workspace, id)?;
        self.window.status = None;
        self.window
            .sub
            .problems
            .set_active_document(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        self.sync_table_menu(id);
        Ok(id)
    }

    /// Closes a tab unconditionally, discarding any unsaved edits after explicit user confirmation.
    pub fn force_close(&mut self, id: DocumentId) -> Option<DocumentId> {
        if !self.window.pane.tabs().contains(id) {
            return self.window.pane.tabs().active();
        }
        if let Some(rel) = self.document_path(id).cloned() {
            self.window
                .sub
                .recovery
                .discard(self.workspace.root(), &rel);
        }
        self.window.sub.autosave.clear_conflict(id);
        self.ime_cancel();
        self.clear_vertical_goal();
        let extra_panes: Vec<PaneId> = self
            .window
            .sub
            .dock
            .panes
            .values_mut()
            .filter_map(|p| {
                p.close_tab(&crate::dock::PaneTab::Document(id));
                p.editor_panes.remove(&id)
            })
            .collect();
        let primary = self.window.pane.pane(id);
        for pid in extra_panes {
            if Some(pid) != primary
                && let Some(doc) = self.workspace.document_mut(id)
            {
                doc.detach_pane(pid);
            }
        }
        self.window.sub.mermaid_zoom.remove_document(id);
        self.window.sub.toggled_callouts.retain(|(d, _)| *d != id);
        self.window
            .sub
            .toggled_custom_blocks
            .retain(|(d, _)| *d != id);
        let last = WorkspacePane::is_last_pane(self.workspace, id);
        self.window.pane.detach_pane(self.workspace, id);
        if last {
            if let Some(highlight) = self.highlight {
                highlight.cancel_owner(id);
            }
            drop(self.workspace.close_document(id));
        }
        let active = self.window.pane.tabs().active();
        self.window.status = None;
        self.window
            .sub
            .problems
            .set_active_document(active, self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        if let Some(next_id) = active {
            self.sync_table_menu(next_id);
        } else {
            self.window.sub.table_menu.close();
            self.window.sub.table_menu.table_range = None;
            self.window.sub.table_menu.active_cell = None;
        }
        active
    }

    /// Opens a search hit or outline entry: activate its document and reveal
    /// the byte range it was captured at.
    ///
    /// The range was validated against the revision that produced it; the live
    /// document may have moved since, in which case the selection is rejected
    /// and the document simply opens with its caret untouched.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::open_markdown`].
    pub fn open_search_target(
        &mut self,
        request: &OpenRequest,
    ) -> Result<DocumentId, WorkbenchError> {
        let id = self.open_markdown(request.path.as_str())?;
        if let Some(range) = &request.range {
            self.select_buffer_range(range.clone(), false);
        }
        Ok(id)
    }

    /// Returns the active document, if any tab is open.
    #[must_use]
    pub fn active_document(&self) -> Option<DocumentId> {
        WorkbenchRead::active_document(self)
    }

    /// Activates an open document, returning `false` for an unknown tab.
    /// Any composition belongs to the previous pane and is cancelled.
    pub fn activate(&mut self, id: DocumentId) -> bool {
        let known = self.window.pane.tabs().contains(id);
        if known && self.window.pane.tabs().active() != Some(id) {
            self.ime_cancel();
            self.clear_vertical_goal();
        }
        let changed = self.window.pane.activate(id);
        if known {
            if let Some(dock_pane) = self.window.sub.dock.active_mut()
                && let Some(handle) = dock_pane.handle_of(&crate::dock::PaneTab::Document(id))
            {
                dock_pane.strip.activate(handle);
            }
            self.window
                .sub
                .problems
                .set_active_document(Some(id), self.workspace);
            self.sync_table_menu(id);
            self.window.media_player_focus_index = None;
        }
        changed
    }

    /// Closes a tab and returns the active document afterwards.
    ///
    /// Closing the active tab selects its right neighbour, or its left
    /// neighbour when there is no right neighbour. A dirty document remains
    /// open and returns [`WorkbenchError::UnsavedChanges`]. Closing an unknown
    /// tab is an idempotent no-op.
    ///
    /// # Errors
    ///
    /// Returns an error when the document has unsaved changes.
    pub fn close(&mut self, id: DocumentId) -> Result<Option<DocumentId>, WorkbenchError> {
        if !self.window.pane.tabs().contains(id) {
            return Ok(self.window.pane.tabs().active());
        }
        if self.document_is_dirty(id).unwrap_or(false)
            && let Some(path) = self.document_path(id).cloned()
        {
            let error = WorkbenchError::UnsavedChanges { path };
            self.window.status = Some(error.to_string());
            return Err(error);
        }

        self.ime_cancel();
        self.clear_vertical_goal();
        let extra_panes: Vec<PaneId> = self
            .window
            .sub
            .dock
            .panes
            .values_mut()
            .filter_map(|p| {
                p.close_tab(&crate::dock::PaneTab::Document(id));
                p.editor_panes.remove(&id)
            })
            .collect();
        let primary = self.window.pane.pane(id);
        for pid in extra_panes {
            if Some(pid) != primary
                && let Some(doc) = self.workspace.document_mut(id)
            {
                doc.detach_pane(pid);
            }
        }
        self.window.sub.mermaid_zoom.remove_document(id);
        self.window.sub.toggled_callouts.retain(|(d, _)| *d != id);
        self.window
            .sub
            .toggled_custom_blocks
            .retain(|(d, _)| *d != id);
        let last = WorkspacePane::is_last_pane(self.workspace, id);
        self.window.pane.detach_pane(self.workspace, id);
        if last {
            if let Some(highlight) = self.highlight {
                highlight.cancel_owner(id);
            }
            drop(self.workspace.close_document(id));
        }
        let active = self.window.pane.tabs().active();
        debug_assert!(self.document_and_pane(id).is_none());
        self.window.status = None;
        self.window
            .sub
            .problems
            .set_active_document(active, self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        if let Some(next_id) = active {
            self.sync_table_menu(next_id);
        } else {
            self.window.sub.table_menu.close();
            self.window.sub.table_menu.table_range = None;
            self.window.sub.table_menu.active_cell = None;
        }
        Ok(active)
    }

    /// Starts a non-blocking atomic save of the active document through
    /// [`crate::persistence::SaveFlow`].
    ///
    /// Never executes `SavePlan::write`, `fsync`, or directory `sync_all` on
    /// the UI thread. When the active document is already clean with no pending
    /// conflict/error, immediately displays the saved flash without disk I/O.
    pub(crate) fn start_save_active(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let is_dirty_or_err = self
            .workspace
            .document(id)
            .is_some_and(pica_editor::DocumentSession::is_dirty)
            || self.window.sub.autosave.is_conflicted(id)
            || self.window.sub.save_errors.contains_key(&id);
        if !is_dirty_or_err {
            self.window.status = Some(format!("Saved {}", self.path_text(id)));
            let flash_until = tx.clock() + crate::workbench_host::DOC_FLASH_SECS;
            self.window
                .sub
                .toasts
                .dismiss_top_center(tx.clock(), Some(tx));
            self.window.sub.doc_flash = Some(crate::workbench_host::DocActionFlash {
                doc_id: id,
                kind: crate::workbench_host::DocFlashKind::Saved,
                expires_at: Some(flash_until),
            });
            tx.wake_at(flash_until);
            self.refresh_close_notice();
            return true;
        }
        match self.window.sub.save_flow.start(self.workspace, id) {
            Ok(_) => true,
            Err(error) => {
                let err_text = error.to_string();
                let path_str = self
                    .workspace
                    .document_path(id)
                    .map(|p| p.as_str().to_owned());
                self.window.status =
                    Some(format!("could not save {}: {error}", self.path_text(id)));
                self.window.sub.save_errors.insert(id, err_text.clone());
                self.window
                    .sub
                    .notifications
                    .show_document(pica_workbench::NoticeDraft {
                        document: Some(id),
                        kind: pica_workbench::NoticeKind::Save,
                        severity: pica_workbench::NoticeSeverity::Error,
                        path: path_str,
                        summary: crate::i18n::tr("save_state.failed"),
                        detail: err_text.clone(),
                    });
                self.window
                    .sub
                    .toasts
                    .push_error(err_text, tx.clock(), Some(tx));
                true
            }
        }
    }

    /// Saves the active document atomically through the workspace (test-only
    /// synchronous helper; all production interactive save paths use
    /// [`Self::start_save_active`] via non-blocking `SaveFlow`).
    ///
    /// # Errors
    ///
    /// Returns the workspace error when the file cannot be saved.
    #[cfg(test)]
    pub fn save_active(&mut self) -> Result<(), WorkbenchError> {
        let Some(id) = self.active_document() else {
            return Ok(());
        };
        if let Err(error) = self.workspace.save_document(id) {
            self.window.status = Some(format!("could not save {}: {error}", self.path_text(id)));
            return Err(error.into());
        }
        self.window.status = Some(format!("Saved {}", self.path_text(id)));
        let now = self.window.sub.toasts.last_clock();
        self.window.sub.toasts.dismiss_top_center(now, None);
        self.window.sub.doc_flash = Some(crate::workbench_host::DocActionFlash {
            doc_id: id,
            kind: crate::workbench_host::DocFlashKind::Saved,
            expires_at: None,
        });
        if let (Some(rel), Some(doc)) = (
            self.workspace.document_path(id),
            self.workspace.document(id),
        ) {
            let rel_path = rel.as_str().to_owned();
            let content = doc.text().to_string();
            self.window.sub.local_history.record(
                &rel_path,
                &content,
                crate::local_history::HistoryReason::Saved,
            );
        }
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        self.refresh_close_notice();
        Ok(())
    }

    /// Refreshes a refused close's warning in sync with this window's remaining dirty tabs.
    pub(crate) fn refresh_close_notice(&mut self) {
        if self.window.notice.is_none() {
            return;
        }
        let paths = self
            .tabs()
            .tabs()
            .iter()
            .copied()
            .filter(|&id| self.document_is_dirty(id).unwrap_or(false))
            .map(|id| self.path_text(id))
            .collect::<Vec<_>>();
        self.window.notice = (!paths.is_empty()).then(|| {
            format!(
                "Save unsaved changes in {} before closing this window.",
                paths.join(", ")
            )
        });
    }

    /// Clears the current status or error message.
    #[cfg(test)]
    pub fn clear_status(&mut self) {
        self.window.status = None;
    }

    /// Inserts plain text at the active pane's selections.
    ///
    /// An empty string deletes the selections, which is the editing half of
    /// cut; clipboard ownership belongs to the Rune integration. Ordinary text
    /// entry cancels any composition. Returns `false` without an active pane,
    /// when no edit applies, or on a failed commit. Commit errors are also
    /// available from [`Self::status`].
    pub fn insert_text(&mut self, text: &str) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::insert_text(document, pane, text))
    }

    /// Interactive typing with selection wrapping, closing-delimiter skip-over,
    /// and smart auto-pairing (freezes automatically during IME composition).
    pub fn smart_insert_text(&mut self, text: &str) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let decision = self.workspace.document(id).and_then(|doc| {
            doc.pane(pane_id)
                .and_then(|p| commands::smart_insert_text(doc, p, text))
        });
        // Cancel any active IME composition only after core's smart-pair guard
        // has observed `pane.marked_range()`, preserving the composition freeze
        // while still clearing transient preedit before committing the text once.
        self.ime_cancel();
        match decision {
            Some(commands::SmartInput::Edit(tx)) => self.edit(|_, _| Some(tx)),
            Some(commands::SmartInput::MoveCaret(at)) => {
                if let Some(doc) = self.workspace.document_mut(id)
                    && let Some(pane) = doc.pane_mut(pane_id)
                {
                    pane.set_selections(SelectionSet::caret(at));
                    doc.break_undo_step();
                    self.sync_table_menu(id);
                    return true;
                }
                false
            }
            None => false,
        }
    }

    /// Applies Pica's Enter command (`Shift+Enter` inserts a soft continuation
    /// line break inside lists/quotes or `<br>` in tables; plain `Enter`
    /// advances/appends rows inside rendered 2D tables or continues Markdown structure).
    pub fn enter_interactive(&mut self, shift: bool) -> bool {
        if self.is_read_only() {
            return false;
        }
        if shift {
            return self.edit(commands::soft_enter);
        }
        if self.projection().is_some_and(ProjectionPolicy::is_rendered)
            && let Some(id) = self.active_document()
            && let Some(pane_id) = self.window.active_pane_id(id)
            && let Some(doc) = self.workspace.document_mut(id)
            && matches!(
                crate::rich_islands::table::table_enter_row(doc, pane_id),
                Ok(true)
            )
        {
            self.note_document_mutated(id);
            return true;
        }
        self.enter()
    }

    /// Applies Pica's Enter command to the active pane.
    pub fn enter(&mut self) -> bool {
        self.edit(commands::enter)
    }

    /// Escapes a trailing enclosed/structural Markdown block at the end of a
    /// Live Preview document into a fresh top-level paragraph in one undo step.
    pub fn leave_trailing_block(&mut self, trigger: commands::TrailingEscape) -> bool {
        if self.is_read_only() || self.window.composition.is_some() {
            return false;
        }
        self.edit(|doc, pane| commands::leave_trailing_block(doc, pane, trigger))
    }

    /// Applies Pica's pair-aware structure-aware Backspace command.
    pub fn smart_backspace(&mut self) -> bool {
        self.edit(commands::smart_backspace)
    }

    /// Applies Pica's structure-aware Backspace command to the active pane.
    #[cfg(test)]
    pub fn backspace(&mut self) -> bool {
        self.edit(commands::backspace)
    }

    /// Applies Pica's forward Delete command to the active pane.
    pub fn delete_forward(&mut self) -> bool {
        self.edit(commands::delete_forward)
    }

    /// Toggles an inline Markdown format (`Strong`, `Emphasis`, `Code`, `Strikethrough`).
    pub fn toggle_inline(&mut self, format: commands::InlineFormat) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::toggle_inline(document, pane, format))
    }

    /// Sets the heading level (`1..=6`) or demotes to paragraph (`0`).
    pub fn set_heading_level(&mut self, level: u8) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::set_heading_level(document, pane, level))
    }

    /// Inserts or wraps the primary selection in a Markdown link template
    /// (`[selected](|)` when text is selected, or `[|]()` when empty).
    pub fn insert_link_template(&mut self) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| {
            let sel = pane.selections().primary();
            let range = sel.range();
            let text_len = document.text().end().get();
            if range.end.get() > text_len {
                return None;
            }
            let (edits, after) = if range.is_empty() {
                (
                    vec![pica_buffer::TextEdit::insert(range.start, "[]()")],
                    SelectionSet::caret(BufferOffset::new(range.start.get() + 1)),
                )
            } else {
                let caret_in_parens = BufferOffset::new(range.end.get() + 3);
                (
                    vec![
                        pica_buffer::TextEdit::insert(range.start, "["),
                        pica_buffer::TextEdit::insert(range.end, "]()"),
                    ],
                    SelectionSet::caret(caret_in_parens),
                )
            };
            Some(
                pica_buffer::Transaction::new(edits)
                    .with_origin(pica_buffer::TransactionOrigin::User)
                    .with_selection(after)
                    .with_undo_policy(pica_buffer::UndoPolicy::Boundary),
            )
        })
    }

    /// Toggles the task list checkbox at `offset`.
    pub fn toggle_task_at(&mut self, offset: BufferOffset) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::toggle_task(document, pane, offset))
    }

    /// Whether the active pane is locked in read-only reading mode.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.projection()
            .is_some_and(ProjectionPolicy::is_read_only)
    }

    /// Handles `Tab` / `Shift+Tab` structurally (table cell navigation, list
    /// indent/outdent, and code-block line indent/outdent).
    ///
    /// Preserves active IME composition without cancelling it, and consumes
    /// `Tab`/`Shift+Tab` whenever the caret is inside a list, table, or code
    /// block (even on clamped no-ops such as the first item of a list or a
    /// top-level outdent) so Rune focus traversal never steals focus from the
    /// editor while editing structured blocks. Returns `false` outside tables,
    /// lists, and code blocks so keyboard focus traversal still works.
    pub fn structural_tab(&mut self, shift: bool) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let (is_composing, in_list, in_code) = self
            .workspace
            .document(id)
            .and_then(|doc| {
                let pane = doc.pane(pane_id)?;
                let composing = pane.marked_range().is_some();
                let head = pane.selections().primary().range().start;
                let mut list = false;
                let mut code = false;
                if let Some(top) = doc.syntax().top_level_block_at(head) {
                    let mut cur = top;
                    loop {
                        match cur.kind() {
                            pica_markdown::SyntaxKind::List
                            | pica_markdown::SyntaxKind::ListItem => list = true,
                            pica_markdown::SyntaxKind::FencedCodeBlock
                            | pica_markdown::SyntaxKind::IndentedCodeBlock => code = true,
                            _ => {}
                        }
                        let end = cur.range().end;
                        let next = cur
                            .child_nodes()
                            .find(|c| c.range().start <= head && head < c.range().end)
                            .or_else(|| {
                                (head == end)
                                    .then(|| cur.child_nodes().last())
                                    .flatten()
                                    .filter(|c| c.range().end == head)
                            });
                        match next {
                            Some(n) => cur = n,
                            None => break,
                        }
                    }
                }
                Some((composing, list, code))
            })
            .unwrap_or((false, false, false));
        if is_composing {
            return true;
        }
        let is_live_table = self.projection().is_some_and(ProjectionPolicy::is_rendered);
        if let Some(document) = self.workspace.document_mut(id) {
            let nav_result = if is_live_table {
                crate::rich_islands::table::table_tab_or_append_row(document, pane_id, shift)
            } else {
                let dir = if shift {
                    pica_editor::TableNavigation::Previous
                } else {
                    pica_editor::TableNavigation::Next
                };
                crate::rich_islands::table::navigate_table(document, pane_id, dir)
            };
            if matches!(nav_result, Ok(true)) {
                self.note_document_mutated(id);
                return true;
            }
        }
        if in_code {
            let _ = self.edit(|doc, pane| commands::indent_code_block(doc, pane, shift));
            return true;
        }
        let edited = if shift {
            self.edit(commands::outdent)
        } else {
            self.edit(commands::indent)
        };
        edited || in_list
    }

    /// Formats the active Markdown document as one atomic undo step when the
    /// `formatter` plugin is enabled, emitting unified top-of-document feedback.
    pub fn format_document(&mut self) -> bool {
        let enabled = self
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(pica_workbench::plugins::ids::FORMATTER);
        if !enabled {
            return false;
        }
        let Some(doc_id) = self.active_document() else {
            return false;
        };
        if self.is_read_only() {
            let now = self.window.sub.toasts.last_clock();
            self.window.sub.toasts.dismiss_top_center(now, None);
            self.window.sub.doc_flash = Some(crate::workbench_host::DocActionFlash {
                doc_id,
                kind: crate::workbench_host::DocFlashKind::ReadOnly,
                expires_at: None,
            });
            return false;
        }
        self.ime_cancel();
        let changed = self.edit(pica_editor::format::format_document);
        let now = self.window.sub.toasts.last_clock();
        self.window.sub.toasts.dismiss_top_center(now, None);
        self.window.sub.doc_flash = Some(crate::workbench_host::DocActionFlash {
            doc_id,
            kind: if changed {
                crate::workbench_host::DocFlashKind::Formatted
            } else {
                crate::workbench_host::DocFlashKind::AlreadyFormatted
            },
            expires_at: None,
        });
        if changed {
            let file_name = self
                .workspace
                .document_path(doc_id)
                .map_or_else(|| "Markdown".to_owned(), |p| p.file_name().to_owned());
            let title = crate::i18n::text(
                "tasks.format_task_title",
                &[("file".to_owned(), file_name.clone())],
                &format!("Format {file_name}"),
            );
            self.window.sub.tasks.record_completed_with_actor(
                pica_workbench::tasks::TaskKind::Format,
                pica_workbench::tasks::Scope::Document(doc_id),
                pica_workbench::tasks::TaskActor::Formatter,
                title,
                pica_workbench::tasks::Completion::Succeeded,
                String::new(),
                Vec::new(),
                Vec::new(),
                false,
            );
        }
        changed
    }

    /// Toggles the frontmatter `draft` flag when `workspace_tools` is enabled.
    pub fn toggle_frontmatter_draft(&mut self) -> bool {
        if self.is_read_only() {
            return false;
        }
        let enabled = self
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(pica_workbench::plugins::ids::WORKSPACE_TOOLS);
        if !enabled {
            return false;
        }
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let next_draft = !crate::rich_islands::frontmatter::inspect_frontmatter(document)
            .is_some_and(|card| matches!(card.draft, pica_editor::FrontmatterDraft::Draft));
        match crate::rich_islands::frontmatter::set_frontmatter_draft(
            document,
            Some(pane_id),
            next_draft,
        ) {
            Ok(changed) => {
                if changed {
                    self.note_document_mutated(id);
                }
                changed
            }
            Err(error) => {
                self.window.status = Some(error.user_message());
                false
            }
        }
    }

    /// Copies the active selection(s) as both Markdown (`text/plain`) and HTML (`text/html`).
    pub fn copy_clipboard(&self, tx: &mut rune::Tx) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let is_markdown = self.document_path(id).is_none_or(|path| path.is_markdown());
        crate::clipboard::copy_selection(document, pane, is_markdown, tx).is_some()
    }

    /// Cuts the active selection(s) as rich Markdown + HTML.
    pub fn cut_clipboard(&mut self, tx: &mut rune::Tx) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !self.copy_clipboard(tx) {
            return false;
        }
        self.cut_selection()
    }

    /// Pastes a rich [`rune::ClipboardContent`] following GPUI priority:
    /// image bytes (when `note_media` is enabled) -> HTML in Live mode -> plain text.
    /// Returns encoded PNG bytes if the host should run background `MediaImportHost`.
    pub fn paste_clipboard(&mut self, content: &rune::ClipboardContent) -> Option<Vec<u8>> {
        if self.is_read_only() {
            return None;
        }
        let id = self.active_document()?;
        self.ime_cancel();
        let pane_id = self.window.active_pane_id(id)?;
        let is_markdown = self.document_path(id).is_none_or(|path| path.is_markdown());
        let note_media_enabled = self
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(pica_workbench::plugins::ids::NOTE_MEDIA);
        let outcome = {
            let (document, pane) = self.document_and_pane(id)?;
            crate::clipboard::resolve_paste(
                document,
                pane,
                pane.projection(),
                is_markdown,
                note_media_enabled,
                content,
            )
        };
        match outcome {
            crate::clipboard::PasteOutcome::ImportImagePng(bytes) => Some(bytes),
            crate::clipboard::PasteOutcome::Transaction {
                transaction,
                warning,
            } => {
                let timestamp = self.timestamp();
                if let Some(document) = self.workspace.document_mut(id) {
                    let expected = document.revision();
                    match document.commit(Some(pane_id), &transaction, Some(expected), timestamp) {
                        Ok(_) => {
                            self.window.status = warning;
                            self.note_document_mutated(id);
                        }
                        Err(error) => {
                            self.window.status =
                                Some(format!("could not paste {}: {error}", self.path_text(id)));
                        }
                    }
                }
                None
            }
            crate::clipboard::PasteOutcome::Empty => None,
        }
    }

    /// Selects the Unicode word surrounding `offset` (double-click).
    pub fn select_word_at(&mut self, offset: BufferOffset) -> bool {
        use unicode_segmentation::UnicodeSegmentation as _;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(document) = self.workspace.document(id) else {
            return false;
        };
        let text = document.text();
        let row = text.offset_to_point(offset).row;
        let Some(line_range) = text.line_range(row) else {
            return false;
        };
        let line = text.slice(line_range.clone());
        let local = offset
            .get()
            .saturating_sub(line_range.start.get())
            .min(line.len());
        let mut chosen = None;
        for (idx, word) in line.split_word_bound_indices() {
            let end = idx + word.len();
            if local >= idx && local <= end {
                chosen = Some(idx..end);
                if local < end {
                    break;
                }
            }
        }
        let range = chosen.map_or(offset..offset, |r| {
            BufferOffset::new(line_range.start.get() + r.start)
                ..BufferOffset::new(line_range.start.get() + r.end)
        });
        self.select_buffer_range(range, false)
    }

    /// Selects the full logical line / paragraph containing `offset` (triple-click).
    pub fn select_block_at(&mut self, offset: BufferOffset) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(document) = self.workspace.document(id) else {
            return false;
        };
        let text = document.text();
        let row = text.offset_to_point(offset).row;
        let Some(line_range) = text.line_range(row) else {
            return false;
        };
        self.select_buffer_range(line_range, false)
    }

    /// Undoes the active document's last undo step. `false` means no-op or failure.
    pub fn undo(&mut self) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.ime_cancel();
        self.history(DocumentSession::undo)
    }

    /// Redoes the active document's last undone step. `false` means no-op or failure.
    pub fn redo(&mut self) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.ime_cancel();
        self.history(DocumentSession::redo)
    }

    /// Moves the active pane's carets by one grapheme in the display projection.
    /// With `extend`, selection anchors remain fixed.
    pub fn move_caret(&mut self, direction: Direction, extend: bool) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let reveal = crate::document::effective_reveal_ranges(pane, pane.projection(), None);
        let projection = ViewportProjection::new(
            document.text(),
            document.syntax(),
            pane.projection(),
            &reveal,
            None,
        );
        let selections = pane.selections().clone();
        let mut moved = Vec::with_capacity(selections.selections().len());
        for selection in selections.iter() {
            let head = if !extend && !selection.is_empty() {
                match direction {
                    Direction::Left => selection.start(),
                    Direction::Right => selection.end(),
                }
            } else {
                crate::editor_motion::caret_step_visible(
                    document.text(),
                    &projection,
                    selection.head,
                    direction,
                )
            };
            moved.push(if extend {
                Selection::new(selection.anchor, head)
            } else {
                Selection::caret(head)
            });
        }
        let primary = moved[selections.primary_index()];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        let moved = SelectionSet::new(primary, others);
        let changed = moved != selections;
        if changed && let Some(pane) = self.active_pane_mut(id) {
            pane.set_selections(moved);
        }
        if changed {
            if let Some(doc) = self.workspace.document_mut(id) {
                doc.break_undo_step();
            }
            self.clear_vertical_goal();
            self.sync_table_menu(id);
        }
        changed
    }

    /// Selects the active document's full buffer.
    pub fn select_all(&mut self) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        if self.window.composition.is_some() {
            self.ime_cancel();
        }
        let Some(document) = self.workspace.document(id) else {
            return false;
        };
        self.select_buffer_range(BufferOffset::ZERO..document.text().end(), false)
    }

    /// Sets the active pane's selection in UTF-8 buffer coordinates.
    ///
    /// With `extend`, the current primary anchor is retained and `range.end`
    /// becomes the new head. Otherwise `range` is selected from start to end.
    /// Invalid UTF-8 boundaries or offsets are rejected without mutation.
    pub fn select_buffer_range(&mut self, range: Range<BufferOffset>, extend: bool) -> bool {
        self.window.pointer_press_gen = self.window.pointer_press_gen.wrapping_add(1);
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let selection = if extend {
            Selection::new(pane.selections().primary().anchor, range.end)
        } else {
            Selection::new(range.start, range.end)
        };
        let selections = SelectionSet::single(selection);
        if selections.check(document.text()).is_err() {
            return false;
        }
        let changed = pane.selections() != &selections;
        if changed && let Some(pane) = self.active_pane_mut(id) {
            pane.set_selections(selections);
        }
        if changed {
            if let Some(doc) = self.workspace.document_mut(id) {
                doc.break_undo_step();
            }
            self.clear_vertical_goal();
            self.sync_table_menu(id);
        }
        changed
    }

    /// Returns the concatenated non-empty selections of the active pane.
    #[must_use]
    #[cfg(test)]
    pub fn selected_text(&self) -> Option<String> {
        let (document, pane) = self.document_and_pane(self.active_document()?)?;
        let mut selected = String::new();
        for selection in pane.selections().iter() {
            if !selection.is_empty() {
                selected.push_str(&document.text().slice(selection.range()));
            }
        }
        (!selected.is_empty()).then_some(selected)
    }

    /// Searches the active document and selects the next match.
    pub fn find(&mut self, step: FindStep) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let text = document.text().clone();
        let revision = document.revision();
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        let range = match step {
            FindStep::Search => {
                self.window
                    .find
                    .search(pane, &text, revision, pane.selections().primary().head)
            }
            FindStep::Next => {
                self.window
                    .find
                    .next(pane, &text, revision, pane.selections().primary().end())
            }
            FindStep::Previous => self.window.find.previous(
                pane,
                &text,
                revision,
                pane.selections().primary().start(),
            ),
        };
        range.is_some_and(|range| self.select_buffer_range(range, false))
    }

    /// Applies a replacement transaction to the shared document with its revision guard.
    pub fn replace_match(&mut self, all: bool) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let timestamp = self.timestamp();
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let text = document.text().clone();
        let revision = document.revision();
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        let edit = if all {
            self.window.find.replace_all(pane, &text, revision)
        } else {
            self.window.find.replace(pane, &text, revision)
        };
        let Some(edit) = edit else {
            return false;
        };
        match document.commit(
            Some(pane_id),
            &edit.transaction,
            Some(edit.revision),
            timestamp,
        ) {
            Ok(_) => {
                self.note_document_mutated(id);
                self.find(FindStep::Next)
            }
            Err(error) => {
                self.record_session_error(error);
                false
            }
        }
    }

    /// Deletes the active selections. The caller owns the clipboard.
    pub fn cut_selection(&mut self) -> bool {
        self.insert_text("")
    }

    /// Switches the active pane's projection without changing its selections.
    /// Any transient composition is cancelled at this view boundary.
    pub fn set_projection(&mut self, policy: ProjectionPolicy) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane) = self.active_pane_mut(id) else {
            return false;
        };
        let changed = pane.projection() != policy;
        pane.set_projection(policy);
        if changed {
            self.clear_vertical_goal();
        }
        if !policy.is_rendered() {
            self.window.media_player_focus_index = None;
        }
        if policy.is_read_only() || !policy.is_rendered() {
            self.window.sub.table_menu.close();
            self.window.sub.table_menu.table_range = None;
            self.window.sub.table_menu.active_cell = None;
        } else {
            self.sync_table_menu(id);
        }
        if let Some(dock_pane) = self.window.sub.dock.active_mut() {
            dock_pane.projections.insert(id, policy);
        }
        changed
    }

    /// Updates ephemeral IME preedit without modifying the document's Rope.
    ///
    /// The marked range is the selection active when composition begins.
    /// While it is active Pica's structural commands are frozen. Empty preedit
    /// cancels the composition. Selection changes are also composition boundaries.
    pub fn ime_preedit(&mut self, text: String) {
        if self.is_read_only() {
            return;
        }
        if text.is_empty() {
            self.ime_cancel();
            return;
        }
        let Some(id) = self.active_document() else {
            return;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return;
        };
        let range = match &self.window.composition {
            Some(composition) if composition.document == id && composition.pane == pane_id => self
                .workspace
                .document(id)
                .and_then(|document| document.pane(pane_id))
                .and_then(PaneState::marked_range),
            _ => {
                self.cancel_composition();
                self.document_and_pane(id)
                    .map(|(_, pane)| pane.selections().primary().range())
            }
        };
        let Some(range) = range else {
            return;
        };
        if let Some(pane) = self.active_pane_mut(id) {
            pane.set_marked_range(Some(range));
        }
        self.window.composition = Some(Composition {
            document: id,
            pane: pane_id,
            text,
        });
    }

    /// Cancels ephemeral IME preedit without modifying document text.
    pub fn ime_cancel(&mut self) {
        self.cancel_composition();
    }

    /// Commits IME text exactly once through Pica's plain insert command.
    ///
    /// The preedit and marked range are cleared before the commit. Empty IME
    /// text deletes the range selected for composition, as the core command
    /// specifies; an empty caret-only commit is a no-op.
    pub fn ime_commit(&mut self, text: String) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.ime_cancel();
        self.insert_text(&text)
    }

    /// Returns ephemeral IME composition text, or `None` when not composing.
    #[must_use]
    pub fn composition_text(&self) -> Option<&str> {
        self.window
            .composition
            .as_ref()
            .map(|composition| composition.text.as_str())
    }

    /// Returns the shared session and pane owned for a document tab.
    #[must_use]
    pub fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace.document(id)?;
        let pane = document.pane(self.window.active_pane_id(id)?)?;
        Some((document, pane))
    }

    fn edit(
        &mut self,
        command: impl FnOnce(&DocumentSession, &PaneState) -> Option<Transaction>,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let timestamp = self.timestamp();
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane_id));
            return false;
        };
        if document.pane(pane_id).is_none() {
            self.record_session_error(SessionError::UnknownPane(pane_id));
            return false;
        }
        let expected = document.revision();
        let Some(pane) = document.pane(pane_id) else {
            return false;
        };
        let Some(transaction) = command(document, pane) else {
            return false;
        };
        match document.commit(Some(pane_id), &transaction, Some(expected), timestamp) {
            Ok(_) => {
                self.window.status = None;
                self.note_document_mutated(id);
                true
            }
            Err(error) => {
                self.window.status =
                    Some(format!("could not edit {}: {error}", self.path_text(id)));
                false
            }
        }
    }

    /// Notifies autosave, crash recovery, inline diagnostics, Files dirty badges,
    /// and table menu tracking after any mutation to `id`.
    pub(crate) fn note_document_mutated(&mut self, id: DocumentId) {
        let now = std::time::Instant::now();
        let files = self.window.settings_panel.applied_settings().files;
        self.window.sub.autosave.note_edit(id, &files, now);
        self.window.sub.recovery.schedule(id, now);
        self.window
            .sub
            .problems
            .notify_document_changed(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        // Editing any preview document promotes it to a permanent tab.
        let doc_tab = crate::dock::PaneTab::Document(id);
        for dock_pane in self.window.sub.dock.panes.values_mut() {
            dock_pane.keep_preview(&doc_tab);
        }
        if let Some(ref mut review) = self.inline_review {
            review.note_user_edit(id);
        }
        if let Some(doc) = self.workspace.document(id) {
            if let Some(highlight) = self.highlight {
                highlight.advance_owner_revision(id, doc.revision());
            }
            if self.window.sub.mermaid_zoom.has_document(id) {
                let live = crate::rich_islands::mermaid::collect_mermaid_block_offsets(
                    doc.syntax(),
                    doc.text(),
                );
                self.window
                    .sub
                    .mermaid_zoom
                    .prune_document_offsets(id, &live);
            }
        }
        self.window.caret_blink_visible = true;
        self.window.caret_onscreen.set(true);
        self.sync_table_menu(id);
    }

    /// Synchronizes [`TableMenuState`] with the active pane's caret inside `id`.
    pub(crate) fn sync_table_menu(&mut self, id: DocumentId) {
        if let Some(pane_id) = self.window.active_pane_id(id)
            && let Some(doc) = self.workspace.document(id)
            && let Some(pane) = doc.pane(pane_id)
        {
            self.window.sub.table_menu.sync_from_pane(doc, pane);
        }
    }

    /// Resets the caret blink phase on user interaction so the caret stays solid while active.
    pub(crate) fn touch_caret(&mut self, clock: f64) {
        self.window.caret_activity_at = clock;
        self.window.caret_blink_visible = true;
        self.window.caret_onscreen.set(true);
    }

    fn history(
        &mut self,
        operation: fn(
            &mut DocumentSession,
            Option<PaneId>,
        ) -> Result<Option<pica_editor::DocumentChange>, SessionError>,
    ) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane));
            return false;
        };
        match operation(document, Some(pane)) {
            Ok(Some(_)) => {
                self.window.status = None;
                self.note_document_mutated(id);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.window.status = Some(error.to_string());
                false
            }
        }
    }

    fn active_pane_mut(&mut self, id: DocumentId) -> Option<&mut PaneState> {
        let pane = self.window.active_pane_id(id)?;
        self.workspace.document_mut(id)?.pane_mut(pane)
    }

    fn cancel_composition(&mut self) {
        let Some(composition) = self.window.composition.take() else {
            return;
        };
        if let Some(pane) = self
            .workspace
            .document_mut(composition.document)
            .and_then(|document| document.pane_mut(composition.pane))
        {
            pane.set_marked_range(None);
        }
    }

    fn timestamp(&mut self) -> Timestamp {
        let now_ms = monotonic_now_timestamp().as_millis();
        let ms = now_ms.max(*self.next_timestamp);
        *self.next_timestamp = ms;
        Timestamp::from_millis(ms)
    }

    fn record_session_error(&mut self, error: SessionError) {
        self.window.status = Some(error.to_string());
    }

    fn path_text(&self, id: DocumentId) -> String {
        self.document_path(id)
            .map_or_else(|| "document".to_owned(), ToString::to_string)
    }
}

/// Installs the `AppSpec::setup` waker into every window's search host and
/// keeps a copy for windows opened later.
///
/// Called once at startup; a worker that finishes afterwards wakes the UI
/// instead of waiting for the next input event.
pub(crate) fn setup(state: &mut WorkbenchState, waker: rune::Waker) {
    state.search_waker = Some(waker.clone());
    state.app.install_waker(waker.clone());
    for window in state.windows.values_mut() {
        window.search_host.install_waker(waker.clone());
        window.settings_panel.install_waker(waker.clone());
        window.sub.install_waker(waker.clone());
    }
}

/// Per-frame background maintenance for one Rune window across all subsystems.
pub(crate) fn poll(state: &mut WorkbenchState, now: f64, tx: &mut rune::Tx) -> bool {
    let key = WorkbenchState::event_key(tx).to_owned();
    crate::workbench_host::poll_all(state, &key, now, tx)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str, contents: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn opens_two_documents_and_preserves_cjk_emoji_and_crlf() {
        let (temp, mut state) = workspace();
        let first_text = "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n";
        let second_text = "# Second\n\nNested 中文 🙂\n";
        write(&temp, "第一篇.md", first_text);
        write(&temp, "nested/second.markdown", second_text);

        let first = state.open_markdown("第一篇.md").unwrap();
        let second = state
            .main()
            .open_markdown("nested/second.markdown")
            .unwrap();

        assert_ne!(first, second);
        assert_eq!(state.tabs().tabs(), &[first, second]);
        assert_eq!(state.active_document(), Some(second));
        assert_eq!(state.document_text(first).as_deref(), Some(first_text));
        assert_eq!(state.document_text(second).as_deref(), Some(second_text));
        assert_eq!(
            state.document_path(first).map(WorkspacePath::as_str),
            Some("第一篇.md")
        );
        assert_eq!(
            state
                .main()
                .document_path(second)
                .map(WorkspacePath::as_str),
            Some("nested/second.markdown")
        );
        assert_eq!(
            state.document_revision(first),
            state
                .workspace()
                .document(first)
                .map(|document| document.revision())
        );
    }

    #[test]
    fn reopening_activates_without_duplicating_a_tab() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();

        assert_eq!(state.open_markdown("./first.md").unwrap(), first);
        assert_eq!(state.tabs().tabs(), &[first, second]);
        assert_eq!(state.active_document(), Some(first));
        assert!(state.activate(second));
        assert_eq!(state.active_document(), Some(second));
    }

    #[test]
    fn close_selects_neighbours_and_releases_only_removed_documents() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        write(&temp, "third.md", "third");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();
        let third = state.open_markdown("third.md").unwrap();

        assert!(state.activate(second));
        assert_eq!(state.close(second).unwrap(), Some(third));
        assert_eq!(state.tabs().tabs(), &[first, third]);
        assert!(state.workspace().document(first).is_some());
        assert!(state.workspace().document(second).is_none());
        assert!(state.workspace().document(third).is_some());

        assert_eq!(state.close(third).unwrap(), Some(first));
        assert_eq!(state.close(third).unwrap(), Some(first));
        assert!(state.workspace().document(first).is_some());
        assert_eq!(state.close(first).unwrap(), None);
        assert!(state.tabs().is_empty());
        assert!(state.workspace().document(first).is_none());
    }

    #[test]
    fn closing_a_non_active_tab_keeps_the_active_document() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();

        assert_eq!(state.close(first).unwrap(), Some(second));
        assert_eq!(state.active_document(), Some(second));
        assert_eq!(state.tabs().tabs(), &[second]);
        assert!(state.workspace().document(first).is_none());
        assert!(state.workspace().document(second).is_some());
    }

    #[test]
    fn insertion_enter_and_both_deletions_edit_the_real_session() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "");
        let id = state.open_markdown("note.md").unwrap();
        assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
        assert!(!state.insert_text(""));
        assert!(state.insert_text("a"));
        assert!(state.enter());
        assert!(state.insert_text("bc"));
        assert_eq!(state.document_text(id).as_deref(), Some("a\nbc"));
        assert!(state.backspace());
        assert_eq!(state.document_text(id).as_deref(), Some("a\nb"));
        assert!(state.move_caret(Direction::Left, false));
        assert!(state.delete_forward());
        assert_eq!(state.document_text(id).as_deref(), Some("a\n"));
        assert!(state.backspace());
        assert_eq!(state.document_text(id).as_deref(), Some("a"));
        assert!(!state.delete_forward());
        assert!(state.is_dirty());
        assert_ne!(state.document_revision(id), Some(Revision::default()));
    }

    #[test]
    fn cjk_and_emoji_move_and_select_by_grapheme() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "graphemes.md",
            "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}🙂",
        );
        let id = state.open_markdown("graphemes.md").unwrap();
        let mut ends = Vec::new();
        for _ in 0..4 {
            assert!(state.move_caret(Direction::Right, true));
            let (_, pane) = state.document_and_pane(id).unwrap();
            ends.push(pane.selections().primary().head.get());
        }
        assert_eq!(ends, vec![3, 28, 31, 35]);
        assert_eq!(
            state.selected_text().as_deref(),
            Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}🙂")
        );
        assert!(!state.move_caret(Direction::Right, true));
        assert!(state.move_caret(Direction::Left, false));
        assert_eq!(state.selected_text(), None);
        assert!(
            state
                .main()
                .select_buffer_range(BufferOffset::new(28)..BufferOffset::new(35), false,)
        );
        assert_eq!(state.selected_text().as_deref(), Some("e\u{301}🙂"));
        assert!(state.backspace());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦")
        );
        assert!(
            !state
                .main()
                .select_buffer_range(BufferOffset::new(1)..BufferOffset::new(2), false)
        );
    }

    #[test]
    fn selection_and_cut_use_core_commands() {
        let (temp, mut state) = workspace();
        write(&temp, "cut.md", "你好🙂");
        let id = state.open_markdown("cut.md").unwrap();
        assert_eq!(state.selected_text(), None);
        assert!(!state.cut_selection());
        assert!(
            state
                .main()
                .select_buffer_range(BufferOffset::new(3)..BufferOffset::new(10), false,)
        );
        assert_eq!(state.selected_text().as_deref(), Some("好🙂"));
        assert!(state.cut_selection());
        assert_eq!(state.document_text(id).as_deref(), Some("你"));
        assert!(state.select_all());
        assert_eq!(state.selected_text().as_deref(), Some("你"));
        assert!(state.insert_text("完成"));
        assert_eq!(state.document_text(id).as_deref(), Some("完成"));
    }

    #[test]
    fn crlf_is_preserved_by_enter_and_atomic_save() {
        let (temp, mut state) = workspace();
        write(&temp, "windows.md", "前\r\n后\r\n");
        let id = state.open_markdown("windows.md").unwrap();
        assert!(state.move_caret(Direction::Right, false));
        assert!(state.enter());
        assert_eq!(state.document_text(id).as_deref(), Some("前\r\n\r\n后\r\n"));
        state.save_active().unwrap();
        assert!(!state.document_is_dirty(id).unwrap());
        assert_eq!(
            state.document_saved_revision(id),
            state.document_revision(id)
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("workspace/windows.md")).unwrap(),
            "前\r\n\r\n后\r\n"
        );
        assert_eq!(state.status(), Some("Saved windows.md"));
        state.clear_status();
        assert_eq!(state.status(), None);
    }

    #[test]
    fn undo_and_redo_are_bound_to_the_active_session() {
        let (temp, mut state) = workspace();
        write(&temp, "history.md", "");
        let id = state.open_markdown("history.md").unwrap();
        assert!(!state.undo());
        assert!(state.insert_text("first"));
        assert!(state.undo());
        assert_eq!(state.document_text(id).as_deref(), Some(""));
        assert!(state.redo());
        assert_eq!(state.document_text(id).as_deref(), Some("first"));
        assert!(state.undo());
        assert!(state.redo());
        assert_eq!(state.document_text(id).as_deref(), Some("first"));
    }

    #[test]
    fn every_tab_has_an_independent_pane_selection_and_projection() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first🙂");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        assert!(state.select_all());
        assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
        let second = state.open_markdown("second.md").unwrap();
        assert!(state.move_caret(Direction::Right, false));
        assert!(state.insert_text("S"));
        assert_eq!(state.document_text(second).as_deref(), Some("sSecond"));
        assert_eq!(state.document_text(first).as_deref(), Some("first🙂"));
        assert!(state.activate(first));
        assert_eq!(state.selected_text().as_deref(), Some("first🙂"));
        assert_eq!(state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
        assert_eq!(
            state
                .workspace()
                .document(first)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        assert_eq!(
            state
                .workspace()
                .document(second)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        assert!(state.activate(second));
        assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
        assert_eq!(state.selected_text(), None);
    }

    #[test]
    fn save_failure_preserves_dirty_text_and_reports_the_error() {
        let (temp, mut state) = workspace();
        write(&temp, "failure.md", "saved");
        let id = state.open_markdown("failure.md").unwrap();
        assert!(state.insert_text("draft"));
        fs::remove_file(temp.path().join("workspace/failure.md")).unwrap();
        let error = state.save_active().unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::Workspace(WorkspaceError::DiskChanged { .. })
        ));
        assert!(
            state
                .status()
                .is_some_and(|status| status.contains("could not save failure.md"))
        );
        assert!(state.is_dirty());
        assert_eq!(state.document_text(id).as_deref(), Some("draftsaved"));
        assert!(state.close(id).is_err());
    }

    #[test]
    fn dirty_close_is_refused_until_save() {
        let (temp, mut state) = workspace();
        write(&temp, "dirty.md", "saved");
        let id = state.open_markdown("dirty.md").unwrap();
        assert!(state.insert_text("draft"));
        let error = state.close(id).unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::UnsavedChanges { ref path } if path.as_str() == "dirty.md"
        ));
        assert_eq!(error.to_string(), "save changes before closing: dirty.md");
        assert_eq!(
            state.status(),
            Some("save changes before closing: dirty.md")
        );
        assert_eq!(state.active_document(), Some(id));
        assert_eq!(
            state
                .main()
                .workspace()
                .document(id)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        state.save_active().unwrap();
        assert_eq!(state.status(), Some("Saved dirty.md"));
        assert_eq!(state.close(id).unwrap(), None);
        assert!(state.workspace().document(id).is_none());
        assert!(state.tabs().tabs().is_empty());
        assert_eq!(state.status(), None);
        state.save_active().unwrap();
        assert_eq!(state.status(), None);
    }

    #[test]
    fn ime_preedit_does_not_mutate_rope_and_commit_happens_once() {
        let (temp, mut state) = workspace();
        write(&temp, "ime.md", "你🙂");
        let id = state.open_markdown("ime.md").unwrap();
        let original = state.document_revision(id).unwrap();
        assert!(
            state
                .main()
                .select_buffer_range(BufferOffset::new(3)..BufferOffset::new(7), false,)
        );
        state.ime_preedit("好".to_owned());
        assert_eq!(state.composition_text(), Some("好"));
        assert_eq!(state.document_text(id).as_deref(), Some("你🙂"));
        assert_eq!(state.document_revision(id), Some(original));
        assert!(!state.is_dirty());
        let (_, pane) = state.document_and_pane(id).unwrap();
        assert_eq!(
            pane.marked_range(),
            Some(BufferOffset::new(3)..BufferOffset::new(7))
        );
        state.ime_preedit("好的".to_owned());
        assert_eq!(state.composition_text(), Some("好的"));
        assert_eq!(state.document_revision(id), Some(original));
        assert!(!state.enter());
        assert!(!state.backspace());
        assert!(!state.delete_forward());
        assert!(state.ime_commit("好🙂".to_owned()));
        assert_eq!(state.document_text(id).as_deref(), Some("你好🙂"));
        assert_eq!(state.composition_text(), None);
        assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);
        assert!(!state.ime_commit(String::new()));
        assert_eq!(state.document_text(id).as_deref(), Some("你好🙂"));
    }

    #[test]
    fn composition_is_isolated_and_cancelled_by_tab_changes_and_close() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();
        assert!(state.activate(first));
        state.ime_preedit("一".to_owned());
        assert!(state.activate(second));
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state
                .main()
                .document_and_pane(first)
                .unwrap()
                .1
                .marked_range(),
            None
        );
        assert_eq!(
            state
                .main()
                .document_and_pane(second)
                .unwrap()
                .1
                .marked_range(),
            None
        );
        state.ime_preedit("二".to_owned());
        state.ime_preedit(String::new());
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state
                .main()
                .document_and_pane(second)
                .unwrap()
                .1
                .marked_range(),
            None
        );
        assert_eq!(state.document_text(second).as_deref(), Some("second"));
        state.ime_preedit("三".to_owned());
        assert_eq!(state.close(second).unwrap(), Some(first));
        assert_eq!(state.composition_text(), None);
        assert_eq!(state.document_text(second), None);
    }

    #[test]
    fn rejects_non_markdown_and_workspace_escape_without_opening_tabs() {
        let (temp, mut state) = workspace();
        write(&temp, "notes.txt", "plain text");
        fs::write(temp.path().join("outside.md"), "outside").unwrap();

        let error = state.open_markdown("notes.txt").unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::NotMarkdown { ref path } if path.as_str() == "notes.txt"
        ));
        assert_eq!(error.to_string(), "not a Markdown document: notes.txt");

        let error = state.open_markdown("../outside.md").unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::Workspace(WorkspaceError::OutsideWorkspace { .. })
        ));
        assert!(state.tabs().is_empty());
        assert_eq!(state.workspace().open_documents().count(), 0);
    }

    #[test]
    fn undo_splits_across_caret_relocations_and_time_gaps() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "alpha\n\nbeta\n");
        let id = state.open_markdown("note.md").unwrap();

        // Type at start of document.
        state.insert_text("123 ");
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("123 alpha\n\nbeta\n")
        );

        // Relocate caret via `select_buffer_range` (same path as mouse click / jump) and type again
        // immediately within the same millisecond: must NOT coalesce with the earlier paragraph!
        let end = pica_buffer::TextSource::end(state.workspace().document(id).unwrap().text());
        assert!(state.select_buffer_range(end..end, false));
        state.insert_text("gamma");
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("123 alpha\n\nbeta\ngamma")
        );

        assert!(state.undo());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("123 alpha\n\nbeta\n"),
            "single Cmd+Z after caret jump must only undo edits at the new location"
        );

        // Advance logical clock past the 1s coalesce window and type twice in separate bursts.
        state.advance_clock_for_tests(1500);
        state.insert_text("first ");
        state.advance_clock_for_tests(1500);
        state.insert_text("second");
        assert!(state.undo());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("123 alpha\n\nbeta\nfirst "),
            "typing bursts separated by > 1s must form distinct undo steps"
        );
    }

    #[test]
    fn block_cache_bounds_entries_and_retains_nearest_blocks() {
        let (temp, mut state) = workspace();
        let source = "paragraph\n\n".repeat(MAX_BLOCK_CACHE_ENTRIES + 80);
        write(&temp, "big.md", &source);
        let id = state.open_markdown("big.md").unwrap();
        let doc = state.workspace().document(id).unwrap();
        let viewport = pica_editor::ViewportProjection::new(
            doc.text(),
            doc.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        let cached = CachedSnapshot {
            id,
            revision: doc.revision().get(),
            syntax: doc.syntax().clone(),
            policy: ProjectionPolicy::LiveWysiwyg,
            reveal: Vec::new(),
            has_oversized: false,
            oversized_caret: None,
            snapshot: None,
            viewport,
            block_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            rendered_oversized: std::cell::RefCell::new(std::collections::HashMap::new()),
            doc_meta: std::cell::RefCell::new(None),
        };

        let total = MAX_BLOCK_CACHE_ENTRIES + 60;
        for index in 0..total {
            let block = crate::document::block_snapshot_projected(doc, &cached.viewport, index)
                .expect("block snapshot");
            cached.insert_block(index, std::sync::Arc::new(block));
            assert!(cached.block_cache.borrow().len() <= MAX_BLOCK_CACHE_ENTRIES);
        }

        let map = cached.block_cache.borrow();
        assert!(map.contains_key(&(total - 1)));
        assert!(!map.contains_key(&0));
    }

    #[test]
    fn ime_preedit_freezes_smart_pair_wrap_and_skip_over_across_modes() {
        for policy in [ProjectionPolicy::RawSource, ProjectionPolicy::LiveWysiwyg] {
            let (temp, mut state) = workspace();
            write(&temp, "pair.md", "()");
            let id = state.open_markdown("pair.md").unwrap();
            state.set_projection(policy);
            assert!(state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(1), false));

            // Active CJK preedit establishes `marked_range = 1..1`: calling `smart_insert_text("(")`
            // must NOT prematurely cancel marked_range before core's composition guard runs.
            state.ime_preedit("か".to_owned());
            assert_eq!(
                state.document_and_pane(id).unwrap().1.marked_range(),
                Some(BufferOffset::new(1)..BufferOffset::new(1))
            );
            assert!(state.test_main().smart_insert_text("("));
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("(()"),
                "{policy:?}: active IME composition must freeze auto-pair and insert literal `(`"
            );
            assert_eq!(state.composition_text(), None);
            assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);

            // Closing delimiter during active preedit must NOT skip over; inserts literal `)`.
            let _ = state.select_buffer_range(BufferOffset::new(2)..BufferOffset::new(2), false);
            state.ime_preedit("日本語🙂".to_owned());
            assert!(state.test_main().smart_insert_text(")"));
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("(())"),
                "{policy:?}: active IME composition must freeze closing-delimiter skip-over"
            );
            assert_eq!(state.composition_text(), None);
            assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);

            // Markdown delimiters during active preedit on a non-empty selection must NOT wrap.
            let end = BufferOffset::new(state.document_text(id).unwrap().len());
            assert!(state.select_buffer_range(BufferOffset::ZERO..end, false));
            assert!(state.insert_text("word"));
            assert!(state.select_buffer_range(BufferOffset::ZERO..BufferOffset::new(4), false));
            state.ime_preedit("漢".to_owned());
            assert!(state.test_main().smart_insert_text("*"));
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("*"),
                "{policy:?}: active IME composition must freeze selection wrapping"
            );
            assert_eq!(state.composition_text(), None);

            // Non-composition smart auto-pair, selection wrap, and skip-over remain intact.
            assert!(state.select_buffer_range(BufferOffset::ZERO..BufferOffset::new(1), false));
            assert!(state.insert_text("()"));
            assert!(state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(1), false));
            assert!(state.test_main().smart_insert_text("("));
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("(())"),
                "{policy:?}: ordinary non-IME typing still auto-pairs"
            );
            assert!(state.test_main().smart_insert_text(")"));
            assert_eq!(
                state.document_text(id).as_deref(),
                Some("(())"),
                "{policy:?}: ordinary non-IME closing delimiter still skips over"
            );
            assert_eq!(
                state
                    .document_and_pane(id)
                    .unwrap()
                    .1
                    .selections()
                    .primary()
                    .head,
                BufferOffset::new(3)
            );
        }

        // Reading mode rejects both preedit and smart insert without mutating text.
        let (temp, mut state) = workspace();
        write(&temp, "ro.md", "()");
        let id = state.open_markdown("ro.md").unwrap();
        state.set_projection(ProjectionPolicy::Reading);
        assert!(state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(1), false));
        state.ime_preedit("か".to_owned());
        assert_eq!(state.composition_text(), None);
        assert!(!state.test_main().smart_insert_text("("));
        assert_eq!(state.document_text(id).as_deref(), Some("()"));
    }
}
