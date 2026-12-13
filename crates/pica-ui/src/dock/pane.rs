//! One split pane owns its tab order, temporary preview and editor attachments.
use super::*;

/// Per-pane open tab state, attached `pica_editor::PaneId`s, and preview tracking.
#[derive(Clone, Debug)]
pub(crate) struct DockPane {
    next_tab: u64,
    /// Ordered tab handles managed by `pica_workbench::TabStrip`.
    pub strip: CoreTabStrip<TabHandle>,
    /// Handle-to-tab payload mapping.
    pub(super) entries: BTreeMap<TabHandle, PaneTab>,
    /// Attached `pica-editor` pane ID per open document tab in this pane.
    pub editor_panes: BTreeMap<DocumentId, PaneId>,
    /// Optional single temporary preview tab handle in this pane (italic title).
    pub preview_tab: Option<TabHandle>,
    /// Where to return from the active tab/preview.
    pub return_origin: Option<ReturnOrigin>,
    /// Per-document projection overrides inside this pane.
    pub projections: BTreeMap<DocumentId, ProjectionPolicy>,
    /// Per-pane vertical scroll offset (independent across split panes).
    pub scroll_y: std::rc::Rc<std::cell::Cell<f32>>,
    /// Per-pane last measured scroll viewport `[x, y, w, h]`.
    pub scroll_rect: std::rc::Rc<std::cell::Cell<Option<[f32; 4]>>>,
}

impl Default for DockPane {
    fn default() -> Self {
        Self::new()
    }
}

