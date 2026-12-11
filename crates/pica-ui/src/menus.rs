//! Application menus built from a single declarative [`MenuSpec`] tree over
//! the closed action registry, active official plugins, user keybindings, and
//! recent history.
//!
//! Supplies both native OS [`rune::MenuItem`] entries (macOS menu bar &
//! Windows standard windows) and an in-window [`rune_kit::Menubar`] (Linux /
//! Windows and deterministic headless tests) from one shared model.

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

#[derive(Clone, Copy)]
enum ShortcutSpec {
    None,
    Action(&'static str),
    Mod(&'static str),
    ModShift(&'static str),
    Fixed(&'static str),
    Platform {
        disp_mac: &'static str,
        disp_other: &'static str,
        native_mac: &'static str,
        native_other: &'static str,
    },
}

impl ShortcutSpec {
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn display_label(self, keybindings: &KeybindingsHost) -> Option<String> {
        let primary = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        match self {
            Self::None => None,
            Self::Action(id) => keybindings.label(id),
            Self::Mod(k) => Some(format!("{primary}{k}")),
            Self::ModShift(k) => Some(format!("{primary}Shift+{k}")),
            Self::Fixed(k) => Some(k.to_owned()),
            Self::Platform {
                disp_mac,
                disp_other,
                ..
            } => Some(
                if cfg!(target_os = "macos") {
                    disp_mac
                } else {
                    disp_other
                }
                .to_owned(),
            ),
        }
    }

    fn native_shortcut(self, keybindings: &KeybindingsHost) -> Option<rune::Shortcut> {
        let prefix = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        match self {
            Self::None => None,
            Self::Action(id) => action_shortcut(keybindings, id),
            Self::Mod(k) => format!("{prefix}+{k}").parse().ok(),
            Self::ModShift(k) => format!("{prefix}+Shift+{k}").parse().ok(),
            Self::Fixed(k) => k.parse().ok(),
            Self::Platform {
                native_mac,
                native_other,
                ..
            } => if cfg!(target_os = "macos") {
                native_mac
            } else {
                native_other
            }
            .parse()
            .ok(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuScope {
    Both,
    MenubarOnly,
}

struct MenuItemSpec {
    native_id: &'static str,
    label: String,
    shortcut: ShortcutSpec,
    enabled: bool,
    checked: Option<bool>,
    cmd: MenuCommand,
    scope: MenuScope,
}

enum MenuEntrySpec {
    Item(MenuItemSpec),
    Separator(MenuScope),
    Recents,
    PluginSection(MenuSection),
}

struct MenuSpec {
    menubar_key: &'static str,
    native_top: &'static str,
    title: String,
    entries: Vec<MenuEntrySpec>,
}

fn action_shortcut(keybindings: &KeybindingsHost, action_id: &str) -> Option<rune::Shortcut> {
    keybindings
        .chord(action_id)
        .and_then(|chord| chord.strokes.first())
        .and_then(crate::keybindings::stroke_to_rune_shortcut)
}

fn plugin_actions_for(
    snapshot: &MenuSnapshot,
    section: MenuSection,
) -> Vec<actions::ResolvedAction> {
    actions::visible_actions(ActionSurface::Menu, &snapshot.target, &snapshot.plugins)
        .into_iter()
        .filter(|resolved| {
            resolved.spec.menu_section == Some(section)
                && !matches!(
                    resolved.spec.id,
                    actions::OPEN_SETTINGS_ID
                        | actions::NEW_WINDOW_ID
                        | actions::SHOW_COMMAND_PALETTE_ID
                        | actions::TOGGLE_PROJECTION_ID
                )
        })
        .collect()
}

fn recent_label(recent: &RecentEntry) -> (String, String) {
    let path_str = recent.path.display().to_string();
    let label = recent
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&path_str)
        .to_owned();
    (label, path_str)
}

macro_rules! menu_entries {
    (@push $out:ident;) => {};
    (@push $out:ident; item $id:literal, $label:expr, $sc:expr, $en:expr => $cmd:expr; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::Item(MenuItemSpec {
            native_id: $id, label: $label, shortcut: $sc, enabled: $en,
            checked: None, cmd: $cmd, scope: MenuScope::Both,
        }));
        menu_entries!(@push $out; $($rest)*);
    };
    (@push $out:ident; check $id:literal, $label:expr, $sc:expr, $en:expr, $chk:expr => $cmd:expr; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::Item(MenuItemSpec {
            native_id: $id, label: $label, shortcut: $sc, enabled: $en,
            checked: Some($chk), cmd: $cmd, scope: MenuScope::Both,
        }));
        menu_entries!(@push $out; $($rest)*);
    };
    (@push $out:ident; bar $label:expr, $sc:expr, $en:expr => $cmd:expr; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::Item(MenuItemSpec {
            native_id: "", label: $label, shortcut: $sc, enabled: $en,
            checked: None, cmd: $cmd, scope: MenuScope::MenubarOnly,
        }));
        menu_entries!(@push $out; $($rest)*);
    };
    (@push $out:ident; sep; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::Separator(MenuScope::Both));
        menu_entries!(@push $out; $($rest)*);
    };
    (@push $out:ident; bar_sep; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::Separator(MenuScope::MenubarOnly));
        menu_entries!(@push $out; $($rest)*);
    };
    (@push $out:ident; recents; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::Recents);
        menu_entries!(@push $out; $($rest)*);
    };
    (@push $out:ident; plugins $sec:expr; $($rest:tt)*) => {
        $out.push(MenuEntrySpec::PluginSection($sec));
        menu_entries!(@push $out; $($rest)*);
    };
    ($($tt:tt)*) => {{
        #[allow(unused_imports)]
        use MenuCommand as C;
        #[allow(unused_imports)]
        use ShortcutSpec as S;
        let mut out = Vec::new();
        menu_entries!(@push out; $($tt)*);
        out
    }};
}

/// Single authoritative menu tree shared by both [`menubar_view`] and [`native_menu_items`].
fn build_menu_specs(snapshot: &MenuSnapshot) -> Vec<MenuSpec> {
    let has_doc = snapshot.target.document().is_some();
    let has_tab = snapshot.target != ActionTarget::NoDocument;
    let is_pdf = matches!(snapshot.target, ActionTarget::Pdf);

    vec![
        MenuSpec {
            menubar_key: "menu-file",
            native_top: "File",
            title: tr("menu.file"),
            entries: menu_entries![
                item "native-file-new", tr("menu.new_file"), S::Mod("N"), true => C::NewFile;
                item "native-file-new-window", tr("menu.new_window"), S::Action(actions::NEW_WINDOW_ID), true => C::Action(actions::NEW_WINDOW_ID);
                item "native-file-quick-open", tr("menu.go_to_file"), S::Mod("P"), true => C::QuickOpen;
                item "native-file-open-file", tr("menu.open_file"), S::ModShift("O"), true => C::OpenFile;
                item "native-file-open-folder", tr("menu.open_folder"), S::Mod("O"), true => C::OpenFolder;
                recents;
                item "native-file-save", tr("menu.save"), S::Mod("S"), has_doc => C::Save;
                item "native-file-save-as", tr("menu.save_as"), S::ModShift("S"), has_doc => C::SaveAs;
                item "native-file-print", tr("menu.print"), S::None, has_doc || is_pdf => C::PrintDocument;
                item "native-file-rename", tr("menu.rename_entry"), S::Fixed("F2"), has_doc => C::RenameEntry;
                plugins MenuSection::File;
                sep;
                bar tr("menu.settings"), S::Action(actions::OPEN_SETTINGS_ID), true => C::Action(actions::OPEN_SETTINGS_ID);
                item "native-file-close-tab", tr("menu.close_tab"), S::Mod("W"), has_tab => C::CloseTab;
                item "native-file-reopen-tab", tr("menu.reopen_closed_tab"), S::ModShift("T"), snapshot.has_closed_tab => C::ReopenClosedTab;
                bar_sep;
                bar tr("menu.about"), S::None, true => C::About;
                bar tr("menu.quit"), S::Mod("Q"), true => C::Quit;
            ],
        },
        MenuSpec {
            menubar_key: "menu-edit",
            native_top: "Edit",
            title: tr("menu.edit"),
            entries: menu_entries![
                item "native-edit-undo", tr("menu.undo"), S::Mod("Z"), snapshot.can_undo => C::Undo;
                item "native-edit-redo", tr("menu.redo"), S::ModShift("Z"), snapshot.can_redo => C::Redo;
                sep;
                item "native-edit-cut", tr("menu.cut"), S::Mod("X"), has_doc => C::Cut;
                item "native-edit-copy", tr("menu.copy"), S::Mod("C"), has_doc => C::Copy;
                item "native-edit-paste", tr("menu.paste"), S::Mod("V"), has_doc => C::Paste;
                item "native-edit-select-all", tr("menu.select_all"), S::Mod("A"), has_doc => C::SelectAll;
                sep;
                item "native-edit-find", tr("menu.find"), S::Mod("F"), has_doc || is_pdf => C::Find;
                plugins MenuSection::Edit;
            ],
        },
        MenuSpec {
            menubar_key: "menu-view",
            native_top: "View",
            title: tr("menu.view"),
            entries: menu_entries![
                check "native-view-sidebar", tr("menu.toggle_sidebar"), S::ModShift("B"), true, snapshot.sidebar_visible => C::ToggleSidebar;
                item "native-view-notifications", tr("menu.view_notifications"), S::ModShift("N"), true => C::ToggleNotifications;
                item "native-view-palette", tr("command_palette.title"), S::Action(actions::SHOW_COMMAND_PALETTE_ID), true => C::Action(actions::SHOW_COMMAND_PALETTE_ID);
                sep;
                item "native-view-projection", tr("menu.toggle_projection"), S::Action(actions::TOGGLE_PROJECTION_ID), snapshot.target.is_markdown() => C::Action(actions::TOGGLE_PROJECTION_ID);
                item "native-view-theme", tr("menu.toggle_theme"), S::None, true => C::ToggleTheme;
                sep;
                item "native-view-zoom-in", tr("menu.zoom_in"), S::Platform { disp_mac: "⌘+", disp_other: "Ctrl++", native_mac: "Cmd+=", native_other: "Ctrl+=" }, true => C::ZoomIn;
                item "native-view-zoom-out", tr("menu.zoom_out"), S::Mod("-"), true => C::ZoomOut;
                item "native-view-zoom-reset", tr("menu.actual_size"), S::Mod("0"), true => C::ZoomReset;
                plugins MenuSection::View;
            ],
        },
        MenuSpec {
            menubar_key: "menu-go",
            native_top: "Go",
            title: tr("menu.go"),
            entries: menu_entries![
                item "native-go-back", tr("menu.go_back"), S::Platform { disp_mac: "⌘[", disp_other: "Alt+←", native_mac: "Cmd+[", native_other: "Alt+Left" }, snapshot.can_go_back => C::GoBack;
                item "native-go-forward", tr("menu.go_forward"), S::Platform { disp_mac: "⌘]", disp_other: "Alt+→", native_mac: "Cmd+]", native_other: "Alt+Right" }, snapshot.can_go_forward => C::GoForward;
            ],
        },
        MenuSpec {
            menubar_key: "menu-window",
            native_top: "Window",
            title: tr("menu.window"),
            entries: menu_entries![
                item "native-window-split-right", tr("menu.split_right"), S::Mod("\\"), snapshot.can_split => C::SplitRight;
                item "native-window-close-pane", tr("menu.close_pane"), S::ModShift("W"), snapshot.can_close_pane => C::ClosePane;
                item "native-window-focus-next-pane", tr("menu.focus_next_pane"), S::Platform { disp_mac: "⌘Alt+→", disp_other: "Ctrl+Alt+→", native_mac: "Cmd+Alt+Right", native_other: "Ctrl+Alt+Right" }, snapshot.can_close_pane => C::FocusNextPane;
                sep;
                item "native-window-prev-tab", tr("menu.previous_tab"), S::ModShift("["), true => C::PrevTab;
                item "native-window-next-tab", tr("menu.next_tab"), S::ModShift("]"), true => C::NextTab;
            ],
        },
    ]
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
    let open = snapshot.open_menu.as_deref();
    let make_item = |label: String,
                     shortcut: Option<String>,
                     enabled: bool,
                     checked: Option<bool>,
                     cmd: MenuCommand| {
        let on_cmd = on_command.clone();
        let on_close = on_open_change.clone();
        let mut entry = KitMenuItem::new(label).disabled(!enabled);
        if let Some(sc) = shortcut {
            entry = entry.shortcut(sc);
        }
        if let Some(is_checked) = checked {
            entry = entry.checked(is_checked);
        }
        entry.on_select_tx(move |state: &mut S, tx| {
            on_close(state, None);
            on_cmd(state, cmd.clone(), tx);
        })
    };

    let mut bar = Menubar::new("workbench-menubar")
        .control_size(ControlSize::Small)
        .open(open)
        .on_open_change({
            let on_change = on_open_change.clone();
            move |state: &mut S, next| on_change(state, next.map(str::to_owned))
        });

    for spec in build_menu_specs(snapshot) {
        let mut menu = Menu::new(spec.menubar_key).open(open == Some(spec.menubar_key));
        for entry_spec in spec.entries {
            match entry_spec {
                MenuEntrySpec::Item(it) => {
                    menu = menu.item(make_item(
                        it.label,
                        it.shortcut.display_label(keybindings),
                        it.enabled,
                        it.checked,
                        it.cmd,
                    ));
                }
                MenuEntrySpec::Separator(_) => menu = menu.separator(),
                MenuEntrySpec::Recents => {
                    menu = menu.separator();
                    for recent in snapshot.recents.iter().take(6) {
                        let (label, path) = recent_label(recent);
                        menu = menu.item(make_item(
                            label,
                            None,
                            true,
                            None,
                            MenuCommand::OpenRecent(path),
                        ));
                    }
                    menu = menu
                        .item(make_item(
                            tr("menu.clear_recents"),
                            None,
                            !snapshot.recents.is_empty(),
                            None,
                            MenuCommand::ClearRecents,
                        ))
                        .separator();
                }
                MenuEntrySpec::PluginSection(section) => {
                    let plugins = plugin_actions_for(snapshot, section);
                    if !plugins.is_empty() {
                        menu = menu.separator();
                        for resolved in plugins {
                            menu = menu.item(make_item(
                                resolved.spec.title(),
                                keybindings.label(resolved.spec.id),
                                resolved.enabled,
                                None,
                                MenuCommand::Action(resolved.spec.id),
                            ));
                        }
                    }
                }
            }
        }
        bar = bar.menu(MenubarMenu::new(spec.title, menu));
    }

    bar.build(kit, overlays)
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
    let make = |id: &str,
                title: String,
                top: &'static str,
                shortcut: Option<rune::Shortcut>,
                enabled: bool,
                checked: Option<bool>,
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
        if let Some(is_checked) = checked {
            entry = entry.checked(is_checked);
        }
        entry
    };

