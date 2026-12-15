use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pica_pdf::{
    ContinuousLayout, FileVersion, LinkTarget, PageText, PdfDocument, PdfLink, TextSelection,
    load_unless_cancelled,
};
use pica_workbench::links::{LinkAction, pdf_uri_action};
use pica_workspace::WorkspacePath;
use rune::{Live, Tx, Waker};

use crate::async_slot::{EventChannel, TaskSlot, WakerSlot};
use crate::rich_islands::budget::RichIslandMemoryBudget;

use super::cache::PdfPageCache;
use super::find::{PdfFindState, PdfGoToState};
use super::layout::PdfZoomMode;
use super::state_input::scoped_pdf_key;
use super::view_pages::build_positioned_text;
use super::{
    MAX_EXTRACTED_PAGES, MAX_ZOOM, MIN_ZOOM, PAGE_GAP, PAGE_MARGIN, PDF_FIND_INPUT_KEY,
    PDF_GOTO_INPUT_KEY, PDF_ROOT_KEY, PDF_VIEWPORT_KEY,
};

/// Lifecycle state of a PDF tab's background document load.
#[derive(Clone, Debug)]
pub(crate) enum PdfLoadState {
    /// File bytes are being read and parsed in the background.
    Loading,
    /// Document parsed successfully and is ready to display.
    Ready(Arc<PdfDocument>),
    /// Loading was cancelled by the user or tab shutdown.
    Cancelled,
    /// Loading failed with a human-readable reason.
    Failed(String),
}

/// Host-level action emitted by PDF viewer UI or keyboard interactions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PdfAction {
    /// Open a vetted external URL (`https:`, `http:`, `mailto:`, etc.).
    OpenExternalUrl(String),
    /// The viewer jumped to a 1-based page number.
    JumpedToPage(usize),
    /// Copy selected PDF text to the system clipboard.
    CopyText(String),
    /// Retry loading a failed or cancelled PDF.
    RetryLoad,
    /// Insert a Markdown link to the current 1-based PDF page into the companion note.
    InsertPageLink {
        /// Workspace-relative PDF path.
        path: WorkspacePath,
        /// One-based page number.
        page: usize,
    },
}

/// Result of dispatching a keyboard event to [`PdfTabState::handle_key`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PdfKeyResult {
    /// Key event was not handled by the PDF viewer.
    Ignored,
    /// Key event was handled internally (navigation, zoom, find, selection, dialog).
    Handled,
    /// Key event produced a host-level [`PdfAction`].
    Action(PdfAction),
}

/// Pure link routing decision for a PDF link annotation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PdfLinkRoute {
    /// Internal jump to a 1-based page and optional vertical point offset from top.
    Internal {
        /// One-based destination page.
        page: usize,
        /// Distance from the page top in PDF points.
        y: Option<f32>,
    },
    /// Safe external URI approved by [`pica_workbench::links::pdf_uri_action`].
    External(String),
    /// Refused URI with its i18n reason key.
    Refused {
        /// Original URI string.
        uri: String,
        /// Translation key describing why the URI was blocked.
        reason_key: String,
    },
}

/// Routes a [`LinkTarget`] through [`pica_workbench::links::pdf_uri_action`].
#[must_use]
pub(crate) fn route_pdf_link(target: &LinkTarget) -> PdfLinkRoute {
    match target {
        LinkTarget::Page { page, y } => PdfLinkRoute::Internal {
            page: page.saturating_add(1),
            y: *y,
        },
        LinkTarget::Uri(uri) => match pdf_uri_action(uri) {
            LinkAction::OpenUrl(safe) => PdfLinkRoute::External(safe),
            LinkAction::Refuse(reason_key) => PdfLinkRoute::Refused {
                uri: uri.clone(),
                reason_key,
            },
            _ => PdfLinkRoute::Refused {
                uri: uri.clone(),
                reason_key: "links.reason_kind".to_owned(),
            },
        },
    }
}

pub(super) struct ExtractMessage {
    pub(super) generation: u64,
    pub(super) page: usize,
    pub(super) outcome: Result<(Arc<PageText>, Arc<[PdfLink]>), String>,
}

