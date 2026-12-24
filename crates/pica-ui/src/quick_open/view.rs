use super::*;

/// Builds the frosted, spring-animated Quick Open overlay adapted to `viewport_width`.
pub(crate) fn view_with_width<S: 'static>(
    panel: &QuickOpen,
    theme: WorkbenchTheme,
    allow_workspace_search: bool,
    viewport_width: f32,
    lens: impl Fn(&mut S) -> &mut QuickOpen + Clone + 'static,
    on_action: impl Fn(&mut S, QuickOpenAction, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if !panel.is_open() {
        return None;
    }

    let query_lens = lens.clone();
    let change_lens = lens.clone();
    let key_lens = lens.clone();
    let key_action = on_action.clone();
    let key_close = on_close.clone();
    let backdrop_close = on_close.clone();

    let mut list = col()
        .key("quick-open-list")
        .w_full()
        .max_h(340.0)
        .pr(12.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .gap(2.0);

    let visible_rows = panel.visible_rows();
    if visible_rows.is_empty() {
        let query = panel.query.text.trim().to_owned();
        if !panel.busy() && allow_workspace_search && !query.is_empty() {
            let fallback_action = on_action.clone();
            let fallback_query = query.clone();
            let label = format!("{} “{query}”", tr("menu.search_workspace"));
            list = list.child(
                button_base("quick-open-search-fallback", label.clone(), theme)
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .radius(6.0)
                    .fill(theme.active_tab)
                    .items_center()
                    .justify_between()
                    .on_press(move |state: &mut S, tx: &mut Tx| {
                        fallback_action(
                            state,
                            QuickOpenAction::SearchWorkspace(fallback_query.clone()),
                            tx,
                        );
                    })
                    .child(
                        text(label)
                            .font(theme.ui)
                            .color(theme.ink)
                            .min_w(0.)
                            .grow(1.)
                            .truncate(),
                    )
                    .child(text("Enter").font(theme.detail).color(theme.muted)),
            );
        } else {
            list = list.child(
                el().key("quick-open-empty")
                    .w_full()
                    .px(12.0)
                    .py(16.0)
                    .child(
                        text(if panel.busy() {
                            tr("search.searching")
                        } else {
                            tr("quick_open.empty")
                        })
                        .font(theme.detail)
                        .color(theme.muted),
                    ),
            );
        }
    } else {
        for (index, item) in visible_rows.iter().enumerate() {
            let selected = index == panel.selected;
            let row_action = on_action.clone();
            let action = item.action();
            let name_offset = item
                .path
                .chars()
                .count()
                .saturating_sub(item.name.chars().count());
            let recent = tr("quick_open.recent");
            let fulltext_badge = tr("quick_open.fulltext_badge");
            let badge = if item.matched_snippet.is_some() {
                fulltext_badge.as_str()
            } else if item.is_starred {
                "★"
            } else if item.is_pdf {
                "PDF"
            } else if item.is_recent {
                recent.as_str()
            } else {
                ""
            };
            let mut text_col = col().grow(1.).min_w(0.).gap(2.).child(highlighted_name(
                &item.name,
                name_offset,
                &item.positions,
                theme,
            ));
            let snippet_detail = item
                .matched_snippet
                .as_ref()
                .map(|(ln, snip)| format!("L{ln}: {snip}"));
            let context = snippet_detail
                .as_deref()
                .or(item.matched_heading.as_deref())
                .or_else(|| {
                    item.title.as_deref().filter(|s| {
                        !s.is_empty() && !s.eq_ignore_ascii_case(item.name.trim_end_matches(".md"))
                    })
                });
            let detail = match (item.directory.as_str(), context) {
                ("", None) => String::new(),
                ("", Some(title)) => title.to_owned(),
                (dir, None) => dir.to_owned(),
                (dir, Some(title)) => format!("{title}  ·  {dir}"),
            };
            if !detail.is_empty() {
                text_col = text_col.child(
                    text(detail)
                        .font(theme.caption)
                        .color(theme.muted)
                        .min_w(0.)
                        .truncate(),
                );
            }
            list = list.child(
                row()
                    .key(format!("quick-open-row-{index}"))
                    .role("option")
                    .checked(selected)
                    .focusable(true)
                    .preserve_focus_on_press(true)
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(7.0)
                    .radius(6.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .fill(if selected {
                        theme.active_tab
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover_fill(theme.hover)
                    .on_press(move |state: &mut S, tx: &mut Tx| {
                        row_action(state, action.clone(), tx);
                    })
                    .child(text_col)
                    .child(
                        text(badge)
                            .font(theme.detail)
                            .color(theme.accent)
                            .shrink_by(0.0),
                    ),
            );
        }
    }

    let show_preview = viewport_width >= 640.0;
    let preview_pane = show_preview.then(|| build_preview_pane(panel, theme));

    let mut content_row = row().w_full().min_w(0.0).gap(10.0).child(
        rune_kit::scroll_bar(
            &theme.kit(),
            "quick-open-list",
            "quick-open-scrollbar",
            list,
        )
        .grow(1.0)
        .min_w(0.0)
        .max_h(360.0),
    );
    if let Some(preview_el) = preview_pane {
        content_row = content_row.child(preview_el);
    }

    let search_input = text_input(&panel.query, theme.ui)
        .key(QUICK_OPEN_QUERY_KEY)
        .label(tr("menu.go_to_file"))
        .single_line()
        .input_mode(InputMode::Search)
        .placeholder(tr("quick_open.placeholder_enhanced"), theme.muted)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .autofocus()
        .w_full()
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, focus_color(theme))
        .on_edit(move |state: &mut S| &mut query_lens(state).query)
        .on_input_change(move |state: &mut S, tx| {
            tx.scroll_to_instant("quick-open-list", 0., 0.);
            let panel = change_lens(state);
            panel.pending_confirm = None;
            panel.selected = 0;
            panel.schedule_rank();
        });

    let mut header_col = col().w_full().min_w(0.0).gap(6.0).child(search_input);
    if !panel.query.text.trim().is_empty() {
        let mut tab_row = row().w_full().min_w(0.0).items_center().gap(4.0);
        for (tab, key, label_key) in [
            (
                QuickOpenTab::All,
                "quick-open-tab-all",
                "quick_open.tab_all",
            ),
            (
                QuickOpenTab::FilesAndHeadings,
                "quick-open-tab-files",
                "quick_open.tab_files",
            ),
            (
                QuickOpenTab::FullText,
                "quick-open-tab-content",
                "quick_open.tab_content",
            ),
        ] {
            let active = panel.tab == tab;
            let t_lens = lens.clone();
            let label = tr(label_key);
            tab_row = tab_row.child(
                button_base(key, label.clone(), theme)
                    .h(22.0)
                    .px(8.0)
                    .radius(5.0)
                    .items_center()
                    .fill(if active {
                        theme.active_tab
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover(theme.hover)
                    .on_press(move |state: &mut S, _tx: &mut Tx| {
                        t_lens(state).set_tab(tab);
                    })
                    .child(
                        text(label)
                            .font(theme.micro)
                            .color(if active { theme.ink } else { theme.muted })
                            .a11y_hidden(),
                    ),
            );
        }
        header_col = header_col.child(tab_row);
    }

    Some(spotlight_modal(
        SpotlightConfig {
            overlay_key: QUICK_OPEN_KEY,
            panel_key: "quick-open-card",
            a11y_label: tr("menu.go_to_file"),
            max_w: if show_preview { 760.0 } else { 520.0 },
            max_h: None,
            top_inset: Some(72.0),
            pad: 12.0,
            gap: 10.0,
            radius: 12.0,
            initial_scale: 0.97,
        },
        theme,
        None,
        header_col,
        false,
        content_row,
        SpotlightDismiss::BackdropTx(Box::new(move |state: &mut S, tx| backdrop_close(state, tx))),
        move |state: &mut S, event: &KeyEvent, tx| {
            let ctrl_n = event.mods.ctrl
                && (matches!(event.key, Key::Command('n'))
                    || matches!(&event.key, Key::Text(t) if t == "n"));
            let ctrl_p = event.mods.ctrl
                && (matches!(event.key, Key::Command('p'))
                    || matches!(&event.key, Key::Text(t) if t == "p"));
            if ctrl_n || ctrl_p || matches!(event.key, Key::Down | Key::Up) {
                let panel = key_lens(state);
                panel.move_selection(if ctrl_n || event.key == Key::Down {
                    1
                } else {
                    -1
                });
                tx.scroll_into_view(format!("quick-open-row-{}", panel.selected));
                return true;
            }
            match event.key {
                Key::Escape => {
                    key_close(state, tx);
                    true
                }
                Key::Enter => {
                    let action = key_lens(state).submit(allow_workspace_search);
                    if let Some(action) = action {
                        key_action(state, action, tx);
                    }
                    true
                }
                _ => false,
            }
        },
    ))
}

fn build_preview_pane(panel: &QuickOpen, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let mut pane = col()
        .key("quick-open-preview")
        .w(280.0)
        .shrink_by(0.0)
        .h(360.0)
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    let visible = panel.visible_rows();
    if let Some(selected) = visible.get(panel.selected) {
        let heading_title = selected
            .title
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&selected.name);
        pane = pane
            .child(
                text(heading_title)
                    .font(theme.heading_sm)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                text(&selected.path)
                    .font(theme.caption)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );

        if selected.is_pdf {
            pane = pane.child(
                text(tr("quick_open.preview_pdf"))
                    .font(theme.detail)
                    .color(theme.accent)
                    .wrap_anywhere(),
            );
        } else if let Some(meta) = panel.meta.get(&selected.path) {
            if !meta.headings.is_empty() {
                let mut h_col = col().w_full().min_w(0.0).gap(2.0);
                let matched = selected.matched_heading.as_deref();
                let first = matched
                    .and_then(|heading| meta.headings.iter().position(|h| h == heading))
                    .unwrap_or(0)
                    .saturating_sub(2)
                    .min(meta.headings.len().saturating_sub(5));
                for h in meta.headings.iter().skip(first).take(5) {
                    let active = matched == Some(h.as_str());
                    h_col = h_col.child(
                        text(h)
                            .font(theme.caption)
                            .color(if active { theme.accent } else { theme.muted })
                            .truncate(),
                    );
                }
                pane = pane
                    .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45)))
                    .child(h_col);
            }
            if !meta.preview.is_empty() {
                pane = pane
                    .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.45)))
                    .child(
                        text(&meta.preview)
                            .font(theme.detail)
                            .color(theme.ink.alpha(0.84))
                            .wrap_anywhere(),
                    );
            }
        }
    } else {
        pane = pane.child(
            text(tr("quick_open.preview_empty"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }
    rune_kit::ScrollBar::scroll_bar(pane, &kit)
}

fn highlighted_name(
    name: &str,
    name_offset: usize,
    positions: &[usize],
    theme: WorkbenchTheme,
) -> El {
    let mut spans = Vec::new();
    for (offset, (idx, ch)) in name.char_indices().enumerate() {
        if positions.binary_search(&(name_offset + offset)).is_ok()
            && let (Ok(start), Ok(end)) = (u32::try_from(idx), u32::try_from(idx + ch.len_utf8()))
        {
            spans.push(Span {
                start,
                end,
                color: Some(theme.accent),
                weight: Some(680.0),
                ..Span::default()
            });
        }
    }
    if spans.is_empty() {
        text(name).font(theme.ui).color(theme.ink)
    } else {
        rich(name, spans).font(theme.ui).color(theme.ink)
    }
}