impl DockPane {
    /// Creates an empty pane.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            next_tab: 1,
            strip: CoreTabStrip::new(),
            entries: BTreeMap::new(),
            editor_panes: BTreeMap::new(),
            preview_tab: None,
            return_origin: None,
            projections: BTreeMap::new(),
            scroll_y: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            scroll_rect: std::rc::Rc::new(std::cell::Cell::new(None)),
        }
    }

    fn alloc_handle(&mut self) -> TabHandle {
        let id = TabHandle(self.next_tab);
        self.next_tab = self.next_tab.saturating_add(1);
        id
    }

    /// Finds the handle for `tab`, if open in this pane.
    #[must_use]
    pub(crate) fn handle_of(&self, tab: &PaneTab) -> Option<TabHandle> {
        self.entries
            .iter()
            .find_map(|(&handle, item)| (item == tab).then_some(handle))
    }

    /// Ordered open tabs in display order.
    #[must_use]
    pub(crate) fn ordered_tabs(&self) -> Vec<(TabHandle, &PaneTab)> {
        self.iter_tabs().collect()
    }

    pub(crate) fn tab_count(&self) -> usize {
        self.strip.tabs().len()
    }

    pub(crate) fn iter_tabs(&self) -> impl Iterator<Item = (TabHandle, &PaneTab)> {
        self.strip
            .tabs()
            .iter()
            .filter_map(|&h| self.entries.get(&h).map(|t| (h, t)))
    }

    /// Active tab of this pane, if any.
    #[must_use]
    pub(crate) fn active_tab(&self) -> Option<&PaneTab> {
        self.strip.active().and_then(|h| self.entries.get(&h))
    }

    /// Whether `tab` is open in this pane.
    #[must_use]
    pub(crate) fn contains(&self, tab: &PaneTab) -> bool {
        self.handle_of(tab).is_some()
    }

    /// Opens `tab` permanently (or as temporary preview if `as_preview` is true
    /// and the tab is not already open). Replaces any existing preview tab.
    pub(crate) fn open_tab(
        &mut self,
        tab: PaneTab,
        as_preview: bool,
        origin: Option<ReturnOrigin>,
    ) -> Option<PaneTab> {
        if let Some(existing) = self.handle_of(&tab) {
            self.strip.activate(existing);
            if !as_preview && self.preview_tab == Some(existing) {
                self.preview_tab = None;
            }
            return None;
        }
        let previous_active = self.active_tab().cloned();
        let handle = self.alloc_handle();
        let mut evicted_preview = None;
        if as_preview && !tab.is_singleton() {
            if let Some(old_handle) = self.preview_tab.take() {
                self.entries.insert(handle, tab);
                self.strip.replace(old_handle, handle);
                // Replacement preserves the old position, even if the user
                // had switched to another tab before previewing again.
                self.strip.activate(handle);
                evicted_preview = self.entries.remove(&old_handle);
                if let Some(PaneTab::Document(id)) = &evicted_preview {
                    self.projections.remove(id);
                }
            } else {
                self.entries.insert(handle, tab);
                self.strip.open(handle);
            }
            self.preview_tab = Some(handle);
            self.return_origin = origin.or_else(|| {
                if previous_active == evicted_preview {
                    self.return_origin.take()
                } else {
                    previous_active.map(ReturnOrigin::Tab)
                }
            });
        } else {
            self.entries.insert(handle, tab);
            self.strip.open(handle);
            if origin.is_some() {
                self.return_origin = origin;
            }
        }
        evicted_preview
    }

    /// Inserts a restored permanent `tab` right before `before_tab` (or at the
    /// end when `before_tab` is `None` or not present), preserving the current
    /// active tab unless `make_active` is `true` or this pane had no active tab.
    pub(crate) fn insert_restored_tab(
        &mut self,
        tab: PaneTab,
        before_tab: Option<&PaneTab>,
        make_active: bool,
    ) {
        if let Some(existing) = self.handle_of(&tab) {
            if make_active {
                self.strip.activate(existing);
            }
            if self.preview_tab == Some(existing) {
                self.preview_tab = None;
            }
            return;
        }
        let prev_active = self.strip.active();
        let before_handle = before_tab.and_then(|target| self.handle_of(target));
        let handle = self.alloc_handle();
        self.entries.insert(handle, tab);
        self.strip.open(handle);
        let _ = self.strip.move_before(handle, before_handle);
        if !make_active && let Some(prev) = prev_active {
            self.strip.activate(prev);
        }
    }

    /// Promotes the current preview tab to a permanent tab.
    pub(crate) fn keep_preview(&mut self, tab: &PaneTab) -> bool {
        let Some(handle) = self.handle_of(tab) else {
            return false;
        };
        if self.preview_tab == Some(handle) {
            self.preview_tab = None;
            true
        } else {
            false
        }
    }

    /// Whether `tab` is currently the temporary preview tab of this pane.
    #[must_use]
    pub(crate) fn is_preview(&self, tab: &PaneTab) -> bool {
        self.preview() == Some(tab)
    }

    pub(crate) fn preview(&self) -> Option<&PaneTab> {
        self.preview_tab
            .and_then(|handle| self.entries.get(&handle))
    }

    /// Replace a loading resource in place. Preserve the handle (order,
    /// pin, preview, active tab) and any return link to the old placeholder.
    pub(crate) fn accept_source(&mut self, path: &WorkspacePath, id: DocumentId) {
        let from = PaneTab::Resource(path.clone());
        let to = PaneTab::Document(id);
        if self.return_origin == Some(ReturnOrigin::Tab(from.clone())) {
            self.return_origin = Some(ReturnOrigin::Tab(to.clone()));
        }
        let Some(handle) = self.handle_of(&from) else {
            return;
        };
        if let Some(existing) = self.handle_of(&to) {
            let active = self.strip.active() == Some(handle);
            self.close_tab(&from);
            if active {
                self.strip.activate(existing);
            }
        } else {
            self.entries.insert(handle, to);
        }
    }

    /// Closes `tab` in this pane; clears preview flag if it was the preview tab.
    pub(crate) fn close_tab(&mut self, tab: &PaneTab) -> bool {
        let Some(handle) = self.handle_of(tab) else {
            return false;
        };
        if self.preview_tab == Some(handle) {
            self.preview_tab = None;
            self.return_origin = None;
        }
        if let PaneTab::Document(id) = tab {
            self.projections.remove(id);
        }
        self.strip.close(handle);
        self.entries.remove(&handle).is_some()
    }

    /// Activates tab by 1-based digit (`1..=8`, or `9` for the last tab).
    pub(crate) fn activate_digit(&mut self, digit: u8) -> bool {
        let tabs = self.strip.tabs();
        if tabs.is_empty() {
            return false;
        }
        let target = if digit == 9 {
            tabs.last().copied()
        } else {
            usize::from(digit)
                .checked_sub(1)
                .and_then(|idx| tabs.get(idx).copied())
        };
        target.is_some_and(|handle| self.strip.activate(handle))
    }

    /// Cycles the active tab forward (`+1`) or backward (`-1`) across every tab kind.
    pub(crate) fn cycle_tab(&mut self, delta: isize) -> Option<PaneTab> {
        let tabs = self.strip.tabs();
        if tabs.len() <= 1 {
            return self.active_tab().cloned();
        }
        let active = self.strip.active()?;
        let pos = tabs.iter().position(|&h| h == active)?;
        let len = tabs.len() as isize;
        let next_idx = ((pos as isize + delta).rem_euclid(len)) as usize;
        let next_handle = tabs[next_idx];
        self.strip.activate(next_handle);
        self.entries.get(&next_handle).cloned()
    }

    /// Reorders `tab` to sit immediately before `before` (or at the end when `None`).
    pub(crate) fn reorder_tab(&mut self, tab: &PaneTab, before: Option<&PaneTab>) -> bool {
        let Some(handle) = self.handle_of(tab) else {
            return false;
        };
        let before_handle = match before {
            Some(target) => match self.handle_of(target) {
                Some(h) => Some(h),
                None => return false,
            },
            None => None,
        };
        self.strip.move_before(handle, before_handle)
    }

    /// Returns all tabs in this pane except `keep` (for "Close Others").
    #[must_use]
    pub(crate) fn tabs_other_than(&self, keep: &PaneTab) -> Vec<PaneTab> {
        self.ordered_tabs()
            .into_iter()
            .filter(|(_, t)| *t != keep)
            .map(|(_, t)| t.clone())
            .collect()
    }

    /// Returns all tabs to the right of `anchor` in display order (for "Close to the Right").
    #[must_use]
    pub(crate) fn tabs_to_right_of(&self, anchor: &PaneTab) -> Vec<PaneTab> {
        let ordered = self.ordered_tabs();
        let Some(pos) = ordered.iter().position(|(_, t)| *t == anchor) else {
            return Vec::new();
        };
        ordered[pos + 1..]
            .iter()
            .map(|(_, t)| (*t).clone())
            .collect()
    }

    /// Returns every open tab in this pane in display order (for "Close All").
    #[must_use]
    pub(crate) fn all_tabs(&self) -> Vec<PaneTab> {
        self.ordered_tabs()
            .into_iter()
            .map(|(_, t)| t.clone())
            .collect()
    }
}
