//! Workbench hosting for the registered-action command palette.

use gpui::{AppContext as _, Context, Entity, FocusHandle, Subscription, Window};

use super::WorkbenchView;
use crate::action_registry::{
    self, ActionSurface, ActionTarget, DocumentKind, SHOW_COMMAND_PALETTE_ID,
};
use crate::command_palette::{CommandPalette, CommandPaletteEvent};

const REMEMBERED: usize = 50;

struct Showing {
    view: Entity<CommandPalette>,
    previous_focus: Option<FocusHandle>,
    origin: ActionTarget,
    _events: Subscription,
}

/// Palette visibility and session-local recent stable action IDs.
#[derive(Default)]
pub(crate) struct CommandPaletteHost {
    showing: Option<Showing>,
    recent: Vec<&'static str>,
}

impl CommandPaletteHost {
    pub(crate) fn view(&self) -> Option<&Entity<CommandPalette>> {
        self.showing.as_ref().map(|showing| &showing.view)
    }
}

impl WorkbenchView {
    /// The command palette while it is showing.
    #[must_use]
    pub fn command_palette(&self) -> Option<&Entity<CommandPalette>> {
        self.command_palette.view()
    }

    /// Shows the registered-action palette, or closes it when already open.
    pub fn show_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette.showing.is_some() {
            self.close_command_palette(window, cx);
            return;
        }
        if self.quick_open().is_some() {
            self.close_quick_open(window, cx);
        }
        let origin = self.current_action_target(cx);
        let actions = action_registry::registry()
            .visible_actions(ActionSurface::CommandPalette, &origin)
            .into_iter()
            .filter(|action| {
                let id = action.descriptor().id();
                id != SHOW_COMMAND_PALETTE_ID && crate::official_plugins::action_available(id, cx)
            })
            .collect();
        let previous_focus = window.focused(cx);
        let recent = self.command_palette.recent.clone();
        let view = cx.new(|cx| CommandPalette::new(actions, recent, window, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &CommandPaletteEvent, window, cx| match event {
                CommandPaletteEvent::Close => this.close_command_palette(window, cx),
                CommandPaletteEvent::Execute(id) => {
                    this.execute_palette_action(id, window, cx);
                }
            },
        );
        self.command_palette.showing = Some(Showing {
            view,
            previous_focus,
            origin,
            _events: events,
        });
        cx.notify();
    }

    /// Closes the palette and restores the exact pre-palette focus.
    pub(crate) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.command_palette.showing.take() else {
            return;
        };
        match state.previous_focus {
            Some(handle) => window.focus(&handle, cx),
            None => self.restore_focus(window, cx),
        }
        cx.notify();
    }

    /// Re-resolves after focus restoration. Document commands may not jump to
    /// another split/tab while the palette was open; no captured revision is
    /// ever reused as execution authority.
    fn execute_palette_action(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.command_palette.showing.take() else {
            return;
        };
        match state.previous_focus {
            Some(handle) => window.focus(&handle, cx),
            None => self.restore_focus(window, cx),
        }
        let current = self.current_action_target(cx);
        let registry = action_registry::registry();
        let Some(descriptor) = registry.descriptor(id) else {
            cx.notify();
            return;
        };
        if descriptor.target_requirement().document == DocumentKind::Markdown
            && !state.origin.same_resource(&current)
        {
            cx.notify();
            return;
        }
        if crate::official_plugins::action_available(id, cx)
            && let Some(action) = registry.resolve(id, ActionSurface::CommandPalette, &current)
            && action.enabled()
        {
            self.note_palette_action(id);
            action.execute(window, cx);
        }
        cx.notify();
    }

    fn note_palette_action(&mut self, id: &'static str) {
        let recent = &mut self.command_palette.recent;
        recent.retain(|known| *known != id);
        recent.insert(0, id);
        recent.truncate(REMEMBERED);
    }

    fn current_action_target(&self, cx: &gpui::App) -> ActionTarget {
        let tab = self
            .open
            .as_ref()
            .and_then(|open| open.active().all_tabs.active());
        self.action_target_for_tab(tab, cx)
    }
}
