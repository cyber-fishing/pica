//! The workbench side of the export panel: opening it for the active tab,
//! keeping its target in step with the tabs and handing focus back on close.

mod plugin;

pub(crate) use plugin::PLUGIN;

use std::sync::Arc;
use std::time::Duration;

use gpui::{AppContext as _, Context, Entity, FocusHandle, Focusable as _, Subscription, Window};
use pica_export::{BundledEnvironment, ExportEnvironment};
use pica_workspace::WorkspacePath;

use super::{PaneTab, WorkbenchView};
use crate::action_registry::{self, ActionSurface, ActionTarget, EXPORT_DOCUMENT_ID};
use crate::export::{ExportEvent, ExportPanel, ExportTarget, TargetState, Unavailable};

/// How long quitting waits for an export's converter processes to stop.
const QUIT_WAIT: Duration = Duration::from_secs(3);

/// The panel while it is open, and where focus returns when it closes.
struct Showing {
    view: Entity<ExportPanel>,
    previous_focus: Option<FocusHandle>,
    _events: Subscription,
}

/// Export state of one workbench: the machine it exports on and the panel.
pub(crate) struct ExportHost {
    environment: Arc<dyn ExportEnvironment>,
    showing: Option<Showing>,
    background: Option<Showing>,
}

impl Default for ExportHost {
    fn default() -> Self {
        Self {
            environment: Arc::new(BundledEnvironment::installed()),
            showing: None,
            background: None,
        }
    }
}

impl ExportHost {
    /// The machine exports run on.
    pub(crate) fn environment(&self) -> Arc<dyn ExportEnvironment> {
        self.environment.clone()
    }

    /// The panel's view while it shows.
    pub(crate) fn view(&self) -> Option<&Entity<ExportPanel>> {
        self.showing.as_ref().map(|showing| &showing.view)
    }
}

impl WorkbenchView {
    /// The export panel while it is showing.
    #[must_use]
    pub fn export_panel(&self) -> Option<&Entity<ExportPanel>> {
        self.export.view()
    }

    /// Replaces the machine exports run on (runtime check and processes).
    /// Takes effect the next time the panel opens.
    pub fn set_export_environment(&mut self, environment: Arc<dyn ExportEnvironment>) {
        self.export.environment = environment;
    }

