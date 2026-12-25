use rune::{Color, Cursor, El, KeyEvent, Tx, col, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, glyphs};

use crate::i18n::{self, tr};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, button_base, notice_banner};

use super::excerpt::parent_folder;
use super::state::FolderBrowserState;
use super::types::{FolderAction, FolderEntryKind, FolderViewMode, breadcrumb_segments};
use super::view_items::{empty_folder_view, error_view, gallery_view, list_view};
use super::{
    FOLDER_BACK_KEY, FOLDER_BROWSER_KEY, FOLDER_FORWARD_KEY, FOLDER_GITIGNORED_KEY,
    FOLDER_MODE_SWITCH_KEY, FOLDER_NEW_NOTE_KEY, FOLDER_SORT_KEY, FOLDER_UP_KEY, entry_key,
};

/// Builds the complete Rune-native Folder Browser view (header + Gallery / List
/// layout).
#[cfg(test)]
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    view_with_nav(state, theme, false, false, 960.0, read, write, on_action)
}

/// Builds the Folder Browser view with navigation history Back/Forward controls (#544).
#[allow(clippy::too_many_arguments)]
pub(crate) fn view_with_nav<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    can_go_back: bool,
    can_go_forward: bool,
    pane_width: f32,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let browser = read(state);
    let kit = theme.kit();
    let pad_x = if pane_width < 360.0 { 12.0 } else { 20.0 };
    let inner_width = (pane_width - pad_x * 2.0).max(120.0);
    let header = header_view(
        browser,
        can_go_back,
        can_go_forward,
        theme,
        &kit,
        write.clone(),
        on_action.clone(),
    );

    let content = if let Some(err) = &browser.error {
        error_view(err, &browser.folder, theme, &kit, on_action.clone())
    } else if browser.entries.is_empty() {
        empty_folder_view(&browser.folder, theme, &kit, on_action.clone())
    } else {
        match browser.mode {
            FolderViewMode::Gallery => gallery_view(
                browser,
                theme,
                kit,
                inner_width,
                read,
                write.clone(),
                on_action.clone(),
            ),
            FolderViewMode::List => list_view(
                browser,
                theme,
                kit,
                inner_width,
                read,
                write.clone(),
                on_action.clone(),
            ),
        }
    };

    col()
        .key(FOLDER_BROWSER_KEY)
        .role("document")
        .label(tr("folders.title"))
        .focusable(true)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .px(pad_x)
        .py(16.0)
        .gap(12.0)
        .fill(theme.canvas)
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let (consumed, action, selected_path) = {
                let fb = write(s);
                let (consumed, action) = fb.dispatch_key(ev);
                (consumed, action, fb.selected_path().map(str::to_owned))
            };
            if let Some(action) = action {
                on_action(s, action, tx);
            } else if consumed && let Some(path) = selected_path {
                tx.scroll_into_view(entry_key(&path));
            }
            consumed
        })
        .child(header)
        .child(content)
}

pub(super) fn count_label(count: usize) -> String {
    i18n::tr_fmt!("folders.count", count => count)
}

pub(super) fn entry_icon_el(kind: FolderEntryKind, size: f32, theme: WorkbenchTheme) -> El {
    let (glyph, color) = match kind {
        FolderEntryKind::Directory => (&glyphs::FOLDER, theme.ink),
        FolderEntryKind::Markdown => (&glyphs::FILE_TEXT, theme.muted),
        FolderEntryKind::Image => (&glyphs::FILE_IMAGE, theme.muted),
        FolderEntryKind::Pdf | FolderEntryKind::Media | FolderEntryKind::Other => {
            (&glyphs::FILE, theme.muted)
        }
    };
    icon(glyph, size).color(color).shrink_by(0.0).a11y_hidden()
}

pub(super) fn wire_entry_clicks<S: 'static>(
    element: El,
    path: String,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let (p1, w1, a1) = (path.clone(), write.clone(), on_action.clone());
    element
        .on_press(move |s: &mut S, tx: &mut Tx| {
            if let Some(action) = w1(s).click_entry(&p1, false) {
                a1(s, action, tx);
            }
        })
        .on_double_press(move |s: &mut S, tx: &mut Tx| {
            if let Some(action) = write(s).click_entry(&path, true) {
                on_action(s, action, tx);
            }
        })
}

