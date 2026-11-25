//! Workbench actions, their key bindings and the application menu.

use gpui::{App, KeyBinding, Menu, MenuItem, actions};

use crate::shell::text_field;

actions!(
    pica,
    [
        /// Chooses a folder and opens it as the workspace (cmd-o).
        OpenFolder,
        /// Opens the settings page (cmd-,).
        OpenSettings,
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
        /// Switches every window between the Light and Dark themes.
        ToggleTheme,
        /// Switches the active editor between Live and Source (cmd-/).
        ToggleProjection,
        /// Activates the previous tab (cmd-shift-[).
        PreviousTab,
        /// Activates the next tab (cmd-shift-]).
        NextTab,
        /// Quits Pica (cmd-q).
        Quit,
    ]
);

/// The key context of text fields; their bindings apply only inside one.
const FIELD: Option<&str> = Some("PicaTextField");

/// Every key binding of the workbench and its text fields.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-o", OpenFolder, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-s", Save, None),
        KeyBinding::new("cmd-shift-s", SaveAs, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-\\", SplitRight, None),
        KeyBinding::new("cmd-shift-w", ClosePane, None),
        KeyBinding::new("cmd-alt-right", FocusNextPane, None),
        KeyBinding::new("f2", RenameEntry, None),
        KeyBinding::new("cmd-f", Find, None),
        KeyBinding::new("cmd-shift-f", SearchInWorkspace, None),
        KeyBinding::new("cmd-/", ToggleProjection, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("backspace", text_field::Backspace, FIELD),
        KeyBinding::new("delete", text_field::Delete, FIELD),
        KeyBinding::new("left", text_field::Left, FIELD),
        KeyBinding::new("right", text_field::Right, FIELD),
        KeyBinding::new("shift-left", text_field::SelectLeft, FIELD),
        KeyBinding::new("shift-right", text_field::SelectRight, FIELD),
        KeyBinding::new("cmd-a", text_field::SelectAll, FIELD),
        KeyBinding::new("home", text_field::Home, FIELD),
        KeyBinding::new("end", text_field::End, FIELD),
        KeyBinding::new("cmd-left", text_field::Home, FIELD),
        KeyBinding::new("cmd-right", text_field::End, FIELD),
        KeyBinding::new("cmd-v", text_field::Paste, FIELD),
        KeyBinding::new("cmd-x", text_field::Cut, FIELD),
        KeyBinding::new("cmd-c", text_field::Copy, FIELD),
        KeyBinding::new("enter", text_field::Submit, FIELD),
        KeyBinding::new("shift-enter", text_field::SubmitReverse, FIELD),
        KeyBinding::new("escape", text_field::Cancel, FIELD),
    ]
}

/// The application menu bar.
#[must_use]
pub fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Pica".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Pica", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Open Folder…", OpenFolder),
                MenuItem::separator(),
                MenuItem::action("Save", Save),
                MenuItem::action("Save As…", SaveAs),
                MenuItem::action("Rename File or Folder…", RenameEntry),
                MenuItem::action("Close Tab", CloseTab),
            ],
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Find…", Find),
                MenuItem::action("Search in Workspace…", SearchInWorkspace),
            ],
        },
        Menu {
            name: "View".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Toggle Light / Dark Theme", ToggleTheme),
                MenuItem::separator(),
                MenuItem::action("Toggle Live / Source", ToggleProjection),
                MenuItem::separator(),
                MenuItem::action("Split Editor Right", SplitRight),
                MenuItem::action("Close Editor Pane", ClosePane),
                MenuItem::action("Focus Next Pane", FocusNextPane),
                MenuItem::separator(),
                MenuItem::action("Previous Tab", PreviousTab),
                MenuItem::action("Next Tab", NextTab),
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
    cx.set_menus(menus());
}
