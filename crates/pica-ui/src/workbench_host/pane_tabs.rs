//! Per-pane PDF and Resource viewer tab management and cross-pane focus cycling (#549).

use std::path::PathBuf;

use pica_workspace::WorkspacePath;
use rune::Tx;

use super::{ActiveSurface, WindowSubsystems};
use crate::dock::PaneSlotId;
use crate::pdf_viewer::PdfTabState;
use crate::resource_viewer::ResourceTabState;
use crate::state::WorkbenchState;

impl WindowSubsystems {
    /// Returns PDF viewer state for `(slot, path)`, if open in that pane.
    #[must_use]
    pub(crate) fn pdf_tab(&self, slot: PaneSlotId, path: &WorkspacePath) -> Option<&PdfTabState> {
        self.pdf_tabs.get(&(slot, path.clone()))
    }

    /// Returns mutable PDF viewer state for `(slot, path)`, if open in that pane.
    #[must_use]
    pub(crate) fn pdf_tab_mut(
        &mut self,
        slot: PaneSlotId,
        path: &WorkspacePath,
    ) -> Option<&mut PdfTabState> {
        self.pdf_tabs.get_mut(&(slot, path.clone()))
    }

    /// Returns mutable PDF viewer state for the focused pane's active PDF tab, if any.
    #[must_use]
    pub(crate) fn active_pdf_tab_mut(&mut self) -> Option<&mut PdfTabState> {
        let path = match &self.active_surface {
            ActiveSurface::Pdf(path) => path.clone(),
            _ => return None,
        };
        let slot = self.dock.active_pane;
        self.pdf_tabs.get_mut(&(slot, path))
    }

    /// Opens or reuses a per-pane PDF viewer in `slot`, sharing the immutable parsed
    /// [`pica_pdf::PdfDocument`] when another pane already loaded `path`.
    pub(crate) fn open_pdf_in_slot(
        &mut self,
        slot: PaneSlotId,
        root: PathBuf,
        path: WorkspacePath,
        budget: &crate::rich_islands::RichIslandMemoryBudget,
    ) -> &mut PdfTabState {
        let key = (slot, path.clone());
        if !self.pdf_tabs.contains_key(&key) {
            let waker = self.waker.clone();
            let existing_source = self
                .pdf_tabs
                .iter()
                .find(|((_, p), pdf)| p == &path && pdf.document().is_some())
                .map(|(_, pdf)| pdf);
            let tab = if let Some(source) = existing_source {
                PdfTabState::fork_for_pane(source, Some(slot.key()), waker, Some(budget))
            } else {
                let mut tab = PdfTabState::open(root, path, waker);
                tab.set_pane_key(Some(slot.key()));
                tab.attach_memory_budget(budget);
                tab
            };
            self.pdf_tabs.insert(key.clone(), tab);
        } else if let Some(tab) = self.pdf_tabs.get_mut(&key) {
            tab.set_pane_key(Some(slot.key()));
        }
        self.pdf_tabs
            .get_mut(&key)
            .unwrap_or_else(|| unreachable!("pdf tab just inserted"))
    }

    /// Creates an independent split-pane PDF viewer in `to_slot` forked from `from_slot`'s
    /// parsed document, page, and zoom while keeping viewport/scroll/Find/cache per-pane.
    pub(crate) fn split_pdf_to_slot(
        &mut self,
        from_slot: PaneSlotId,
        to_slot: PaneSlotId,
        root: PathBuf,
        path: WorkspacePath,
        budget: &crate::rich_islands::RichIslandMemoryBudget,
    ) {
        let waker = self.waker.clone();
        let tab = if let Some(source) = self.pdf_tabs.get(&(from_slot, path.clone())) {
            PdfTabState::fork_for_pane(source, Some(to_slot.key()), waker, Some(budget))
        } else {
            let mut tab = PdfTabState::open(root, path.clone(), waker);
            tab.set_pane_key(Some(to_slot.key()));
            tab.attach_memory_budget(budget);
            tab
        };
        self.pdf_tabs.insert((to_slot, path), tab);
    }

    /// Moves a PDF viewer tab's per-pane state from `from_slot` to `to_slot`, updating
    /// its Rune element key prefix.
    pub(crate) fn move_pdf_tab(
        &mut self,
        from_slot: PaneSlotId,
        to_slot: PaneSlotId,
        path: &WorkspacePath,
    ) {
        if from_slot == to_slot {
            return;
        }
        if let Some(mut pdf) = self.pdf_tabs.remove(&(from_slot, path.clone())) {
            let dest_key = (to_slot, path.clone());
            self.pdf_tabs.entry(dest_key).or_insert_with(|| {
                pdf.set_pane_key(Some(to_slot.key()));
                pdf
            });
        }
    }

