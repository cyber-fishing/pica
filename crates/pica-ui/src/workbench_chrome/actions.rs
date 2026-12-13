//! Document-first window chrome. The inspector uses the same commands, filters,
//! and document selection as the keyboard palette.
use super::*;
use crate::commands::{self, CommandId as Cmd};
use crate::state::{RightInspectorTab as Tab, WindowState};
use crate::view::EDITOR_KEY;
use pica_workbench::actions::SHOW_COMMAND_PALETTE_ID;
use rune::{Key, ScrollSpec};

const QUERY: &str = "actions-query";
static LIST: Icon = Icon {
    name: "action-list",
    view: 16.,
    body: r#"<path d="M2 4h12M2 8h9M2 12h6" stroke="currentColor" stroke-linecap="round" stroke-width="1.4"/>"#,
};
pub(crate) static COMMENT: Icon = Icon {
    name: "action-comment",
    view: 16.,
    body: r#"<path d="M2 3h12v9H6l-4 2V3Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};

pub(crate) fn writing(w: &WindowState) -> bool {
    w.sub.session_mode.is_workspace()
        && w.active_document_id().is_some()
        && !w.syntax_studio.is_open()
        && !w.settings_panel.is_open()
        && matches!(effective_surface(w), ActiveSurface::Document)
}
pub(crate) fn focused(w: &WindowState) -> bool {
    writing(w) && w.focus_writing
}
/// These workbench tabs own their commands and share the compact task-page chrome.
pub(crate) fn tool_tab(surface: &ActiveSurface) -> bool {
    matches!(
        surface,
        ActiveSurface::Tasks
            | ActiveSurface::Review
            | ActiveSurface::Artifacts
            | ActiveSurface::Problems
            | ActiveSurface::FolderBrowser
    )
}

pub(crate) fn activity_visible(w: &WindowState) -> bool {
    w.sub.session_mode.is_workspace()
        && !w.syntax_studio.is_open()
        && (!w.settings_panel.is_open() || w.settings_panel.show_files)
        && !focused(w)
        && ((!writing(w) && !tool_tab(&effective_surface(w)))
            || w.menu_expanded
            || !w.sub.sidebar_collapsed
            || w.search_open)
}
pub(crate) fn leading(w: &WindowState, wk: &WinKey, sidebar_open: bool, t: WorkbenchTheme) -> El {
    let mut lead = row().items_center().gap(5.).shrink_by(0.);
    if !cfg!(target_os = "macos") {
        lead = lead.child(
            button_base("workbench-menu-toggle", tr("desk.menu"), t)
                .help(format!("{}  F10", tr("desk.menu")))
                .expanded(w.menu_expanded)
                .items_center()
                .gap(5.)
                .px(7.)
                .h(28.)
                .radius(6.)
                .hover(t.hover)
                .on_press(wk.on_win(toggle_menu))
                .child(icon(&LIST, 15.).color(t.muted))
                .children(
                    (w.sub.viewport_width >= 760.)
                        .then(|| text(tr("desk.menu")).font(t.detail).color(t.ink)),
                ),
        );
    }
    lead = lead.child(crate::window::sidebar_toggle_button(
        sidebar_open && !focused(w),
        t,
    ));
    if (sidebar_open && !focused(w)) || w.menu_expanded {
        lead = lead
            .child(crate::window::open_launcher_button(wk, t))
            .child(crate::window::new_window_button(t));
    }
    lead
}
pub(crate) fn toggle_menu(w: &mut WindowState) {
    w.focus_writing = false;
    w.menu_expanded = !w.menu_expanded;
    w.sub.open_menu = None;
    w.sub.open_submenu = None;
}
pub(crate) fn show(w: &mut WindowState, tab: Tab) {
    w.focus_writing = false;
    w.search_open = false;
    if !both_panels_fit(w) {
        w.sub.sidebar_collapsed = true;
    }
    if tab == Tab::Comments
        && w.sub.session_mode.is_workspace()
        && (!w.outline_inspector_open || w.right_inspector_tab != tab)
    {
        w.sub.sidecar.mark_disk_dirty();
    }
    w.outline_inspector_open = true;
    w.right_inspector_tab = tab;
    w.action_filter = commands::Palette::default();
}
pub(crate) fn available_commands(s: &WorkbenchState, k: &str) -> commands::Palette {
    let mut palette = commands::Palette::default();
    if let Some(view) = s.view(Some(k)) {
        palette.open();
        palette.prioritize(|id| commands::availability(&view, id).is_ok());
    }
    palette
}
pub(crate) fn invoke(s: &mut WorkbenchState, k: &str, tx: &mut Tx) {
    if let Some(w) = s.windows.get_mut(k)
        && writing(w)
        && document_tools_fit(w)
    {
        w.agent_draft = None;
        show(w, Tab::Actions);
        tx.focus(QUERY, false);
        return;
    }
    let palette = available_commands(s, k);
    if let Some(w) = s.windows.get_mut(k) {
        w.focus_writing = false;
        w.palette = palette;
        tx.focus(commands::QUERY_KEY, false);
    }
}
pub(crate) fn toggle(s: &WorkbenchState, w: &WindowState, wk: &WinKey, t: WorkbenchTheme) -> El {
    let active = outline_inspector_visible(w) && w.right_inspector_tab == Tab::Actions;
    let shortcut = s.app.keybindings.borrow().label(SHOW_COMMAND_PALETTE_ID);
    let label = if focused(w) {
        tr("desk.leave_focus")
    } else {
        tr("desk.actions")
    };
    button_base(crate::window::INSPECTOR_TOGGLE_KEY, label.clone(), t)
        .preserve_focus_on_press(true)
        .expanded(active)
        .h(30.)
        .gap(7.)
        .px(10.)
        .items_center()
        .radius(6.)
        .fill(if active {
            t.accent.alpha(0.10)
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .on_press(wk.on_tx(move |s, k, tx| {
            if let Some(w) = s.windows.get_mut(k) {
                if focused(w) {
                    w.focus_writing = false;
                    return;
                }
                if active {
                    w.outline_inspector_open = false;
                    tx.focus(EDITOR_KEY, false);
                } else if document_tools_fit(w) {
                    show(w, Tab::Actions);
                } else {
                    invoke(s, k, tx);
                }
            }
        }))
        .child(icon(&LIST, 15.).color(t.accent))
        .child(
            text(label)
                .font(t.ui_strong)
                .color(if active { t.accent } else { t.ink }),
        )
        .children(
            shortcut
                .filter(|_| w.sub.viewport_width > 1100. && !focused(w))
                .map(|hint| text(hint).font(t.micro).color(t.muted)),
        )
}

pub(crate) fn item(
    key: impl Into<String>,
    label: String,
    glyph: &'static Icon,
    hint: &str,
    t: WorkbenchTheme,
) -> El {
    button_base(key, label.clone(), t)
        .w_full()
        .min_w(0.)
        .h(34.)
        .px(8.)
        .gap(9.)
        .radius(6.)
        .items_center()
        .preserve_focus_on_press(true)
        .hover(t.hover)
        .child(icon(glyph, 15.).color(t.muted).shrink_by(0.))
        .child(
            text(label)
                .font(t.ui)
                .color(t.ink)
                .min_w(0.)
                .grow(1.)
                .truncate()
                .a11y_hidden(),
        )
        .children((!hint.is_empty()).then(|| text(hint).font(t.micro).color(t.muted).shrink_by(0.)))
}
pub(crate) fn comment_item(
    key: &'static str,
    host: &WorkbenchState,
    w: &WindowState,
    t: WorkbenchTheme,
) -> El {
    let label = tr("menu.add_comment");
    let hint = host
        .app
        .keybindings
        .borrow()
        .label(Cmd::AddComment.id())
        .unwrap_or_default();
    let show = right_inspector_width(w) >= 250. && hint.chars().count() <= 14;
    let help = if hint.is_empty() {
        label.clone()
    } else {
        format!("{label} ({hint})")
    };
    item(key, label, &COMMENT, if show { &hint } else { "" }, t).help(help)
}

pub(crate) fn group(label: &str, t: WorkbenchTheme) -> El {
    row()
        .w_full()
        .pt(13.)
        .pb(5.)
        .px(8.)
        .child(text(label).font(t.caption_strong).color(t.muted))
}
pub(crate) fn run(s: &mut WorkbenchState, k: &str, cmd: Cmd, tx: &mut Tx) {
    if s.view(Some(k))
        .is_none_or(|v| commands::availability(&v, cmd).is_err())
    {
        return;
    }
    s.with_window_mut(k, |w| w.action_filter = commands::Palette::default());
    tx.focus(EDITOR_KEY, false);
    if let Some(effect) = commands::execute(s, tx, cmd) {
        crate::workbench_host::dispatch_command_effect(s, k, effect, tx);
    }
}
fn search(w: &WindowState, wk: &WinKey, t: WorkbenchTheme) -> El {
    let input = rune::text_input(&w.action_filter.query, t.ui)
        .key(QUERY)
        .role("searchbox")
        .label(tr("desk.search"))
        .placeholder(tr("desk.search"), t.muted)
        .color(t.ink)
        .caret(t.accent, t.selection)
        .single_line()
        .input_mode(rune::InputMode::Search)
        .min_w(0.)
        .grow(1.)
        .on_edit(wk.lens(|w| w.action_filter.query_edit()))
        .on_input_change(wk.on_tx(|s, k, tx| {
            let Some(w) = s.windows.get_mut(k) else {
                return;
            };
            let mut filter = std::mem::take(&mut w.action_filter);
            if !filter.query.text.trim().is_empty() {
                filter.refilter();
                if let Some(view) = s.view(Some(k)) {
                    filter.prioritize(|id| commands::availability(&view, id).is_ok());
                }
                s.with_window_mut(k, |w| w.action_filter = filter);
            }
            tx.scroll_to_instant("desk-results", 0., 0.);
        }))
        .on_submit(wk.on_tx(|s, k, tx| {
            if let Some(cmd) = s.windows.get(k).and_then(|w| w.action_filter.selected_id()) {
                run(s, k, cmd, tx);
            }
        }));
    let key = wk.clone();
    row()
        .w_full()
        .min_w(0.)
        .h(36.)
        .px(10.)
        .items_center()
        .gap(7.)
        .radius(7.)
        .fill(t.hover)
        .on_key_preview(move |s: &mut WorkbenchState, e, tx| {
            let Some(w) = s.windows.get_mut(key.as_str()) else {
                return false;
            };
            match e.key {
                Key::Escape => {
                    w.action_filter = commands::Palette::default();
                    tx.focus(EDITOR_KEY, false);
                    true
                }
                Key::Up | Key::Down if w.action_filter.selected_id().is_some() => {
                    w.action_filter.step(e.key == Key::Down);
                    if let Some(cmd) = w.action_filter.selected_id() {
                        tx.scroll_into_view(format!("desk-result-{}", cmd.id()));
                    }
                    true
                }
                _ => false,
            }
        })
        .child(icon(&glyphs::SEARCH, 14.).color(t.muted))
        .child(input)
        .children(
            (w.action_filter.is_open() || !w.action_filter.query.text.trim().is_empty()).then(
                || {
                    button_base("desk-clear", tr("desk.clear"), t)
                        .size(22., 22.)
                        .center()
                        .radius(5.)
                        .hover(t.hover)
                        .on_press(wk.on_win_tx(|w, tx| {
                            w.action_filter = commands::Palette::default();
                            tx.focus(QUERY, false);
                        }))
                        .child(icon(&glyphs::CLOSE, 12.).color(t.muted))
                },
            ),
        )
}
fn results(w: &WindowView<'_>, wk: &WinKey, t: WorkbenchTheme) -> El {
    let filter = &w.window.action_filter;
    let mut list = col()
        .key("desk-results")
        .w_full()
        .min_w(0.)
        .min_h(0.)
        .grow(1.)
        .scroll(ScrollSpec::default())
        .scroll_anchor();
    if filter.selected_id().is_none() {
        return list.child(group(&tr("command_palette.no_match_hint"), t));
    }
    for spec in filter.matches() {
        let cmd = spec.command;
        let reason = commands::availability(w, cmd)
            .err()
            .map(commands::localized_reason);
        let enabled = reason.is_none();
        let selected = filter.selected_id() == Some(cmd);
        list = list.child(
            item(
                format!("desk-result-{}", cmd.id()),
                spec.display_title(),
                &glyphs::CHEVRON_RIGHT,
                &spec.shortcut_label(&w.window.settings_panel.keybindings()),
                t,
            )
            .disabled(!enabled)
            .opacity(if enabled { 1. } else { 0.6 })
            .fill(if selected {
                t.accent.alpha(0.11)
            } else {
                Color::TRANSPARENT
            })
            .on_press(wk.on_tx(move |s, k, tx| run(s, k, cmd, tx))),
        );
        if let Some(why) = reason {
            list = list.child(
                text(why)
                    .font(t.caption)
                    .color(t.muted)
                    .pl(32.)
                    .pb(5.)
                    .wrap_anywhere(),
            );
        }
    }
    list
}
pub(super) fn panel(
    host: &WorkbenchState,
    v: &WindowView<'_>,
    wk: &WinKey,
    t: WorkbenchTheme,
) -> El {
    let w = v.window;
    if let Some(form) = super::agent::view(v, wk, t) {
        return form;
    }
    let selected = v
        .active_document()
        .and_then(|id| v.document_and_pane(id))
        .is_some_and(|(_, p)| !p.selections().primary().is_empty());
    let (object, context) = crate::view::context_controls(host, v, wk, t)
        .map_or((None, None), |(obj, el)| (obj, Some(el)));
    let title = if let Some(key) = object {
        tr(key)
    } else if selected {
        tr("desk.selection")
    } else {
        tr("desk.document")
    };
    let header = row()
        .w_full()
        .items_center()
        .gap(6.)
        .h(36.)
        .pl(3.)
        .child(
            text(title)
                .font(t.heading_sm)
                .color(t.ink)
                .grow(1.)
                .min_w(0.)
                .truncate(),
        )
        .child(
            button_base("desk-close", tr("desk.close"), t)
                .size(26., 26.)
                .center()
                .radius(5.)
                .hover(t.hover)
                .on_press(wk.on_win_tx(|w, tx| {
                    w.outline_inspector_open = false;
                    tx.focus(EDITOR_KEY, false);
                }))
                .child(icon(&glyphs::CLOSE, 13.).color(t.muted)),
        );
    let panel = col()
        .key("actions-panel")
        .w_full()
        .h_full()
        .min_w(0.)
        .min_h(0.)
        .px(13.)
        .py(10.)
        .gap(6.)
        .child(header)
        .child(search(w, wk, t));
    if !w.action_filter.query.text.trim().is_empty() || w.action_filter.is_open() {
        return panel.child(results(v, wk, t));
    }

    let mut body = col()
        .key("desk-body")
        .w_full()
        .min_w(0.)
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec::default());

    if (selected || object.is_some()) && context.is_some() {
        body = body.children(context);
    } else {
        body = body.child(group(&tr("desk.common"), t));
        if commands::availability(v, Cmd::AddComment).is_ok() {
            body = body.child(
                comment_item("desk-comment", host, w, t)
                    .on_press(wk.on_tx(|s, k, tx| run(s, k, Cmd::AddComment, tx))),
            );
        }
        if commands::availability(v, Cmd::FormatDocument).is_ok()
            && !v.projection().is_some_and(|p| p.is_read_only())
        {
            body = body.child(
                item(
                    "format-doc-btn",
                    tr("desk.format"),
                    &glyphs::SPARKLE,
                    &host
                        .app
                        .keybindings
                        .borrow()
                        .label(Cmd::FormatDocument.id())
                        .unwrap_or_default(),
                    t,
                )
                .on_press(wk.on_tx(|s, k, tx| {
                    format_active_document_with_feedback(s, k, tx);
                })),
            );
        }
        body = body
            .child(
                item(
                    "history-open-btn",
                    tr("desk.history"),
                    &crate::local_history::ICON_HISTORY,
                    &host
                        .app
                        .keybindings
                        .borrow()
                        .label(Cmd::LocalHistory.id())
                        .unwrap_or_default(),
                    t,
                )
                .on_press(wk.on_tx(|s, k, tx| run(s, k, Cmd::LocalHistory, tx))),
            )
            .children(context);
        // Keep document management out of the tools for a specific selection.
        body = body.child(group("Agent", t));
        for (key, label, glyph, cmd) in [
            (
                "desk-review",
                "desk.review",
                &glyphs::CHECK,
                Cmd::OpenReview,
            ),
            (
                "desk-artifacts",
                "desk.artifacts",
                &glyphs::COPY,
                Cmd::OpenArtifacts,
            ),
        ] {
            if commands::availability(v, cmd).is_ok() {
                let count = w.sub.review.pending_count();
                let hint = if cmd == Cmd::OpenReview && count > 0 {
                    crate::i18n::tr_fmt!("workbench.pending", count => count)
                } else {
                    String::new()
                };
                body = body.child(
                    item(key, tr(label), glyph, &hint, t)
                        .on_press(wk.on_tx(move |s, k, tx| run(s, k, cmd, tx))),
                );
            }
        }
        body = body
            .child(group(&tr("desk.workspace_tools"), t))
            .child(
                item("desk-focus", tr("desk.focus"), &LIST, "", t).on_press(wk.on_win_tx(
                    |w, tx| {
                        w.focus_writing = true;
                        w.menu_expanded = false;
                        tx.focus(EDITOR_KEY, false);
                    },
                )),
            )
            .child(
                item("desk-all", tr("desk.all"), &LIST, "", t).on_press(wk.on_tx(|s, k, tx| {
                    let palette = available_commands(s, k);
                    if let Some(w) = s.windows.get_mut(k) {
                        w.action_filter = palette;
                    }
                    tx.focus(QUERY, false);
                })),
            );
    }
    use pica_settings::McpWriteMode;
    let mode = w.settings_panel.applied_settings().mcp.write_mode;
    let access = match mode {
        McpWriteMode::ReadOnly => "desk.locked",
        McpWriteMode::InlineReview => "desk.inline",
        McpWriteMode::ReviewRequired => "desk.required",
        McpWriteMode::AutoApply => "desk.auto",
    };
    panel.child(body).child(
        item(
            crate::status_chrome::STATUS_AGENT_LOCK_KEY,
            tr("desk.permission"),
            &glyphs::LOCK,
            &tr(access),
            t,
        )
        .help(tr(if mode == McpWriteMode::ReadOnly {
            "status.agent_ro_locked_tip"
        } else {
            "status.agent_ro_unlocked_tip"
        }))
        .on_press(wk.on_tx(|s, k, tx| run(s, k, Cmd::ToggleAgentReadOnly, tx))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TestRuntime, TestWorkbench, cmd_shift_key};
    use crate::window::{INSPECTOR_TOGGLE_KEY, TITLEBAR_SIDEBAR_KEY};

    fn note(width: f32) -> TestRuntime {
        TestWorkbench::new()
            .with_file("旅行/潮汐笔记.md", "# 潮汐笔记\n\n观察潮池。")
            .open_markdown("旅行/潮汐笔记.md")
            .live()
            .boot((width, 840.), false)
    }

    #[test]
    fn writing_defaults_and_keyboard_return_paths() {
        let mut rt = note(1380.);
        let id = rt.active_doc();
        let before = rt.doc_text(id);
        for key in ["navigation-column", "activity-bar", "workbench-menubar"] {
            assert!(!rt.has_key(key), "{key}");
        }
        for key in [
            "actions-panel",
            "desk-comment",
            "desk-outline",
            "inspector-tab-bar",
            "desk-tasks",
            "projection-control",
            "document-title",
        ] {
            assert!(rt.has_key(key), "{key}");
        }
        rt.click_settle("desk-all");
        assert!(rt.has_key("desk-results"));
        rt.click_settle("desk-clear");
        assert!(rt.has_key("desk-comment"));
        rt.press_key(Key::Text("no_such_action_592".into()));
        assert!(!rt.has_key("desk-comment"));
        rt.press_key(Key::Escape);
        assert!(rt.element(EDITOR_KEY).focused);
        rt.click_settle("desk-focus");
        assert!(!rt.has_key("actions-panel") && !rt.has_key("status-bar"));
        rt.press_key(Key::Escape);
        assert!(rt.has_key("actions-panel") && rt.has_key("status-bar"));
        if !cfg!(target_os = "macos") {
            rt.press_key(Key::Function(10));
            assert!(rt.has_key("workbench-menubar"));
            rt.press_key(Key::Escape);
            assert!(!rt.has_key("workbench-menubar"));
        }
        assert!(rt.main_win().search_host.outline().path().is_none());
        rt.click_settle("desk-outline");
        assert!(rt.settle_until(2_000, 5, |r| {
            matches!(
                r.state.windows[crate::state::MAIN_WINDOW_KEY]
                    .search_host
                    .outline()
                    .phase(),
                crate::workspace_search::OutlinePhase::Ready
            )
        }));
        rt.click_settle("inspector-tab-actions");
        assert!(rt.main_win().search_host.outline().path().is_none());
        rt.click_settle("desk-close");
        assert!(!rt.has_key("actions-panel"));
        rt.press(cmd_shift_key('p'));
        assert!(rt.element(QUERY).focused);
        assert_eq!(rt.doc_text(id), before);
    }

    #[test]
    fn split_tools_follow_the_pane_clicked_including_the_inactive_view_menu() {
        use crate::state::MAIN_WINDOW_KEY;
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("课上/笔记.md", "左栏")
            .with_file("课后/笔记.md", "右栏")
            .open_markdown("课上/笔记.md")
            .enable_all_plugins()
            .live()
            .boot_strict((1300., 780.), true);
        let left = rt.active_doc();
        rt.press_cmd('\\');
        rt.with_tx(|s, tx| {
            crate::workbench_host::open_workspace_path(
                s,
                MAIN_WINDOW_KEY,
                "课后/笔记.md",
                false,
                tx,
            )
            .unwrap()
        });
        rt.settle_frames(5);
        let right = rt.active_doc();
        assert_ne!(left, right);
        assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
        rt.settle();
        assert!(rt.has_text("课上  / ") && rt.has_text("课后  / "));
        for key in [
            "actions-panel",
            "format-doc-btn",
            "history-open-btn",
            "projection-control",
            "pane-1-projection-control",
            "document-title",
            "pane-1-document-title",
        ] {
            assert_eq!(
                rt.elements()
                    .iter()
                    .filter(|e| e.key.as_deref() == Some(key))
                    .count(),
                1,
                "{key}"
            );
        }
        for key in ["workbench-menubar", "activity-bar", "pane-1-tab-overflow"] {
            assert!(!rt.has_key(key), "{key}");
        }
        rt.click_settle("pane-1-projection-control");
        rt.click_settle("projection-reading");
        assert_eq!(rt.active_doc(), left);
        assert!(!rt.has_key("format-doc-btn"));
        rt.click_settle("pane-2-projection-control");
        rt.click_settle("projection-live");
        assert_eq!(rt.active_doc(), right);
        rt.select_range(0.."右栏".len());
        rt.click_settle("selection-bold");
        assert_eq!(rt.doc_text(left), "左栏");
        assert_eq!(rt.doc_text(right), "**右栏**");
        rt.click_settle("selection-comment");
        let anchor = rt
            .main_win()
            .sub
            .comments_panel
            .composer_anchor
            .as_ref()
            .unwrap();
        assert_eq!(anchor.doc_id, right);
        assert_eq!(anchor.selector.exact, "右栏");
        assert!(
            rt.element(crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY)
                .focused
        );
        rt.click_settle("inspector-tab-actions");
        rt.click_settle("desk-close");
        assert!(!rt.has_key("actions-panel"));
        rt.press(cmd_shift_key('p'));
        assert!(rt.element(QUERY).focused);
        rt.press_key(Key::Escape);
        assert!(rt.element(EDITOR_KEY).focused);
        assert_eq!(rt.active_doc(), right);
    }

    #[test]
    fn tab_titles_and_overflow_disambiguate_only_the_matching_path_suffix() {
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("A/课堂/笔记.md", "first")
            .with_file("B/课堂/笔记.md", "second")
            .with_file("B/课堂/复习.md", "third")
            .open_markdown("A/课堂/笔记.md")
            .open_markdown("B/课堂/笔记.md")
            .open_markdown("B/课堂/复习.md")
            .live()
            .boot_strict((1250., 780.), false);
        assert!(rt.has_text("A/课堂  / ") && rt.has_text("B/课堂  / "));
        rt.click_settle("tab-overflow-btn");
        assert!(rt.has_text("A/课堂 / 笔记.md") && rt.has_text("B/课堂 / 笔记.md"));
        assert!(!rt.has_text("课堂 / 复习.md"));
        rt.click_settle("tab-overflow-item-1");
        assert_eq!(rt.active_text(), "second");
        rt.press_cmd('w');
        rt.settle();
        assert!(!rt.has_text("A/课堂  / "));
    }

    #[test]
    fn split_at_narrow_width_keeps_search_and_comments_reachable() {
        for (width, panes) in [(720., 2), (910., 3)] {
            let mut rt = note(width);
            for _ in 1..panes {
                rt.press_cmd('\\');
            }
            rt.settle();
            assert_eq!(rt.main_win().sub.dock.columns(), panes);
            assert!(!rt.has_key("actions-panel"));
            rt.click_settle(INSPECTOR_TOGGLE_KEY);
            assert!(rt.element(commands::QUERY_KEY).focused);
            rt.press_key(Key::Escape);
            rt.press(cmd_shift_key('m'));
            rt.settle();
            assert!(
                rt.element(crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY)
                    .focused
            );
        }
    }

    #[test]
    fn task_page_has_one_entry_and_keeps_disclosure_state_across_tabs() {
        use pica_workbench::tasks::{Completion, Scope, TaskKind};
        let mut rt = note(1380.);
        let id = rt.active_doc();
        let tasks = &mut rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .tasks;
        let token = tasks.begin(TaskKind::Export, Scope::Workspace, "Export");
        tasks.finish(token, Completion::Succeeded, "done", vec![], []);
        let toggle = format!("task-details-toggle-{}", token.id.0);
        let actor = format!("task-actor-{}", token.id.0);
        rt.click_settle("desk-tasks");
        assert!(rt.has_key("task-center-page"));
        rt.click_settle(&toggle);
        assert!(rt.has_key(&actor));
        rt.click_settle(&format!("tab-{id:?}"));
        assert!(rt.has_key("actions-panel"));
        assert!(!rt.has_key("desk-tasks") && !rt.has_key("status-tasks"));
        rt.click_settle("surface-tab-page:tasks");
        assert!(rt.has_key(&actor));
        rt.click_settle("close-surface-tab-page:tasks");
        assert!(rt.has_key("desk-tasks") && !rt.has_key("status-tasks"));
        rt.click_settle("desk-close");
        assert!(rt.has_key("status-tasks"));
        rt.click_settle("status-tasks");
        assert!(rt.has_key("task-center-empty"));
    }

    #[test]
    fn compact_workspace_chooses_one_panel_and_preserves_access_to_commands() {
        let mut rt = note(900.);
        rt.click_settle("desk-focus");
        rt.click_settle(TITLEBAR_SIDEBAR_KEY);
        assert!(rt.has_key("navigation-column") && !rt.has_key("actions-panel"));
        rt.click_settle(INSPECTOR_TOGGLE_KEY);
        assert!(rt.has_key("actions-panel") && !rt.has_key("navigation-column"));
        let mut rt = note(760.);
        rt.click_settle(INSPECTOR_TOGGLE_KEY);
        assert!(rt.element(commands::QUERY_KEY).focused);
    }
}
