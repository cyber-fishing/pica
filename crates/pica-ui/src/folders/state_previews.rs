use std::ops::Range;

use pica_settings::FileOpenGesture;
use pica_workspace::WorkspacePath;
use rune::{Key, KeyEvent};

use super::excerpt::{build_excerpt, parent_folder};
use super::state::{FolderBrowserState, PreviewBatchResult};
use super::types::{FolderAction, FolderEntryKind, FolderViewMode, MarkdownExcerpt};
use super::{PREVIEW_BATCH_SIZE, PREVIEW_CAPACITY};

impl FolderBrowserState {
    /// Shows or hides the Folder Browser. Hiding clears the preview LRU cache
    /// and cancels in-flight preview batches.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            if self.dirty && (self.folder.is_empty() || self.current_dir_path.is_some()) {
                let preferred = self.selected_path().map(str::to_owned);
                self.refresh_from_lister(preferred.as_deref());
            } else {
                self.schedule_initial_previews();
            }
        } else {
            self.hovered_path = None;
            self.clear_previews();
        }
    }

    pub(super) fn clear_previews(&mut self) {
        self.previews.clear();
        self.preview_lru.clear();
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_in_flight = false;
    }

    fn touch_preview(&mut self, path: &str) {
        if !self.previews.contains_key(path) {
            return;
        }
        if let Some(pos) = self.preview_lru.iter().position(|item| item == path) {
            self.preview_lru.remove(pos);
        }
        self.preview_lru.push_back(path.to_owned());
    }

    pub(super) fn insert_preview(&mut self, path: String, excerpt: MarkdownExcerpt) {
        if let Some(pos) = self.preview_lru.iter().position(|item| item == &path) {
            self.preview_lru.remove(pos);
        }
        self.preview_lru.push_back(path.clone());
        self.previews.insert(path, excerpt);
        while self.previews.len() > PREVIEW_CAPACITY {
            let Some(evicted) = self.preview_lru.pop_front() else {
                break;
            };
            self.previews.remove(&evicted);
        }
    }

    pub(super) fn schedule_initial_previews(&mut self) {
        if self.mode == FolderViewMode::Gallery {
            let range = if self.visible_range.is_empty() {
                0..self.entries.len().min(PREVIEW_BATCH_SIZE * 3)
            } else {
                self.visible_range.clone()
            };
            self.request_previews_for_range(range);
        }
    }

    /// Queues an asynchronous batch of up to 4 missing Markdown/directory
    /// excerpts intersecting `range` via [`rune::task::spawn`] + [`Waker`].
    pub(crate) fn request_previews_for_range(&mut self, range: Range<usize>) {
        if !self.visible || self.mode == FolderViewMode::List {
            return;
        }
        let start = range.start.min(self.entries.len());
        let end = range.end.min(self.entries.len());
        self.visible_range = start..end;

        let hot: Vec<String> = (start..end)
            .filter_map(|i| self.entries.get(i))
            .filter(|e| self.previews.contains_key(&e.path))
            .map(|e| e.path.clone())
            .collect();
        for path in hot {
            self.touch_preview(&path);
        }

        if self.preview_in_flight {
            return;
        }
        let (Some(lister), Some(rules)) = (self.file_lister.clone(), self.rules.clone()) else {
            return;
        };
        let batch: Vec<(String, WorkspacePath, FolderEntryKind)> = (start..end)
            .filter_map(|i| self.entries.get(i))
            .filter(|e| {
                matches!(
                    e.kind,
                    FolderEntryKind::Markdown | FolderEntryKind::Directory
                )
            })
            .filter(|e| !self.previews.contains_key(&e.path))
            .filter_map(|e| {
                let ws_path = self.workspace_paths.get(&e.path)?.clone();
                Some((e.path.clone(), ws_path, e.kind))
            })
            .take(PREVIEW_BATCH_SIZE)
            .collect();
        if batch.is_empty() {
            return;
        }

        let (dialect, generation) = (self.dialect, self.preview_generation);
        let (sender, waker) = (self.preview_tx.clone(), self.waker.clone());
        self.preview_in_flight = true;
        if rune::task::spawn("pica-folder-previews", move || {
            let items = batch
                .into_iter()
                .map(|(path, ws_path, kind)| {
                    (
                        path,
                        build_excerpt(&lister, &rules, dialect, &ws_path, kind),
                    )
                })
                .collect();
            if sender
                .send(PreviewBatchResult { generation, items })
                .is_ok()
                && let Some(waker) = &waker
            {
                waker();
            }
        })
        .is_err()
        {
            self.preview_in_flight = false;
        }
    }

    /// Drains finished background preview batches into the LRU cache and queues
    /// the next batch of 4 for any remaining visible cards.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(batch) = self.preview_rx.try_recv() {
            if batch.generation != self.preview_generation || !self.visible {
                if batch.generation == self.preview_generation {
                    self.preview_in_flight = false;
                }
                continue;
            }
            self.preview_in_flight = false;
            for (path, excerpt) in batch.items {
                if let Some(count) = excerpt.child_count
                    && let Some(entry) = self.entries.iter_mut().find(|e| e.path == path)
                {
                    entry.child_count = Some(count);
                }
                self.insert_preview(path, excerpt);
                changed = true;
            }
        }
        if changed && self.visible && !self.preview_in_flight {
            self.schedule_initial_previews();
        }
        changed
    }

    /// Handles keyboard navigation (`1`/`2`, arrows, `Home`/`End`, `Enter`,
    /// `Backspace`).
    #[cfg(test)]
    pub(crate) fn handle_key(&mut self, event: &KeyEvent) -> Option<FolderAction> {
        self.dispatch_key(event).1
    }

    pub(super) fn dispatch_key(&mut self, event: &KeyEvent) -> (bool, Option<FolderAction>) {
        if event.mods.cmd
            || event.mods.alt
            || event.mods.ctrl
            || event.mods.logo
            || event.mods.shift
        {
            return (false, None);
        }
        match &event.key {
            Key::Text(s) if s == "1" => {
                self.set_mode(FolderViewMode::Gallery);
                (true, None)
            }
            Key::Text(s) if s == "2" => {
                self.set_mode(FolderViewMode::List);
                (true, None)
            }
            Key::Enter => (true, self.activate_selected()),
            Key::Backspace => (true, self.go_parent_action()),
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End => {
                if self.entries.is_empty() {
                    return (true, None);
                }
                let last = self.entries.len() - 1;
                let current = self.selected.unwrap_or(0).min(last);
                let stride = if self.mode == FolderViewMode::Gallery {
                    self.gallery_columns.max(1)
                } else {
                    1
                };
                let next = match event.key {
                    Key::Up => current.saturating_sub(stride),
                    Key::Down => current.saturating_add(stride).min(last),
                    Key::Left => current.saturating_sub(1),
                    Key::Right => current.saturating_add(1).min(last),
                    Key::Home => 0,
                    _ => last,
                };
                self.selected = Some(next);
                (true, None)
            }
            _ => (false, None),
        }
    }

    fn go_parent_action(&self) -> Option<FolderAction> {
        (!self.folder.is_empty()).then(|| FolderAction::OpenFolder(parent_folder(&self.folder)))
    }

    fn activate_selected(&self) -> Option<FolderAction> {
        let entry = self.selected_entry().or_else(|| self.entries.first())?;
        Some(match entry.kind {
            FolderEntryKind::Directory => FolderAction::OpenFolder(entry.path.clone()),
            _ => FolderAction::OpenFile {
                path: entry.path.clone(),
                preview: false,
            },
        })
    }

    /// Selects `path` and returns the [`FolderAction`] triggered by a single or
    /// double click under the active [`FileOpenGesture`].
    pub(crate) fn click_entry(&mut self, path: &str, double_click: bool) -> Option<FolderAction> {
        let index = self.entries.iter().position(|e| e.path == path)?;
        self.selected = Some(index);
        let kind = self.entries[index].kind;
        if double_click {
            return Some(match kind {
                FolderEntryKind::Directory => FolderAction::OpenFolder(path.to_owned()),
                _ => FolderAction::OpenFile {
                    path: path.to_owned(),
                    preview: false,
                },
            });
        }
        if self.open_gesture == FileOpenGesture::DoubleClick {
            return None;
        }
        if kind == FolderEntryKind::Directory {
            return Some(FolderAction::OpenFolder(path.to_owned()));
        }
        Some(FolderAction::OpenFile {
            path: path.to_owned(),
            preview: self.open_gesture == FileOpenGesture::Preview,
        })
    }
}
