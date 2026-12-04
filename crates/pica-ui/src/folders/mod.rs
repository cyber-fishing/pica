//! A single workspace page that browses real folders without opening an editor per preview.
mod data;
mod location;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui::{
    Context, EventEmitter, FocusHandle, ScrollStrategy, Task, UniformListScrollHandle, Window,
};
use pica_settings::FileOpenGesture;
use pica_workspace::{
    EntryKind, FileChanges, FolderViewRules, TreeEntry, WorkspacePath, WorkspaceSession,
};

use self::data::{Item, Preview, Source};
pub(crate) use self::location::{workspace_location, workspace_name};
use crate::settings::SettingsManager;

type Directory = Option<WorkspacePath>;
const PREVIEW_CAPACITY: usize = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Gallery,
    List,
    Columns,
}
impl View {
    const ALL: [Self; 3] = [Self::Gallery, Self::List, Self::Columns];
    fn key(self) -> &'static str {
        match self {
            Self::Gallery => "folders.gallery",
            Self::List => "folders.list",
            Self::Columns => "folders.columns",
        }
    }
}

#[derive(Default)]
struct Place {
    view: View,
    recent: bool,
    selected: Option<WorkspacePath>,
    scroll: UniformListScrollHandle,
}

pub(crate) enum OpenEntry {
    Preview(WorkspacePath),
    Open(WorkspacePath),
}
impl EventEmitter<OpenEntry> for FolderBrowser {}
pub(crate) struct CreateNote(pub Option<WorkspacePath>);
impl EventEmitter<CreateNote> for FolderBrowser {}
pub(crate) struct LocationChanged;
impl EventEmitter<LocationChanged> for FolderBrowser {}

pub(crate) struct FolderBrowser {
    source: Source,
    directory: Directory,
    place: Place,
    places: HashMap<Directory, Place>,
    rows: Vec<Item>,
    siblings: Vec<TreeEntry>,
    rules: Option<Arc<FolderViewRules>>,
    listing: Option<Task<()>>,
    preview_task: Option<Task<()>>,
    previews: VecDeque<(WorkspacePath, Arc<Preview>)>,
    error: Option<String>,
    dirty: bool,
    visible: bool,
    columns: usize,
    wide: bool,
    compact_toolbar: bool,
    focus: FocusHandle,
}

impl FolderBrowser {
    pub(crate) fn new(session: &WorkspaceSession, cx: &Context<Self>) -> Self {
        cx.on_release(Self::clear_previews).detach();
        Self {
            source: Source {
                root: session.root().into(),
                files: session.file_lister(),
                dialect: session.config().dialect,
                ignored: false,
            },
            directory: None,
            place: Place::default(),
            places: HashMap::new(),
            rows: Vec::new(),
            siblings: Vec::new(),
            rules: None,
            listing: None,
            preview_task: None,
            previews: VecDeque::new(),
            error: None,
            dirty: true,
            visible: false,
            columns: 3,
            wide: true,
            compact_toolbar: false,
            focus: cx.focus_handle(),
        }
    }

    fn clear_previews(&mut self, cx: &mut gpui::App) {
        for (_, preview) in self.previews.drain(..) {
            Self::drop_preview(&preview, cx);
        }
    }
    fn drop_preview(preview: &Preview, cx: &mut gpui::App) {
        if let Some(image) = &preview.image {
            let image = image.image.clone();
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(crate) fn directory(&self) -> Option<&WorkspacePath> {
        self.directory.as_ref()
    }

    pub(crate) fn selected_path(&self) -> Option<&WorkspacePath> {
        self.place.selected.as_ref()
    }

    pub(crate) fn is_preview_target(&self, path: &WorkspacePath, window: &Window) -> bool {
        self.is_focused(window) && self.selected_path() == Some(path)
    }

    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            if self.dirty {
                self.reload(cx);
            }
        } else {
            self.dirty |= self.listing.take().is_some();
            self.preview_task = None;
            self.clear_previews(cx);
        }
    }

    pub(crate) fn show_ignored(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.source.ignored != show {
            self.source.ignored = show;
            self.invalidate(cx);
        }
    }

