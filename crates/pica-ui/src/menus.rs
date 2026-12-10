//! Application menus built from the single closed action registry, active
//! official plugins, user keybindings, and recent history.
//!
//! Supplies both native OS [`rune::MenuItem`] entries (macOS menu bar &
//! Windows standard windows) and an in-window [`rune_kit::Menubar`] (Linux /
//! Windows and deterministic headless tests) from the same menu model.

use pica_settings::{PluginSettings, RecentEntry};
use pica_workbench::actions::{self, ActionSurface, ActionTarget, MenuSection};
use rune::{El, Tx};
use rune_kit::{ControlSize, Kit, Menu, MenuItem as KitMenuItem, Menubar, MenubarMenu};

use crate::i18n::tr;
use crate::keybindings::KeybindingsHost;

/// Action emitted when any menu item (native or in-window) is invoked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuCommand {
    /// Dispatch a registered product action ID from `pica_workbench::actions`.
    Action(&'static str),
    /// Create a new Markdown note.
    NewFile,
    /// Open Quick Open (`Mod+P`).
    QuickOpen,
    /// Open an existing file picker.
    OpenFile,
    /// Open a workspace folder picker.
    OpenFolder,
    /// Open a recent file or workspace path.
    OpenRecent(String),
    /// Clear recent history.
    ClearRecents,
    /// Save the active document.
    Save,
    /// Save As dialog.
    SaveAs,
    /// Print the active Markdown or PDF document via Rune's native print dialog.
    PrintDocument,
    /// Rename the active entry (`F2`).
    RenameEntry,
    /// Close the active tab.
    CloseTab,
    /// Reopen the most recently closed tab (`Mod+Shift+T`).
    ReopenClosedTab,
    /// Undo active editor.
    Undo,
    /// Redo active editor.
    Redo,
    /// Cut selection.
    Cut,
    /// Copy selection (plain + HTML).
    Copy,
    /// Paste clipboard content.
    Paste,
    /// Select all.
    SelectAll,
    /// Open in-document Find bar.
    Find,
    /// Toggle left sidebar visibility (`Mod+Shift+B`).
    ToggleSidebar,
    /// Toggle persistent Notification Center (`Mod+Shift+N`).
    ToggleNotifications,
    /// Cycle Light / Dark theme.
    ToggleTheme,
    /// Editor zoom in (`Mod+=`).
    ZoomIn,
    /// Editor zoom out (`Mod+-`).
    ZoomOut,
    /// Reset editor zoom (`Mod+0`).
    ZoomReset,
    /// Navigate back in history.
    GoBack,
    /// Navigate forward in history.
    GoForward,
    /// Split active pane right (`Mod+\`).
    SplitRight,
    /// Close active pane (`Mod+Shift+W`).
    ClosePane,
    /// Focus next split pane (`Mod+Alt+Right`).
    FocusNextPane,
    /// Activate previous tab.
    PrevTab,
    /// Activate next tab.
    NextTab,
    /// Open Settings → Statistics.
    OpenStatistics,
    /// Open Settings → About.
    About,
    /// Request guarded workspace quit.
    Quit,
}

/// Snapshot of state needed to render the menubar without borrowing mutable state.
#[derive(Clone, Debug)]
pub(crate) struct MenuSnapshot {
    /// Currently open top-level menu key in the in-window menubar, if any.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub open_menu: Option<String>,
    /// Active plugin configuration.
    pub plugins: PluginSettings,
    /// Active action target for target-gated menu items.
    pub target: ActionTarget,
    /// Recent files/folders for File → Open Recent.
    pub recents: Vec<RecentEntry>,
    /// Whether the active document can undo.
    pub can_undo: bool,
    /// Whether the active document can redo.
    pub can_redo: bool,
    /// Whether back navigation is available.
    pub can_go_back: bool,
    /// Whether forward navigation is available.
    pub can_go_forward: bool,
    /// Whether a closed tab can be reopened.
    pub has_closed_tab: bool,
    /// Whether another pane split is allowed (< 4 panes).
    pub can_split: bool,
    /// Whether more than one pane exists.
    pub can_close_pane: bool,
    /// Whether the sidebar is currently shown.
    pub sidebar_visible: bool,
}

