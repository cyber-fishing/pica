//! File previews are temporary views in the pane's normal tab strip.

use gpui::{App, Context, Focusable, Window};
use pica_workspace::{DocumentId, WorkspacePath};

use super::resources::OpenSource;
use super::split::TabSlot;
use super::split_zones::Side;
use super::staged_open::StagedIntent;
use super::{Open, PaneTab, ShellError, WorkbenchView};

/// A deferred preview must still belong to the same browsing interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreviewOrigin {
    tab: Option<PaneTab>,
    focus: PreviewFocus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewFocus {
    Other,
    Tree,
    Folder,
}

impl PreviewOrigin {
    fn capture(open: &Open, pane: usize, window: &Window, cx: &App) -> Self {
        let tab = open.panes[pane].all_tabs.active();
        let focus = if tab == Some(PaneTab::Folders) && open.folders.read(cx).is_focused(window) {
            PreviewFocus::Folder
        } else if open.files.read(cx).focus_handle(cx).is_focused(window) {
            PreviewFocus::Tree
        } else {
            PreviewFocus::Other
        };
        Self { tab, focus }
    }

    pub(super) fn is_current(
        self,
        open: &Open,
        pane: usize,
        path: &WorkspacePath,
        window: &Window,
        cx: &App,
    ) -> bool {
        open.active_pane == pane
            && open.panes[pane].all_tabs.active() == self.tab
            && match self.focus {
                PreviewFocus::Other => true,
                PreviewFocus::Tree => open.files.read(cx).focus_handle(cx).is_focused(window),
                PreviewFocus::Folder => open.folders.read(cx).is_preview_target(path, window),
            }
    }
}

impl WorkbenchView {
    pub(super) fn preview_file(
        &mut self,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let pane = open.active_pane;
        self.cancel_tree_previews(pane, Some(path), cx);
        if let Err(error) = self.open_preview(pane, path, window, cx) {
            self.report_cannot_open(path, &error, cx);
        }
    }

    pub(super) fn cancel_tree_previews(
        &mut self,
        pane: usize,
        except: Option<&WorkspacePath>,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = &mut self.open
            && let Some(target) = open.panes.get(pane)
        {
            let id = target.id;
            open.resource_opens.cancel_previews(id, except);
            self.cancel_staged_previews(id, except, cx);
        }
    }

    fn open_preview(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let origin = PreviewOrigin::capture(open, pane, window, cx);
        let existing = open.panes[pane]
            .all_tabs
            .tabs()
            .iter()
            .find(|&&tab| self.tab_path(tab, cx).as_ref() == Some(path))
            .copied();
        if let Some(tab) = existing {
            if let Some(open) = self.open.as_mut() {
                let pane = &mut open.panes[pane];
                pane.all_tabs.activate(tab);
                pane.sync_markdown_active();
            }
            self.retarget_preview(origin, window, cx);
        } else if path.is_pdf() {
            let id = self.register_pdf(pane, path, cx)?;
            self.attach_pdf_in(pane, id, window, cx)?;
            self.finish_file_preview(pane, PaneTab::Pdf(id), origin, window, cx);
        } else if path.is_markdown() {
            if self.open_staged(pane, path, StagedIntent::Preview(origin), window, cx)? {
                return Ok(());
            }
            let model = self.model().cloned().ok_or(ShellError::NoWorkspace)?;
            let doc = model.update(cx, |model, _| model.session_mut().open_document(path))?;
            self.attach_editor_in(pane, doc, window, cx)?;
            self.finish_file_preview(pane, PaneTab::Document(doc), origin, window, cx);
        } else {
            self.open_resource_in_pane(
                pane,
                path,
                TabSlot::AfterActive,
                true,
                OpenSource::TreePreview(origin),
                None,
                window,
                cx,
            )?;
        }
        Ok(())
    }

    pub(super) fn finish_file_preview(
        &mut self,
        pane: usize,
        tab: PaneTab,
        origin: PreviewOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let target = &mut open.panes[pane];
        if target.all_tabs.contains(tab) {
            target.all_tabs.activate(tab);
            target.sync_markdown_active();
            self.retarget_preview(origin, window, cx);
            return;
        }
        let old = target.preview_tab.take();
        if old.is_none() || origin.tab != old {
            target.preview_from = origin.tab;
        }
        let before = old.or_else(|| {
            let active = target.all_tabs.active()?;
            let index = target
                .all_tabs
                .tabs()
                .iter()
                .position(|&item| item == active)?;
            target.all_tabs.tabs().get(index + 1).copied()
        });
        target.open_tab_before(tab, before);
        target.preview_tab = Some(tab);
        match old {
            Some(PaneTab::Document(doc)) => {
                // The model may have changed before its notification arrives.
                let dirty = open
                    .model
                    .read(cx)
                    .document(doc)
                    .is_some_and(|doc| doc.is_dirty());
                if !dirty {
                    self.remove_tab_from_pane(pane, doc, window, cx);
                    if origin.focus == PreviewFocus::Folder {
                        self.retarget(window, cx);
                    }
                    return;
                }
                target.preview_from = old;
            }
            Some(PaneTab::Pdf(id)) => {
                target.pdfs.remove(&id);
                target.pdf_events.remove(&id);
                target.close_pdf(id);
            }
            Some(PaneTab::Resource(id)) => {
                target.resources.remove(&id);
                target.resource_events.remove(&id);
                target.close_resource(id);
            }
            _ => {}
        }
        self.retarget_preview(origin, window, cx);
    }

    fn retarget_preview(
        &mut self,
        origin: PreviewOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if origin.focus == PreviewFocus::Folder {
            self.retarget(window, cx);
        } else {
            self.retarget_panels(cx);
        }
    }

    pub(super) fn keep_preview(&mut self, pane: usize, tab: PaneTab, cx: &mut Context<Self>) {
        if let Some(pane) = self.open.as_mut().and_then(|open| open.panes.get_mut(pane))
            && pane.preview_tab == Some(tab)
        {
            pane.preview_tab = None;
            pane.preview_from = None;
            self.note_location(cx);
            self.schedule_session_save(cx);
            cx.notify();
        }
    }

    pub(super) fn keep_edited_previews(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let mut kept = false;
        for pane in &mut open.panes {
            if pane.preview_tab == Some(PaneTab::Document(doc)) {
                pane.preview_tab = None;
                pane.preview_from = None;
                kept = true;
            }
        }
        if kept {
            self.note_location(cx);
            self.schedule_session_save(cx);
            cx.notify();
        }
    }

    pub(super) fn open_tree_file_in_split(
        &mut self,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.active_pane_index() else {
            return;
        };
        let Some(pane) = self.insert_pane(active, Side::Right, cx) else {
            self.report(crate::i18n::tr("shell.pane_limit"), cx);
            return;
        };
        if path.is_markdown() {
            match self.open_staged(pane, path, StagedIntent::Split, window, cx) {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    self.discard_pane(pane, cx);
                    self.report_cannot_open(path, &error, cx);
                    return;
                }
            }
        }
        let result = if path.is_markdown() || path.is_pdf() {
            self.open_in_pane(pane, path, TabSlot::AfterActive, window, cx)
        } else {
            self.open_resource_in_pane(
                pane,
                path,
                TabSlot::AfterActive,
                true,
                OpenSource::Split,
                None,
                window,
                cx,
            )
        };
        if let Err(error) = result {
            self.discard_pane(pane, cx);
            self.report_cannot_open(path, &error, cx);
        }
    }
}
