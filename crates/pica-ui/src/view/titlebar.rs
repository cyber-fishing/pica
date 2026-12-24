//! One window band for navigation, document mode and actions.
use super::*;
pub(super) fn titlebar(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &Cx<WorkbenchState>,
    window_key: &WinKey,
    tabs: El,
    overlays: &mut Vec<El>,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    let studio = window.syntax_studio.is_open();
    let prefs = window.settings_panel.is_open();
    let tool = crate::workbench_chrome::actions::tool_tab(&effective_surface(window));
    let active = window_view.active_document();
    let writing = crate::workbench_chrome::actions::writing(window);
    let single = single_tab(window_view);
    let hide_ws_chrome = window.sub.session_mode.hide_workspace_chrome();
    let is_quick_note = window.sub.session_mode.is_quick_note();
    let sidebar_open = if prefs && !hide_ws_chrome {
        window.settings_panel.show_files
    } else if is_quick_note {
        !window.sub.inbox_sidebar_collapsed
    } else {
        !hide_ws_chrome && (!window.sub.sidebar_collapsed || window.search_open)
    };
    let inspector_open = outline_inspector_visible(window);
    let kit = theme.kit();
    let mut chrome_insets = cx.chrome_insets();
    chrome_insets.leading = chrome_insets.leading.max(cx.titlebar_inset());
    let usable_titlebar_w =
        window.sub.viewport_width - chrome_insets.leading - chrome_insets.trailing;
    let compact_titlebar = usable_titlebar_w < 580.0;
    rune_kit::WindowTitlebar::from_insets(chrome_insets)
        .key("workspace-titlebar")
        .height(crate::window::titlebar_band_height(chrome_insets))
        .top_padding(chrome_insets.top)
        .leading_padding(if chrome_insets.leading > 0.0 {
            10.0
        } else {
            12.0
        })
        .gap(8.0)
        .fill(theme.canvas)
        .leading(
            {
                let launcher_label = crate::i18n::tr("shell.open_launcher");
                let launcher_help = crate::i18n::tr("shell.open_launcher_help");
                if studio {
                    row()
                } else if writing || tool || window.search_open || (prefs && !hide_ws_chrome) {
                    crate::workbench_chrome::actions::leading(
                        window,
                        window_key,
                        sidebar_open,
                        theme,
                    )
                } else if hide_ws_chrome {
                    let mut lead = row().shrink_by(0.0).items_center().gap(6.0);
                    if is_quick_note {
                        lead =
                            lead.child(crate::window::sidebar_toggle_button(sidebar_open, theme));
                    }
                    if compact_titlebar {
                        lead = lead.child(crate::window::open_launcher_button(window_key, theme));
                    } else {
                        lead = lead.child(
                            button_base(
                                crate::window::TITLEBAR_OPEN_LAUNCHER_KEY,
                                launcher_label.clone(),
                                theme,
                            )
                            .help(launcher_help)
                            .px(8.0)
                            .py(4.0)
                            .radius(5.0)
                            .on_press(
                                window_key.on_tx(crate::workbench_host::show_workspace_launcher),
                            )
                            .child(
                                text(format!("← {launcher_label}"))
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            ),
                        );
                    }
                    lead.child(el().w(1.0).h(15.0).fill(theme.rule.alpha(0.75)))
                } else {
                    row()
                        .shrink_by(0.0)
                        .items_center()
                        .gap(6.0)
                        .child(crate::window::sidebar_toggle_button(sidebar_open, theme))
                        .child(crate::window::open_launcher_button(window_key, theme))
                        .child(el().w(1.0).h(15.0).fill(theme.rule.alpha(0.75)))
                }
            }
            .key("titlebar-leading"),
        )
        .tabs(if studio {
            let title = active
                .and_then(|id| window_view.document_path(id))
                .map_or_else(|| "Pica".to_owned(), |path| path.file_name().to_owned());
            row().w_full().min_w(0.).center().child(
                text(title)
                    .font(theme.label_sm)
                    .color(theme.muted)
                    .truncate()
                    .min_w(0.),
            )
        } else if writing
            && window.sub.dock.pane_count() == 1
            && let Some(id) = active
            && window_view
                .document_path(id)
                .is_some_and(|p| p.is_markdown())
        {
            let (_, mode) =
                projection_control(window_key, window_view, (id, None), theme, overlays);
            let tabs = if single {
                row()
                    .w(single_width(window_view, id) + 6.0)
                    .min_w(0.0)
                    .shrink()
                    .child(tabs)
            } else {
                tabs
            };
            let mut strip = row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .items_center()
                .child(tabs);
            if tab_is_title(window_view, id) {
                let (bookmark_count, current_line_bookmarked) = window_view
                    .document_and_pane(id)
                    .map(|(doc, pane)| {
                        let bms =
                            crate::workbench_host::resolved_bookmarks_for_doc(window, id, doc);
                        let caret_line = doc
                            .text()
                            .offset_to_point(pane.selections().primary().head)
                            .row as usize
                            + 1;
                        let marked = bms.iter().any(|b| b.line == caret_line);
                        (bms.len(), marked)
                    })
                    .unwrap_or((0, false));
                let bm_key = "location-bookmarks-btn".to_owned();
                let bm_anchor = bm_key.clone();
                let wk = window_key.clone();
                strip = strip.child(crate::bookmarks::view::bookmarks_trigger_button(
                    bm_key,
                    bookmark_count,
                    current_line_bookmarked,
                    theme,
                    move |s: &mut WorkbenchState, _tx: &mut rune::Tx| {
                        crate::workbench_host::toggle_bookmarks_popover(
                            s,
                            wk.as_str(),
                            Some(bm_anchor.as_str()),
                        );
                    },
                ));
            }
            strip.child(mode)
        } else {
            tabs
        })
        .trailing(if studio {
            row().key("titlebar-studio-spacer")
        } else if prefs || tool || window.search_open {
            crate::window::command_palette_button(state, compact_titlebar, theme).shrink_by(0.0)
        } else if writing {
            crate::workbench_chrome::actions::toggle(state, window, window_key, theme)
                .shrink_by(0.0)
        } else {
            let comments_open = inspector_open
                && window_view.window.right_inspector_tab
                    == crate::state::RightInspectorTab::Comments;
            let open_comments_count = window_view
                .window
                .sub
                .sidecar
                .active()
                .map_or(0, crate::sidecar_host::ActiveDocSidecar::open_comment_count);
            let mut tr_row = row()
                .key("titlebar-window-tools")
                .shrink_by(0.0)
                .gap(4.0)
                .items_center()
                .child(crate::window::command_palette_button(
                    state,
                    compact_titlebar,
                    theme,
                ));
            if window_view.window.sub.session_mode.is_workspace() {
                tr_row = tr_row.child(crate::window::new_window_button(theme));
            }
            if !inspector_open {
                tr_row = tr_row.child(crate::window::comments_inspector_button(
                    comments_open,
                    open_comments_count,
                    theme,
                ));
            }
            tr_row.child(crate::window::outline_inspector_button(
                inspector_open,
                theme,
            ))
        })
        .build(&kit)
}
pub(super) fn single_tab(window_view: &WindowView<'_>) -> bool {
    let window = window_view.window;
    crate::workbench_chrome::actions::writing(window)
        && window.sub.dock.pane_count() == 1
        && window.sub.dock.active().is_some_and(|p| p.tab_count() <= 1)
        && window_view.tabs().tabs().len() <= 1
}

