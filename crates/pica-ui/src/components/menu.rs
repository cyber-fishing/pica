//! Right-click menus.

use std::rc::Rc;

use gpui::{App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};

use super::Icon;

type ItemHandler = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) enum Entry {
    Item {
        label: SharedString,
        icon: Option<Icon>,
        disabled: bool,
        checked: Option<bool>,
        handler: ItemHandler,
    },
    Separator,
}

/// The entries of a context menu, built fresh each time it opens.
#[derive(Default)]
pub struct Menu {
    pub(crate) entries: Vec<Entry>,
}

impl Menu {
    /// An empty menu.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an item that runs `handler` when chosen.
    #[must_use]
    pub fn item(
        self,
        label: impl Into<SharedString>,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.push(label.into(), None, false, None, handler)
    }

    /// Appends an item with a leading icon.
    #[must_use]
    pub fn item_with_icon(
        self,
        icon: Icon,
        label: impl Into<SharedString>,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.push(label.into(), Some(icon), false, None, handler)
    }

    /// Appends a toggle and exposes its current checked value in the menu.
    #[must_use]
    pub fn checked_item(
        self,
        label: impl Into<SharedString>,
        checked: bool,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.push(label.into(), None, false, Some(checked), handler)
    }

    /// Appends an item drawn greyed out that cannot be chosen.
    #[must_use]
    pub fn disabled_item(self, label: impl Into<SharedString>) -> Self {
        self.push(label.into(), None, true, None, |_, _| {})
    }

    /// Appends a divider between groups of items.
    #[must_use]
    pub fn separator(mut self) -> Self {
        self.entries.push(Entry::Separator);
        self
    }

    /// The labels of the items in order, without separators.
    #[must_use]
    pub fn labels(&self) -> Vec<SharedString> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item { label, .. } => Some(label.clone()),
                Entry::Separator => None,
            })
            .collect()
    }

    pub(crate) fn append_to(self, mut popup: PopupMenu) -> PopupMenu {
        for entry in self.entries {
            popup = match entry {
                Entry::Separator => popup.separator(),
                Entry::Item {
                    label,
                    icon,
                    disabled,
                    checked,
                    handler,
                } => {
                    let mut item = PopupMenuItem::new(label)
                        .disabled(disabled)
                        .on_click(move |_, window, cx| handler(window, cx));
                    if let Some(icon) = icon {
                        item = item.icon(icon.component());
                    }
                    if let Some(checked) = checked {
                        item = item.checked(checked);
                    }
                    popup.item(item)
                }
            };
        }
        popup
    }

    fn push(
        mut self,
        label: SharedString,
        icon: Option<Icon>,
        disabled: bool,
        checked: Option<bool>,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.entries.push(Entry::Item {
            label,
            icon,
            disabled,
            checked,
            handler: Rc::new(handler),
        });
        self
    }
}

/// Opens a [`Menu`] on right-click over an element.
pub trait ContextMenuExt:
    InteractiveElement + ParentElement + Styled + IntoElement + Sized + 'static
{
    /// Shows the menu `build` returns when the element is right-clicked.
    /// The builder runs on every open, so the menu always reflects the
    /// current state.
    fn with_context_menu(
        self,
        build: impl Fn(&mut Window, &mut App) -> Menu + 'static,
    ) -> impl IntoElement {
        self.context_menu(move |popup, window, cx| build(window, cx).append_to(popup))
    }
}

impl<E> ContextMenuExt for E where
    E: InteractiveElement + ParentElement + Styled + IntoElement + Sized + 'static
{
}
