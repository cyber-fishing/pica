use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use pica_markdown::DialectFlags;
use pica_settings::FileOpenGesture;
use pica_workspace::{FileChanges, FileLister, FolderViewRules, WorkspacePath, WorkspaceSession};
use rune::{Live, Waker};

use super::excerpt::{
    folder_entry_from_tree, normalize_folder, parent_folder, rebase_entry, rebase_relative_path,
    sort_entries,
};
use super::types::{
    FolderEntry, FolderPlace, FolderSort, FolderViewMode, MarkdownExcerpt, workspace_name,
};
use super::{DEFAULT_GALLERY_COLUMNS, PREVIEW_BATCH_SIZE};

pub(super) struct PreviewBatchResult {
    pub(super) generation: u64,
    pub(super) items: Vec<(String, MarkdownExcerpt)>,
}

/// Complete state of one Folder Browser page: remembered per-folder places,
/// `.picaignore` rules, selection, and bounded async previews.
pub(crate) struct FolderBrowserState {
    pub folder: String,
    pub mode: FolderViewMode,
    pub sort: FolderSort,
    pub show_gitignored: bool,
    pub entries: Vec<FolderEntry>,
    pub selected: Option<usize>,
    pub places: HashMap<String, FolderPlace>,
    pub previews: HashMap<String, MarkdownExcerpt>,
    pub rule_diagnostics: Option<String>,

    pub(super) preview_lru: VecDeque<String>,
    pub(super) visible: bool,
    pub(super) dirty: bool,
    pub(super) error: Option<String>,
    pub(super) workspace_name: String,
    pub(super) workspace_root: Option<PathBuf>,
    pub(super) file_lister: Option<FileLister>,
    pub(super) dialect: DialectFlags,
    pub(super) rules: Option<Arc<FolderViewRules>>,
    pub(super) current_dir_path: Option<WorkspacePath>,
    pub(super) workspace_paths: HashMap<String, WorkspacePath>,
    pub(super) gallery_columns: usize,
    pub(super) hovered_path: Option<String>,
    pub(super) visible_range: Range<usize>,
    pub(super) list_version: u64,
    pub(super) scroll_live: Live<f32>,
    pub(super) pending_scroll_restore: Option<f32>,
    pub(super) preview_tx: Sender<PreviewBatchResult>,
    pub(super) preview_rx: Receiver<PreviewBatchResult>,
    pub(super) waker: Option<Waker>,
    pub(super) preview_generation: u64,
    pub(super) preview_in_flight: bool,
    pub(super) open_gesture: FileOpenGesture,
}

impl Default for FolderBrowserState {
    fn default() -> Self {
        Self::empty()
    }
}

impl FolderBrowserState {
    /// Creates an empty, unattached Folder Browser state.
    #[must_use]
    pub(crate) fn empty() -> Self {
        let (preview_tx, preview_rx) = channel();
        Self {
            folder: String::new(),
            mode: FolderViewMode::Gallery,
            sort: FolderSort::Name,
            show_gitignored: false,
            entries: Vec::new(),
            selected: None,
            places: HashMap::new(),
            previews: HashMap::new(),
            rule_diagnostics: None,
            preview_lru: VecDeque::new(),
            visible: false,
            dirty: true,
            error: None,
            workspace_name: String::new(),
            workspace_root: None,
            file_lister: None,
            dialect: DialectFlags::pica(),
            rules: None,
            current_dir_path: None,
            workspace_paths: HashMap::new(),
            gallery_columns: DEFAULT_GALLERY_COLUMNS,
            hovered_path: None,
            visible_range: 0..0,
            list_version: 1,
            scroll_live: Live::new(0.0),
            pending_scroll_restore: None,
            preview_tx,
            preview_rx,
            waker: None,
            preview_generation: 0,
            preview_in_flight: false,
            open_gesture: FileOpenGesture::default(),
        }
    }

    /// Creates a Folder Browser attached to `workspace` at its root folder.
    #[must_use]
    pub(crate) fn new(workspace: &WorkspaceSession) -> Self {
        let mut state = Self::empty();
        state.bind_workspace(workspace);
        state.refresh(workspace);
        state
    }

    /// Creates a Folder Browser bound to `workspace` without scanning disk until
    /// it becomes visible (`set_visible(true)`), keeping startup off the critical path.
    #[must_use]
    pub(crate) fn new_lazy(workspace: &WorkspaceSession, show_gitignored: bool) -> Self {
        let mut state = Self::empty();
        state.bind_workspace(workspace);
        state.show_gitignored = show_gitignored;
        state.dirty = true;
        state
    }