fn header_view<S: 'static>(
    browser: &FolderBrowserState,
    can_go_back: bool,
    can_go_forward: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let mut crumbs = row()
        .key("folder-breadcrumbs")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .flex_wrap();
    if can_go_back {
        let back_action = on_action.clone();
        crumbs = crumbs.child(
            Button::new("←")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(tr("menu.go_back"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    back_action(s, FolderAction::GoBack, tx);
                })
                .build(kit)
                .key(FOLDER_BACK_KEY)
                .label(tr("menu.go_back")),
        );
    }
    if can_go_forward {
        let fwd_action = on_action.clone();
        crumbs = crumbs.child(
            Button::new("→")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(tr("menu.go_forward"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    fwd_action(s, FolderAction::GoForward, tx);
                })
                .build(kit)
                .key(FOLDER_FORWARD_KEY)
                .label(tr("menu.go_forward")),
        );
    }
    if !browser.folder.is_empty() {
        let (up_target, up_action) = (parent_folder(&browser.folder), on_action.clone());
        crumbs = crumbs.child(
            Button::new("↑")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(tr("folders.up"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    up_action(s, FolderAction::OpenFolder(up_target.clone()), tx);
                })
                .build(kit)
                .key(FOLDER_UP_KEY),
        );
    }

    let root_label = if browser.workspace_name.is_empty() {
        tr("files.workspace_root")
    } else {
        browser.workspace_name.clone()
    };
    let segments = breadcrumb_segments(&browser.folder, &root_label);
    let last_idx = segments.len().saturating_sub(1);
    for (idx, (path, label)) in segments.into_iter().enumerate() {
        if idx > 0 {
            crumbs = crumbs.child(text("›").font(theme.detail).color(theme.muted));
        }
        if idx == last_idx {
            crumbs = crumbs.child(
                text(label)
                    .key(format!("folder-crumb-{idx}"))
                    .min_w(0.0)
                    .font(theme.heading_md)
                    .color(theme.ink)
                    .truncate(),
            );
        } else {
            let click_action = on_action.clone();
            crumbs = crumbs.child(
                Button::new(label)
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        click_action(s, FolderAction::OpenFolder(path.clone()), tx);
                    })
                    .build(kit)
                    .key(format!("folder-crumb-{idx}")),
            );
        }
    }

    let (new_folder, new_action) = (browser.folder.clone(), on_action.clone());
    let new_note_btn = Button::new(tr("workbench.new_note"))
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            new_action(s, FolderAction::NewNoteInFolder(new_folder.clone()), tx);
        })
        .build(kit)
        .key(FOLDER_NEW_NOTE_KEY);

    let count_text = text(count_label(browser.entries.len()))
        .key("folder-item-count")
        .font(theme.caption)
        .color(theme.muted);

    let gitignore_label = tr(if browser.show_gitignored {
        "media_vault.folder_hide_ignored"
    } else {
        "media_vault.folder_show_ignored"
    });
    let gitignore_ink = if browser.show_gitignored {
        theme.ink
    } else {
        theme.muted
    };
    let gitignore_btn = button_base(FOLDER_GITIGNORED_KEY, gitignore_label.clone(), theme)
        .checked(browser.show_gitignored)
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .items_center()
        .radius(6.0)
        .fill(if browser.show_gitignored {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(theme.hover)
        .help(tr(if browser.show_gitignored {
            "files.hide_gitignored"
        } else {
            "files.show_gitignored"
        }))
        .on_press(move |s: &mut S, tx: &mut Tx| on_action(s, FolderAction::ToggleGitIgnored, tx))
        .child(
            icon(
                if browser.show_gitignored {
                    &glyphs::EYE
                } else {
                    &glyphs::EYE_OFF
                },
                12.0,
            )
            .color(gitignore_ink)
            .a11y_hidden(),
        )
        .child(
            text(gitignore_label)
                .font(theme.caption)
                .color(gitignore_ink)
                .a11y_hidden(),
        );

    // Pure-tonal borderless segmented switcher (sleek 11.5px, recessed tray + lifted active pill).
    let mut mode_switch = row()
        .key(FOLDER_MODE_SWITCH_KEY)
        .role("radiogroup")
        .label(tr("folders.title"))
        .h(26.0)
        .px(2.0)
        .py(2.0)
        .gap(2.0)
        .items_center()
        .radius(7.0)
        .fill(theme.sunken);
    for mode in FolderViewMode::ALL {
        let active = browser.mode == mode;
        let label = tr(mode.i18n_key());
        let mode_write = write.clone();
        mode_switch = mode_switch.child(
            row()
                .key(format!("folder-mode-{}", mode.index()))
                .role("radio")
                .label(label.clone())
                .checked(active)
                .focusable(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    if theme.dark {
                        theme.raised
                    } else {
                        theme.paper
                    }
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if active {
                    if theme.dark {
                        theme.raised
                    } else {
                        theme.paper
                    }
                } else {
                    theme.hover
                })
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    let fb = mode_write(s);
                    if fb.set_mode(mode)
                        && let Some(sel) = fb.selected_path()
                    {
                        tx.scroll_into_view(entry_key(sel));
                    }
                })
                .child(
                    text(label)
                        .font(if active {
                            theme.caption_strong
                        } else {
                            theme.caption
                        })
                        .color(if active { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    let sort_label = tr(browser.sort.i18n_key());
    let sort_btn = button_base(FOLDER_SORT_KEY, sort_label.clone(), theme)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(6.0)
        .fill(theme.sunken)
        .hover_fill(theme.hover)
        .on_press(move |s: &mut S| {
            let fb = write(s);
            fb.set_sort(fb.sort.toggle());
        })
        .child(
            text(sort_label)
                .font(theme.caption)
                .color(theme.muted)
                .a11y_hidden(),
        );

    let mut header = col()
        .key("folder-header")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pb(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(crumbs)
                .child(new_note_btn),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
                .child(
                    row()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .child(count_text)
                        .child(gitignore_btn),
                )
                .child(
                    row()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(8.0)
                        .child(mode_switch)
                        .child(sort_btn),
                ),
        );

    if let Some(diag) = &browser.rule_diagnostics {
        let warning = i18n::tr_fmt!("folders.rules_warning", error => diag.clone());
        header = header.child(notice_banner(
            "folder-rules-warning",
            warning,
            Tone::Warning,
            theme,
        ));
    }
    header
}
