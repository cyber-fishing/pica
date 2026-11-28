//! Opening a large document in the background: the tab strip shows an
//! "Opening…" entry while the file is read and parsed off the UI thread, the
//! entry can be cancelled, and the document appears (editor attached and
//! activated) only once it is complete.
//!
//! A document that is still opening has no `DocumentId`, so nothing can edit,
//! save, autosave or recover it; cancelling or closing the workspace simply
//! drops the pending entry and its task.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Styled, Task,
    Window, div, px,
};
use pica_buffer::BufferOffset;
use pica_workspace::{LoadedDocument, OpenStart, WorkspaceError, WorkspacePath};

use super::{Open, ShellError, WorkbenchView};
use crate::components::{Icon, icon_button};
use crate::theme::Theme;

/// Files at least this large are opened in the background; smaller ones parse
/// faster than a tab could be drawn.
const STAGED_OPEN_BYTES: u64 = 128 * 1024;

/// The documents being opened in the background in one workspace.
#[derive(Default)]
pub(crate) struct StagedOpens {
    next: u64,
    pending: Vec<PendingOpen>,
}

struct PendingOpen {
    id: u64,
    path: WorkspacePath,
    /// The pane the document opens in (a stable id: indices shift).
    pane: u64,
    selection: Option<Range<BufferOffset>>,
    cancelled: Arc<AtomicBool>,
    /// Dropping the task also drops the read and parse it is waiting for.
    _task: Task<()>,
}

impl StagedOpens {
    fn position(&self, id: u64) -> Option<usize> {
        self.pending.iter().position(|entry| entry.id == id)
    }

    fn contains(&self, path: &WorkspacePath) -> bool {
        self.pending.iter().any(|entry| entry.path == *path)
    }
}

impl PendingOpen {
    fn cancel(self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl WorkbenchView {
    /// Starts opening the Markdown file at `path` in the background when it is
    /// large and not open yet. Returns `Ok(false)` when the caller should open
    /// it directly: it is small or already open.
    pub(super) fn open_staged(
        &mut self,
        path: &WorkspacePath,
        selection: Option<Range<BufferOffset>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        if open.staged.contains(path) {
            return Ok(true);
        }
        let start = open.model.read(cx).session().begin_open(path)?;
        let OpenStart::Load(staged) = start else {
            return Ok(false);
        };
        if staged.byte_len() < STAGED_OPEN_BYTES {
            return Ok(false);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let load = cx.background_spawn(async move { staged.load_unless_cancelled(&flag) });
        let Some(open) = self.open.as_mut() else {
            return Err(ShellError::NoWorkspace);
        };
        open.staged.next += 1;
        let id = open.staged.next;
        let task = cx.spawn_in(window, async move |this, cx| {
            let loaded = load.await;
            this.update_in(cx, |this, window, cx| {
                this.finish_staged_open(id, loaded, window, cx);
            })
            .ok();
        });
        let pane = open.panes[open.active_pane].id;
        open.staged.pending.push(PendingOpen {
            id,
            path: path.clone(),
            pane,
            selection,
            cancelled,
            _task: task,
        });
        cx.notify();
        Ok(true)
    }

    /// Abandons the background open `id`: no document is created.
    pub(super) fn cancel_staged_open(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if let Some(index) = open.staged.position(id) {
            open.staged.pending.remove(index).cancel();
            cx.notify();
        }
    }

    fn finish_staged_open(
        &mut self,
        id: u64,
        loaded: Result<Option<LoadedDocument>, WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(index) = open.staged.position(id) else {
            return;
        };
        let entry = open.staged.pending.remove(index);
        cx.notify();
        let path = entry.path.clone();
        let outcome = match loaded {
            Ok(Some(loaded)) => self.publish_staged(&entry, loaded, window, cx),
            Ok(None) => return,
            Err(error) => Err(error.into()),
        };
        match outcome {
            Ok(()) => self.note_opened(&path),
            Err(error) => self.report_cannot_open(&path, &error, cx),
        }
    }

    fn publish_staged(
        &mut self,
        entry: &PendingOpen,
        loaded: LoadedDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let arrived = self
            .current_location(cx)
            .is_none_or(|here| here.path != entry.path);
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let doc = open
            .model
            .update(cx, |model, _| model.session_mut().finish_open(loaded))?;
        let pane = open.pane_index(entry.pane).unwrap_or(open.active_pane);
        if !open.panes[pane].editors.contains_key(&doc) {
            self.attach_editor_in(pane, doc, window, cx)?;
        }
        self.activate_in_pane(pane, doc, window, cx);
        if let Some(range) = entry.selection.clone() {
            self.select_opened(range, arrived, window, cx);
        }
        Ok(())
    }

    /// The "Opening…" entries of the pane with `pane_id`, each with a button
    /// that cancels it.
    pub(super) fn opening_entries(
        &self,
        open: &Open,
        pane_id: u64,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let shell = theme.shell;
        open.staged
            .pending
            .iter()
            .filter(|entry| entry.pane == pane_id)
            .map(|entry| {
                let id = entry.id;
                let name = crate::i18n::text(
                    "documents.opening_tab",
                    &[("name".to_owned(), entry.path.file_name().to_owned())],
                    "Opening…",
                );
                div()
                    .id(("tab-opening", id as usize))
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .max_w(px(220.0))
                    .h_full()
                    .pl(px(shell.panel_padding))
                    .pr(px(shell.space_xs))
                    .gap(px(shell.space_xs))
                    .border_r_1()
                    .border_color(shell.border)
                    .text_size(px(shell.ui_font_size))
                    .text_color(theme.text_muted)
                    .child(div().min_w_0().truncate().child(name))
                    .child(
                        icon_button(
                            ("tab-opening-cancel", id as usize),
                            Icon::Close,
                            crate::i18n::tr("documents.opening_cancel"),
                        )
                        .inline_icon()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.cancel_staged_open(id, cx);
                        })),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
