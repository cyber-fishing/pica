use std::borrow::Cow;
use std::ops::Range;

use pica_editor::ListMarker;
use rune::{Color, Cursor, El, GrowthSpec, ScrollSpec, Spring, Tx, col, el, oklch, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ScrollBar as _};

use crate::i18n::tr;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::format_bytes as format_size_bytes;

use super::state::FolderBrowserState;
use super::types::{
    ExcerptBlock, ExcerptBlockKind, FolderAction, FolderEntry, FolderEntryKind, MarkdownExcerpt,
};
use super::view::{count_label, entry_icon_el, wire_entry_clicks};
use super::{
    FOLDER_GALLERY_SCROLL_KEY, FOLDER_GRID_KEY, FOLDER_LIST_KEY, FOLDER_LIST_SCROLL_KEY,
    GALLERY_CARD_HEIGHT, GALLERY_CARD_WIDTH, LIST_ROW_HEIGHT, entry_key,
};

pub(super) fn gallery_view<S: 'static>(
    browser: &FolderBrowserState,
    theme: WorkbenchTheme,
    kit: Kit,
    inner_width: f32,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let card_width = GALLERY_CARD_WIDTH.min((inner_width - 12.0).max(120.0));
    let (count, version) = (browser.entries.len(), browser.list_version);
    let selected_key = browser.selected_path().map(entry_key);
    let scroll_live = browser.scroll_live.clone();
    let bar_kit = kit.clone();
    let (key_read, build_write, col_write, vis_write) =
        (read.clone(), write.clone(), write.clone(), write);

    col()
        .key(FOLDER_GALLERY_SCROLL_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |pos| {
            scroll_live.set(pos.offset[1].max(0.0));
        })
        .child(
            col()
                .key(FOLDER_GRID_KEY)
                .w_full()
                .pt(6.0)
                .pb(16.0)
                .gaps(14.0, 14.0)
                .on_layout_tx(move |s: &mut S, rect, tx| {
                    if rect[2].is_finite() && rect[2] > 0.0 {
                        let cols =
                            ((rect[2] + 14.0) / (card_width + 14.0)).floor().max(1.0) as usize;
                        let fb = col_write(s);
                        if fb.gallery_columns != cols.clamp(1, 6) {
                            fb.set_gallery_columns(cols);
                            return;
                        }
                    }
                    tx.live_only();
                })
                .virtual_overscan(1.0, 0.5)
                .virtual_rows_version(version)
                .virtual_selected_row(selected_key.as_deref())
                .virtual_grid(
                    count,
                    (card_width, GALLERY_CARD_HEIGHT),
                    move |s: &S, i: usize| match key_read(s).entries.get(i) {
                        Some(entry) => Cow::Owned(entry_key(&entry.path)),
                        None => Cow::Owned(format!("folder-grid-missing-{i}")),
                    },
                    move |s: &S, i: usize| {
                        let fb = read(s);
                        match fb.entries.get(i) {
                            Some(entry) => gallery_card(
                                fb,
                                entry,
                                card_width,
                                theme,
                                &kit,
                                build_write.clone(),
                                on_action.clone(),
                            ),
                            None => el().size(card_width, GALLERY_CARD_HEIGHT),
                        }
                    },
                )
                .on_visible_rows(move |s: &mut S, range: Range<usize>| {
                    vis_write(s).request_previews_for_range(range);
                    false
                }),
        )
        .scroll_bar(&bar_kit)
}