    /// Removes the PDF viewer state belonging exclusively to `(slot, path)`.
    pub(crate) fn remove_pdf_tab(&mut self, slot: PaneSlotId, path: &WorkspacePath) {
        self.pdf_tabs.remove(&(slot, path.clone()));
    }

    /// Removes all PDF viewer states owned by a closed split pane `slot`.
    pub(crate) fn remove_pdf_slot(&mut self, slot: PaneSlotId) {
        self.pdf_tabs.retain(|(s, _), _| *s != slot);
    }

    /// Returns the resource tab owned by `(slot, path)`, if open.
    #[must_use]
    pub(crate) fn resource_tab(
        &self,
        slot: PaneSlotId,
        path: &WorkspacePath,
    ) -> Option<&ResourceTabState> {
        self.resource_tabs.get(&(slot, path.clone()))
    }

    /// Mutable reference to the resource tab owned by `(slot, path)`.
    pub(crate) fn resource_tab_mut(
        &mut self,
        slot: PaneSlotId,
        path: &WorkspacePath,
    ) -> Option<&mut ResourceTabState> {
        self.resource_tabs.get_mut(&(slot, path.clone()))
    }

    /// Moves a resource tab's per-pane state from `from_slot` to `to_slot` (#549).
    pub(crate) fn move_resource_tab(
        &mut self,
        from_slot: PaneSlotId,
        to_slot: PaneSlotId,
        path: &WorkspacePath,
    ) {
        if from_slot == to_slot {
            return;
        }
        if let Some(mut res) = self.resource_tabs.remove(&(from_slot, path.clone())) {
            let dest = (to_slot, path.clone());
            self.resource_tabs.entry(dest).or_insert_with(|| {
                res.set_pane_key(Some(to_slot.key()));
                res
            });
        }
    }

    /// Opens an independent split-pane resource viewer in `to_slot` for `path` (#549).
    pub(crate) fn split_resource_to_slot(
        &mut self,
        to_slot: PaneSlotId,
        root: PathBuf,
        config: pica_workspace::WorkspaceConfig,
        path: WorkspacePath,
        media_preview_enabled: bool,
    ) {
        let waker = self.waker.clone();
        let mut tab = ResourceTabState::open_with_waker(
            root,
            config,
            path.clone(),
            media_preview_enabled,
            true,
            waker,
        );
        tab.set_pane_key(Some(to_slot.key()));
        self.resource_tabs.insert((to_slot, path), tab);
    }

    /// Removes the resource viewer state belonging exclusively to `(slot, path)`.
    pub(crate) fn remove_resource_tab(&mut self, slot: PaneSlotId, path: &WorkspacePath) {
        self.resource_tabs.remove(&(slot, path.clone()));
    }

    /// Removes all resource viewer states owned by a closed split pane `slot`.
    pub(crate) fn remove_resource_slot(&mut self, slot: PaneSlotId) {
        self.resource_tabs.retain(|(s, _), _| *s != slot);
    }
}

/// Cycles focus to the next split pane and focuses its active surface (Editor, PDF, Resource,
/// or FolderBrowser) using its permanent slot-scoped Rune key (#549).
pub(super) fn focus_next_pane(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let focus_key = state
        .with_window_ctx(window_key, |ctx| {
            let next = ctx.window.sub.dock.next_pane()?;
            if !ctx
                .window
                .focus_dock_slot(ctx.workspace, &mut ctx.app.save_flow, next, tx)
            {
                return None;
            }
            match &ctx.window.sub.active_surface {
                ActiveSurface::Document => Some(ctx.window.active_editor_key()),
                ActiveSurface::Pdf(path) => ctx
                    .window
                    .sub
                    .pdf_tab(next, path)
                    .map(PdfTabState::root_key),
                ActiveSurface::Resource(_) => Some(format!(
                    "{}{}",
                    ctx.window.pane_key_prefix(Some(next)),
                    crate::resource_viewer::RESOURCE_VIEWER_KEY
                )),
                ActiveSurface::FolderBrowser => Some(crate::folders::FOLDER_BROWSER_KEY.to_owned()),
                _ => None,
            }
        })
        .flatten();
    if let Some(key) = focus_key {
        tx.focus(key, false);
    }
}