/// Builds the cross-platform in-window [`Menubar`] backed by `rune-kit`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn menubar_view<S: 'static>(
    snapshot: &MenuSnapshot,
    keybindings: &KeybindingsHost,
    kit: &Kit,
    overlays: &mut Vec<El>,
    on_open_change: impl Fn(&mut S, Option<String>) + Clone + 'static,
    on_command: impl Fn(&mut S, MenuCommand, &mut Tx) + Clone + 'static,
) -> El {
    let primary = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    let open = snapshot.open_menu.as_deref();

    let item = |label: String, shortcut: Option<String>, enabled: bool, cmd: MenuCommand| {
        let on_cmd = on_command.clone();
        let on_close = on_open_change.clone();
        let mut entry = KitMenuItem::new(label).disabled(!enabled);
        if let Some(sc) = shortcut {
            entry = entry.shortcut(sc);
        }
        entry.on_select_tx(move |state: &mut S, tx| {
            on_close(state, None);
            on_cmd(state, cmd.clone(), tx);
        })
    };

    let append_plugin_items = |mut menu: Menu, section: MenuSection| -> Menu {
        let mut added = false;
        for resolved in
            actions::visible_actions(ActionSurface::Menu, &snapshot.target, &snapshot.plugins)
        {
            if resolved.spec.menu_section != Some(section) {
                continue;
            }
            if matches!(
                resolved.spec.id,
                actions::OPEN_SETTINGS_ID
                    | actions::NEW_WINDOW_ID
                    | actions::SHOW_COMMAND_PALETTE_ID
                    | actions::TOGGLE_PROJECTION_ID
            ) {
                continue;
            }
            if !added {
                menu = menu.separator();
                added = true;
            }
            let sc = keybindings.label(resolved.spec.id);
            menu = menu.item(item(
                resolved.spec.title(),
                sc,
                resolved.enabled,
                MenuCommand::Action(resolved.spec.id),
            ));
        }
        menu
    };

    // File menu
    let mut file_menu = Menu::new("menu-file")
        .open(open == Some("menu-file"))
        .item(item(
            tr("menu.new_file"),
            Some(format!("{primary}N")),
            true,
            MenuCommand::NewFile,
        ))
        .item(item(
            tr("menu.new_window"),
            keybindings.label(actions::NEW_WINDOW_ID),
            true,
            MenuCommand::Action(actions::NEW_WINDOW_ID),
        ))
        .item(item(
            tr("menu.go_to_file"),
            Some(format!("{primary}P")),
            true,
            MenuCommand::QuickOpen,
        ))
        .item(item(
            tr("menu.open_file"),
            Some(format!("{primary}Shift+O")),
            true,
            MenuCommand::OpenFile,
        ))
        .item(item(
            tr("menu.open_folder"),
            Some(format!("{primary}O")),
            true,
            MenuCommand::OpenFolder,
        ))
        .separator();

    for recent in snapshot.recents.iter().take(6) {
        let path_str = recent.path.display().to_string();
        let label = recent
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path_str)
            .to_owned();
        file_menu = file_menu.item(item(label, None, true, MenuCommand::OpenRecent(path_str)));
    }
    file_menu = file_menu
        .item(item(
            tr("menu.clear_recents"),
            None,
            !snapshot.recents.is_empty(),
            MenuCommand::ClearRecents,
        ))
        .separator()
        .item(item(
            tr("menu.save"),
            Some(format!("{primary}S")),
            snapshot.target.document().is_some(),
            MenuCommand::Save,
        ))
        .item(item(
            tr("menu.save_as"),
            Some(format!("{primary}Shift+S")),
            snapshot.target.document().is_some(),
            MenuCommand::SaveAs,
        ))
        .item(item(
            tr("menu.print"),
            None,
            snapshot.target.document().is_some() || matches!(snapshot.target, ActionTarget::Pdf),
            MenuCommand::PrintDocument,
        ))
        .item(item(
            tr("menu.rename_entry"),
            Some("F2".to_owned()),
            snapshot.target.document().is_some(),
            MenuCommand::RenameEntry,
        ));
    file_menu = append_plugin_items(file_menu, MenuSection::File)
        .separator()
        .item(item(
            tr("menu.settings"),
            keybindings.label(actions::OPEN_SETTINGS_ID),
            true,
            MenuCommand::Action(actions::OPEN_SETTINGS_ID),
        ))
        .item(item(
            tr("menu.close_tab"),
            Some(format!("{primary}W")),
            snapshot.target != ActionTarget::NoDocument,
            MenuCommand::CloseTab,
        ))
        .item(item(
            tr("menu.reopen_closed_tab"),
            Some(format!("{primary}Shift+T")),
            snapshot.has_closed_tab,
            MenuCommand::ReopenClosedTab,
        ))
        .separator()
        .item(item(tr("menu.about"), None, true, MenuCommand::About))
        .item(item(
            tr("menu.quit"),
            Some(format!("{primary}Q")),
            true,
            MenuCommand::Quit,
        ));

    // Edit menu
    let has_doc = snapshot.target.document().is_some();
    let mut edit_menu = Menu::new("menu-edit")
        .open(open == Some("menu-edit"))
        .item(item(
            tr("menu.undo"),
            Some(format!("{primary}Z")),
            snapshot.can_undo,
            MenuCommand::Undo,
        ))
        .item(item(
            tr("menu.redo"),
            Some(format!("{primary}Shift+Z")),
            snapshot.can_redo,
            MenuCommand::Redo,
        ))
        .separator()
        .item(item(
            tr("menu.cut"),
            Some(format!("{primary}X")),
            has_doc,
            MenuCommand::Cut,
        ))
        .item(item(
            tr("menu.copy"),
            Some(format!("{primary}C")),
            has_doc,
            MenuCommand::Copy,
        ))
        .item(item(
            tr("menu.paste"),
            Some(format!("{primary}V")),
            has_doc,
            MenuCommand::Paste,
        ))
        .item(item(
            tr("menu.select_all"),
            Some(format!("{primary}A")),
            has_doc,
            MenuCommand::SelectAll,
        ))
        .separator()
        .item(item(
            tr("menu.find"),
            Some(format!("{primary}F")),
            has_doc || matches!(snapshot.target, ActionTarget::Pdf),
            MenuCommand::Find,
        ));
    edit_menu = append_plugin_items(edit_menu, MenuSection::Edit);

    // View menu
    let mut view_menu = Menu::new("menu-view")
        .open(open == Some("menu-view"))
        .item(
            item(
                tr("menu.toggle_sidebar"),
                Some(format!("{primary}Shift+B")),
                true,
                MenuCommand::ToggleSidebar,
            )
            .checked(snapshot.sidebar_visible),
        )
        .item(item(
            tr("menu.view_notifications"),
            Some(format!("{primary}Shift+N")),
            true,
            MenuCommand::ToggleNotifications,
        ))
        .item(item(
            tr("command_palette.title"),
            keybindings.label(actions::SHOW_COMMAND_PALETTE_ID),
            true,
            MenuCommand::Action(actions::SHOW_COMMAND_PALETTE_ID),
        ))
        .separator()
        .item(item(
            tr("menu.toggle_projection"),
            keybindings.label(actions::TOGGLE_PROJECTION_ID),
            snapshot.target.is_markdown(),
            MenuCommand::Action(actions::TOGGLE_PROJECTION_ID),
        ))
        .item(item(
            tr("menu.toggle_theme"),
            None,
            true,
            MenuCommand::ToggleTheme,
        ))
        .separator()
        .item(item(
            tr("menu.zoom_in"),
            Some(format!("{primary}+")),
            true,
            MenuCommand::ZoomIn,
        ))
        .item(item(
            tr("menu.zoom_out"),
            Some(format!("{primary}-")),
            true,
            MenuCommand::ZoomOut,
        ))
        .item(item(
            tr("menu.actual_size"),
            Some(format!("{primary}0")),
            true,
            MenuCommand::ZoomReset,
        ));
    view_menu = append_plugin_items(view_menu, MenuSection::View);

    // Go menu
    let go_menu = Menu::new("menu-go")
        .open(open == Some("menu-go"))
        .item(item(
            tr("menu.go_back"),
            Some(if cfg!(target_os = "macos") {
                "⌘[".to_owned()
            } else {
                "Alt+←".to_owned()
            }),
            snapshot.can_go_back,
            MenuCommand::GoBack,
        ))
        .item(item(
            tr("menu.go_forward"),
            Some(if cfg!(target_os = "macos") {
                "⌘]".to_owned()
            } else {
                "Alt+→".to_owned()
            }),
            snapshot.can_go_forward,
            MenuCommand::GoForward,
        ));

    // Window menu
    let window_menu = Menu::new("menu-window")
        .open(open == Some("menu-window"))
        .item(item(
            tr("menu.split_right"),
            Some(format!("{primary}\\")),
            snapshot.can_split,
            MenuCommand::SplitRight,
        ))
        .item(item(
            tr("menu.close_pane"),
            Some(format!("{primary}Shift+W")),
            snapshot.can_close_pane,
            MenuCommand::ClosePane,
        ))
        .item(item(
            tr("menu.focus_next_pane"),
            Some(format!("{primary}Alt+→")),
            snapshot.can_close_pane,
            MenuCommand::FocusNextPane,
        ))
        .separator()
        .item(item(
            tr("menu.previous_tab"),
            Some(format!("{primary}Shift+[")),
            true,
            MenuCommand::PrevTab,
        ))
        .item(item(
            tr("menu.next_tab"),
            Some(format!("{primary}Shift+]")),
            true,
            MenuCommand::NextTab,
        ));

    let on_change = on_open_change;
    Menubar::new("workbench-menubar")
        .control_size(ControlSize::Small)
        .open(open)
        .on_open_change(move |state: &mut S, next| {
            on_change(state, next.map(str::to_owned));
        })
        .menu(MenubarMenu::new(tr("menu.file"), file_menu))
        .menu(MenubarMenu::new(tr("menu.edit"), edit_menu))
        .menu(MenubarMenu::new(tr("menu.view"), view_menu))
        .menu(MenubarMenu::new(tr("menu.go"), go_menu))
        .menu(MenubarMenu::new(tr("menu.window"), window_menu))
        .build(kit, overlays)
}