fn gallery_card<S: 'static>(
    browser: &FolderBrowserState,
    entry: &FolderEntry,
    card_width: f32,
    theme: WorkbenchTheme,
    _kit: &Kit,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let selected = browser.selected_path() == Some(entry.path.as_str());
    let hovered = browser.hovered_path.as_deref() == Some(entry.path.as_str());
    let excerpt = browser.previews.get(&entry.path);
    let is_dir = entry.kind == FolderEntryKind::Directory;

    let meta_right = if is_dir {
        entry
            .child_count
            .or_else(|| excerpt.and_then(|ex| ex.child_count))
            .map(count_label)
    } else {
        entry.size_bytes.map(format_size_bytes)
    };

    let mut card_header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(7.0)
        .child(entry_icon_el(entry.kind, 15.0, theme))
        .child(
            text(&entry.name)
                .grow(1.0)
                .min_w(0.0)
                .font(theme.ui_strong)
                .color(theme.ink)
                .truncate(),
        );
    if let Some(meta) = meta_right {
        card_header = card_header.child(
            text(meta)
                .shrink_by(0.0)
                .font(theme.caption)
                .color(theme.muted.alpha(0.82)),
        );
    }

    // Pure-tonal borderless surface elevation: strictly brighter than canvas in
    // dark mode (`paper` -> raised selected) with zero 1px card boxes (#583).
    let card_fill = if selected {
        if theme.dark {
            oklch(0.288, 0.008, 255.0)
        } else {
            theme.active_tab
        }
    } else {
        theme.paper
    };
    let card_hover = if theme.dark {
        oklch(0.275, 0.008, 255.0)
    } else {
        oklch(1.000, 0.000, 255.0)
    };
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(14.0)
        .gap(8.0)
        .radius(6.0)
        .fill(card_fill)
        .hover_fill(card_hover)
        .clip_rounded(6.0)
        .child(card_header);

    if selected {
        body = body.outline(
            1.0,
            0.0,
            theme.accent.alpha(if theme.dark { 0.45 } else { 0.40 }),
        );
    }

    if let Some(ex) = excerpt
        && !ex.blocks.is_empty()
    {
        body = body.child(excerpt_view(ex, Some(&entry.name), theme));
    } else if !is_dir && !entry.modified_label.is_empty() {
        body = body.child(
            col().w_full().min_w(0.0).grow(1.0).justify_end().child(
                text(&entry.modified_label)
                    .min_w(0.0)
                    .font(theme.caption)
                    .color(theme.muted.alpha(0.78))
                    .truncate(),
            ),
        );
    }

    let _ = hovered;
    wire_entry_clicks(
        col()
            .role("button")
            .label(entry.name.clone())
            .size(card_width, GALLERY_CARD_HEIGHT)
            .cursor(Cursor::Pointer)
            .hover_motion(Spring::snappy(0.18, 0.0), Spring::smooth(0.22, 0.0))
            .press_scale(0.985),
        entry.path.clone(),
        write,
        on_action,
    )
    .child(body.a11y_hidden())
}

fn virtual_entry_list<S: 'static>(
    browser: &FolderBrowserState,
    scroll_key: &'static str,
    list_key: &'static str,
    row_height: f32,
    kit: &Kit,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    build_row: impl Fn(&FolderBrowserState, &FolderEntry) -> El + 'static,
) -> El {
    let (count, version) = (browser.entries.len(), browser.list_version);
    let selected_key = browser.selected_path().map(entry_key);
    let scroll_live = browser.scroll_live.clone();
    let key_read = read.clone();

    col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |pos| {
            scroll_live.set(pos.offset[1].max(0.0));
        })
        .child(
            col()
                .key(list_key)
                .w_full()
                .gap(2.0)
                .growth(GrowthSpec::default())
                .virtual_overscan(1.0, 0.5)
                .virtual_rows_version(version)
                .virtual_selected_row(selected_key.as_deref())
                .virtual_rows(
                    count,
                    row_height,
                    move |s: &S, i: usize| match key_read(s).entries.get(i) {
                        Some(entry) => Cow::Owned(entry_key(&entry.path)),
                        None => Cow::Owned(format!("folder-row-missing-{i}")),
                    },
                    move |s: &S, i: usize| {
                        let fb = read(s);
                        match fb.entries.get(i) {
                            Some(entry) => build_row(fb, entry),
                            None => el().w_full().h(row_height),
                        }
                    },
                ),
        )
        .scroll_bar(kit)
}