/// Per-tab Rune PDF viewer state.
pub(crate) struct PdfTabState {
    pub(super) root: PathBuf,
    pub(super) path: WorkspacePath,
    pub(super) pane_key: Option<String>,
    pub(super) load_state: PdfLoadState,
    pub(super) load_cancel: Option<Arc<AtomicBool>>,
    pub(super) waker: WakerSlot,
    pub(super) load_task: TaskSlot<Result<Option<PdfDocument>, String>>,
    pub(super) failed_version: Option<FileVersion>,
    pub(super) layout: ContinuousLayout,
    pub(super) layout_version: u64,
    pub(super) current_page: usize,
    pub(super) scroll_y: f32,
    pub(super) scroll_x: f32,
    pub(super) scroll_pos: Live<[f32; 4]>,
    pub(super) last_live_scroll: [f32; 2],
    pub(super) pending_scroll: Option<(Option<f32>, f32)>,
    pub(super) programmatic_scroll_y: Option<f32>,
    pub(super) pending_jump: Option<(usize, Option<f32>)>,
    pub(super) viewport: (f32, f32),
    pub(super) device_scale: f32,
    pub(super) zoom: PdfZoomMode,
    pub(super) cache: PdfPageCache,
    pub(super) page_texts: HashMap<usize, Arc<PageText>>,
    pub(super) positioned_texts: HashMap<usize, rune::PositionedText>,
    pub(super) page_links: HashMap<usize, Arc<[PdfLink]>>,
    pub(super) extract_in_flight: HashSet<usize>,
    pub(super) extracts: EventChannel<ExtractMessage>,
    pub(super) visible_pages: Range<usize>,
    pub(super) selection: Option<TextSelection>,
    pub(super) find: PdfFindState,
    pub(super) goto: PdfGoToState,
    pub(super) visible: bool,
    pub(super) notice: Option<String>,
}

impl Drop for PdfTabState {
    fn drop(&mut self) {
        if let Some(cancel) = self.load_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl PdfTabState {
    /// Creates a new PDF tab and starts loading `path` beneath `root` asynchronously.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new(root: PathBuf, path: WorkspacePath) -> Self {
        Self::open(root, path, None)
    }

    /// Creates a new PDF tab with an optional runtime [`Waker`] and begins async loading.
    #[must_use]
    pub(crate) fn open(root: PathBuf, path: WorkspacePath, waker: Option<Waker>) -> Self {
        let mut tab = Self::empty(root, path, PdfLoadState::Loading);
        if let Some(waker) = waker {
            tab.install_waker(waker);
        }
        tab.reload();
        tab
    }

    /// Connects this tab's page raster cache to the shared [`RichIslandMemoryBudget`].
    pub(crate) fn attach_memory_budget(&mut self, budget: &RichIslandMemoryBudget) {
        self.cache.attach_memory_budget(budget);
    }

    /// Creates a tab already populated with a parsed [`PdfDocument`] (synchronous/test helper).
    #[must_use]
    pub(crate) fn from_document(
        root: PathBuf,
        path: WorkspacePath,
        document: Arc<PdfDocument>,
    ) -> Self {
        let mut tab = Self::empty(root, path, PdfLoadState::Ready(document));
        let generation = tab.load_task.bump_generation();
        tab.cache.reset_document(generation);
        tab.relayout();
        tab.visible_pages = 0..tab.page_count().min(1);
        tab
    }

    fn empty(root: PathBuf, path: WorkspacePath, load_state: PdfLoadState) -> Self {
        let waker = WakerSlot::new();
        Self {
            root,
            path,
            pane_key: None,
            load_state,
            load_cancel: None,
            load_task: TaskSlot::with_waker(waker.clone()),
            extracts: EventChannel::with_waker(waker.clone()),
            waker,
            failed_version: None,
            layout: ContinuousLayout::new(&[], 0.0, PAGE_GAP),
            layout_version: 0,
            current_page: 1,
            scroll_y: 0.0,
            scroll_x: 0.0,
            scroll_pos: Live::new([0.0, 0.0, 0.0, 0.0]),
            last_live_scroll: [0.0, 0.0],
            pending_scroll: None,
            programmatic_scroll_y: None,
            pending_jump: None,
            viewport: (800.0, 600.0),
            device_scale: 1.0,
            zoom: PdfZoomMode::FitWidth,
            cache: PdfPageCache::new(),
            page_texts: HashMap::new(),
            positioned_texts: HashMap::new(),
            page_links: HashMap::new(),
            extract_in_flight: HashSet::new(),
            visible_pages: 0..0,
            selection: None,
            find: PdfFindState::new(),
            goto: PdfGoToState::new(),
            visible: true,
            notice: None,
        }
    }

    /// Assigns a stable split-pane prefix (for example `"pane-1"`) so every Rune element
    /// key and scroll/focus command routes uniquely to this pane.
    pub(crate) fn set_pane_key(&mut self, pane_key: Option<String>) {
        self.pane_key = pane_key;
    }

    /// Creates a new independent split-pane viewer sharing the immutable parsed
    /// [`PdfDocument`] (and already-extracted page text/links) from `source`, while
    /// owning its own viewport, page, scroll, zoom, Find, GoTo, selection, and raster cache.
    #[must_use]
    pub(crate) fn fork_for_pane(
        source: &Self,
        pane_key: Option<String>,
        waker: Option<Waker>,
        budget: Option<&RichIslandMemoryBudget>,
    ) -> Self {
        if let PdfLoadState::Ready(doc) = &source.load_state {
            let mut tab =
                Self::from_document(source.root.clone(), source.path.clone(), Arc::clone(doc));
            tab.pane_key = pane_key;
            tab.device_scale = source.device_scale;
            tab.viewport = source.viewport;
            tab.zoom = source.zoom;
            tab.current_page = source.current_page.clamp(1, doc.page_count().max(1));
            tab.page_texts = source.page_texts.clone();
            tab.positioned_texts = source.positioned_texts.clone();
            tab.page_links = source.page_links.clone();
            tab.relayout();
            let idx = tab.current_page.saturating_sub(1);
            let y = tab.layout.page_top(idx).unwrap_or(0.0);
            tab.scroll_y = tab.clamp_scroll_y(y);
            tab.pending_scroll = Some((Some(0.0), tab.scroll_y));
            let count = doc.page_count();
            tab.visible_pages = idx.min(count)..(idx + 1).min(count);
            if let Some(waker) = waker {
                tab.install_waker(waker);
            }
            if let Some(budget) = budget {
                tab.attach_memory_budget(budget);
            }
            if tab.visible {
                tab.schedule_visible_work();
            }
            tab
        } else {
            let mut tab = Self::open(source.root.clone(), source.path.clone(), waker);
            tab.pane_key = pane_key;
            if let Some(budget) = budget {
                tab.attach_memory_budget(budget);
            }
            tab
        }
    }

    /// Scopes a base PDF element key (`"pdf-..."`) with this pane's identity when set.
    #[must_use]
    pub(crate) fn el_key(&self, suffix: &str) -> String {
        scoped_pdf_key(self.pane_key.as_deref(), suffix)
    }

    /// Pane-scoped root element key for focus routing.
    #[must_use]
    pub(crate) fn root_key(&self) -> String {
        self.el_key(PDF_ROOT_KEY)
    }

    /// Pane-scoped scroll viewport key.
    #[must_use]
    pub(crate) fn viewport_key(&self) -> String {
        self.el_key(PDF_VIEWPORT_KEY)
    }

    /// Pane-scoped Find input key.
    #[must_use]
    pub(crate) fn find_input_key(&self) -> String {
        self.el_key(PDF_FIND_INPUT_KEY)
    }

    /// Pane-scoped Go-to-Page input key.
    #[must_use]
    pub(crate) fn goto_input_key(&self) -> String {
        self.el_key(PDF_GOTO_INPUT_KEY)
    }

    /// Installs the Rune runtime waker for loading, rasterization, extraction, and Find workers.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.cache.install_waker(Arc::clone(&waker));
        self.find.install_waker(Arc::clone(&waker));
        self.waker.install(waker);
    }

