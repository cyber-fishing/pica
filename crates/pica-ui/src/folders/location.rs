//! The ancestor navigation shared by file tabs and the directory browser.

use std::path::Path;

use gpui::{App, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use pica_workspace::WorkspacePath;

use crate::components::{Button, Icon, Menu, icon_button};
use crate::i18n::tr;

pub(crate) fn workspace_name(root: &Path) -> SharedString {
    root.file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy()
        .into_owned()
        .into()
}

pub(crate) fn workspace_location(
    root: &Path,
    location: Option<&WorkspacePath>,
    compact: bool,
    navigate: impl Fn(Option<WorkspacePath>, &mut Window, &mut App) + Clone + 'static,
) -> gpui::Div {
    let row = div().flex().min_w_0().items_center().gap_1();
    let workspace = workspace_name(root);
    let Some(location) = location else {
        return row.child(current(workspace));
    };
    let separator = || {
        div()
            .flex_none()
            .child(Icon::ChevronRight.element().size(10.0))
    };
    let mut directories = Vec::new();
    let mut ancestor = location.parent();
    while let Some(directory) = ancestor {
        ancestor = directory.parent();
        directories.push(directory);
    }
    let parent = directories.first().cloned();
    let show_root = !compact || parent.is_none();
    let go_to_root = navigate.clone();
    let mut row = if show_root {
        row.child(
            div().flex().min_w(px(32.0)).max_w(px(118.0)).child(
                ancestor_action(
                    "workspace-location-root",
                    workspace.clone(),
                    root.display().to_string(),
                )
                .on_click(move |_, window, cx| go_to_root(None, window, cx)),
            ),
        )
        .child(separator())
    } else {
        row
    };
    if directories.len() > 1 || !show_root {
        let go_to_ancestor = navigate.clone();
        row = row
            .child(
                icon_button(
                    "workspace-location-more",
                    Icon::Ellipsis,
                    tr("folders.ancestors"),
                )
                .inline_icon()
                .dropdown_menu(move |_, _| {
                    let mut menu = Menu::new();
                    if !show_root {
                        let go_to_root = go_to_ancestor.clone();
                        menu = menu.item(workspace.clone(), move |window, cx| {
                            go_to_root(None, window, cx);
                        });
                    }
                    for directory in directories.iter().skip(1).rev() {
                        let directory = directory.clone();
                        let label = directory.as_str().to_owned();
                        let navigate = go_to_ancestor.clone();
                        menu = menu.item(label, move |window, cx| {
                            navigate(Some(directory.clone()), window, cx);
                        });
                    }
                    menu
                }),
            )
            .child(separator());
    }
    if let Some(parent) = parent {
        let name = parent.file_name().to_owned();
        let tooltip = parent.as_str().to_owned();
        row = row
            .child(
                div().flex().min_w(px(32.0)).max_w(px(118.0)).child(
                    ancestor_action("workspace-location-parent", name, tooltip)
                        .on_click(move |_, window, cx| navigate(Some(parent.clone()), window, cx)),
                ),
            )
            .child(separator());
    }
    row.child(current(location.file_name().to_owned().into()))
}

fn ancestor_action(id: &'static str, name: impl Into<SharedString>, tooltip: String) -> Button {
    let name = name.into();
    Button::new(id)
        .label(name.clone())
        .ghost()
        .small()
        .flex_fill()
        .tooltip(tooltip)
        .accessibility_label(name)
}

fn current(title: SharedString) -> impl IntoElement {
    div()
        .min_w_0()
        .truncate()
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(title)
}