    /// Installs the Rune [`Waker`] so completed background previews wake the UI.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Updates single/double-click file open behavior from user settings.
    pub(crate) fn set_open_gesture(&mut self, gesture: FileOpenGesture) {
        self.open_gesture = gesture;
    }

    /// Updates the Gallery grid column count used for keyboard `Up`/`Down` stride.
    #[cfg(test)]
    pub(crate) fn set_gallery_columns(&mut self, columns: usize) {
        self.gallery_columns = columns.clamp(1, 6);
    }

    /// Currently selected entry, if any.
    #[must_use]
    pub(crate) fn selected_entry(&self) -> Option<&FolderEntry> {
        self.selected.and_then(|idx| self.entries.get(idx))
    }

    /// Currently selected entry's workspace-relative path, if any.
    #[must_use]
    pub(crate) fn selected_path(&self) -> Option<&str> {
        self.selected_entry().map(|e| e.path.as_str())
    }

    /// Consumes a pending `(scroll_viewport_key, y_offset)` after navigating into
    /// a folder with a remembered [`FolderPlace`].
    #[cfg(test)]
    pub(crate) fn take_pending_scroll_restore(&mut self) -> Option<(&'static str, f32)> {
        self.pending_scroll_restore
            .take()
            .map(|y| (super::active_scroll_key(self.mode), y))
    }

    pub(super) fn bind_workspace(&mut self, workspace: &WorkspaceSession) {
        self.workspace_root = Some(workspace.root().to_path_buf());
        self.workspace_name = workspace_name(workspace.root());
        self.file_lister = Some(workspace.file_lister());
        self.dialect = workspace.config().dialect;
    }

    pub(super) fn current_scroll(&self) -> f32 {
        let v = self.scroll_live.get();
        if v.is_finite() && v >= 0.0 { v } else { 0.0 }
    }

    /// Navigates into `folder` (`""` for workspace root), saving the outgoing
    /// [`FolderPlace`], restoring any remembered destination [`FolderPlace`],
    /// refreshing entries, and scheduling excerpt previews.
    pub(crate) fn open_folder(&mut self, workspace: &WorkspaceSession, folder: &str) {
        self.bind_workspace(workspace);
        let target = normalize_folder(folder);
        if target != self.folder {
            let mut outgoing_selected = self.selected_path().map(str::to_owned);
            if !target.is_empty() && parent_folder(&target) == self.folder {
                outgoing_selected = Some(target.clone());
            }
            let outgoing = FolderPlace {
                mode: self.mode,
                sort: self.sort,
                selected: outgoing_selected,
                scroll: self.current_scroll(),
            };
            let inherited = self.mode;
            let previous = std::mem::replace(&mut self.folder, target.clone());
            self.places.insert(previous, outgoing);

            let incoming = self.places.remove(&target).unwrap_or(FolderPlace {
                mode: inherited,
                sort: FolderSort::Name,
                selected: None,
                scroll: 0.0,
            });
            self.mode = incoming.mode;
            self.sort = incoming.sort;
            self.scroll_live.snap(incoming.scroll);
            self.pending_scroll_restore = Some(incoming.scroll);
            self.hovered_path = None;
            self.error = None;
            self.refresh_with_preferred_selection(workspace, incoming.selected.as_deref());
        } else if self.error.is_some() || self.dirty || self.entries.is_empty() {
            self.refresh(workspace);
        }
    }

    /// Refreshes rules and entries from disk (call on `FileChanges`,
    /// `.picaignore` edits, or `show_gitignored` changes).
    pub(crate) fn refresh(&mut self, workspace: &WorkspaceSession) {
        self.bind_workspace(workspace);
        let preferred = self.selected_path().map(str::to_owned);
        self.refresh_with_preferred_selection(workspace, preferred.as_deref());
    }

    /// Responds to a workspace [`FileChanges`] batch; refreshes immediately when
    /// visible or defers until next shown.
    pub(crate) fn on_file_changes(
        &mut self,
        workspace: &WorkspaceSession,
        changes: &FileChanges,
    ) -> bool {
        if changes.is_none() {
            return false;
        }
        self.clear_previews();
        self.dirty = true;
        if self.visible {
            self.refresh(workspace);
            true
        } else {
            false
        }
    }

    /// Updates `.gitignore` visibility and refreshes immediately.
    pub(crate) fn set_show_gitignored(&mut self, workspace: &WorkspaceSession, show: bool) {
        if self.show_gitignored != show {
            self.show_gitignored = show;
            self.refresh(workspace);
        }
    }

