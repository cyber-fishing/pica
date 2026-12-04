//! Workbench actions, their key bindings and the application menu.

use std::path::PathBuf;

use gpui::{App, Global, KeyBinding, Menu, MenuItem, Modifiers, OsAction, SystemMenuType, actions};
use pica_settings::RecentEntry;

use crate::action_registry::{
    INSERT_MEDIA_ID, OPEN_SETTINGS_ID, SHOW_COMMAND_PALETTE_ID, TOGGLE_PROJECTION_ID, registry,
};
use crate::editor::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use crate::i18n::tr;
use crate::keybindings::KeybindingsManager;
use crate::shell::{recent_label, recents};

actions!(
    pica,
    [
        /// Chooses a folder and opens it as the workspace (cmd-o).
        OpenFolder,
        /// Chooses one file and opens it with its folder (cmd-shift-o).
        OpenFile,
        /// Creates an untitled Markdown file in the workspace root (cmd-n).
        NewFile,
        /// Forgets every recently opened folder and file.
        ClearRecents,
        /// Shows the version of Pica.
        About,
        /// Hides the application (cmd-h).
        Hide,
        /// Hides every other application (cmd-alt-h).
        HideOthers,
        /// Shows every hidden application.
        ShowAll,
        /// Minimises the window (cmd-m).
        Minimize,
        /// Zooms the window to fill the screen, or restores it.
        ZoomWindow,
        /// Makes the editor text one pixel larger (cmd-=).
        ZoomIn,
        /// Makes the editor text one pixel smaller (cmd--).
        ZoomOut,
        /// Returns the editor text to its default size (cmd-0).
        ActualSize,
        /// Opens the settings page (cmd-,).
        OpenSettings,
        /// Cancels the settings draft and closes its panel (Escape).
        CloseSettings,
        /// Saves the active document (cmd-s).
        Save,
        /// Saves the active document to another workspace path (cmd-shift-s).
        SaveAs,
        /// Opens the export panel for the active document (cmd-shift-e).
        ExportDocument,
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
        /// Opens the notification center and focuses its actions (cmd-shift-n).
        ToggleNotificationCenter,
        /// Activates the previous tab (cmd-shift-[).
        PreviousTab,
        /// Activates the next tab (cmd-shift-]).
        NextTab,
        /// Goes back to the previous place (cmd-[, alt-left elsewhere).
        GoBack,
        /// Goes forward to the next place (cmd-], alt-right elsewhere).
        GoForward,
        /// Reopens the most recently closed tab (cmd-shift-t).
        ReopenClosedTab,
        /// Opens the command palette for registered product actions (cmd-shift-p).
        ShowCommandPalette,
        /// Opens the quick-open palette to find a file by name (cmd-p).
        GoToFile,
        /// Moves the quick-open selection down (ctrl-n, in the palette).
        QuickOpenNext,
        /// Moves the quick-open selection up (ctrl-p, in the palette).
        QuickOpenPrevious,
        /// Activates the last tab of the active pane (cmd-9).
        ActivateLastTab,
        /// Quits Pica (cmd-q).
        Quit,
    ]
);

/// Activates the Nth tab of the active pane (cmd-1 to cmd-8); `index` counts
/// from zero.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = pica, no_json)]
pub struct ActivateTab {
    /// The zero-based position of the tab.
    pub index: usize,
}

/// Opens one recently used folder or file (File > Open Recent).
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = pica, no_json)]
pub struct OpenRecent {
    /// The folder or file to open.
    pub path: PathBuf,
}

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

/// Whether the primary shortcut modifier of `platform` (Cmd on macOS, Ctrl
/// elsewhere) is held. The one rule for modifier-gated pointer actions such as
/// Cmd-click links and Cmd+wheel zoom.
#[must_use]
pub fn primary_modifier_held_on(platform: ShortcutPlatform, modifiers: Modifiers) -> bool {
    match platform {
        ShortcutPlatform::Mac => modifiers.platform,
        ShortcutPlatform::Other => modifiers.control,
    }
}