pub(super) fn list_view<S: 'static>(
    browser: &FolderBrowserState,
    theme: WorkbenchTheme,
    kit: Kit,
    inner_width: f32,
    read: impl Fn(&S) -> &FolderBrowserState + Clone + 'static,
    write: impl Fn(&mut S) -> &mut FolderBrowserState + Clone + 'static,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let show_modified = inner_width >= 420.0;
    let show_kind = inner_width >= 340.0;
    let show_size = inner_width >= 240.0;
    let mut column_headers = row()
        .key("folder-list-header")
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            text(tr("folders.name"))
                .grow(1.0)
                .min_w(0.0)
                .font(theme.detail)
                .color(theme.muted)
                .truncate(),
        );
    if show_kind {
        column_headers = column_headers.child(
            text(tr("folders.kind"))
                .w(104.0)
                .font(theme.detail)
                .color(theme.muted),
        );
    }
    if show_size {
        column_headers = column_headers.child(
            text(tr("media_vault.folder_size_col"))
                .w(76.0)
                .font(theme.detail)
                .color(theme.muted),
        );
    }
    if show_modified {
        column_headers = column_headers.child(
            text(tr("folders.modified"))
                .w(88.0)
                .font(theme.detail)
                .color(theme.muted),
        );
    }

    let mono_detail = theme.mono_sm;
    let rows = virtual_entry_list(
        browser,
        FOLDER_LIST_SCROLL_KEY,
        FOLDER_LIST_KEY,
        LIST_ROW_HEIGHT,
        &kit,
        read,
        move |fb, entry| {
            let selected = fb.selected_path() == Some(entry.path.as_str());
            let size_text = if entry.kind == FolderEntryKind::Directory {
                entry
                    .child_count
                    .map_or_else(|| "—".to_owned(), |n| n.to_string())
            } else {
                entry
                    .size_bytes
                    .map_or_else(|| "—".to_owned(), format_size_bytes)
            };
            let mut item_row = row()
                .role("option")
                .label(entry.name.clone())
                .w_full()
                .min_w(0.0)
                .h(LIST_ROW_HEIGHT)
                .px(10.0)
                .gap(10.0)
                .radius(6.0)
                .items_center()
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(theme.hover)
                .child(entry_icon_el(entry.kind, 14.0, theme))
                .child(
                    text(&entry.name)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.tree_row_font(selected))
                        .color(theme.ink)
                        .truncate()
                        .a11y_hidden(),
                );
            if show_kind {
                item_row = item_row.child(
                    text(entry.kind.label())
                        .w(104.0)
                        .font(theme.detail)
                        .color(theme.muted)
                        .truncate()
                        .a11y_hidden(),
                );
            }
            if show_size {
                item_row = item_row.child(
                    text(size_text)
                        .w(76.0)
                        .font(mono_detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                );
            }
            if show_modified {
                item_row = item_row.child(
                    text(&entry.modified_label)
                        .w(88.0)
                        .font(mono_detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                );
            }
            wire_entry_clicks(
                item_row,
                entry.path.clone(),
                write.clone(),
                on_action.clone(),
            )
        },
    );

    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0)
        .child(column_headers)
        .child(rows)
}

fn strip_numeric_prefix(name: &str) -> &str {
    let trimmed = name.trim();
    let stripped = trimmed
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['-', '_', '.', ' ']);
    if stripped.is_empty() {
        trimmed
    } else {
        stripped
    }
}

