//! Opening a large document in the background: the tab strip shows an
//! "Opening…" entry while the file is read and parsed off the UI thread, the
//! entry can be cancelled, and the document appears (editor attached and
//! activated) only once it is complete.
//!
//! A document that is still opening has no `DocumentId`, so nothing can edit,
//! save, autosave or recover it; cancelling or closing the workspace simply
//! stops the reader and discards its pending entry.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Styled,
    Window, div, px,
};
use pica_buffer::BufferOffset;
use pica_workspace::{LoadedDocument, OpenStart, WorkspaceError, WorkspacePath};

use super::closed_tabs::ClosedTab;
use super::preview::PreviewOrigin;
use super::{Open, ShellError, WorkbenchView};
use crate::components::{Icon, icon_button};
use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind};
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

pub(super) enum StagedIntent {
    Open(Option<Range<BufferOffset>>),
    Preview(PreviewOrigin),
    Split,
    Reopen(ClosedTab),
}

struct PendingOpen {
    id: u64,
    path: WorkspacePath,
    /// The pane the document opens in (a stable id: indices shift).
    pane: u64,
    intent: StagedIntent,
    cancelled: Arc<AtomicBool>,
    task: Option<TaskHandle>,
}

impl StagedOpens {
    fn position(&self, id: u64) -> Option<usize> {
        self.pending.iter().position(|entry| entry.id == id)
    }
}

impl Drop for PendingOpen {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl WorkbenchView {
    /// Starts opening the Markdown file at `path` in the background when it is
    /// large and not open yet. Returns `Ok(false)` when the caller should open
    /// it directly: it is small or already open.
    pub(super) fn open_staged(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        intent: StagedIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, ShellError> {
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        let pane = open.panes[pane].id;
        if let Some(entry) = open
            .staged
            .pending
            .iter_mut()
            .find(|entry| entry.pane == pane && entry.path == *path)
        {
            if !matches!(intent, StagedIntent::Preview(_)) {
                entry.intent = intent;
            }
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
        let stop = Arc::clone(&cancelled);
        let task = TaskHandle::start(
            open.model.read(cx).task_center(),
            TaskKind::Open,
            Scope::Workspace,
            crate::i18n::text(
                "tasks.open_file",
                &[("name".into(), path.file_name().to_owned())],
                &format!("Open {}", path.file_name()),
            )
            .to_string(),
            Progress::Indeterminate,
            move || stop.store(true, Ordering::Relaxed),
            cx,
        );
        let flag = Arc::clone(&cancelled);
        let load = cx.background_spawn(async move { staged.load_unless_cancelled(&flag) });
        let Some(open) = self.open.as_mut() else {
            return Err(ShellError::NoWorkspace);
        };
        open.staged.next += 1;
        let id = open.staged.next;
        let worker_task = task.clone();
        let cancellation = cancelled.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = load.await;
            let (outcome, message) = this
                .update_in(cx, |this, window, cx| {
                    this.finish_staged_open(id, &cancellation, loaded, window, cx)
                })
                .unwrap_or((Completion::Cancelled, String::new()));
            if let Some(task) = worker_task {
                gpui::AsyncApp::update(cx, |cx| task.finish_simple(outcome, message, cx));
            }
        })
        .detach();
        open.staged.pending.push(PendingOpen {
            id,
            path: path.clone(),
            pane,
            intent,
            cancelled,
            task,
        });
        cx.notify();
        Ok(true)
    }

    pub(super) fn cancel_staged_previews(
        &mut self,
        pane_id: u64,
        except: Option<&WorkspacePath>,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<_> = self
            .open
            .iter()
            .flat_map(|open| &open.staged.pending)
            .filter(|entry| {
                matches!(entry.intent, StagedIntent::Preview(_))
                    && entry.pane == pane_id
                    && Some(&entry.path) != except
            })
            .map(|entry| entry.id)
            .collect();
        for id in ids {
            self.cancel_staged_open(id, cx);
        }
    }

    /// Abandons the background open `id`: no document is created.
    pub(super) fn cancel_staged_open(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if let Some(index) = open.staged.position(id) {
            let pending = open.staged.pending.remove(index);
            if let Some(task) = &pending.task {
                task.cancel(cx);
            }
            self.abandon_staged_intent(&pending, cx);
            cx.notify();
        }
    }

    fn finish_staged_open(
        &mut self,
        id: u64,
        cancelled: &Arc<AtomicBool>,
        loaded: Result<Option<LoadedDocument>, WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Completion, String) {
        let Some(open) = self.open.as_mut() else {
            return (Completion::Cancelled, String::new());
        };
        let Some(index) = open
            .staged
            .position(id)
            .filter(|index| Arc::ptr_eq(&open.staged.pending[*index].cancelled, cancelled))
        else {
            return (Completion::Cancelled, String::new());
        };
        let entry = open.staged.pending.remove(index);
        cx.notify();
        let pane = open.pane_index(entry.pane);
        let stale = match entry.intent {
            StagedIntent::Preview(origin) => {
                pane.is_none_or(|pane| !origin.is_current(open, pane, &entry.path, window, cx))
            }
            StagedIntent::Split => pane.is_none(),
            _ => false,
        };
        if cancelled.load(Ordering::Relaxed) || stale {
            self.abandon_staged_intent(&entry, cx);
            return (Completion::Cancelled, String::new());
        }
        let path = entry.path.clone();
        let outcome = match loaded {
            Ok(Some(loaded)) => self.publish_staged(&entry, loaded, window, cx),
            Ok(None) => {
                self.abandon_staged_intent(&entry, cx);
                return (Completion::Cancelled, String::new());
            }
            Err(error) => Err(error.into()),
        };
        match outcome {
            Ok(()) => {
                if !matches!(entry.intent, StagedIntent::Preview(_)) {
                    self.note_opened(&path);
                }
                (Completion::Succeeded, String::new())
            }
            Err(error) => {
                self.abandon_staged_intent(&entry, cx);
                self.report_cannot_open(&path, &error, cx);
                (Completion::Failed, error.to_string())
            }
        }
    }

    fn abandon_staged_intent(&mut self, entry: &PendingOpen, cx: &mut Context<Self>) {
        match &entry.intent {
            StagedIntent::Split => {
                if let Some(open) = &self.open
                    && let Some(pane) = open.pane_index(entry.pane)
                    && open.panes[pane].all_tabs.is_empty()
                {
                    self.discard_pane(pane, cx);
                }
            }
            StagedIntent::Reopen(closed) => self.remember_failed_reopen(closed.clone()),
            StagedIntent::Open(_) | StagedIntent::Preview(_) => {}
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
        let pane = open.pane_index(entry.pane).unwrap_or(open.active_pane);
        let doc = open
            .model
            .update(cx, |model, _| model.session_mut().finish_open(loaded))?;
        if !open.panes[pane].editors.contains_key(&doc) {
            self.attach_editor_in(pane, doc, window, cx)?;
        }
        if let StagedIntent::Preview(origin) = entry.intent {
            self.finish_file_preview(pane, super::PaneTab::Document(doc), origin, window, cx);
            return Ok(());
        }
        self.keep_preview(pane, super::PaneTab::Document(doc), cx);
        self.activate_in_pane(pane, doc, window, cx);
        match &entry.intent {
            StagedIntent::Open(Some(range)) => {
                self.select_opened(range.clone(), arrived, window, cx)
            }
            StagedIntent::Reopen(closed) => self.restore_closed_markdown(closed, window, cx),
            _ => {}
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