/// [`primary_modifier_held_on`] for the platform this build runs on.
#[must_use]
pub fn primary_modifier_held(modifiers: Modifiers) -> bool {
    primary_modifier_held_on(CURRENT_PLATFORM, modifiers)
}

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
    let mut bindings = crate::action_registry::registry().key_bindings(platform);
    bindings.extend(workbench_fixed_bindings(platform));
    bindings
}

/// The workbench bindings no user can move: everything outside the action
/// registry's rebindable commands.
fn workbench_fixed_bindings(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let mac = platform == ShortcutPlatform::Mac;
    let p = move |mac_keys: &'static str, other: &'static str| if mac { mac_keys } else { other };
    let mut bindings = Vec::new();
    bindings.extend([
        KeyBinding::new(p("cmd-o", "ctrl-o"), OpenFolder, None),
        KeyBinding::new(p("cmd-shift-o", "ctrl-shift-o"), OpenFile, None),
        KeyBinding::new(p("cmd-n", "ctrl-n"), NewFile, None),
        KeyBinding::new(p("cmd-=", "ctrl-="), ZoomIn, None),
        KeyBinding::new(p("cmd-+", "ctrl-+"), ZoomIn, None),
        KeyBinding::new(p("cmd--", "ctrl--"), ZoomOut, None),
        KeyBinding::new(p("cmd-0", "ctrl-0"), ActualSize, None),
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
        KeyBinding::new(p("cmd-shift-b", "ctrl-shift-b"), ToggleSidebar, None),
        KeyBinding::new(
            p("cmd-shift-n", "ctrl-shift-n"),
            ToggleNotificationCenter,
            None,
        ),
        KeyBinding::new(p("cmd-shift-[", "ctrl-shift-["), PreviousTab, None),
        KeyBinding::new(p("cmd-shift-]", "ctrl-shift-]"), NextTab, None),
        KeyBinding::new(p("cmd-p", "ctrl-p"), GoToFile, None),
        KeyBinding::new(p("cmd-[", "alt-left"), GoBack, None),
        KeyBinding::new(p("cmd-]", "alt-right"), GoForward, None),
        KeyBinding::new(p("cmd-shift-t", "ctrl-shift-t"), ReopenClosedTab, None),
        KeyBinding::new(p("cmd-9", "ctrl-9"), ActivateLastTab, None),
        KeyBinding::new(p("cmd-q", "ctrl-q"), Quit, None),
    ]);
    let tab_keys: [&'static str; 8] = if mac {
        [
            "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8",
        ]
    } else {
        [
            "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8",
        ]
    };
    bindings.extend(
        tab_keys
            .into_iter()
            .enumerate()
            .map(|(index, keys)| KeyBinding::new(keys, ActivateTab { index }, None)),
    );
    if mac {
        // Window and application management belong to macOS; elsewhere the
        // window manager owns these chords.
        bindings.extend([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("cmd-alt-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
    }
    bindings
}

/// The nested input context takes precedence over global Ctrl-N and Ctrl-P.
pub(crate) fn palette_navigation_bindings(input_context: &'static str) -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-n", QuickOpenNext, Some(input_context)),
        KeyBinding::new("ctrl-p", QuickOpenPrevious, Some(input_context)),
    ]
}

/// The application menu bar; `recents` fill File > Open Recent.
#[must_use]
pub fn menus(recents: &[RecentEntry]) -> Vec<Menu> {
    menus_with(recents, &pica_settings::PluginSettings::new())
}

fn menus_with(recents: &[RecentEntry], plugins: &pica_settings::PluginSettings) -> Vec<Menu> {
    vec![
        app_menu(),
        file_menu(recents, plugins),
        edit_menu(plugins),
        view_menu(),
        go_menu(),
        window_menu(),
    ]
}

fn app_menu() -> Menu {
    let mut items = vec![
        MenuItem::action(tr("menu.about"), About),
        MenuItem::separator(),
    ];
    items.extend(registry().menu_item(OPEN_SETTINGS_ID));
    items.extend([
        MenuItem::separator(),
        MenuItem::os_submenu(tr("menu.services"), SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(tr("menu.hide"), Hide),
        MenuItem::action(tr("menu.hide_others"), HideOthers),
        MenuItem::action(tr("menu.show_all"), ShowAll),
        MenuItem::separator(),
        MenuItem::action(tr("menu.quit"), Quit),
    ]);
    Menu {
        name: tr("menu.app"),
        disabled: false,
        items,
    }
}

fn file_menu(recents: &[RecentEntry], plugins: &pica_settings::PluginSettings) -> Menu {
    let mut recent_items: Vec<MenuItem> = recents
        .iter()
        .map(|entry| {
            MenuItem::action(
                recent_label(&entry.path),
                OpenRecent {
                    path: entry.path.clone(),
                },
            )
        })
        .collect();
    if !recent_items.is_empty() {
        recent_items.push(MenuItem::separator());
    }
    recent_items.push(
        MenuItem::action(tr("menu.clear_recents"), ClearRecents).disabled(recents.is_empty()),
    );
    let mut items = vec![
        MenuItem::action(tr("menu.new_file"), NewFile),
        MenuItem::separator(),
        MenuItem::action(tr("menu.go_to_file"), GoToFile),
        MenuItem::action(tr("menu.open_file"), OpenFile),
        MenuItem::action(tr("menu.open_folder"), OpenFolder),
        MenuItem::submenu(Menu {
            name: tr("menu.open_recent"),
            disabled: false,
            items: recent_items,
        }),
        MenuItem::separator(),
        MenuItem::action(tr("menu.save"), Save),
        MenuItem::action(tr("menu.save_as"), SaveAs),
        MenuItem::action(tr("menu.rename_entry"), RenameEntry),
    ];
    items.extend(crate::official_plugins::menu_items(
        plugins,
        crate::official_plugins::MenuLocation::File,
    ));
    items.extend([
        MenuItem::separator(),
        MenuItem::action(tr("menu.close_tab"), CloseTab),
        MenuItem::action(tr("menu.reopen_closed_tab"), ReopenClosedTab),
    ]);
    Menu {
        name: tr("menu.file"),
        disabled: false,
        items,
    }
}

fn edit_menu(plugins: &pica_settings::PluginSettings) -> Menu {
    let mut items = vec![
        MenuItem::os_action(tr("menu.undo"), Undo, OsAction::Undo),
        MenuItem::os_action(tr("menu.redo"), Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action(tr("menu.cut"), Cut, OsAction::Cut),
        MenuItem::os_action(tr("menu.copy"), Copy, OsAction::Copy),
        MenuItem::os_action(tr("menu.paste"), Paste, OsAction::Paste),
        MenuItem::os_action(tr("menu.select_all"), SelectAll, OsAction::SelectAll),
        MenuItem::separator(),
        MenuItem::action(tr("menu.find"), Find),
        MenuItem::action(tr("menu.search_workspace"), SearchInWorkspace),
        MenuItem::separator(),
    ];
    items.extend(registry().menu_item(INSERT_MEDIA_ID));
    items.push(MenuItem::action(
        tr("menu.insert_pdf_page_link"),
        InsertPdfPageLink,
    ));
    let mut contributed =
        crate::official_plugins::menu_items(plugins, crate::official_plugins::MenuLocation::Edit)
            .peekable();
    if contributed.peek().is_some() {
        items.push(MenuItem::separator());
        items.extend(contributed);
    }
    Menu {
        name: tr("menu.edit"),
        disabled: false,
        items,
    }
}

fn view_menu() -> Menu {
    let mut items = vec![
        MenuItem::action(tr("menu.toggle_sidebar"), ToggleSidebar),
        MenuItem::action(tr("menu.view_notifications"), ToggleNotificationCenter),
    ];
    items.extend(registry().menu_item(SHOW_COMMAND_PALETTE_ID));
    items.extend(registry().menu_item(TOGGLE_PROJECTION_ID));
    items.extend([
        MenuItem::action(tr("menu.toggle_theme"), ToggleTheme),
        MenuItem::separator(),
        MenuItem::action(tr("menu.zoom_in"), ZoomIn),
        MenuItem::action(tr("menu.zoom_out"), ZoomOut),
        MenuItem::action(tr("menu.actual_size"), ActualSize),
    ]);
    Menu {
        name: tr("menu.view"),
        disabled: false,
        items,
    }
}

fn go_menu() -> Menu {
    Menu {
        name: tr("menu.go"),
        disabled: false,
        items: vec![
            MenuItem::action(tr("menu.go_back"), GoBack),
            MenuItem::action(tr("menu.go_forward"), GoForward),
        ],
    }
}

fn window_menu() -> Menu {
    Menu {
        name: tr("menu.window"),
        disabled: false,
        items: vec![
            MenuItem::action(tr("menu.minimize"), Minimize),
            MenuItem::action(tr("menu.zoom_window"), ZoomWindow),
            MenuItem::separator(),
            MenuItem::action(tr("menu.split_right"), SplitRight),
            MenuItem::action(tr("menu.close_pane"), ClosePane),
            MenuItem::action(tr("menu.focus_next_pane"), FocusNextPane),
            MenuItem::separator(),
            MenuItem::action(tr("menu.previous_tab"), PreviousTab),
            MenuItem::action(tr("menu.next_tab"), NextTab),
        ],
    }
}

/// Rebuilds the menu bar from the current recent places.
pub fn refresh_menus(cx: &mut App) {
    cx.set_menus(menus_with(
        &recents(cx),
        crate::official_plugins::ActivePlugins::current(cx),
    ));
    crate::components::reload_window_menus(cx);
}

/// All Pica default bindings for one platform, in installation order.
#[must_use]
pub fn all_bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let mut all = crate::action_registry::registry().key_bindings(platform);
    all.extend(fixed_bindings_for(platform));
    all
}

/// The fixed bindings installed alongside registry commands. Their relative
/// order also applies after rebinding and when building the conflict index.
pub(crate) fn fixed_bindings_for(platform: ShortcutPlatform) -> Vec<KeyBinding> {
    let mut fixed = workbench_fixed_bindings(platform);
    fixed.extend(crate::editor::bindings_for(platform));
    fixed.extend(crate::pdf::bindings_for(platform));
    fixed.extend(crate::sidebar::files::bindings_for(platform));
    fixed.extend(crate::quick_open::bindings());
    fixed.extend(crate::findbar::bindings());
    fixed.extend(crate::command_palette::bindings());
    fixed.extend(crate::export::bindings_for(platform));
    fixed
}

/// Bindings owned by other libraries (the component layer's text input and
/// the like), captured before Pica binds its own so a rebuild keeps them.
struct ForeignBindings(Vec<KeyBinding>);

impl Global for ForeignBindings {}

pub(crate) fn reload_plugin_bindings(cx: &mut App) {
    if cx.has_global::<ForeignBindings>() {
        apply_keymap(cx);
    }
}

/// Binds the keys and installs the menu bar.
///
/// The editor's own bindings go in after the workbench's: where both claim a
/// chord inside the editor the editor wins, and the workbench chord applies
/// everywhere else. The one deliberate overlap is the zoom chords, which the PDF
/// view rebinds in its own key context. GPUI prefers the binding of the
/// deeper context.
///
/// User overrides (#139) come from the installed
/// [`KeybindingsManager`](crate::keybindings::KeybindingsManager); without one
/// the defaults apply.
pub fn install(cx: &mut App) {
    KeybindingsManager::ensure(cx);
    if !cx.has_global::<ForeignBindings>() {
        let foreign = cx.key_bindings().borrow().bindings().cloned().collect();
        cx.set_global(ForeignBindings(foreign));
    }
    apply_keymap(cx);
}

/// Rebuilds the whole keymap from the defaults and the current user
/// overrides, then refreshes the menus so their shortcuts follow. Safe to call
/// repeatedly: it replaces Pica's bindings instead of adding to them.
pub(crate) fn apply_keymap(cx: &mut App) {
    let platform = CURRENT_PLATFORM;
    let foreign = cx
        .try_global::<ForeignBindings>()
        .map(|foreign| foreign.0.clone())
        .unwrap_or_default();
    let mut workbench = KeybindingsManager::try_global(cx).map_or_else(Vec::new, |manager| {
        crate::action_registry::registry().key_bindings_with(platform, manager.resolution(), cx)
    });
    workbench.extend(fixed_bindings_for(platform));
    cx.clear_key_bindings();
    cx.bind_keys(foreign);
    cx.bind_keys(workbench);
    refresh_menus(cx);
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
    fn pointer_modifier_rule_matches_the_primary_chord_modifier() {
        let cmd = Modifiers::command();
        let ctrl = Modifiers::control();
        assert!(primary_modifier_held_on(ShortcutPlatform::Mac, cmd));
        assert!(!primary_modifier_held_on(ShortcutPlatform::Mac, ctrl));
        assert!(primary_modifier_held_on(ShortcutPlatform::Other, ctrl));
        assert!(!primary_modifier_held_on(ShortcutPlatform::Other, cmd));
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
    fn export_uses_shift_e_because_primary_e_toggles_inline_code() {
        for (platform, expected) in [
            (ShortcutPlatform::Mac, "cmd-shift-e"),
            (ShortcutPlatform::Other, "ctrl-shift-e"),
        ] {
            assert_eq!(chord(platform, &ExportDocument), expected);
            assert_eq!(
                chord(platform, &crate::editor::ToggleCode),
                expected.replace("-shift", "")
            );
        }
    }

    #[test]
    fn insert_media_uses_shift_i_in_the_editor_without_taking_italic() {
        for (platform, expected) in [
            (ShortcutPlatform::Mac, "cmd-shift-i"),
            (ShortcutPlatform::Other, "ctrl-shift-i"),
        ] {
            assert_eq!(chord(platform, &crate::editor::InsertImage), expected);
            assert_eq!(
                chord(platform, &crate::editor::ToggleItalic),
                expected.replace("-shift", "")
            );
        }
        let binding = all_bindings_for(ShortcutPlatform::Other)
            .into_iter()
            .find(|binding| binding.action().name() == crate::editor::InsertImage.name())
            .expect("Insert Media binding");
        assert!(binding.predicate().is_some());
    }

    #[test]
    fn zoom_and_file_chords_use_the_primary_modifier_on_each_platform() {
        for (platform, primary) in [
            (ShortcutPlatform::Mac, "cmd"),
            (ShortcutPlatform::Other, "ctrl"),
        ] {
            assert_eq!(chord(platform, &ZoomOut), format!("{primary}--"));
            assert_eq!(chord(platform, &ActualSize), format!("{primary}-0"));
            assert_eq!(chord(platform, &NewFile), format!("{primary}-n"));
            assert_eq!(chord(platform, &OpenFile), format!("{primary}-shift-o"));
        }
    }

    #[test]
    fn history_chords_avoid_the_editors_word_motion() {
        assert_eq!(chord(ShortcutPlatform::Mac, &GoBack), "cmd-[");
        assert_eq!(chord(ShortcutPlatform::Mac, &GoForward), "cmd-]");
        assert_eq!(chord(ShortcutPlatform::Other, &GoBack), "alt-left");
        assert_eq!(chord(ShortcutPlatform::Other, &GoForward), "alt-right");
        assert_eq!(
            chord(ShortcutPlatform::Mac, &ReopenClosedTab),
            "cmd-shift-t"
        );
        assert_eq!(
            chord(ShortcutPlatform::Other, &ReopenClosedTab),
            "ctrl-shift-t"
        );
    }

    #[test]
    fn hiding_and_minimising_are_bound_on_macos_only() {
        let bound = |platform, action: &dyn Action| {
            bindings_for(platform)
                .iter()
                .any(|binding| binding.action().name() == action.name())
        };
        for action in [&Hide as &dyn Action, &HideOthers, &Minimize] {
            assert!(bound(ShortcutPlatform::Mac, action));
            assert!(!bound(ShortcutPlatform::Other, action));
        }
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