/// Installs Rune's localized label resolver so native macOS menu headers
/// (`File`, `Edit`, `View`, `Go`, `Window`) and AppKit/Win32 system labels
/// follow the active Pica interface language (`tr(...)`).
pub(crate) fn install_rune_labels() {
    use std::sync::Once;
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        rune::set_labels(|label| match label {
            rune::Label::Menu("File") => Some(tr("menu.file")),
            rune::Label::Menu("Edit") => Some(tr("menu.edit")),
            rune::Label::Menu("View") => Some(tr("menu.view")),
            rune::Label::Menu("Go") => Some(tr("menu.go")),
            rune::Label::Menu("Window") => Some(tr("menu.window")),
            rune::Label::Cut => Some(tr("menu.cut")),
            rune::Label::Copy => Some(tr("menu.copy")),
            rune::Label::Paste => Some(tr("menu.paste")),
            rune::Label::SelectAll => Some(tr("menu.select_all")),
            rune::Label::Undo => Some(tr("menu.undo")),
            rune::Label::Redo => Some(tr("menu.redo")),
            rune::Label::About(_) => Some(tr("menu.about")),
            rune::Label::Services => Some(tr("menu.services")),
            rune::Label::Hide(_) => Some(tr("menu.hide")),
            rune::Label::HideOthers => Some(tr("menu.hide_others")),
            rune::Label::ShowAll => Some(tr("menu.show_all")),
            rune::Label::Quit(_) => Some(tr("menu.quit")),
            rune::Label::CloseTab => Some(tr("tabs.close")),
            _ => None,
        });
    });
}