    let mut items = Vec::new();

    // App menu: About & Settings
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
    if let Some(sc) = action_shortcut(keybindings, actions::OPEN_SETTINGS_ID) {
        app_settings = app_settings.key_equivalent(sc);
    }
    items.push(app_settings);

    for spec in build_menu_specs(snapshot) {
        let top = spec.native_top;
        for entry_spec in spec.entries {
            match entry_spec {
                MenuEntrySpec::Item(it) if it.scope == MenuScope::Both => {
                    items.push(make(
                        it.native_id,
                        it.label,
                        top,
                        it.shortcut.native_shortcut(keybindings),
                        it.enabled,
                        it.checked,
                        it.cmd,
                    ));
                }
                MenuEntrySpec::Item(_) => {}
                MenuEntrySpec::Separator(MenuScope::Both) => {
                    items.push(rune::MenuItem::separator().menu(top));
                }
                MenuEntrySpec::Separator(MenuScope::MenubarOnly) => {}
                MenuEntrySpec::Recents => {
                    let mut recent_children = Vec::new();
                    for (idx, recent) in snapshot.recents.iter().take(10).enumerate() {
                        let (label, path_str) = recent_label(recent);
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
                        rune::MenuItem::with_action(
                            tr("menu.clear_recents"),
                            move |s: &mut S, tx: &mut Tx| {
                                clear_cb(s, MenuCommand::ClearRecents, tx);
                            },
                        )
                        .id("native-recent-clear")
                        .enabled(!snapshot.recents.is_empty()),
                    );
                    items.push(
                        rune::MenuItem::submenu(tr("menu.open_recent"), recent_children)
                            .id("native-file-open-recent")
                            .menu(top),
                    );
                    items.push(rune::MenuItem::separator().menu(top));
                }
                MenuEntrySpec::PluginSection(section) => {
                    let plugins = plugin_actions_for(snapshot, section);
                    if !plugins.is_empty() {
                        items.push(rune::MenuItem::separator().menu(top));
                        for resolved in plugins {
                            items.push(make(
                                &format!("native-action-{}", resolved.spec.id),
                                resolved.spec.title(),
                                top,
                                action_shortcut(keybindings, resolved.spec.id),
                                resolved.enabled,
                                None,
                                MenuCommand::Action(resolved.spec.id),
                            ));
                        }
                    }
                }
            }
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_spec_builds_all_five_menus_and_native_items() {
        let snapshot = MenuSnapshot {
            open_menu: None,
            plugins: PluginSettings::default(),
            target: ActionTarget::NoDocument,
            recents: Vec::new(),
            can_undo: false,
            can_redo: false,
            can_go_back: false,
            can_go_forward: false,
            has_closed_tab: false,
            can_split: true,
            can_close_pane: false,
            sidebar_visible: true,
        };
        let specs = build_menu_specs(&snapshot);
        let tops: Vec<&str> = specs.iter().map(|s| s.native_top).collect();
        assert_eq!(tops, ["File", "Edit", "View", "Go", "Window"]);

        let kb = KeybindingsHost::default();
        let native = native_menu_items::<()>(&snapshot, &kb, |_, _, _| {});
        assert!(native.len() >= 30);
    }
}
