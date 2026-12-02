//! Finder files dropped on a pane body, or on a plain-source document, with
//! no Markdown editor to take them. A workspace file that an explicit open
//! may reach goes through the same routes as the file tree; anything else is
//! reported, so a drop is never silently ignored.
//!
//! Markdown and PDF files open at once but a resource opens only after its
//! content is classified in the background, so the files of one drop wait in
//! a queue: each starts once the one before it has finished, and the tabs
//! appear in drop order.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use gpui::{Context, Window};
use pica_workspace::WorkspacePath;

use super::split::TabSlot;
use super::{ShellError, WorkbenchView};
use crate::editor::{dropped_name, skipped_drop_message};
use crate::i18n;

/// Dropped files waiting to open, each with the stable id of its pane.
#[derive(Default)]
pub(crate) struct DropQueue {
    files: VecDeque<(u64, WorkspacePath)>,
    /// The resource request the next file waits for.
    waiting: Option<u64>,
}

/// Why a dropped path does not open.
enum Refusal {
    Outside,
    Folder,
    Unreachable(WorkspacePath, ShellError),
}

impl WorkbenchView {
    /// Queues every dropped file that lies inside the workspace for pane
    /// `pane`, reports the others, and starts opening them in drop order.
    pub(super) fn open_external_paths(
        &mut self,
        paths: &[PathBuf],
        pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(pane))
            .map(|pane| pane.id)
        else {
            return;
        };
        for path in paths {
            match self.dropped_target(path, cx) {
                Ok(target) => {
                    if let Some(open) = self.open.as_mut() {
                        open.external_drops.files.push_back((pane_id, target));
                    }
                }
                Err(refusal) => self.report_refused_drop(path, refusal, cx),
            }
        }
        self.open_next_dropped(window, cx);
    }

    /// Opens queued files until one of them is still being classified.
    pub(super) fn open_next_dropped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some((pane, path)) = self.next_dropped() {
            self.open_dropped_file(&path, pane, TabSlot::AfterActive, window, cx);
            if let Some(open) = self.open.as_mut() {
                let pane_id = open.panes.get(pane).map(|pane| pane.id);
                open.external_drops.waiting =
                    pane_id.and_then(|id| open.resource_opens.pending_id(id, &path));
            }
        }
    }

    /// The next queued file whose pane still exists, unless the file before
    /// it is still opening.
    fn next_dropped(&mut self) -> Option<(usize, WorkspacePath)> {
        let open = self.open.as_mut()?;
        if open
            .external_drops
            .waiting
            .is_some_and(|id| open.resource_opens.is_pending(id))
        {
            return None;
        }
        open.external_drops.waiting = None;
        while let Some((pane_id, path)) = open.external_drops.files.pop_front() {
            if let Some(pane) = open.pane_index(pane_id) {
                return Some((pane, path));
            }
        }
        None
    }

    fn dropped_target(&self, path: &Path, cx: &Context<Self>) -> Result<WorkspacePath, Refusal> {
        let open = self.open.as_ref().ok_or(Refusal::Outside)?;
        let session = open.model.read(cx).session();
        let target = path
            .to_str()
            .and_then(|path| session.resolve(path).ok())
            .ok_or(Refusal::Outside)?;
        if path.is_dir() {
            return Err(Refusal::Folder);
        }
        if !path.is_file() {
            return Err(Refusal::Outside);
        }
        super::documents::require_explicit_open(session, &target)
            .map_err(|error| Refusal::Unreachable(target.clone(), error))?;
        Ok(target)
    }

    fn report_refused_drop(&mut self, path: &Path, refusal: Refusal, cx: &mut Context<Self>) {
        match refusal {
            Refusal::Outside => self.report(skipped_drop_message(path), cx),
            Refusal::Folder => {
                let name = dropped_name(path);
                let message = i18n::text(
                    "editor_drop.folder",
                    &[("name".to_owned(), name.clone())],
                    &format!("{name} is a folder; drop the files inside it instead."),
                );
                self.report(message, cx);
            }
            Refusal::Unreachable(target, error) => self.report_cannot_open(&target, &error, cx),
        }
    }
}