pub(crate) fn tab_is_title(v: &WindowView<'_>, id: DocumentId) -> bool {
    let w = v.window;
    crate::workbench_chrome::actions::writing(w)
        && (w.sub.sidebar_collapsed || w.focus_writing)
        && !w.menu_expanded
        && !w.sub.dock.history.has_previous()
        && !w.sub.dock.history.has_next()
        && w.sub.return_origin.is_none()
        && v.document_path(id).is_some_and(|p| p.is_markdown())
        && !w.sub.save_errors.contains_key(&id)
        && !(w.sub.autosave.is_conflicted(id) && w.sub.hidden_conflict_docs.contains(&id))
}

pub(super) fn tab_close_button(
    key: String,
    label: String,
    icon_color: Color,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut WorkbenchState, &mut rune::Tx) + 'static,
) -> El {
    button_base(key, label, theme)
        .size(18.0, 18.0)
        .shrink_by(0.0)
        .center()
        .radius(4.0)
        .press(theme.hover)
        .on_press(on_press)
        .child(
            rune::icon(&rune_kit::glyphs::CLOSE, 10.0)
                .color(icon_color)
                .a11y_hidden(),
        )
}

/// Give a long single title room without changing the fixed-width multi-tab strip.
pub(super) fn single_width(v: &WindowView<'_>, id: DocumentId) -> f32 {
    let path = v.document_path(id).map_or("", |path| path.as_str());
    let units: usize = path
        .rsplit('/')
        .take(2)
        .flat_map(str::chars)
        .map(|c| if c.is_ascii() { 7 } else { 13 })
        .sum();
    (units as f32 + 62.).clamp(TAB_ITEM_WIDTH, 294.)
}

