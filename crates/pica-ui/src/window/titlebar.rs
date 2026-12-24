//! Shared title bar controls.

use rune::{El, Tx, icon, text};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, glyphs};

use super::lifecycle::open_workspace_window;
use super::shortcuts::open_command_palette;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

pub(crate) const NEW_WINDOW_KEY: &str = "new-workspace-window";
pub(crate) const COMMANDS_KEY: &str = "open-command-palette";
pub(crate) const TITLEBAR_SIDEBAR_KEY: &str = "titlebar-toggle-sidebar";
pub(crate) const TITLEBAR_OPEN_LAUNCHER_KEY: &str = "titlebar-open-launcher";
pub(crate) const INSPECTOR_TOGGLE_KEY: &str = "toggle-outline-inspector";
pub(crate) const COMMENTS_TOGGLE_KEY: &str = "toggle-comments-inspector";

static ICON_COMMENTS: rune::Icon = rune::Icon {
    name: "pica-titlebar-comments",
    view: 16.0,
    body: r#"<path d="M3 3.5H13C13.6 3.5 14 3.9 14 4.5V10.5C14 11.1 13.6 11.5 13 11.5H7.2L4.2 13.8V11.5H3C2.4 11.5 2 11.1 2 10.5V4.5C2 3.9 2.4 3.5 3 3.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};

/// Dedicated command-prompt glyph (`>_`) for Command Palette (#598 D8), reserving
/// the magnifying glass strictly for Search.
static ICON_COMMAND_PALETTE: rune::Icon = rune::Icon {
    name: "pica-titlebar-command-palette",
    view: 16.0,
    body: r#"<path d="M3.5 5L6.8 8L3.5 11M8.2 11H12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

fn titlebar_icon_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: String,
    help: String,
    pressed: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .pressed(pressed)
        .label(label)
        .help(help)
        .on_press(on_press)
        .build(&kit)
        .cursor(rune::Cursor::Pointer)
        .preserve_focus_on_press(true)
        .key(key)
}
pub(crate) fn sidebar_toggle_button(open: bool, theme: WorkbenchTheme) -> El {
    let label = crate::i18n::tr("status.toggle_sidebar");
    let shortcut = if cfg!(target_os = "macos") {
        "⌘⇧B"
    } else {
        "Ctrl+Shift+B"
    };
    titlebar_icon_btn(
        TITLEBAR_SIDEBAR_KEY,
        &rune_kit::shell::SIDEBAR,
        label.clone(),
        format!("{label}  {shortcut}"),
        open,
        theme,
        |state, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            crate::workbench_host::dispatch_status_action(
                state,
                &key,
                crate::status_chrome::StatusAction::ToggleSidebar,
                tx,
            );
        },
    )
    .preserve_focus_on_press(true)
}

/// Titlebar Workspace Launcher / workspace-switcher icon button.
///
/// Shares the same `GhostMuted` hover/press chrome as sibling titlebar controls
/// while exposing explicit Launcher / Switch Workspace label and hover help so
/// it is never confused with the sidebar file tree or a file-info button.
pub(crate) fn open_launcher_button(window_key: &crate::state::WinKey, theme: WorkbenchTheme) -> El {
    let label = crate::i18n::tr("shell.open_launcher");
    let help = crate::i18n::tr("shell.open_launcher_help");
    titlebar_icon_btn(
        TITLEBAR_OPEN_LAUNCHER_KEY,
        &glyphs::FOLDER,
        label,
        help,
        false,
        theme,
        window_key.on_tx(crate::workbench_host::show_workspace_launcher),
    )
}

pub(crate) fn comments_inspector_button(
    open_comments: bool,
    open_count: usize,
    theme: WorkbenchTheme,
) -> El {
    let label = crate::i18n::tr("panels.comments");
    let on_press = |state: &mut WorkbenchState, tx: &mut Tx| {
        let key = WorkbenchState::event_key(tx).to_owned();
        crate::workbench_host::toggle_comments_inspector(state, &key, tx);
    };
    if open_count == 0 {
        return titlebar_icon_btn(
            COMMENTS_TOGGLE_KEY,
            &ICON_COMMENTS,
            label.clone(),
            label,
            open_comments,
            theme,
            on_press,
        );
    }
    button_base(
        COMMENTS_TOGGLE_KEY,
        format!("{label} ({open_count})"),
        theme,
    )
    .help(label)
    .checked(open_comments)
    .h(26.0)
    .px(7.0)
    .gap(4.0)
    .items_center()
    .radius(6.0)
    .fill(if open_comments {
        theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
    } else {
        rune::Color::TRANSPARENT
    })
    .on_press(on_press)
    .child(
        icon(&ICON_COMMENTS, 13.5)
            .color(if open_comments {
                theme.accent
            } else {
                theme.muted
            })
            .a11y_hidden(),
    )
    .child(
        text(open_count.to_string())
            .font(theme.mono_xs)
            .color(if open_comments {
                theme.accent
            } else {
                theme.muted
            })
            .a11y_hidden(),
    )
}

pub(crate) fn outline_inspector_button(open: bool, theme: WorkbenchTheme) -> El {
    let label = crate::i18n::tr("panels.outline");
    titlebar_icon_btn(
        INSPECTOR_TOGGLE_KEY,
        &rune_kit::shell::INSPECTOR,
        label.clone(),
        label,
        open,
        theme,
        |state, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            if let Some(w) = state.windows.get_mut(&key) {
                w.outline_inspector_open = !w.outline_inspector_open;
            }
        },
    )
}

pub(crate) fn new_window_button(theme: WorkbenchTheme) -> El {
    titlebar_icon_btn(
        NEW_WINDOW_KEY,
        &glyphs::PLUS,
        crate::i18n::tr("shell.new_window_btn"),
        crate::i18n::tr("menu.new_window"),
        false,
        theme,
        open_workspace_window,
    )
}

/// Opens the closed command registry in the originating native window, displaying
/// its live bound shortcut from `KeybindingStore` rather than a hardcoded chord (#542).
///
/// When `compact` is `true` (narrow viewports such as `NOTEBOOK_MIN_SIZE` with
/// Windows caption insets), collapses to a crisp search icon button while
/// preserving `COMMANDS_KEY`, accessible `label`, and shortcut tooltip.
pub(crate) fn command_palette_button(
    state: &WorkbenchState,
    compact: bool,
    theme: WorkbenchTheme,
) -> El {
    let shortcut = state
        .app
        .keybindings
        .borrow()
        .label(pica_workbench::actions::SHOW_COMMAND_PALETTE_ID);
    let label = crate::i18n::tr("command_palette.title");
    let help = match shortcut.as_deref() {
        Some(sc) => format!("{}  {sc}", crate::i18n::tr("menu.command_palette")),
        None => crate::i18n::tr("menu.command_palette"),
    };
    let btn = button_base(COMMANDS_KEY, label, theme)
        .help(help)
        .h(26.0)
        .px(if compact { 7.0 } else { 8.0 })
        .gap(if compact { 0.0 } else { 5.0 })
        .items_center()
        .radius(6.0)
        .fill(theme.hover)
        .hover(theme.active_tab)
        .press(theme.active_tab)
        .on_press(|state: &mut WorkbenchState, tx: &mut Tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            open_command_palette(state, &key, tx);
        })
        .child(
            icon(&ICON_COMMAND_PALETTE, 12.0)
                .color(theme.muted)
                .a11y_hidden(),
        );
    if compact {
        btn
    } else {
        btn.children(shortcut.map(|sc| {
            text(sc)
                .font(theme.mono_xs)
                .color(theme.muted)
                .a11y_hidden()
        }))
    }
}
