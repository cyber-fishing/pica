//! Document identity, a return to its source, and its current save status.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use pica_workspace::{DocumentId, WorkspacePath};

use super::{DocumentSaveState, EditorPane, Open, PaneTab, WorkbenchView};
use crate::components::{Button, Icon, test_target};
use crate::i18n::tr;
use crate::sidebar::SidebarPanel;
use crate::theme::Theme;

#[derive(Clone, Copy)]
enum ReturnTo {
    Tab(PaneTab),
    Search,
    PreviousLocation,
}

impl ReturnTo {
    fn label(self) -> &'static str {
        match self {
            Self::Tab(PaneTab::Folders) => "workbench.return_to_folder",
            Self::Tab(PaneTab::Document(_)) => "workbench.return_to_note",
            Self::Tab(_) | Self::PreviousLocation => "menu.go_back",
            Self::Search => "workbench.return_to_results",
        }
    }
}

impl WorkbenchView {
    pub(super) fn document_location(
        &self,
        open: &Open,
        pane_index: usize,
        tab: Option<PaneTab>,
        path: &WorkspacePath,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let pane = &open.panes[pane_index];
        let pane_id = pane.id;
        let owner = cx.weak_entity();
        let compact = open
            .pane_resize
            .read(cx)
            .sizes()
            .get(pane_index)
            .map_or(open.panes.len() > 1, |width| *width < px(440.0));
        let back = self
            .return_destination(open, pane, tab, path, cx)
            .map(|destination| {
                let label = tr(destination.label());
                let button = Button::new(("document-return", pane_index))
                    .icon(Icon::ChevronLeft)
                    .ghost()
                    .inline_icon()
                    .tooltip(label.clone())
                    .accessibility_label(label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.return_from_document(pane_id, tab, destination, window, cx);
                    }));
                if compact {
                    button
                } else {
                    button.label(label).small()
                }
            });
        let save = match tab {
            Some(PaneTab::Document(doc)) => {
                Some(self.document_save_indicator(open, pane_index, doc, compact, theme, cx))
            }
            _ => None,
        };
        div()
            .id(("pane-file-location", pane_index))
            .debug_selector(move || format!("pane-file-location-{pane_index}"))
            .flex()
            .flex_none()
            .min_w_0()
            .items_center()
            .gap(px(theme.shell.space_xs))
            .px(px(theme.shell.space_sm))
            .bg(theme.editor_background)
            .text_color(theme.shell.text)
            .text_size(px(theme.shell.ui_font_size_small))
            .children(back)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(crate::folders::workspace_location(
                        open.model.read(cx).session().root(),
                        Some(path),
                        compact,
                        move |directory, window, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                if let Some(open) = &mut this.open
                                    && let Some(index) = open.pane_index(pane_id)
                                {
                                    open.active_pane = index;
                                    this.browse_folder(directory, window, cx);
                                }
                            });
                        },
                    )),
            )
            .children(save)
    }

    fn return_destination(
        &self,
        open: &Open,
        pane: &EditorPane,
        tab: Option<PaneTab>,
        path: &WorkspacePath,
        cx: &gpui::App,
    ) -> Option<ReturnTo> {
        if tab.is_some()
            && pane.preview_tab == tab
            && let Some(origin) = pane.preview_from.filter(|tab| pane.all_tabs.contains(*tab))
        {
            return Some(ReturnTo::Tab(origin));
        }
        if SidebarPanel::Search.available(cx)
            && pane.search_return.as_ref() == Some(path)
            && open.search.read(cx).selected_path() == Some(path)
        {
            return Some(ReturnTo::Search);
        }
        if pane.all_tabs.contains(PaneTab::Folders)
            && open.folders.read(cx).selected_path() == Some(path)
        {
            return Some(ReturnTo::Tab(PaneTab::Folders));
        }
        (open.active().id == pane.id && self.nav.history.has_previous())
            .then_some(ReturnTo::PreviousLocation)
    }

    fn return_from_document(
        &mut self,
        pane_id: u64,
        tab: Option<PaneTab>,
        destination: ReturnTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else { return };
        let Some(index) = open.pane_index(pane_id) else {
            return;
        };
        if open.panes[index].all_tabs.active() != tab {
            return;
        }
        match destination {
            ReturnTo::Tab(origin) if open.panes[index].all_tabs.contains(origin) => {
                self.cancel_tree_previews(index, None, cx);
                self.activate_pane_tab(index, origin, window, cx);
            }
            ReturnTo::Search => {
                self.focus_pane(index, window, cx);
                self.show_panel(SidebarPanel::Search, window, cx);
            }
            ReturnTo::PreviousLocation if open.active_pane == index => self.go_back(window, cx),
            _ => {}
        }
    }

    fn document_save_indicator(
        &self,
        open: &Open,
        pane_index: usize,
        doc: DocumentId,
        compact: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = self.document_save_state(doc, cx);
        let shell = theme.shell;
        let pane_id = open.panes[pane_index].id;
        let group = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(shell.space_xs));
        if let Some(state @ (DocumentSaveState::Failed | DocumentSaveState::Conflict)) = state {
            let (summary, action, color, icon) = if state == DocumentSaveState::Failed {
                (
                    "save_state.failed",
                    "save_state.retry_save",
                    shell.danger,
                    Icon::Error,
                )
            } else {
                (
                    "save_state.conflict",
                    "save_state.compare_versions",
                    shell.warning,
                    Icon::Warning,
                )
            };
            let label = tr(action);
            let button = Button::new(("document-save-action", pane_index))
                .icon(icon)
                .ghost()
                .small()
                .label(label.clone())
                .tooltip(tr(summary))
                .accessibility_label(format!("{} {}", tr(summary), label))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let current = this.open.as_ref().and_then(|open| {
                        open.pane_index(pane_id)
                            .and_then(|index| open.panes[index].all_tabs.active())
                    });
                    if current != Some(PaneTab::Document(doc)) {
                        return;
                    }
                    match this.document_save_state(doc, cx) {
                        Some(DocumentSaveState::Failed) => this.save_in_background(doc, cx),
                        Some(DocumentSaveState::Conflict) => this.compare_conflict(doc, window, cx),
                        _ => {}
                    }
                }));
            return group
                .children((!compact).then(|| div().text_color(color).child(tr(summary))))
                .child(button);
        }
        let dirty = open
            .model
            .read(cx)
            .document(doc)
            .is_some_and(|doc| doc.is_dirty());
        let label = tr(if state == Some(DocumentSaveState::Saving) {
            "save_state.saving"
        } else if dirty {
            "save_state.unsaved"
        } else {
            "save_state.saved"
        });
        group.child(test_target(
            div()
                .id(("document-save-status", pane_index))
                .aria_label(label.clone())
                .text_color(shell.text_muted)
                .whitespace_nowrap()
                .child(label),
        ))
    }
}
