//! Contextual commands live outside the document and share menu dispatch.
use pica_workbench::actions::WORKSPACE_SEARCH_ID;
use rune::{El, col, row, text};

use crate::i18n::tr;
use crate::menus::MenuCommand;
use crate::state::{WinKey, WindowView, WorkbenchRead, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;
use crate::workbench_host::{dispatch_menu_command, selection_query};

pub(super) fn view(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> Option<El> {
    let id = state.active_document()?;
    let (doc, pane) = state.document_and_pane(id)?;
    if !state.document_path(id)?.is_markdown() || pane.selections().primary().is_empty() {
        return None;
    }
    let wk = WinKey::new(window_key);
    let workspace = host.is_workspace_session(window_key);
    let editable = !pane.projection().is_read_only();
    let action = |key: &'static str, title: &str, cmd: MenuCommand, hint: Option<String>| {
        let title = tr(title);
        let help = hint.map_or_else(|| title.clone(), |shortcut| format!("{title} ({shortcut})"));
        button_base(key, title.clone(), theme)
            .help(help)
            .preserve_focus_on_press(true)
            .items_center()
            .min_h(26.0)
            .px(7.0)
            .radius(5.0)
            .hover(theme.hover)
            .child(
                text(title)
                    .font(theme.caption_strong)
                    .color(theme.ink)
                    .a11y_hidden(),
            )
            .on_press(wk.on_tx(move |s, k, tx| dispatch_menu_command(s, k, cmd.clone(), tx)))
    };
    let mut block = col()
        .key("selection-actions")
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(5.0)
        .gap(2.0);
    if workspace && selection_query(doc, pane).is_some() {
        block = block.child(action(
            "selection-search",
            "menu.search_selection",
            MenuCommand::Action(WORKSPACE_SEARCH_ID),
            host.app.keybindings.borrow().label(WORKSPACE_SEARCH_ID),
        ));
    }
    let mut tools = row().w_full().min_w(0.0).flex_wrap().gap(2.0);
    if editable {
        let modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        tools = tools
            .child(action(
                "selection-bold",
                "menu.bold",
                MenuCommand::ToggleBold,
                Some(format!("{modifier}B")),
            ))
            .child(action(
                "selection-italic",
                "menu.italic",
                MenuCommand::ToggleItalic,
                Some(format!("{modifier}I")),
            ));
    }
    if workspace {
        tools = tools.child(action(
            "selection-comment",
            "menu.add_comment",
            MenuCommand::AddComment,
            None,
        ));
    }
    (workspace || editable).then(|| block.child(tools))
}