fn excerpt_view(excerpt: &MarkdownExcerpt, card_title: Option<&str>, theme: WorkbenchTheme) -> El {
    // Drop a leading heading that repeats the folder's own title (e.g.
    // `01-计算机系统导论` -> `# 计算机系统导论`) and cap at 3 calm lines.
    let norm_title = card_title
        .map(|t| strip_numeric_prefix(t.strip_suffix(".md").unwrap_or(t)).to_ascii_lowercase());
    let filtered: Vec<&ExcerptBlock> = excerpt
        .blocks
        .iter()
        .enumerate()
        .filter(|(idx, block)| {
            if *idx == 0
                && excerpt.blocks.len() > 1
                && let Some(title) = norm_title.as_deref()
            {
                let blk = strip_numeric_prefix(&block.text).to_ascii_lowercase();
                if blk == title || (!title.is_empty() && blk.contains(title)) {
                    return false;
                }
            }
            true
        })
        .take(3)
        .map(|(_, b)| b)
        .collect();

    let wrap_prose = filtered.len() <= 2;
    let mut stack = col().w_full().min_w(0.0).min_h(0.0).pt(2.0).gap(4.0);
    for block in filtered {
        stack = stack.child(excerpt_block_view(block, wrap_prose, theme));
    }
    stack
}

fn excerpt_block_view(block: &ExcerptBlock, wrap_prose: bool, theme: WorkbenchTheme) -> El {
    let is_heading = matches!(block.kind, ExcerptBlockKind::Heading { .. });
    let is_code = matches!(block.kind, ExcerptBlockKind::Code);
    let base_font = if is_code {
        theme.mono_sm
    } else if is_heading {
        theme.caption_strong
    } else {
        theme.caption
    };

    // Keep Gallery card thumbnails serene and uniform — avoid loud link splashes.
    let mut content = text(&block.text)
        .grow(1.0)
        .min_w(0.0)
        .font(base_font)
        .color(if is_heading {
            theme.ink.alpha(0.84)
        } else {
            theme.muted.alpha(0.92)
        });
    content = if wrap_prose && !is_heading && block.marker.is_none() {
        content.wrap_anywhere().max_lines(2)
    } else {
        content.truncate()
    };

    let marker_label = block.marker.map(|m| match m {
        ListMarker::Bullet => "•".to_owned(),
        ListMarker::Ordered { number, delimiter } => format!("{number}{delimiter}"),
        ListMarker::Task { checked, .. } => if checked { "☑" } else { "☐" }.to_owned(),
    });
    let mut line = row().w_full().min_w(0.0).gap(5.0).items_start();
    if block.quoted {
        line = line
            .pl(7.0)
            .border_sides([0.0, 0.0, 0.0, 1.5], theme.rule.alpha(0.85));
    }
    if let Some(marker) = marker_label {
        line = line.child(text(marker).font(base_font).color(theme.muted.alpha(0.75)));
    }
    line.child(content)
}

pub(super) fn empty_folder_view<S: 'static>(
    folder: &str,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let target = folder.to_owned();
    col()
        .key("folder-empty")
        .w_full()
        .grow(1.0)
        .py(28.0)
        .gap(12.0)
        .items_start()
        .child(
            text(tr("folders.empty"))
                .w_full()
                .min_w(0.0)
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            Button::new(tr("workbench.new_note"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, FolderAction::NewNoteInFolder(target.clone()), tx);
                })
                .build(kit)
                .key("folder-empty-new-note"),
        )
}

pub(super) fn error_view<S: 'static>(
    error: &str,
    folder: &str,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, FolderAction, &mut Tx) + Clone + 'static,
) -> El {
    let target = folder.to_owned();
    col()
        .key("folder-error")
        .w_full()
        .py(20.0)
        .gap(10.0)
        .items_start()
        .child(
            text(error)
                .w_full()
                .min_w(0.0)
                .font(theme.ui)
                .color(theme.error)
                .wrap_anywhere(),
        )
        .child(
            Button::new(tr("folders.retry"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, FolderAction::OpenFolder(target.clone()), tx);
                })
                .build(kit)
                .key("folder-retry"),
        )
}
