//! Keyboard navigation of the tree while it has focus.

use gpui::{Context, Div, InteractiveElement, KeyBinding, ScrollStrategy, Window};

use super::FilesPanel;
use super::nav::{self, Nav};
use super::tree::TreeRow;
use crate::keymap::ShortcutPlatform;

/// The key context the Files panel's root sets.
pub(super) const KEY_CONTEXT: &str = "PicaFiles";

mod defs {
    gpui::actions!(
        pica_files,
        [
            SelectPrevious,
            SelectNext,
            CollapseOrParent,
            ExpandOrChild,
            OpenSelected,
            DeleteSelected,
        ]
    );
}
use defs::{
    CollapseOrParent, DeleteSelected, ExpandOrChild, OpenSelected, SelectNext, SelectPrevious,
};

/// The tree's bindings for one platform: delete is Cmd+Backspace on macOS and
/// Ctrl+Backspace elsewhere (#37).
pub(crate) fn bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    let delete = if platform == ShortcutPlatform::Mac {
        "cmd-backspace"
    } else {
        "ctrl-backspace"
    };
    vec![
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("left", CollapseOrParent, context),
        KeyBinding::new("right", ExpandOrChild, context),
        KeyBinding::new("enter", OpenSelected, context),
        KeyBinding::new(delete, DeleteSelected, context),
    ]
}

/// Attaches the navigation actions to the panel's root element.
pub(super) fn handle_keys(root: Div, cx: &mut Context<FilesPanel>) -> Div {
    root.on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.navigate(nav::up, true, cx)))
        .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.navigate(nav::down, true, cx)))
        .on_action(
            cx.listener(|this, _: &CollapseOrParent, _, cx| this.navigate(nav::left, false, cx)),
        )
        .on_action(
            cx.listener(|this, _: &ExpandOrChild, _, cx| this.navigate(nav::right, false, cx)),
        )
        .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_selected(cx)))
        .on_action(cx.listener(|this, _: &DeleteSelected, window, cx| {
            this.delete_selected(window, cx);
        }))
}

impl FilesPanel {
    /// The row index of the selected entry, if it is visible.
    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.tree
            .rows()
            .iter()
            .position(|row| &row.entry.path == selected)
    }

    /// Applies one navigation step to the current selection.
    fn navigate(
        &mut self,
        step: fn(&[TreeRow], Option<usize>) -> Nav,
        preview: bool,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        match step(self.tree.rows(), self.selected_index()) {
            Nav::Select(index) => {
                if let Some(path) = self
                    .tree
                    .rows()
                    .get(index)
                    .map(|row| row.entry.path.clone())
                {
                    self.select_path(&path);
                    if preview
                        && super::file_open_gesture(cx) == pica_settings::FileOpenGesture::Preview
                        && self
                            .selected_kind
                            .is_some_and(|kind| kind != pica_workspace::EntryKind::Directory)
                    {
                        cx.emit(super::FilesEvent::PreviewFile(path));
                    }
                    self.scroll_handle
                        .scroll_to_item(index, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
            Nav::Toggle(index) => {
                if let Some(path) = self
                    .tree
                    .rows()
                    .get(index)
                    .map(|row| row.entry.path.clone())
                {
                    self.tree.toggle(&path, self.model.read(cx).session());
                    cx.notify();
                }
            }
            Nav::Stay => {}
        }
    }

    /// Opens the selected file, or toggles the selected folder.
    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.selected_index() {
            self.activate_tree_row(index, cx);
        }
    }

    /// Starts the confirmed deletion of the selected entry.
    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.selected_index().and_then(|index| {
            self.tree
                .rows()
                .get(index)
                .map(|row| row.entry.path.clone())
        }) {
            self.start_delete(path, window, cx);
        }
    }
}
