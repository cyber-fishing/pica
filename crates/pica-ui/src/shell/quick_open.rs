//! The workbench side of quick open: showing the palette, remembering which
//! files were opened last and handing focus back when it closes.

use gpui::{AppContext as _, Context, FocusHandle, Subscription, Window};
use pica_workspace::WorkspacePath;

use super::{WorkbenchView, app_state};
use crate::quick_open::{QuickOpen, QuickOpenEvent, recent_files};

/// How many opened files the workbench remembers for the palette.
const REMEMBERED: usize = 50;

/// The palette while it is open, and where focus returns when it closes.
struct Showing {
    view: gpui::Entity<QuickOpen>,
    previous_focus: Option<FocusHandle>,
    _events: Subscription,
}

/// Quick-open state of one workbench: the palette while it shows, and the
/// files opened lately (newest first), which the palette lists first.
#[derive(Default)]
pub(crate) struct QuickOpenHost {
    showing: Option<Showing>,
    recent: Vec<WorkspacePath>,
}

impl QuickOpenHost {
    /// The palette's view while it shows.
    pub(crate) fn view(&self) -> Option<&gpui::Entity<QuickOpen>> {
        self.showing.as_ref().map(|showing| &showing.view)
    }
}

impl WorkbenchView {
    /// The quick-open palette while it is showing.
    #[must_use]
    pub fn quick_open(&self) -> Option<&gpui::Entity<QuickOpen>> {
        self.quick_open.view()
    }

    /// Remembers `path` as the most recently opened file.
    pub(super) fn note_opened(&mut self, path: &WorkspacePath) {
        let recent = &mut self.quick_open.recent;
        recent.retain(|known| known != path);
        recent.insert(0, path.clone());
        recent.truncate(REMEMBERED);
    }

    /// Shows the quick-open palette, or closes it when it is already open.
    pub fn show_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette().is_some() {
            self.close_command_palette(window, cx);
        }
        if self.quick_open.showing.is_some() {
            self.close_quick_open(window, cx);
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let (lister, persisted) = {
            let session = open.model.read(cx).session();
            let persisted = recent_files(&app_state::recents(cx), session.root(), |relative| {
                session.resolve(relative).ok()
            });
            (session.file_lister(), persisted)
        };
        let mut recent = self.quick_open.recent.clone();
        recent.extend(persisted);
        let previous_focus = window.focused(cx);
        let tasks = open
            .model
            .read(cx)
            .task_center()
            .map(|tasks| tasks.downgrade());
        let view = cx.new(|cx| QuickOpen::with_tasks(lister, recent, tasks, window, cx));
        let events =
            cx.subscribe_in(
                &view,
                window,
                |this, _, event: &QuickOpenEvent, window, cx| {
                    this.close_quick_open(window, cx);
                    match event {
                        QuickOpenEvent::Open(path) => {
                            this.open_or_report_from(
                                path,
                                None,
                                super::resources::OpenSource::QuickOpen,
                                window,
                                cx,
                            );
                        }
                        QuickOpenEvent::SearchText(query) => {
                            if !super::desktop_plugins::WORKSPACE_TOOLS.enabled(cx) {
                                return;
                            }
                            this.show_panel(crate::sidebar::SidebarPanel::Search, window, cx);
                            if let Some(panel) = this.search() {
                                panel.read(cx).field().clone().update(cx, |field, cx| {
                                    field.set_text(query.clone(), window, cx)
                                });
                            }
                        }
                        QuickOpenEvent::Close => {}
                    }
                },
            );
        self.quick_open.showing = Some(Showing {
            view,
            previous_focus,
            _events: events,
        });
        cx.notify();
    }

    /// Closes the palette and gives focus back to what held it before.
    pub(crate) fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.quick_open.showing.take() else {
            return;
        };
        match state.previous_focus {
            Some(handle) => window.focus(&handle, cx),
            None => self.restore_focus(window, cx),
        }
        cx.notify();
    }
}