    /// Opens the export panel for the active tab, or focuses it when it is
    /// already open. A tab that cannot be exported still opens it, with the
    /// reason.
    pub fn show_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        if let Some(showing) = &self.export.showing {
            let handle = showing.view.focus_handle(cx);
            window.focus(&handle, cx);
            return;
        }
        if self.export.background.as_ref().is_some_and(|state| {
            let panel = state.view.read(cx);
            panel.is_retired() && panel.is_running()
        }) {
            return;
        }
        let target = self.export_target(cx);
        let environment = self.export.environment.clone();
        let previous_focus = window.focused(cx);
        let view = match self.export.background.take() {
            Some(showing) if showing.view.read(cx).is_running() => {
                showing
                    .view
                    .update(cx, |panel, cx| panel.set_target(target, cx));
                showing.view
            }
            _ => cx.new(|cx| ExportPanel::new(environment, target, window, cx)),
        };
        let events = cx.subscribe_in(
            &view,
            window,
            |this, source, event: &ExportEvent, window, cx| match event {
                ExportEvent::Finished => {
                    if this
                        .export
                        .background
                        .as_ref()
                        .is_some_and(|state| &state.view == source)
                    {
                        this.export.background = None;
                    }
                }
                ExportEvent::Close => this.close_export(window, cx),
                ExportEvent::OpenSettings => {
                    this.close_export(window, cx);
                    this.open_settings(window, cx);
                    this.settings.update(cx, |settings, cx| {
                        settings.select_section(crate::settings::SettingsSection::Export, cx);
                    });
                }
            },
        );
        let handle = view.focus_handle(cx);
        window.focus(&handle, cx);
        self.export.showing = Some(Showing {
            view,
            previous_focus,
            _events: events,
        });
        cx.notify();
    }

    /// Dispatches the shared export action after activating the exact tab a
    /// targeted button or context menu names. This ordering matters because an
    /// open panel follows the active tab on the next render.
    pub(super) fn export_pane_tab(
        &mut self,
        pane: usize,
        tab: PaneTab,
        surface: ActionSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if PLUGIN.enabled(cx) && matches!(tab, PaneTab::Document(_)) {
            self.activate_pane_tab(pane, tab, window, cx);
            self.dispatch_export(surface, window, cx);
        }
    }

    /// Exports the current tab of `pane`, including the panel's explanatory
    /// unavailable state for PDF, settings and empty panes.
    pub(super) fn export_pane(&mut self, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        self.focus_pane(pane, window, cx);
        self.dispatch_export(ActionSurface::Menu, window, cx);
    }

    /// Opens the exact Markdown file through the ordinary workspace document
    /// path, then runs the same command as the menu, shortcut and tab entries.
    pub(crate) fn export_workspace_file(
        &mut self,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        match self.open_file(path, None, window, cx) {
            Ok(_) => {
                self.note_opened(path);
                self.dispatch_export(ActionSurface::ContextMenu, window, cx);
            }
            Err(error) => self.report_cannot_open(path, &error, cx),
        }
    }

    /// Resolves the exact tab for registry presentation without reading export
    /// text. The revision describes the current target; starting export still
    /// captures its own immutable snapshot.
    pub(super) fn action_target_for_tab(
        &self,
        tab: Option<PaneTab>,
        cx: &gpui::App,
    ) -> ActionTarget {
        let Some(open) = &self.open else {
            return if self.settings_standalone {
                ActionTarget::Settings
            } else {
                ActionTarget::NoDocument
            };
        };
        match tab {
            Some(PaneTab::Document(document)) => {
                let model = open.model.read(cx);
                let Some(session) = model.document(document) else {
                    return ActionTarget::NoDocument;
                };
                let revision = session.revision();
                if model
                    .session()
                    .document_path(document)
                    .is_some_and(|path| path.is_markdown())
                {
                    ActionTarget::OpenMarkdown { document, revision }
                } else {
                    ActionTarget::SourceText { document, revision }
                }
            }
            Some(PaneTab::Pdf(_)) => ActionTarget::Pdf,
            Some(PaneTab::Resource(id)) => open
                .resource_path(id, cx)
                .map(ActionTarget::Resource)
                .unwrap_or(ActionTarget::NoDocument),
            Some(PaneTab::Settings) => ActionTarget::Settings,
            Some(PaneTab::Review | PaneTab::Folders | PaneTab::Problems) | None => {
                ActionTarget::NoDocument
            }
        }
    }

    fn dispatch_export(&self, surface: ActionSurface, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self
            .open
            .as_ref()
            .and_then(|open| open.active().all_tabs.active());
        let target = self.action_target_for_tab(tab, cx);
        if let Some(action) =
            action_registry::registry().resolve_active(EXPORT_DOCUMENT_ID, surface, &target, cx)
        {
            action.execute(window, cx);
        }
    }

    /// Closes the form and gives focus back while a submitted job continues.
    pub(crate) fn close_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.export.showing.take() else {
            return;
        };
        let previous_focus = state.previous_focus.clone();
        if state.view.read(cx).is_running() {
            self.export.background = Some(state);
        }
        match previous_focus {
            Some(handle) => window.focus(&handle, cx),
            None => self.restore_focus(window, cx),
        }
        cx.notify();
    }

    /// Stops new work and leaves a cancelling task attached to its task center.
    fn deactivate_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self
            .export
            .view()
            .or_else(|| self.export.background.as_ref().map(|state| &state.view))
        {
            panel.update(cx, ExportPanel::retire);
        }
        self.close_export(window, cx);
    }

    /// Cancels the running export, if any, and waits briefly until its
    /// converters have stopped and its temporary file is gone. For quitting.
    pub(crate) fn stop_exports(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self
            .export
            .view()
            .or_else(|| self.export.background.as_ref().map(|state| &state.view))
        {
            panel.update(cx, |panel, _| panel.cancel_and_wait(QUIT_WAIT));
        }
    }

    /// What an export would read right now: the active Markdown document, or
    /// why there is none.
    fn export_target(&self, cx: &gpui::App) -> TargetState {
        let Some(open) = &self.open else {
            return Err(if self.settings_standalone {
                Unavailable::Settings
            } else {
                Unavailable::NoDocument
            });
        };
        match open.active().all_tabs.active() {
            Some(PaneTab::Document(doc)) => {
                let model = open.model.clone();
                let path = model.read(cx).session().document_path(doc).cloned();
                let Some(path) = path else {
                    return Err(Unavailable::NoDocument);
                };
                if !path.is_markdown() {
                    return Err(Unavailable::Resource);
                }
                let source = model.read(cx).session().absolute(&path);
                let tasks = open.status.read(cx).tasks().downgrade();
                Ok(ExportTarget {
                    model,
                    tasks,
                    doc,
                    source,
                })
            }
            Some(PaneTab::Pdf(_)) => Err(Unavailable::Pdf),
            Some(PaneTab::Resource(_)) => Err(Unavailable::Resource),
            Some(PaneTab::Settings) => Err(Unavailable::Settings),
            Some(PaneTab::Review | PaneTab::Folders | PaneTab::Problems) | None => {
                Err(Unavailable::NoDocument)
            }
        }
    }

    /// Points an open panel at the active tab. Called on every render; a
    /// panel whose target did not change does nothing.
    pub(super) fn sync_export_target(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.export.view().cloned() else {
            return;
        };
        let target = self.export_target(cx);
        view.update(cx, |panel, cx| panel.set_target(target, cx));
    }
}