    pub(super) fn refresh_with_preferred_selection(
        &mut self,
        workspace: &WorkspaceSession,
        preferred_selected: Option<&str>,
    ) {
        self.current_dir_path = if self.folder.is_empty() {
            None
        } else {
            match workspace.resolve(&self.folder) {
                Ok(path) => Some(path),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.entries.clear();
                    self.selected = None;
                    self.workspace_paths.clear();
                    self.current_dir_path = None;
                    self.clear_previews();
                    self.list_version = self.list_version.wrapping_add(1);
                    self.dirty = false;
                    return;
                }
            }
        };
        self.refresh_from_lister(preferred_selected);
    }

    pub(super) fn refresh_from_lister(&mut self, preferred_selected: Option<&str>) {
        let (Some(lister), Some(root)) = (self.file_lister.clone(), self.workspace_root.clone())
        else {
            return;
        };
        let rules = Arc::new(lister.folder_view_rules(self.show_gitignored));
        self.rule_diagnostics = rules.warning().map(str::to_owned);

        match lister.folder_for_browser(self.current_dir_path.as_ref(), &rules) {
            Ok(tree_entries) => {
                self.error = None;
                self.workspace_paths.clear();
                let mut entries = Vec::with_capacity(tree_entries.len());
                for te in &tree_entries {
                    self.workspace_paths
                        .insert(te.path.as_str().to_owned(), te.path.clone());
                    entries.push(folder_entry_from_tree(&root, te));
                }
                sort_entries(&mut entries, self.sort);
                self.entries = entries;
            }
            Err(error) => {
                self.error = Some(error.to_string());
                self.entries.clear();
                self.workspace_paths.clear();
            }
        }

        self.rules = Some(rules);
        self.selected = preferred_selected
            .and_then(|path| self.entries.iter().position(|e| e.path == path))
            .or_else(|| (!self.entries.is_empty()).then_some(0));
        self.clear_previews();
        self.dirty = false;
        self.list_version = self.list_version.wrapping_add(1);
        self.visible_range = 0..self.entries.len().min(PREVIEW_BATCH_SIZE * 3);
        if self.visible {
            self.schedule_initial_previews();
        }
    }

    /// Switches layout mode (Gallery / List) and schedules previews.
    pub(crate) fn set_mode(&mut self, mode: FolderViewMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_in_flight = false;
        self.hovered_path = None;
        self.list_version = self.list_version.wrapping_add(1);
        if self.visible {
            self.schedule_initial_previews();
        }
        true
    }

    /// Changes sort order while keeping the selected entry on the same path.
    pub(crate) fn set_sort(&mut self, sort: FolderSort) -> bool {
        if self.sort == sort {
            return false;
        }
        let selected_path = self.selected_path().map(str::to_owned);
        self.sort = sort;
        sort_entries(&mut self.entries, sort);
        self.selected = selected_path
            .and_then(|path| self.entries.iter().position(|e| e.path == path))
            .or_else(|| (!self.entries.is_empty()).then_some(0));
        self.list_version = self.list_version.wrapping_add(1);
        true
    }

    /// Keeps current folder, entries, selection, remembered places, and cached
    /// previews intact across renames/moves from `old` to `new`.
    pub(crate) fn rebase_path(&mut self, old: &str, new: &str) {
        let mut changed = false;
        if let Some(rebased) = rebase_relative_path(&self.folder, old, new) {
            self.folder = rebased;
            self.current_dir_path = None;
            changed = true;
        }
        for entry in &mut self.entries {
            changed |= rebase_entry(entry, old, new);
        }
        for (mut key, mut place) in std::mem::take(&mut self.places) {
            if let Some(rebased) = rebase_relative_path(&key, old, new) {
                key = rebased;
                changed = true;
            }
            if let Some(sel) = place.selected.as_deref()
                && let Some(rebased) = rebase_relative_path(sel, old, new)
            {
                place.selected = Some(rebased);
                changed = true;
            }
            self.places.insert(key, place);
        }
        for (mut key, value) in std::mem::take(&mut self.previews) {
            if let Some(rebased) = rebase_relative_path(&key, old, new) {
                key = rebased;
                changed = true;
            }
            self.previews.insert(key, value);
        }
        for key in &mut self.preview_lru {
            if let Some(rebased) = rebase_relative_path(key, old, new) {
                *key = rebased;
            }
        }
        if let Some(hovered) = self.hovered_path.as_deref()
            && let Some(rebased) = rebase_relative_path(hovered, old, new)
        {
            self.hovered_path = Some(rebased);
        }
        if changed {
            self.workspace_paths.clear();
            self.dirty = true;
            self.list_version = self.list_version.wrapping_add(1);
        }
    }
}