    /// Marks the tab visible or hidden. Hidden tabs evict decoded page rasters immediately.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            self.cache.evict_all();
        } else {
            self.schedule_visible_work();
        }
    }

    /// Whether the tab is currently visible.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    /// Absolute path under the workspace root.
    #[must_use]
    pub(crate) fn abs_path(&self) -> PathBuf {
        self.root.join(self.path.as_str())
    }

    /// Current async load state.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn load_state(&self) -> &PdfLoadState {
        &self.load_state
    }

    /// Loaded [`PdfDocument`], if ready.
    #[must_use]
    pub(crate) fn document(&self) -> Option<&Arc<PdfDocument>> {
        match &self.load_state {
            PdfLoadState::Ready(doc) => Some(doc),
            _ => None,
        }
    }

    /// Number of pages in the loaded PDF, or `0` while unloaded.
    #[must_use]
    pub(crate) fn page_count(&self) -> usize {
        self.document().map_or(0, |doc| doc.page_count())
    }

    /// Active 1-based page number.
    #[must_use]
    pub(crate) fn current_page(&self) -> usize {
        self.current_page
    }

    /// Active zoom mode.
    #[must_use]
    pub(crate) fn zoom(&self) -> PdfZoomMode {
        self.zoom
    }

    /// Current logical pixels-per-point scale of the reference first page.
    #[must_use]
    pub(crate) fn resolved_scale(&self) -> f32 {
        let Some((width, height)) = self.reference_page() else {
            return match self.zoom {
                PdfZoomMode::Custom(s) => PdfZoomMode::clamp_scale(s),
                PdfZoomMode::FitWidth | PdfZoomMode::FitPage => 1.0,
            };
        };
        if let Some(first) = self.layout.pages.first() {
            (first.width / width.max(0.0001)).clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            self.zoom.scale(self.viewport, PAGE_MARGIN, (width, height))
        }
    }

    /// Current continuous page layout.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn layout(&self) -> &ContinuousLayout {
        &self.layout
    }

    /// Last measured viewport size `(width, height)`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn viewport(&self) -> (f32, f32) {
        self.viewport
    }

    /// In-PDF Find state.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn find(&self) -> &PdfFindState {
        &self.find
    }

    /// Go-to-Page dialog state.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn goto(&self) -> &PdfGoToState {
        &self.goto
    }

    /// Bounded page raster cache.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn cache(&self) -> &PdfPageCache {
        &self.cache
    }

    /// Extracts the currently selected text across pages (non-empty only).
    #[must_use]
    pub(crate) fn selected_text(&self) -> Option<String> {
        let selection = self.selection.filter(|s| !s.is_empty())?;
        let doc = self.document()?;
        let text = doc.selection_text(&selection).ok()?;
        (!text.is_empty()).then_some(text)
    }

    /// Transient notice message (e.g. refused unsafe link URI), if any.
    #[must_use]
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Dismisses the transient notice banner.
    pub(crate) fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// Current document generation counter.
    #[must_use]
    pub(crate) fn doc_generation(&self) -> u64 {
        self.load_task.generation()
    }

    /// Monotonic layout version bumped whenever page heights change.
    #[must_use]
    pub(crate) fn layout_version(&self) -> u64 {
        self.layout_version
    }

    /// Updates the workspace-relative path after a file or folder rename.
    pub(crate) fn rebase_path(&mut self, next: WorkspacePath) {
        self.path = next;
    }

    /// Starts (or restarts) a cancellable background load of this PDF.
    pub(crate) fn reload(&mut self) {
        if let Some(prev) = self.load_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.load_state = PdfLoadState::Loading;
        self.notice = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.load_cancel = Some(Arc::clone(&cancel));
        let root = self.root.clone();
        let abs = self.abs_path();
        let spawned = self.load_task.start("pica-pdf-load", move || {
            load_unless_cancelled(&root, &abs, || cancel.load(Ordering::Relaxed))
                .map_err(|err| err.to_string())
        });
        self.cache.reset_document(self.load_task.generation());
        if let Err(err) = spawned {
            self.load_cancel = None;
            self.load_state = PdfLoadState::Failed(err.to_string());
        }
    }

    /// Checks [`FileVersion`] for `abs_path` and reloads if the file on disk changed.
    /// Returns `true` when a reload was triggered.
    pub(crate) fn reload_if_changed(&mut self, abs_path: &Path) -> bool {
        if matches!(self.load_state, PdfLoadState::Loading) {
            return false;
        }
        let current = FileVersion::of(abs_path);
        match &self.load_state {
            PdfLoadState::Ready(doc) => {
                if doc.version() != current {
                    self.reload();
                    true
                } else {
                    false
                }
            }
            PdfLoadState::Cancelled | PdfLoadState::Failed(_) => {
                if self.failed_version.is_some() && self.failed_version == current {
                    return false;
                }
                if current.is_some() {
                    self.reload();
                    true
                } else {
                    false
                }
            }
            PdfLoadState::Loading => false,
        }
    }

    /// Drains background load, raster, text/link extraction, and Find completions.
    /// Returns `true` when visible state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;

        if let Some(outcome) = self.load_task.poll() {
            self.load_cancel = None;
            self.apply_load_outcome(outcome);
            changed = true;
        }

        if self.cache.poll() {
            changed = true;
        }

        let current_gen = self.load_task.generation();
        while let Some(msg) = self.extracts.try_recv() {
            if msg.generation != current_gen {
                continue;
            }
            self.extract_in_flight.remove(&msg.page);
            if let Ok((page_text, links)) = msg.outcome {
                if self.page_texts.len() >= MAX_EXTRACTED_PAGES {
                    let visible = self.visible_pages.clone();
                    self.page_texts.retain(|p, _| visible.contains(p));
                    self.positioned_texts.retain(|p, _| visible.contains(p));
                    self.page_links.retain(|p, _| visible.contains(p));
                }
                if let Some(info) = self
                    .document()
                    .and_then(|doc| doc.pages().get(msg.page).copied())
                    && !page_text.is_empty()
                {
                    self.positioned_texts
                        .insert(msg.page, build_positioned_text(&page_text, info));
                }
                self.page_texts.insert(msg.page, page_text);
                self.page_links.insert(msg.page, links);
                changed = true;
            }
        }

        let (find_changed, landed) = self.find.poll();
        if find_changed {
            changed = true;
            if let Some((page, range)) = landed {
                self.scroll_to_match(page, range, None);
            }
        }

        changed
    }

    /// Drains background completions and flushes any pending scroll jump into `tx`.
    pub(crate) fn poll_tx(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self.poll();
        changed |= self.sync_scroll_from_live();
        self.flush_pending_scroll(tx);
        changed
    }
}
