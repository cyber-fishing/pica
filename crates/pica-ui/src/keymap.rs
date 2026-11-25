//! Workbench actions, their key bindings and the application menu.

use gpui::{App, KeyBinding, Menu, MenuItem, actions};

use crate::i18n::tr;

actions!(
    pica,
    [
        /// Chooses a folder and opens it as the workspace (cmd-o).
        OpenFolder,
        /// Opens the settings page (cmd-,).
        OpenSettings,
        /// Cancels the settings draft and closes its panel (Escape).
        CloseSettings,
        /// Saves the active document (cmd-s).
        Save,
        /// Saves the active document to another workspace path (cmd-shift-s).
        SaveAs,
        /// Closes the active tab (cmd-w).
        CloseTab,
        /// Opens the active document in a second horizontal pane (cmd-\\).
        SplitRight,
        /// Closes the active horizontal pane (cmd-shift-w).
        ClosePane,
        /// Focuses the other horizontal pane (cmd-alt-right).
        FocusNextPane,
        /// Renames the selected file or directory (F2).
        RenameEntry,
        /// Shows the find bar above the editor (cmd-f).
        Find,
        /// Shows the Search panel and focuses its field (cmd-shift-f).
        SearchInWorkspace,
        /// Inserts a link to the current PDF page in another pane (cmd-alt-l).
        InsertPdfPageLink,
        /// Switches every window between the Light and Dark themes.
        ToggleTheme,
        /// Switches the active editor between Live and Source (cmd-/).
        ToggleProjection,
        /// Collapses or expands the sidebar (cmd-shift-b).
        ToggleSidebar,
        /// Activates the previous tab (cmd-shift-[).
        PreviousTab,
        /// Activates the next tab (cmd-shift-]).
        NextTab,
        /// Quits Pica (cmd-q).
        Quit,
    ]
);

/// Every key binding of the workbench.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-o", OpenFolder, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("escape", CloseSettings, Some("PicaSettings")),
        KeyBinding::new("cmd-s", Save, None),
        KeyBinding::new("cmd-shift-s", SaveAs, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-\\", SplitRight, None),
        KeyBinding::new("cmd-shift-w", ClosePane, None),
        KeyBinding::new("cmd-alt-right", FocusNextPane, None),
        KeyBinding::new("f2", RenameEntry, None),
        KeyBinding::new("cmd-f", Find, None),
        KeyBinding::new("cmd-shift-f", SearchInWorkspace, None),
        KeyBinding::new("cmd-alt-l", InsertPdfPageLink, None),
        KeyBinding::new("cmd-/", ToggleProjection, None),
        KeyBinding::new("cmd-shift-b", ToggleSidebar, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]
}

/// The application menu bar.
#[must_use]
pub fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: tr("menu.app"),
            disabled: false,
            items: vec![
                MenuItem::action(tr("menu.settings"), OpenSettings),
                MenuItem::separator(),
                MenuItem::action(tr("menu.quit"), Quit),
            ],
        },
        Menu {
            name: tr("menu.file"),
            disabled: false,
            items: vec![
                MenuItem::action(tr("menu.open_folder"), OpenFolder),
                MenuItem::separator(),
                MenuItem::action(tr("menu.save"), Save),
                MenuItem::action(tr("menu.save_as"), SaveAs),
                MenuItem::action(tr("menu.rename_entry"), RenameEntry),
                MenuItem::action(tr("menu.close_tab"), CloseTab),
            ],
        },
        Menu {
            name: tr("menu.edit"),
            disabled: false,
            items: vec![
                MenuItem::action(tr("menu.find"), Find),
                MenuItem::action(tr("menu.search_workspace"), SearchInWorkspace),
                MenuItem::separator(),
                MenuItem::action(tr("menu.insert_pdf_page_link"), InsertPdfPageLink),
            ],
        },
        Menu {
            name: tr("menu.view"),
            disabled: false,
            items: vec![
                MenuItem::action(tr("menu.toggle_theme"), ToggleTheme),
                MenuItem::action(tr("menu.toggle_sidebar"), ToggleSidebar),
                MenuItem::separator(),
                MenuItem::action(tr("menu.toggle_projection"), ToggleProjection),
                MenuItem::separator(),
                MenuItem::action(tr("menu.split_right"), SplitRight),
                MenuItem::action(tr("menu.close_pane"), ClosePane),
                MenuItem::action(tr("menu.focus_next_pane"), FocusNextPane),
                MenuItem::separator(),
                MenuItem::action(tr("menu.previous_tab"), PreviousTab),
                MenuItem::action(tr("menu.next_tab"), NextTab),
            ],
        },
    ]
}

/// Binds the keys and installs the menu bar.
///
/// The editor's own bindings go in after the workbench's: where both claim a
/// chord inside the editor the editor wins, and the workbench chord applies
/// everywhere else. Today they share none (see the `no_chord_is_claimed_twice`
/// test).
pub fn install(cx: &mut App) {
    cx.bind_keys(bindings());
    crate::editor::bind_keys(cx);
    crate::pdf::bind_keys(cx);
    cx.set_menus(menus());
}
