//! Tab operations beyond open and activate: moving a tab within or between
//! panes, closing several tabs under the unsaved-edits guard, and the
//! path-based context menu actions.

use futures::channel::oneshot::{self, Canceled};
use gpui::{App, ClipboardItem, Context, EntityId, PromptLevel, Window};
use pica_workspace::{DocumentId, WorkspacePath};

use super::{Open, PaneTab, WorkbenchView};

/// The pane a pending close was authorized to affect. The pane index can
/// change before the user answers, and another workspace can reuse its ID.
#[derive(Clone, Copy)]
pub(super) struct PaneCloseTarget {
    workspace: EntityId,
    pub(super) pane_id: u64,
}

impl PaneCloseTarget {
    pub(super) fn capture(open: &Open, index: usize) -> Option<Self> {
        Some(Self {
            workspace: open.model.entity_id(),
            pane_id: open.panes.get(index)?.id,
        })
    }

    pub(super) fn workspace(self, view: &WorkbenchView) -> Option<&Open> {
        view.open
            .as_ref()
            .filter(|open| open.model.entity_id() == self.workspace)
    }
}

/// The answer to "Save changes to X?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveChoice {
    Save,
    Discard,
    Cancel,
}

impl SaveChoice {
    /// Maps the prompt's button index; a dismissed prompt counts as cancel.
    pub(super) fn from_answer(answer: Result<usize, Canceled>) -> Self {
        match answer {
            Ok(0) => Self::Save,
            Ok(1) => Self::Discard,
            _ => Self::Cancel,
        }
    }
}

/// Opens the save/don't save/cancel dialog for one unsaved document.
pub(super) fn ask_save_changes(
    name: &str,
    window: &mut Window,
    cx: &mut App,
) -> oneshot::Receiver<usize> {
    let title = crate::i18n::text(
        "documents.save_changes",
        &[("name".to_owned(), name.to_owned())],
        &format!("Save changes to {name}?"),
    );
    let detail = crate::i18n::tr("documents.save_changes_detail");
    let save = crate::i18n::tr("documents.save").to_string();
    let dont_save = crate::i18n::tr("documents.dont_save").to_string();
    let cancel = crate::i18n::tr("documents.cancel").to_string();
    window.prompt(
        PromptLevel::Warning,
        &title,
        Some(&detail),
        &[save.as_str(), dont_save.as_str(), cancel.as_str()],
        cx,
    )
}

impl WorkbenchView {
    /// The file name to ask about when closing `doc` in `pane` would lose
    /// unsaved edits. `None` when it can close silently: it is clean, or
    /// another pane keeps the shared buffer open.
    pub(super) fn unsaved_name(&self, pane: usize, doc: DocumentId, cx: &App) -> Option<String> {
        let open = self.open.as_ref()?;
        let shared = open
            .panes
            .iter()
            .enumerate()
            .any(|(index, other)| index != pane && other.tabs.contains(doc));
        if shared || Self::document_visible_in_another_window(self.entity_id, &open.model, doc, cx)
        {
            return None;
        }
        self.dirty_documents(cx)
            .into_iter()
            .find_map(|(id, name)| (id == doc).then_some(name))
    }

    /// Closes one tab of a pane with the guard the close button uses.
    pub(crate) fn close_pane_tab(
        &mut self,
        pane: usize,
        tab: PaneTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab {
            PaneTab::Document(doc) => self.close_tab_in_pane(pane, doc, window, cx),
            PaneTab::Pdf(id) => self.close_pdf_in_pane(pane, id, window, cx),
            PaneTab::Resource(id) => self.close_resource_in_pane(pane, id, window, cx),
            PaneTab::Settings => self.close_settings(window, cx),
            tab @ (PaneTab::Review | PaneTab::Folders | PaneTab::Problems) => {
                self.close_workspace_page(tab, window, cx)
            }
        }
    }