    pub(crate) fn changed(&mut self, changes: &FileChanges, cx: &mut Context<Self>) {
        if !changes.is_none() {
            self.invalidate(cx);
        }
    }

    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.preview_task = None;
        self.clear_previews(cx);
        if self.visible {
            self.reload(cx);
        }
    }

    pub(crate) fn enter(&mut self, dir: Directory, cx: &mut Context<Self>) {
        if dir != self.directory {
            let inherited = self.place.view;
            if dir.as_ref().and_then(WorkspacePath::parent) == self.directory && dir.is_some() {
                self.place.selected = dir.clone();
            }
            let incoming = self.places.remove(&dir).unwrap_or_else(|| Place {
                view: inherited,
                ..Default::default()
            });
            let previous = std::mem::replace(&mut self.directory, dir);
            self.places
                .insert(previous, std::mem::replace(&mut self.place, incoming));
            self.rows.clear();
            self.siblings.clear();
            self.error = None;
            self.invalidate(cx);
            cx.emit(LocationChanged);
        } else if self.error.is_some() {
            self.invalidate(cx);
        }
    }

    pub(crate) fn renamed(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
        cx: &mut Context<Self>,
    ) {
        let rebase = |path: &mut Directory| {
            if let Some(new) = path.as_ref().and_then(|p| p.rebase(from, to)) {
                *path = Some(new);
            }
        };
        let previous = self.directory.clone();
        rebase(&mut self.directory);
        rebase(&mut self.place.selected);
        self.places = self
            .places
            .drain()
            .map(|(mut dir, mut place)| {
                rebase(&mut dir);
                rebase(&mut place.selected);
                (dir, place)
            })
            .collect();
        self.invalidate(cx);
        if self.directory != previous {
            cx.emit(LocationChanged);
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.dirty = false;
        let dir = self.directory.clone();
        let source = self.source.clone();
        let columns = self.place.view == View::Columns;
        self.listing = Some(cx.spawn(async move |this, cx| {
            let (rows, siblings, rules) = cx
                .background_executor()
                .spawn(async move {
                    let rules = Arc::new(source.files.folder_view_rules(source.ignored));
                    let rows = source.items(dir.as_ref(), &rules);
                    let siblings = if columns && let Some(dir) = &dir {
                        source
                            .entries(dir.parent().as_ref(), &rules)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|e| e.kind == EntryKind::Directory)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    (rows, siblings, rules)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.listing = None;
                this.error = rows.as_ref().err().cloned();
                this.rows = rows.unwrap_or_default();
                this.siblings = siblings;
                this.rules = Some(rules);
                // FileLister already orders each directory by kind and name.
                if this.place.recent {
                    this.sort_rows();
                }
                if !this
                    .rows
                    .iter()
                    .any(|r| Some(&r.entry.path) == this.place.selected.as_ref())
                {
                    this.place.selected = this.rows.first().map(|r| r.entry.path.clone());
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn sort_rows(&mut self) {
        let recent = self.place.recent;
        self.rows.sort_by_cached_key(|r| {
            (
                r.entry.kind != EntryKind::Directory,
                std::cmp::Reverse(if recent { r.modified } else { None }),
                r.entry.name.to_lowercase(),
                r.entry.name.clone(),
            )
        });
    }

    fn change_view(&mut self, view: View, cx: &mut Context<Self>) {
        if view == self.place.view {
            return;
        }
        self.place.view = view;
        self.preview_task = None;
        self.reveal_selection();
        if view == View::Columns && self.directory.is_some() {
            self.reload(cx);
        } else {
            cx.notify();
        }
    }

    fn reveal_selection(&self) {
        if let Some(index) = self.selected_index() {
            let per_row = if self.place.view == View::Gallery {
                self.columns
            } else {
                1
            };
            self.place
                .scroll
                .scroll_to_item(index / per_row, ScrollStrategy::Nearest);
        }
    }
    fn selected_index(&self) -> Option<usize> {
        let path = self.place.selected.as_ref()?;
        self.rows.iter().position(|r| &r.entry.path == path)
    }
    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let entry = row.entry.clone();
        self.place.selected = Some(entry.path.clone());
        if entry.kind == EntryKind::Directory {
            self.enter(Some(entry.path), cx);
        } else {
            cx.emit(OpenEntry::Open(entry.path));
        }
    }
    fn click(&mut self, index: usize, count: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        let Some(row) = self.rows.get(index) else {
            return;
        };
        self.place.selected = Some(row.entry.path.clone());
        let gesture = SettingsManager::global(cx).map_or(FileOpenGesture::default(), |s| {
            s.read(cx).settings().files.open_gesture
        });
        let select_only =
            self.place.view == View::Columns || gesture == FileOpenGesture::DoubleClick;
        let preview = row.entry.kind != EntryKind::Directory && gesture == FileOpenGesture::Preview;
        match (select_only, count) {
            (false, 1) if preview => {
                cx.emit(OpenEntry::Preview(row.entry.path.clone()));
            }
            (false, 2) if preview => self.activate(index, cx),
            (false, 1) | (true, 2) => self.activate(index, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Each completed batch invalidates the view once. A new visible range gets
    /// first choice on the next pass when the user scrolls during a decode.
    fn request_previews(&mut self, indices: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if self.preview_task.is_some() || self.listing.is_some() || !self.visible {
            return;
        }
        let Some(rules) = self.rules.clone() else {
            return;
        };
        let requested: Vec<_> = indices
            .filter_map(|i| self.rows.get(i))
            .map(|r| &r.entry)
            .filter(|entry| !self.previews.iter().any(|(path, _)| path == &entry.path))
            .take(4)
            .cloned()
            .collect();
        if requested.is_empty() {
            return;
        }
        let source = self.source.clone();
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    requested
                        .into_iter()
                        .map(|entry| {
                            let preview = Arc::new(source.preview(&entry, &rules));
                            (entry.path, preview)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.preview_task = None;
                this.previews.extend(loaded);
                while this.previews.len() > PREVIEW_CAPACITY {
                    if let Some((_, old)) = this.previews.pop_front() {
                        Self::drop_preview(&old, cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let index = self.selected_index().unwrap_or(0);
        let stride = if self.place.view == View::Gallery {
            self.columns
        } else {
            1
        };
        match key {
            "1" => self.change_view(View::Gallery, cx),
            "2" => self.change_view(View::List, cx),
            "3" => self.change_view(View::Columns, cx),
            "enter" => self.activate(index, cx),
            "backspace" | "left" if key == "backspace" || self.place.view == View::Columns => {
                if let Some(path) = &self.directory {
                    self.enter(path.parent(), cx);
                }
            }
            "right" if self.place.view == View::Columns => self.activate(index, cx),
            "up" | "down" | "left" | "right" | "home" | "end" => {
                let next = match key {
                    "up" => index.saturating_sub(stride),
                    "down" => index.saturating_add(stride),
                    "left" => index.saturating_sub(1),
                    "right" => index.saturating_add(1),
                    "home" => 0,
                    _ => self.rows.len(),
                };
                if let Some(row) = self.rows.get(next.min(self.rows.len().saturating_sub(1))) {
                    self.place.selected = Some(row.entry.path.clone());
                    self.reveal_selection();
                    cx.notify();
                }
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
