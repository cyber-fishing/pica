//! The bundled site publishing plugin and its workbench lifetime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{App, Context, Div, InteractiveElement as _, WeakFocusHandle, Window};

use super::PublishSite;
use crate::action_registry::{
    ANY_TARGET, ActionDescriptor, ActionFactory, MARKDOWN_TARGET, SITE_PUBLISH_GITHUB_DOCS_ID,
    SITE_PUBLISH_ID, SITE_TOGGLE_VISIBILITY_ID, UnavailablePolicy,
};
use crate::components::{self, Icon};
use crate::github::PublishDocsSite;
use crate::official_plugins::{Contribution, OfficialPlugin};
use crate::shell::WorkbenchView;
use crate::sidebar::SidebarPanel;
use crate::site_visibility::ToggleSiteVisibility;
use crate::task_center::{Scope, TaskKind};

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "site_publishing",
    title_key: "settings.plugin_site_publishing",
    description_key: "settings.plugin_site_publishing_description",
    category: crate::official_plugins::PluginCategory::Publishing,
    use_hint_key: "settings.plugin_site_publishing_use",
    contributions: &[
        Contribution::Command(SITE_PUBLISH),
        Contribution::Panel(SidebarPanel::Publish),
        Contribution::Command(SITE_PUBLISH_GITHUB_DOCS),
        Contribution::Command(SITE_TOGGLE_VISIBILITY),
        Contribution::WorkbenchActions(actions),
        Contribution::WorkbenchActivation(activation_changed),
    ],
};

fn actions(root: Div, cx: &mut Context<WorkbenchView>) -> Div {
    root.on_action(cx.listener(|view, _: &PublishSite, window, cx| view.publish_site(window, cx)))
        .on_action(cx.listener(|view, _: &PublishDocsSite, window, cx| {
            view.publish_github_docs(window, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleSiteVisibility, window, cx| {
            view.toggle_active_site_visibility(window, cx);
        }))
}

fn activation_changed(
    view: &mut WorkbenchView,
    enabled: bool,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) {
    if !enabled {
        view.retire_site_session(window, cx);
        if let Some(open) = &mut view.open
            && open.panel == SidebarPanel::Publish
        {
            open.panel = SidebarPanel::Files;
        }
    }
    if let Some(open) = &view.open {
        open.files
            .update(cx, |files, cx| files.refresh_site_marks(cx));
        open.publish.update(cx, |panel, _| {
            panel.set_site_session(view.site_session.clone())
        });
        open.git.update(cx, |git, cx| git.refresh(cx));
    }
    view.settings
        .update(cx, |settings, cx| settings.refresh_publish_record(cx));
    view.sync_panel_visibility(cx);
    cx.notify();
}

/// A lifetime shared by the open workspace's site dialogs and asynchronous
/// continuations. Re-enabling the plugin creates a fresh lifetime.
#[derive(Clone, Default)]
pub(crate) struct SiteSession(Rc<SessionState>);

#[derive(Default)]
struct SessionState {
    retired: Cell<bool>,
    dialogs: RefCell<Vec<SiteDialog>>,
}

struct SiteDialog {
    focus: WeakFocusHandle,
    cleanup: Box<dyn FnOnce(&mut App)>,
}

impl SiteSession {
    pub(crate) fn active(&self) -> bool {
        !self.0.retired.get()
    }

    /// Call after opening a site-owned dialog. Its root already owns focus.
    pub(crate) fn track_dialog(
        &self,
        window: &Window,
        cx: &App,
        cleanup: impl FnOnce(&mut App) + 'static,
    ) {
        if let Some(focus) = window.focused(cx) {
            let mut dialogs = self.0.dialogs.borrow_mut();
            dialogs.retain(|dialog| dialog.focus.upgrade().is_some());
            dialogs.push(SiteDialog {
                focus: focus.downgrade(),
                cleanup: Box::new(cleanup),
            });
        }
    }

    pub(crate) fn retire(&self, window: &mut Window, cx: &mut App) {
        self.0.retired.set(true);
        for dialog in self.0.dialogs.take().into_iter().rev() {
            (dialog.cleanup)(cx);
            if dialog
                .focus
                .upgrade()
                .is_some_and(|focus| focus.contains_focused(window, cx))
            {
                components::close_dialog(window, cx);
            }
        }
    }
}

impl WorkbenchView {
    pub(in crate::shell) fn retire_site_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = std::mem::take(&mut self.site_session);
        if let Some(open) = &self.open {
            let center = open.status.read(cx).tasks().clone();
            center.update(cx, |center, cx| {
                center.retire_scope(TaskKind::SiteExport, Scope::Workspace, cx);
                center.retire_scope(TaskKind::Publish, Scope::Workspace, cx);
            });
        }
        session.retire(window, cx);
    }
}
const SITE_PUBLISH: ActionDescriptor = ActionDescriptor {
    id: SITE_PUBLISH_ID,
    title_key: "site_publish.title",
    accessibility_key: "site_publish.title",
    icon: Icon::Export,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<PublishSite>(),
};

const SITE_PUBLISH_GITHUB_DOCS: ActionDescriptor = ActionDescriptor {
    id: SITE_PUBLISH_GITHUB_DOCS_ID,
    title_key: "github.publish_docs",
    accessibility_key: "github.publish_docs",
    icon: Icon::Export,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<PublishDocsSite>(),
};

const SITE_TOGGLE_VISIBILITY: ActionDescriptor = ActionDescriptor {
    id: SITE_TOGGLE_VISIBILITY_ID,
    title_key: "site_visibility.toggle",
    accessibility_key: "site_visibility.toggle",
    icon: Icon::EyeOff,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ToggleSiteVisibility>(),
};