/// Only repeated filenames need qualification. Sort by reversed components so
/// each path shares its longest suffix with one of its two neighbors. Borrow the
/// shortest distinguishing directory suffix even across split panes.
pub(crate) fn tab_parents<'a>(
    state: &'a WindowView<'_>,
) -> std::collections::BTreeMap<DocumentId, &'a str> {
    let mut parents = std::collections::BTreeMap::new();
    if state.tabs().tabs().len() < 2 || state.window.sub.session_mode.is_quick_note() {
        return parents;
    }
    let mut paths: Vec<_> = state
        .tabs()
        .tabs()
        .iter()
        .filter_map(|&id| Some((id, state.document_path(id)?.as_str())))
        .collect();
    paths.sort_unstable_by(|(_, a), (_, b)| a.rsplit('/').cmp(b.rsplit('/')));
    for pair in paths.windows(2) {
        let [(_, a), (_, b)] = pair else { continue };
        let shared = a
            .rsplit('/')
            .zip(b.rsplit('/'))
            .take_while(|(l, r)| l == r)
            .count();
        if shared == 0 {
            continue;
        }
        for &(id, path) in pair {
            let (dirs, _) = path.rsplit_once('/').unwrap_or(("", path));
            let parent = dirs
                .rmatch_indices('/')
                .nth(shared - 1)
                .map_or(dirs, |(i, _)| &dirs[i + 1..]);
            if !parent.is_empty()
                && parents
                    .get(&id)
                    .is_none_or(|prev: &&str| prev.len() < parent.len())
            {
                parents.insert(id, parent);
            }
        }
    }
    parents
}

pub(crate) fn tab_parent_label(name: &str, theme: WorkbenchTheme) -> El {
    text(format!("{name}  / "))
        .font(theme.detail)
        .color(theme.muted)
        .max_w(62.)
        .truncate()
}

pub(crate) fn note_label(
    state: &WindowView<'_>,
    slot: crate::dock::PaneSlotId,
    id: DocumentId,
    title: &str,
) -> El {
    if state.window.sub.session_mode.is_quick_note() {
        let first = state
            .document_and_pane_in_slot(Some(slot), id)
            .map(|(doc, _, _)| {
                doc.text()
                    .chunks()
                    .flat_map(str::chars)
                    .take_while(|c| *c != '\n')
                    .take(80)
                    .collect::<String>()
            })
            .unwrap_or_default();
        let summary = first.trim_start_matches('#').trim();
        text(if summary.is_empty() {
            crate::i18n::tr("shell.new_quick_note")
        } else {
            summary.to_owned()
        })
    } else if !single_tab(state)
        && let Some(short) = timestamp_tab(title)
    {
        text(short)
    } else {
        text(title)
    }
}

// Keep the disambiguating suffix inside a fixed-width tab. Hover still shows the path.
fn timestamp_tab(title: &str) -> Option<String> {
    let stem = title.strip_suffix(".md")?;
    let stamp = stem.get(..15)?;
    let suffix = stem.get(15..)?;
    if !suffix.is_empty() {
        let n = suffix.strip_prefix('-')?.parse::<u32>().ok()?;
        if !(2..=9999).contains(&n) || suffix != format!("-{n}") {
            return None;
        }
    }
    let time = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d-%H%M").ok()?;
    Some(format!("{}{suffix}", time.format("%m-%d %H:%M")))
}

#[test]
fn timestamp_tabs_keep_sequence_numbers_and_ignore_other_titles() {
    assert_eq!(
        timestamp_tab("2026-12-13-0013-2.md").as_deref(),
        Some("12-13 00:13-2")
    );
    assert_eq!(
        timestamp_tab("2026-12-13-0013.md").as_deref(),
        Some("12-13 00:13")
    );
    assert_eq!(timestamp_tab("2026-12-13-0013-草稿.md"), None);
    assert_eq!(timestamp_tab("2026-12-13-2580.md"), None);
}
