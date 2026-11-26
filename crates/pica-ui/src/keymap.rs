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

/// The platform a binding table targets. The primary shortcut modifier is
/// Cmd on macOS and Ctrl everywhere else; `cmd` alone would mean Super/Win
/// on Linux/Windows, where desktop environments swallow those chords (#37).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutPlatform {
    /// macOS: Cmd is primary, Alt moves by word, Cmd+arrows move by line.
    Mac,
    /// Linux and Windows: Ctrl is primary, Ctrl+arrows move by word.
    Other,
}

/// The platform this build runs on.
pub const CURRENT_PLATFORM: ShortcutPlatform = if cfg!(target_os = "macos") {
    ShortcutPlatform::Mac
} else {
    ShortcutPlatform::Other
};

/// The primary modifier's display name for shortcut labels in tooltips.
pub const PRIMARY_MODIFIER_LABEL: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

/// Every key binding of the workbench.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    bindings_for(CURRENT_PLATFORM)
}

/// The workbench bindings for one platform, so tests can cover both tables
/// on any host.
#[must_use]
pub fn bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let mac = platform == ShortcutPlatform::Mac;
    let p = move |mac_keys: &'static str, other: &'static str| if mac { mac_keys } else { other };
    vec![
        KeyBinding::new(p("cmd-o", "ctrl-o"), OpenFolder, None),
        KeyBinding::new(p("cmd-,", "ctrl-,"), OpenSettings, None),
        KeyBinding::new("escape", CloseSettings, Some("PicaSettings")),
        KeyBinding::new(p("cmd-s", "ctrl-s"), Save, None),
        KeyBinding::new(p("cmd-shift-s", "ctrl-shift-s"), SaveAs, None),
        KeyBinding::new(p("cmd-w", "ctrl-w"), CloseTab, None),
        KeyBinding::new(p("cmd-\\", "ctrl-\\"), SplitRight, None),
        KeyBinding::new(p("cmd-shift-w", "ctrl-shift-w"), ClosePane, None),
        KeyBinding::new(p("cmd-alt-right", "ctrl-alt-right"), FocusNextPane, None),
        KeyBinding::new("f2", RenameEntry, None),
        KeyBinding::new(p("cmd-f", "ctrl-f"), Find, None),
        KeyBinding::new(p("cmd-shift-f", "ctrl-shift-f"), SearchInWorkspace, None),
        KeyBinding::new(p("cmd-alt-l", "ctrl-alt-l"), InsertPdfPageLink, None),
        KeyBinding::new(p("cmd-/", "ctrl-/"), ToggleProjection, None),
        KeyBinding::new(p("cmd-shift-b", "ctrl-shift-b"), ToggleSidebar, None),
        KeyBinding::new(p("cmd-shift-[", "ctrl-shift-["), PreviousTab, None),
        KeyBinding::new(p("cmd-shift-]", "ctrl-shift-]"), NextTab, None),
        KeyBinding::new(p("cmd-q", "ctrl-q"), Quit, None),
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
                MenuItem::action(tr("menu.insert_image"), crate::editor::InsertImage),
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

/// Workbench, editor and PDF bindings for one platform, so the
/// chord-uniqueness test can check the whole set on both platforms.
#[must_use]
pub fn all_bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let mut all = bindings_for(platform);
    all.extend(crate::editor::bindings_for(platform));
    all.extend(crate::pdf::bindings_for(platform));
    all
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
    crate::sidebar::files::bind_keys(cx);
    cx.set_menus(menus());
}

#[cfg(test)]
mod tests {
    use gpui::{Action, Keystroke, OperatingSystem};

    use super::*;

    fn chord<A: Action>(platform: ShortcutPlatform, action: &A) -> String {
        let os = match platform {
            ShortcutPlatform::Mac => OperatingSystem::Mac,
            ShortcutPlatform::Other => OperatingSystem::Linux,
        };
        all_bindings_for(platform)
            .iter()
            .find(|binding| binding.action().name() == action.name())
            .unwrap_or_else(|| panic!("{} is bound on {platform:?}", action.name()))
            .keystrokes()
            .iter()
            .map(|keystroke| keystroke.inner().unparse(os))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_primary_modifier_is_cmd_on_mac_and_ctrl_elsewhere() {
        for (platform, expected) in [
            (ShortcutPlatform::Mac, "cmd-s"),
            (ShortcutPlatform::Other, "ctrl-s"),
        ] {
            assert_eq!(chord(platform, &Save), expected);
            assert_eq!(chord(platform, &OpenSettings), expected.replace('s', ","));
        }
        assert_eq!(
            chord(ShortcutPlatform::Other, &crate::editor::Paste),
            "ctrl-v"
        );
        assert_eq!(
            chord(ShortcutPlatform::Other, &crate::editor::SelectAll),
            "ctrl-a"
        );
        assert_eq!(chord(ShortcutPlatform::Mac, &crate::editor::Paste), "cmd-v");
        assert_eq!(chord(ShortcutPlatform::Other, &Quit), "ctrl-q");
    }

    #[test]
    fn navigation_and_redo_follow_each_platforms_habits() {
        assert_eq!(
            chord(ShortcutPlatform::Mac, &crate::editor::MoveWordLeft),
            "alt-left"
        );
        assert_eq!(
            chord(ShortcutPlatform::Other, &crate::editor::MoveWordLeft),
            "ctrl-left"
        );
        assert_eq!(
            chord(ShortcutPlatform::Mac, &crate::editor::MoveLineStart),
            "home"
        );
        assert_eq!(
            chord(ShortcutPlatform::Mac, &crate::editor::MoveDocEnd),
            "cmd-down"
        );
        assert_eq!(
            chord(ShortcutPlatform::Other, &crate::editor::MoveDocEnd),
            "ctrl-end"
        );
        assert_eq!(
            chord(ShortcutPlatform::Other, &crate::editor::MoveDocStart),
            "ctrl-home"
        );
        assert_eq!(
            chord(ShortcutPlatform::Mac, &crate::editor::Redo),
            "cmd-shift-z"
        );
        let other_redos: Vec<String> = all_bindings_for(ShortcutPlatform::Other)
            .iter()
            .filter(|binding| binding.action().name() == crate::editor::Redo.name())
            .map(|binding| {
                binding
                    .keystrokes()
                    .iter()
                    .map(|keystroke| keystroke.inner().unparse(OperatingSystem::Linux))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        assert_eq!(other_redos, ["ctrl-shift-z", "ctrl-y"]);
    }

    #[test]
    fn the_tooltip_modifier_label_matches_the_host() {
        let expected = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        assert_eq!(PRIMARY_MODIFIER_LABEL, expected);
        let label = crate::i18n::tr("shell.settings_tooltip");
        assert!(label.contains(expected), "{label}");
        assert!(!label.contains("%{mod}"), "{label}");
    }

    #[test]
    fn every_binding_parses_on_both_platforms() {
        for platform in [ShortcutPlatform::Mac, ShortcutPlatform::Other] {
            for binding in all_bindings_for(platform) {
                assert!(!binding.keystrokes().is_empty());
                Keystroke::parse_with_os(
                    &binding.keystrokes()[0]
                        .inner()
                        .unparse(OperatingSystem::Linux),
                    OperatingSystem::Linux,
                )
                .expect("round trip");
            }
        }
    }
}
