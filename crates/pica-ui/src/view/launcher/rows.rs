//! Launcher list row renderers: command rows, pinned/recent workspaces, and recent files.

use std::path::Path;

use rune::{Color, Cursor, El, TextStyle, Tx, col, row, text};

use super::input::open_relocate_workspace_dialog;
use crate::state::{WinKey, WorkbenchState};
use crate::theme::WorkbenchTheme;

pub(super) static ICON_QUICK_WRITE: rune::Icon = rune::Icon {
    name: "pica-launcher-quick-write",
    view: 16.0,
    body: r#"<path d="M11.6 2.4L13.6 4.4L6.1 11.9L3.2 12.8L4.1 9.9L11.6 2.4Z" stroke="currentColor" stroke-linejoin="round"/><path d="M9.8 4.2L11.8 6.2" stroke="currentColor"/>"#,
};

fn display_compact_path(path: &Path) -> String {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from);
    if let Some(home_dir) = home
        && let Ok(rel) = path.strip_prefix(&home_dir)
    {
        if rel.as_os_str().is_empty() {
            return "~".to_owned();
        }
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

fn enter_pill(theme: WorkbenchTheme) -> El {
    text("↵")
        .font(theme.mono_xs)
        .color(theme.muted)
        .shrink_by(0.0)
        .a11y_hidden()
}

fn shortcut_hint(label: &str, selected: bool, theme: WorkbenchTheme) -> El {
    text(label)
        .font(theme.caption)
        .color(if selected {
            theme.ink
        } else {
            theme.muted.alpha(0.85)
        })
        .shrink_by(0.0)
        .a11y_hidden()
}

type LauncherPressHandler = Box<dyn Fn(&mut WorkbenchState, &mut Tx)>;

#[derive(Clone, Copy)]
pub(super) struct LauncherCtx<'a> {
    pub(super) digits: bool,
    pub(super) index: usize,
    pub(super) wk: &'a WinKey,
    pub(super) theme: WorkbenchTheme,
    pub(super) kit: &'a rune_kit::Kit,
}