    /// Closes `tabs` of one pane in order. Each tab with unsaved edits asks
    /// first; cancelling (or a failed save) stops the rest of the batch. The
    /// pane is followed by identity, so a pane closing meanwhile ends the
    /// batch instead of redirecting it.
    pub(crate) fn close_pane_tabs(
        &mut self,
        pane: usize,
        tabs: Vec<PaneTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .open
            .as_ref()
            .and_then(|open| PaneCloseTarget::capture(open, pane))
        else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            for tab in tabs {
                let Ok(step) = this.update_in(cx, |this, window, cx| {
                    let open = target.workspace(this)?;
                    let pane = open.pane_index(target.pane_id)?;
                    if !open.panes[pane].all_tabs.contains(tab) {
                        return Some(None);
                    }
                    let doc = match tab {
                        PaneTab::Document(doc) => doc,
                        PaneTab::Pdf(_)
                        | PaneTab::Resource(_)
                        | PaneTab::Settings
                        | PaneTab::Review
                        | PaneTab::Folders
                        | PaneTab::Problems => {
                            this.close_pane_tab(pane, tab, window, cx);
                            return Some(None);
                        }
                    };
                    this.autosave_before_prompt(&[doc], cx);
                    let Some(name) = this.unsaved_name(pane, doc, cx) else {
                        this.close_pane_tab(pane, tab, window, cx);
                        return Some(None);
                    };
                    if let Some(open) = this.open.as_mut() {
                        open.active_pane = pane;
                    }
                    this.hold_autosave(&[doc]);
                    Some(Some((doc, ask_save_changes(&name, window, cx))))
                }) else {
                    return;
                };
                let Some(step) = step else {
                    return;
                };
                let Some((doc, answer)) = step else {
                    continue;
                };
                let choice = SaveChoice::from_answer(answer.await);
                let proceed = this
                    .update_in(cx, |this, window, cx| {
                        let Some(open) = target.workspace(this) else {
                            return false;
                        };
                        let Some(pane) = open.pane_index(target.pane_id) else {
                            this.release_autosave(&[doc], cx);
                            return false;
                        };
                        if !open.panes[pane].tabs.contains(doc) {
                            this.release_autosave(&[doc], cx);
                            return choice != SaveChoice::Cancel;
                        }
                        let go = match choice {
                            SaveChoice::Save => this.save(doc, window, cx),
                            SaveChoice::Discard => true,
                            SaveChoice::Cancel => false,
                        };
                        if go {
                            this.close_tab_in_pane_now(pane, doc, window, cx);
                        }
                        this.release_autosave(&[doc], cx);
                        go
                    })
                    .unwrap_or(false);
                if !proceed {
                    return;
                }
            }
        })
        .detach();
    }

    /// The workspace path behind a document or PDF tab.
    pub(super) fn tab_path(&self, tab: PaneTab, cx: &App) -> Option<WorkspacePath> {
        let open = self.open.as_ref()?;
        match tab {
            PaneTab::Document(doc) => open.model.read(cx).session().document_path(doc).cloned(),
            PaneTab::Pdf(id) => open.pdf_path(id, cx),
            PaneTab::Resource(id) => open.resource_path(id, cx),
            PaneTab::Settings | PaneTab::Review | PaneTab::Folders | PaneTab::Problems => None,
        }
    }

    /// Test seam: the workspace paths of pane `pane`'s tabs, in display order.
    #[doc(hidden)]
    #[must_use]
    pub fn pane_tab_paths_for_test(&self, pane: usize, cx: &App) -> Vec<String> {
        self.open
            .as_ref()
            .and_then(|open| open.panes.get(pane))
            .map(|pane| pane.all_tabs.tabs().to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|tab| self.tab_path(tab, cx))
            .map(|path| path.to_string())
            .collect()
    }

    /// Copies the absolute path of a document or PDF tab to the clipboard.
    pub(crate) fn copy_tab_path(&mut self, tab: PaneTab, cx: &mut Context<Self>) {
        let Some(path) = self.tab_path(tab, cx) else {
            return;
        };
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let real = open.model.read(cx).session().sandboxed_real_path(&path);
        match real {
            Ok(real) => {
                cx.write_to_clipboard(ClipboardItem::new_string(real.display().to_string()));
            }
            Err(error) => self.report(error.to_string(), cx),
        }
    }

    /// Shows a document or PDF tab's file in the platform file manager.
    pub(crate) fn reveal_tab(&mut self, tab: PaneTab, cx: &mut Context<Self>) {
        let (Some(path), Some(open)) = (self.tab_path(tab, cx), self.open.as_ref()) else {
            return;
        };
        open.files
            .update(cx, |files, cx| files.show_in_file_manager(&path, cx));
    }

    /// Moves `tab` from one pane to sit before `before` (or last) in another,
    /// or reorders it inside its own pane when both are the same. The pane
    /// the last tab leaves closes.
    pub(crate) fn move_tab(
        &mut self,
        from: usize,
        tab: PaneTab,
        to: usize,
        before: Option<PaneTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if from >= open.panes.len()
            || to >= open.panes.len()
            || !open.panes[from].all_tabs.contains(tab)
        {
            return;
        }
        if from == to {
            open.panes[to].move_tab_before(tab, before);
            open.active_pane = to;
            self.schedule_session_save(cx);
            cx.notify();
            return;
        }
        if let Err(error) = self.attach_tab(from, to, tab, before, window, cx) {
            self.report(
                crate::i18n::text(
                    "tabs.cannot_move",
                    &[("error".to_owned(), error.to_string())],
                    &format!("Cannot move the tab: {error}"),
                ),
                cx,
            );
            return;
        }
        self.detach_tab(from, tab, window, cx);
        if let Some(open) = self.open.as_mut() {
            open.active_pane = to;
        }
        self.retarget(window, cx);
        // A pane emptied by the move goes away; the tab lives on in `to`.
        let emptied = self
            .open
            .as_ref()
            .is_some_and(|open| open.panes[from].all_tabs.is_empty());
        if emptied {
            self.close_pane_now(from, window, cx);
        }
        cx.notify();
    }

    /// Consolidates open tabs into the chosen pane. Retains its view for duplicate documents.
    pub(super) fn join_panes(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(target) = open.panes.get(keep) else {
            return;
        };
        let id = target.id;
        let active = target.all_tabs.active();
        let others: Vec<_> = open
            .panes
            .iter()
            .filter(|p| p.id != id)
            .map(|p| (p.id, p.all_tabs.tabs().to_vec()))
            .collect();
        for (other, tabs) in others {
            for tab in tabs {
                let Some(open) = self.open.as_ref() else {
                    return;
                };
                let (Some(from), Some(to)) = (
                    open.panes.iter().position(|p| p.id == other),
                    open.panes.iter().position(|p| p.id == id),
                ) else {
                    break;
                };
                self.move_tab(from, tab, to, None, window, cx);
            }
            if let Some(index) = self
                .open
                .as_ref()
                .and_then(|o| o.panes.iter().position(|p| p.id == other))
            {
                self.close_pane_if_empty(index, window, cx);
            }
        }
        if let Some(tab) = active
            && let Some(i) = self
                .open
                .as_ref()
                .and_then(|o| o.panes.iter().position(|p| p.id == id))
        {
            self.activate_pane_tab(i, tab, window, cx);
        }
    }

    /// Shows `tab` in pane `to`, creating its view there when needed. A PDF
    /// view moves as it is, so its page and zoom survive.
    fn attach_tab(
        &mut self,
        from: usize,
        to: usize,
        tab: PaneTab,
        before: Option<PaneTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), super::ShellError> {
        match tab {
            PaneTab::Document(doc) => {
                if let Some(open) = self.open.as_mut()
                    && !open.panes[to].editors.contains_key(&doc)
                    && open.panes[from].editors.contains_key(&doc)
                    && open.panes[from].editor_events.contains_key(&doc)
                {
                    if let (Some(editor), Some(events)) = (
                        open.panes[from].editors.remove(&doc),
                        open.panes[from].editor_events.remove(&doc),
                    ) {
                        open.panes[to].editors.insert(doc, editor);
                        open.panes[to].editor_events.insert(doc, events);
                    }
                } else {
                    self.attach_editor_in(to, doc, window, cx)?;
                }
            }
            PaneTab::Pdf(id) => {
                if let Some(open) = self.open.as_mut() {
                    let moved = open.panes[from].pdfs.remove(&id);
                    let events = open.panes[from].pdf_events.remove(&id);
                    if let (Some(pdf), Some(events)) = (moved, events)
                        && !open.panes[to].pdfs.contains_key(&id)
                    {
                        open.panes[to].pdfs.insert(id, pdf);
                        open.panes[to].pdf_events.insert(id, events);
                    }
                }
            }
            PaneTab::Resource(id) => {
                if let Some(open) = self.open.as_mut() {
                    let moved = open.panes[from].resources.remove(&id);
                    let events = open.panes[from].resource_events.remove(&id);
                    if let (Some(resource), Some(events)) = (moved, events)
                        && !open.panes[to].resources.contains_key(&id)
                    {
                        open.panes[to].resources.insert(id, resource);
                        open.panes[to].resource_events.insert(id, events);
                    }
                }
            }
            PaneTab::Settings | PaneTab::Review | PaneTab::Folders | PaneTab::Problems => {}
        }
        if let Some(open) = self.open.as_mut() {
            open.panes[to].open_tab_before(tab, before);
        }
        Ok(())
    }

    /// Removes `tab` from pane `from` without discarding the document, which
    /// the pane it moved to keeps open.
    fn detach_tab(
        &mut self,
        from: usize,
        tab: PaneTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab {
            PaneTab::Document(doc) => self.remove_tab_from_pane(from, doc, window, cx),
            PaneTab::Pdf(id) => {
                if let Some(open) = self.open.as_mut() {
                    open.panes[from].close_pdf(id);
                }
            }
            PaneTab::Resource(id) => {
                if let Some(open) = self.open.as_mut() {
                    open.panes[from].close_resource(id);
                }
            }
            PaneTab::Settings | PaneTab::Review | PaneTab::Folders | PaneTab::Problems => {
                if let Some(open) = self.open.as_mut() {
                    let pane = &mut open.panes[from];
                    pane.all_tabs.close(tab);
                    pane.sync_markdown_active();
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