/// Builds native OS [`rune::MenuItem`] entries installed on [`rune::App`] and
/// refreshed dynamically via [`rune::AppHandle::set_menu`] whenever language,
/// keybindings, plugins, recents, or active document target change.
pub(crate) fn native_menu_items<S: 'static>(
    snapshot: &MenuSnapshot,
    keybindings: &KeybindingsHost,
    dispatch: impl Fn(&mut S, MenuCommand, &mut Tx) + Clone + Send + Sync + 'static,
) -> Vec<rune::MenuItem<S>> {
    let parse_fixed = |spec: &str| -> Option<rune::Shortcut> { spec.parse().ok() };
    let primary_prefix = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };

    let make = |id: &str,
                title: String,
                top: &'static str,
                shortcut: Option<rune::Shortcut>,
                enabled: bool,
                cmd: MenuCommand|
     -> rune::MenuItem<S> {
        let cb = dispatch.clone();
        let mut entry = rune::MenuItem::with_action(title, move |s: &mut S, tx: &mut Tx| {
            cb(s, cmd.clone(), tx);
        })
        .id(id)
        .menu(top)
        .enabled(enabled)
        .keys_first();
        if let Some(sc) = shortcut {
            entry = entry.key_equivalent(sc);
        }
        entry
    };

    let action_shortcut = |action_id: &str| -> Option<rune::Shortcut> {
        keybindings
            .chord(action_id)
            .and_then(|chord| chord.strokes.first())
            .and_then(crate::keybindings::stroke_to_rune_shortcut)
    };

    let append_plugin_items =
        |items: &mut Vec<rune::MenuItem<S>>, top: &'static str, section: MenuSection| {
            let mut added = false;
            for resolved in
                actions::visible_actions(ActionSurface::Menu, &snapshot.target, &snapshot.plugins)
            {
                if resolved.spec.menu_section != Some(section) {
                    continue;
                }
                if matches!(
                    resolved.spec.id,
                    actions::OPEN_SETTINGS_ID
                        | actions::NEW_WINDOW_ID
                        | actions::SHOW_COMMAND_PALETTE_ID
                        | actions::TOGGLE_PROJECTION_ID
                ) {
                    continue;
                }
                if !added {
                    items.push(rune::MenuItem::separator().menu(top));
                    added = true;
                }
                items.push(make(
                    &format!("native-action-{}", resolved.spec.id),
                    resolved.spec.title(),
                    top,
                    action_shortcut(resolved.spec.id),
                    resolved.enabled,
                    MenuCommand::Action(resolved.spec.id),
                ));
            }
        };

    let has_doc = snapshot.target.document().is_some();
    let has_tab = snapshot.target != ActionTarget::NoDocument;
    let mut items = Vec::new();

    // App menu: Settings & About
    let about_cb = dispatch.clone();
    items.push(
        rune::MenuItem::with_action(tr("menu.about"), move |s: &mut S, tx: &mut Tx| {
            about_cb(s, MenuCommand::About, tx);
        })
        .id("native-app-about"),
    );
    let settings_cb = dispatch.clone();
    let mut app_settings =
        rune::MenuItem::with_action(tr("menu.settings"), move |s: &mut S, tx: &mut Tx| {
            settings_cb(s, MenuCommand::Action(actions::OPEN_SETTINGS_ID), tx);
        })
        .id("native-app-settings")
        .keys_first();
    if let Some(sc) = action_shortcut(actions::OPEN_SETTINGS_ID) {
        app_settings = app_settings.key_equivalent(sc);
    }
    items.push(app_settings);

    // File menu
    items.push(make(
        "native-file-new",
        tr("menu.new_file"),
        "File",
        parse_fixed(&format!("{primary_prefix}+N")),
        true,
        MenuCommand::NewFile,
    ));
    items.push(make(
        "native-file-new-window",
        tr("menu.new_window"),
        "File",
        action_shortcut(actions::NEW_WINDOW_ID),
        true,
        MenuCommand::Action(actions::NEW_WINDOW_ID),
    ));
    items.push(make(
        "native-file-quick-open",
        tr("menu.go_to_file"),
        "File",
        parse_fixed(&format!("{primary_prefix}+P")),
        true,
        MenuCommand::QuickOpen,
    ));
    items.push(make(
        "native-file-open-file",
        tr("menu.open_file"),
        "File",
        parse_fixed(&format!("{primary_prefix}+Shift+O")),
        true,
        MenuCommand::OpenFile,
    ));
    items.push(make(
        "native-file-open-folder",
        tr("menu.open_folder"),
        "File",
        parse_fixed(&format!("{primary_prefix}+O")),
        true,
        MenuCommand::OpenFolder,
    ));

    // Open Recent submenu
    let mut recent_children = Vec::new();
    for (idx, recent) in snapshot.recents.iter().take(10).enumerate() {
        let path_str = recent.path.display().to_string();
        let label = recent
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&path_str)
            .to_owned();
        let cb = dispatch.clone();
        recent_children.push(
            rune::MenuItem::with_action(label, move |s: &mut S, tx: &mut Tx| {
                cb(s, MenuCommand::OpenRecent(path_str.clone()), tx);
            })
            .id(format!("native-recent-{idx}")),
        );
    }
    if !recent_children.is_empty() {
        recent_children.push(rune::MenuItem::separator());
    }
    let clear_cb = dispatch.clone();
    recent_children.push(
        rune::MenuItem::with_action(tr("menu.clear_recents"), move |s: &mut S, tx: &mut Tx| {
            clear_cb(s, MenuCommand::ClearRecents, tx);
        })
        .id("native-recent-clear")
        .enabled(!snapshot.recents.is_empty()),
    );
    items.push(
        rune::MenuItem::submenu(tr("menu.open_recent"), recent_children)
            .id("native-file-open-recent")
            .menu("File"),
    );

    items.push(rune::MenuItem::separator().menu("File"));
    items.push(make(
        "native-file-save",
        tr("menu.save"),
        "File",
        parse_fixed(&format!("{primary_prefix}+S")),
        has_doc,
        MenuCommand::Save,
    ));
    items.push(make(
        "native-file-save-as",
        tr("menu.save_as"),
        "File",
        parse_fixed(&format!("{primary_prefix}+Shift+S")),
        has_doc,
        MenuCommand::SaveAs,
    ));
    items.push(make(
        "native-file-print",
        tr("menu.print"),
        "File",
        None,
        has_doc || matches!(snapshot.target, ActionTarget::Pdf),
        MenuCommand::PrintDocument,
    ));
    items.push(make(
        "native-file-rename",
        tr("menu.rename_entry"),
        "File",
        parse_fixed("F2"),
        has_doc,
        MenuCommand::RenameEntry,
    ));
    append_plugin_items(&mut items, "File", MenuSection::File);
    items.push(rune::MenuItem::separator().menu("File"));
    items.push(make(
        "native-file-close-tab",
        tr("menu.close_tab"),
        "File",
        parse_fixed(&format!("{primary_prefix}+W")),
        has_tab,
        MenuCommand::CloseTab,
    ));
    items.push(make(
        "native-file-reopen-tab",
        tr("menu.reopen_closed_tab"),
        "File",
        parse_fixed(&format!("{primary_prefix}+Shift+T")),
        snapshot.has_closed_tab,
        MenuCommand::ReopenClosedTab,
    ));

    // Edit menu
    items.push(make(
        "native-edit-undo",
        tr("menu.undo"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+Z")),
        snapshot.can_undo,
        MenuCommand::Undo,
    ));
    items.push(make(
        "native-edit-redo",
        tr("menu.redo"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+Shift+Z")),
        snapshot.can_redo,
        MenuCommand::Redo,
    ));
    items.push(rune::MenuItem::separator().menu("Edit"));
    items.push(make(
        "native-edit-cut",
        tr("menu.cut"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+X")),
        has_doc,
        MenuCommand::Cut,
    ));
    items.push(make(
        "native-edit-copy",
        tr("menu.copy"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+C")),
        has_doc,
        MenuCommand::Copy,
    ));
    items.push(make(
        "native-edit-paste",
        tr("menu.paste"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+V")),
        has_doc,
        MenuCommand::Paste,
    ));
    items.push(make(
        "native-edit-select-all",
        tr("menu.select_all"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+A")),
        has_doc,
        MenuCommand::SelectAll,
    ));
    items.push(rune::MenuItem::separator().menu("Edit"));
    items.push(make(
        "native-edit-find",
        tr("menu.find"),
        "Edit",
        parse_fixed(&format!("{primary_prefix}+F")),
        has_doc || matches!(snapshot.target, ActionTarget::Pdf),
        MenuCommand::Find,
    ));
    append_plugin_items(&mut items, "Edit", MenuSection::Edit);

    // View menu
    items.push(
        make(
            "native-view-sidebar",
            tr("menu.toggle_sidebar"),
            "View",
            parse_fixed(&format!("{primary_prefix}+Shift+B")),
            true,
            MenuCommand::ToggleSidebar,
        )
        .checked(snapshot.sidebar_visible),
    );
    items.push(make(
        "native-view-notifications",
        tr("menu.view_notifications"),
        "View",
        parse_fixed(&format!("{primary_prefix}+Shift+N")),
        true,
        MenuCommand::ToggleNotifications,
    ));
    items.push(make(
        "native-view-palette",
        tr("command_palette.title"),
        "View",
        action_shortcut(actions::SHOW_COMMAND_PALETTE_ID),
        true,
        MenuCommand::Action(actions::SHOW_COMMAND_PALETTE_ID),
    ));
    items.push(rune::MenuItem::separator().menu("View"));
    items.push(make(
        "native-view-projection",
        tr("menu.toggle_projection"),
        "View",
        action_shortcut(actions::TOGGLE_PROJECTION_ID),
        snapshot.target.is_markdown(),
        MenuCommand::Action(actions::TOGGLE_PROJECTION_ID),
    ));
    items.push(make(
        "native-view-theme",
        tr("menu.toggle_theme"),
        "View",
        None,
        true,
        MenuCommand::ToggleTheme,
    ));
    items.push(rune::MenuItem::separator().menu("View"));
    items.push(make(
        "native-view-zoom-in",
        tr("menu.zoom_in"),
        "View",
        parse_fixed(&format!("{primary_prefix}+=")),
        true,
        MenuCommand::ZoomIn,
    ));
    items.push(make(
        "native-view-zoom-out",
        tr("menu.zoom_out"),
        "View",
        parse_fixed(&format!("{primary_prefix}+-")),
        true,
        MenuCommand::ZoomOut,
    ));
    items.push(make(
        "native-view-zoom-reset",
        tr("menu.actual_size"),
        "View",
        parse_fixed(&format!("{primary_prefix}+0")),
        true,
        MenuCommand::ZoomReset,
    ));
    append_plugin_items(&mut items, "View", MenuSection::View);

    // Go menu
    items.push(make(
        "native-go-back",
        tr("menu.go_back"),
        "Go",
        parse_fixed(if cfg!(target_os = "macos") {
            "Cmd+["
        } else {
            "Alt+Left"
        }),
        snapshot.can_go_back,
        MenuCommand::GoBack,
    ));
    items.push(make(
        "native-go-forward",
        tr("menu.go_forward"),
        "Go",
        parse_fixed(if cfg!(target_os = "macos") {
            "Cmd+]"
        } else {
            "Alt+Right"
        }),
        snapshot.can_go_forward,
        MenuCommand::GoForward,
    ));

    // Window menu
    items.push(make(
        "native-window-split-right",
        tr("menu.split_right"),
        "Window",
        parse_fixed(&format!("{primary_prefix}+\\")),
        snapshot.can_split,
        MenuCommand::SplitRight,
    ));
    items.push(make(
        "native-window-close-pane",
        tr("menu.close_pane"),
        "Window",
        parse_fixed(&format!("{primary_prefix}+Shift+W")),
        snapshot.can_close_pane,
        MenuCommand::ClosePane,
    ));
    items.push(make(
        "native-window-focus-next-pane",
        tr("menu.focus_next_pane"),
        "Window",
        parse_fixed(&format!("{primary_prefix}+Alt+Right")),
        snapshot.can_close_pane,
        MenuCommand::FocusNextPane,
    ));
    items.push(rune::MenuItem::separator().menu("Window"));
    items.push(make(
        "native-window-prev-tab",
        tr("menu.previous_tab"),
        "Window",
        parse_fixed(&format!("{primary_prefix}+Shift+[")),
        true,
        MenuCommand::PrevTab,
    ));
    items.push(make(
        "native-window-next-tab",
        tr("menu.next_tab"),
        "Window",
        parse_fixed(&format!("{primary_prefix}+Shift+]")),
        true,
        MenuCommand::NextTab,
    ));

    // macOS Dock right-click quick actions (ignored gracefully on non-macOS).
    let make_dock = |id: &str, title: String, cmd: MenuCommand| -> rune::MenuItem<S> {
        let cb = dispatch.clone();
        rune::MenuItem::with_action(title, move |s: &mut S, tx: &mut Tx| {
            cb(s, cmd.clone(), tx);
        })
        .id(id)
        .dock()
    };
    items.push(make_dock(
        "native-dock-new-window",
        tr("menu.new_window"),
        MenuCommand::Action(actions::NEW_WINDOW_ID),
    ));
    items.push(make_dock(
        "native-dock-open-folder",
        tr("menu.open_folder"),
        MenuCommand::OpenFolder,
    ));
    items.push(rune::MenuItem::separator().dock());
    items.push(make_dock(
        "native-dock-statistics",
        tr("stats.nav_label"),
        MenuCommand::OpenStatistics,
    ));
    items.push(make_dock(
        "native-dock-settings",
        tr("menu.settings"),
        MenuCommand::Action(actions::OPEN_SETTINGS_ID),
    ));

    items
}