impl LauncherCtx<'_> {
    #[allow(clippy::too_many_arguments)]
    fn option_row(
        &self,
        key: String,
        is_selected: bool,
        icon: &'static rune::Icon,
        icon_size: f32,
        icon_color: Color,
        title: String,
        title_font: TextStyle,
        title_color: Color,
        subtitle: Option<String>,
        pad_r: f32,
        pad_y: f32,
        gap: f32,
        trailing: El,
        on_press: Option<LauncherPressHandler>,
    ) -> El {
        let theme = self.theme;
        let row_fill = if is_selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        };
        let row_hover = if is_selected {
            theme.active_tab
        } else {
            theme.hover
        };

        let mut el_row = row()
            .key(key)
            .role("option")
            .a11y_selected(is_selected)
            .focusable(true)
            .label(title.clone())
            .w_full()
            .min_w(0.0)
            .pl(10.0)
            .pr(pad_r)
            .py(pad_y)
            .gap(gap)
            .items_center()
            .justify_between()
            .radius(6.0)
            .fill(row_fill);
        if let Some(handler) = on_press {
            el_row = el_row
                .cursor(Cursor::Pointer)
                .hover(row_hover)
                .on_press(move |s: &mut WorkbenchState, tx: &mut Tx| handler(s, tx));
        }

        let icon_badge = row()
            .size(20.0, 20.0)
            .center()
            .shrink_by(0.0)
            .child(rune::icon(icon, icon_size).color(icon_color));

        let text_block = if let Some(sub) = subtitle {
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(title)
                        .font(title_font)
                        .color(title_color)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(
                    text(sub)
                        .font(theme.caption)
                        .color(theme.muted)
                        .truncate()
                        .a11y_hidden(),
                )
        } else {
            text(title)
                .font(title_font)
                .color(title_color)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden()
        };

        el_row
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(10.0)
                    .items_center()
                    .child(icon_badge)
                    .child(text_block),
            )
            .children((self.digits && self.index < 9).then(|| {
                shortcut_hint(&(self.index + 1).to_string(), is_selected, theme)
                    .key(format!("launcher-digit-{}", self.index + 1))
            }))
            .child(trailing)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn command_row(
        &self,
        key: String,
        is_selected: bool,
        icon: &'static rune::Icon,
        icon_size: f32,
        icon_color: Color,
        title: String,
        title_font: TextStyle,
        subtitle: Option<String>,
        pad_y: f32,
        shortcut: &str,
        on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
    ) -> El {
        let mut trailing = row()
            .shrink_by(0.0)
            .gap(6.0)
            .items_center()
            .child(shortcut_hint(shortcut, is_selected, self.theme));
        if is_selected {
            trailing = trailing.child(enter_pill(self.theme));
        }
        self.option_row(
            key,
            is_selected,
            icon,
            icon_size,
            icon_color,
            title,
            title_font,
            self.theme.ink,
            subtitle,
            10.0,
            pad_y,
            10.0,
            trailing,
            Some(Box::new(on_press)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn recent_row(
        &self,
        key: String,
        path: &Path,
        exists: bool,
        is_selected: bool,
        icon: &'static rune::Icon,
        icon_size: f32,
        icon_color: Color,
        pad_y: f32,
        forget_key: String,
        also_unpin: bool,
        extra_trailing: Option<El>,
        on_press: Option<LauncherPressHandler>,
    ) -> El {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.display().to_string(), str::to_owned);
        let parent_text = path.parent().map_or_else(String::new, display_compact_path);
        let fgt_path = path.to_path_buf();

        let mut trailing = row().shrink_by(0.0).gap(4.0).items_center();
        if exists && is_selected {
            trailing = trailing.child(enter_pill(self.theme));
        }
        if let Some(extra) = extra_trailing {
            trailing = trailing.child(extra);
        }
        trailing = trailing.child(crate::ui_kit::icon_button(
            forget_key,
            "×",
            crate::i18n::tr("welcome.forget"),
            22.0,
            self.theme,
            self.wk.on_win(move |w| {
                w.sub.session_persistence.forget_recent(&fgt_path);
                if also_unpin && w.sub.session_persistence.is_workspace_pinned(&fgt_path) {
                    w.sub
                        .session_persistence
                        .toggle_pinned_workspace(fgt_path.clone());
                }
            }),
        ));

        self.option_row(
            key,
            is_selected,
            icon,
            icon_size,
            icon_color,
            name,
            self.theme.ui_strong,
            if exists {
                self.theme.ink
            } else {
                self.theme.muted
            },
            Some(parent_text),
            8.0,
            pad_y,
            8.0,
            trailing,
            on_press,
        )
    }

    pub(super) fn recent_workspace_row(
        &self,
        key: String,
        path: &Path,
        pinned: bool,
        exists: bool,
        ws_idx: usize,
        is_selected: bool,
    ) -> El {
        let theme = self.theme;
        let extra = if exists {
            let pin_path = path.to_path_buf();
            crate::ui_kit::button_base(
                format!("welcome-pin-{ws_idx}"),
                crate::i18n::tr(if pinned {
                    "welcome.unpin_workspace"
                } else {
                    "welcome.pin_workspace"
                }),
                theme,
            )
            .size(22.0, 22.0)
            .center()
            .radius(5.0)
            .on_press(self.wk.on_win(move |w| {
                w.sub
                    .session_persistence
                    .toggle_pinned_workspace(pin_path.clone());
            }))
            .child(
                text(if pinned { "★" } else { "☆" })
                    .font(theme.detail)
                    .color(if pinned { theme.accent } else { theme.muted })
                    .a11y_hidden(),
            )
        } else {
            let wk_rel = self.wk.clone();
            let rel_path = path.to_path_buf();
            row()
                .shrink_by(0.0)
                .gap(4.0)
                .items_center()
                .child(
                    rune_kit::Badge::new(crate::i18n::tr("welcome.missing"))
                        .variant(rune_kit::BadgeVariant::Warning)
                        .build(self.kit)
                        .a11y_hidden(),
                )
                .child(
                    rune_kit::Button::new(crate::i18n::tr("welcome.relocate"))
                        .variant(rune_kit::ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .on_press(move |_s: &mut WorkbenchState, tx: &mut Tx| {
                            open_relocate_workspace_dialog(&wk_rel, rel_path.clone(), tx);
                        })
                        .build(self.kit)
                        .cursor(rune::Cursor::Pointer)
                        .key(format!("welcome-relocate-{ws_idx}")),
                )
        };
        let on_press: Option<LauncherPressHandler> = exists.then(|| {
            let open_path = path.to_path_buf();
            Box::new(self.wk.on_tx(move |s, k, tx| {
                crate::workbench_host::open_recent_path(s, k, &open_path, tx);
            })) as LauncherPressHandler
        });
        let icon_color = if exists && (is_selected || pinned) {
            theme.accent
        } else if exists {
            theme.muted
        } else {
            theme.muted.alpha(0.6)
        };
        self.recent_row(
            key,
            path,
            exists,
            is_selected,
            &rune_kit::glyphs::FOLDER,
            14.5,
            icon_color,
            7.0,
            format!("welcome-forget-{ws_idx}"),
            true,
            Some(extra),
            on_press,
        )
    }

    pub(super) fn recent_file_row(
        &self,
        key: String,
        path: &Path,
        exists: bool,
        file_idx: usize,
        is_selected: bool,
    ) -> El {
        let on_press: Option<LauncherPressHandler> = exists.then(|| {
            let open_p = path.to_path_buf();
            Box::new(self.wk.on_tx(move |s, k, tx| {
                crate::workbench_host::open_single_file_mode(s, k, open_p.clone(), tx);
            })) as LauncherPressHandler
        });
        let icon_color = if is_selected {
            self.theme.accent
        } else {
            self.theme.muted
        };
        self.recent_row(
            key,
            path,
            exists,
            is_selected,
            &rune_kit::glyphs::FILE,
            13.5,
            icon_color,
            6.0,
            format!("welcome-file-forget-{file_idx}"),
            false,
            None,
            on_press,
        )
    }
}
