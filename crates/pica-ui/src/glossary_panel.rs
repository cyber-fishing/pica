//! Glossary Vault browser & search overlay (`crates/pica-ui`).
//!
//! Lets the user review terms like a personal vocabulary notebook: filter by
//! tag, recently added/updated, and mastered/unmastered status, search across
//! canonical terms/aliases/summaries/notes, toggle mastered state in place, or
//! jump straight into any `.pica-glossary/<slug>.md` term note.

use std::collections::BTreeSet;
use std::rc::Rc;

use pica_workspace::{GlossaryRecord, GlossaryScope};
use rune::{Color, Cursor, El, InputMode, TextEdit, TextStyle, Tx, col, row, text, text_input};

use crate::i18n::{text as i18n_text, tr};
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

/// Maximum term rows mounted in one browser frame to keep large (2,000+) vaults instant.
const MAX_VISIBLE_ROWS: usize = 120;

/// Interactive state for the Glossary Vault browser modal.
#[derive(Clone, Debug, Default)]
pub(crate) struct GlossaryBrowserState {
    /// Whether the Glossary Browser overlay is currently open.
    pub open: bool,
    /// Search input editor across term, aliases, tags, summary, and personal body notes.
    pub query: TextEdit,
    /// Optional active tag filter.
    pub tag: Option<String>,
    /// Optional mastered filter (`None` = All, `Some(false)` = Unmastered, `Some(true)` = Mastered).
    pub mastered_filter: Option<bool>,
    /// When `true`, sorts by most recently added/updated first.
    pub sort_recent: bool,
}

impl GlossaryBrowserState {
    /// Opens the browser modal cleanly.
    pub(crate) fn open_modal(&mut self) {
        self.open = true;
    }

    /// Closes the browser modal.
    pub(crate) fn close(&mut self) {
        self.open = false;
    }

    /// Filters and sorts `records` according to the current search/tag/status criteria.
    #[must_use]
    pub(crate) fn filter_records<'a>(
        &self,
        records: &'a [GlossaryRecord],
    ) -> Vec<&'a GlossaryRecord> {
        let q = self.query.text.trim().to_lowercase();
        let want_tag = self
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase);

        let mut items: Vec<&'a GlossaryRecord> = records
            .iter()
            .filter(|rec| {
                if let Some(want_mastered) = self.mastered_filter
                    && rec.mastered != want_mastered
                {
                    return false;
                }
                if let Some(ref tag) = want_tag
                    && !rec.tags.iter().any(|t| t.to_lowercase() == *tag)
                {
                    return false;
                }
                if !q.is_empty() {
                    let matched = rec.term.to_lowercase().contains(&q)
                        || rec.aliases.iter().any(|a| a.to_lowercase().contains(&q))
                        || rec.tags.iter().any(|t| t.to_lowercase().contains(&q))
                        || rec.summary.to_lowercase().contains(&q)
                        || rec.body.to_lowercase().contains(&q);
                    if !matched {
                        return false;
                    }
                }
                true
            })
            .collect();

        if self.sort_recent {
            items.sort_by(|a, b| {
                b.modified_unix_secs
                    .cmp(&a.modified_unix_secs)
                    .then_with(|| a.term.to_lowercase().cmp(&b.term.to_lowercase()))
            });
        } else {
            items.sort_by(|a, b| {
                a.term
                    .to_lowercase()
                    .cmp(&b.term.to_lowercase())
                    .then_with(|| a.term.cmp(&b.term))
            });
        }
        items
    }
}

/// Callback mutating [`GlossaryBrowserState`] on the host.
pub(crate) type BrowserMutateHandler<S> =
    Rc<dyn Fn(&mut S, &mut dyn FnMut(&mut GlossaryBrowserState))>;
/// Lens borrowing the browser search [`TextEdit`] mutably.
pub(crate) type BrowserEditLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut TextEdit>;
/// Callback opening a glossary vault note from the browser.
pub(crate) type BrowserOpenNoteHandler<S> = Rc<dyn Fn(&mut S, String, &mut Tx)>;
/// Callback toggling `mastered` on a glossary vault note from the browser.
pub(crate) type BrowserToggleMasteredHandler<S> = Rc<dyn Fn(&mut S, String, bool, &mut Tx)>;
/// Callback closing the Glossary Vault browser modal.
pub(crate) type BrowserCloseHandler<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

type PillClickHandler<S> = Box<dyn Fn(&mut S, &mut Tx)>;

/// Callbacks supplied by the workbench host to [`glossary_browser_overlay_view`].
pub(crate) struct GlossaryBrowserActions<S: 'static> {
    pub mutate: BrowserMutateHandler<S>,
    pub edit_query: BrowserEditLens<S>,
    pub on_open_note: BrowserOpenNoteHandler<S>,
    pub on_toggle_mastered: BrowserToggleMasteredHandler<S>,
    pub on_close: BrowserCloseHandler<S>,
}

/// Builds the centered Glossary Vault browser modal overlay.
pub(crate) fn glossary_browser_overlay_view<S: 'static>(
    browser: &GlossaryBrowserState,
    records: &[GlossaryRecord],
    theme: WorkbenchTheme,
    actions: GlossaryBrowserActions<S>,
) -> El {
    let filtered = browser.filter_records(records);
    let total = records.len();
    let shown = filtered.len();

    let mut all_tags = BTreeSet::new();
    for rec in records {
        for tag in &rec.tags {
            let t = tag.trim();
            if !t.is_empty() {
                all_tags.insert(t.to_owned());
            }
        }
    }
    let tags: Vec<String> = all_tags.into_iter().take(12).collect();

    let count_label = i18n_text(
        "glossary_browser.count_summary",
        &[
            ("shown".to_owned(), shown.to_string()),
            ("total".to_owned(), total.to_string()),
        ],
        &format!("{shown} / {total} terms"),
    );

    let on_close_backdrop = Rc::clone(&actions.on_close);
    let on_close_btn = Rc::clone(&actions.on_close);
    let edit_query = Rc::clone(&actions.edit_query);

    let header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(tr("glossary_browser.title"))
                        .font(TextStyle::new(15.0, 620.0).lh(20.0))
                        .color(theme.ink)
                        .truncate(),
                )
                .child(
                    row()
                        .h(20.0)
                        .px(7.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(4.0)
                        .fill(theme.hover)
                        .child(
                            text(count_label)
                                .font(TextStyle::new(10.5, 520.0).lh(13.0).mono())
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                ),
        )
        .child(
            row()
                .key("glossary-browser-close")
                .role("button")
                .label(tr("definitions.close"))
                .w(24.0)
                .h(24.0)
                .shrink_by(0.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut S, tx| (on_close_btn)(s, tx))
                .child(
                    text("×")
                        .font(TextStyle::new(14.0, 500.0).lh(16.0))
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );

    let search_input = text_input(&browser.query, theme.ui)
        .key("glossary-browser-search")
        .role("textbox")
        .label(tr("glossary_browser.search_placeholder"))
        .placeholder(tr("glossary_browser.search_placeholder"), theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(11.0)
        .py(7.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |s: &mut S| (edit_query)(s));

    let filter_pill =
        |key: &'static str, label: String, active: bool, on_click: PillClickHandler<S>| {
            row()
                .key(key)
                .role("button")
                .label(label.clone())
                .h(24.0)
                .px(10.0)
                .shrink_by(0.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if active {
                    theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
                } else {
                    theme.hover
                })
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut S, tx| on_click(s, tx))
                .child(
                    text(label)
                        .font(TextStyle::new(11.5, if active { 600.0 } else { 480.0 }).lh(15.0))
                        .color(if active { theme.accent } else { theme.muted })
                        .a11y_hidden(),
                )
        };

    let l_all = Rc::clone(&actions.mutate);
    let l_unm = Rc::clone(&actions.mutate);
    let l_mas = Rc::clone(&actions.mutate);
    let l_rec = Rc::clone(&actions.mutate);

    let filter_row = row()
        .w_full()
        .min_w(0.0)
        .wrap()
        .items_center()
        .gap(6.0)
        .child(filter_pill(
            "glossary-filter-all",
            tr("glossary_browser.filter_all"),
            browser.mastered_filter.is_none(),
            Box::new(move |s, _| (l_all)(s, &mut |st| st.mastered_filter = None)),
        ))
        .child(filter_pill(
            "glossary-filter-unmastered",
            tr("glossary_browser.filter_unmastered"),
            browser.mastered_filter == Some(false),
            Box::new(move |s, _| (l_unm)(s, &mut |st| st.mastered_filter = Some(false))),
        ))
        .child(filter_pill(
            "glossary-filter-mastered",
            tr("glossary_browser.filter_mastered"),
            browser.mastered_filter == Some(true),
            Box::new(move |s, _| (l_mas)(s, &mut |st| st.mastered_filter = Some(true))),
        ))
        .child(filter_pill(
            "glossary-sort-recent",
            tr("glossary_browser.sort_recent"),
            browser.sort_recent,
            Box::new(move |s, _| (l_rec)(s, &mut |st| st.sort_recent = !st.sort_recent)),
        ));

    let mut card = col()
        .key("glossary-browser-card")
        .role("dialog")
        .label(tr("glossary_browser.title"))
        .w(620.0)
        .max_w(680.0)
        .max_h(580.0)
        .min_w(0.0)
        .px(18.0)
        .py(15.0)
        .gap(10.0)
        .child(header)
        .child(search_input)
        .child(filter_row);

    if !tags.is_empty() {
        let l_tag_clear = Rc::clone(&actions.mutate);
        let mut tag_strip = row()
            .w_full()
            .min_w(0.0)
            .wrap()
            .items_center()
            .gap(5.0)
            .child(
                row()
                    .key("glossary-tag-all")
                    .role("button")
                    .label(tr("glossary_browser.all_tags"))
                    .h(20.0)
                    .px(8.0)
                    .shrink_by(0.0)
                    .center()
                    .radius(4.0)
                    .cursor(Cursor::Pointer)
                    .fill(if browser.tag.is_none() {
                        theme.accent.alpha(if theme.dark { 0.18 } else { 0.12 })
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(theme.hover)
                    .on_press_tx(move |s: &mut S, _| (l_tag_clear)(s, &mut |st| st.tag = None))
                    .child(
                        text(tr("glossary_browser.all_tags"))
                            .font(TextStyle::new(10.5, 520.0).lh(14.0))
                            .color(if browser.tag.is_none() {
                                theme.accent
                            } else {
                                theme.muted
                            })
                            .a11y_hidden(),
                    ),
            );
        for (idx, tag) in tags.into_iter().enumerate() {
            let active = browser
                .tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(&tag));
            let l_tag = Rc::clone(&actions.mutate);
            let tag_val = tag.clone();
            tag_strip = tag_strip.child(
                row()
                    .key(format!("glossary-tag-{idx}"))
                    .role("button")
                    .label(format!("#{tag}"))
                    .h(20.0)
                    .px(8.0)
                    .shrink_by(0.0)
                    .center()
                    .radius(4.0)
                    .cursor(Cursor::Pointer)
                    .fill(if active {
                        theme.accent.alpha(if theme.dark { 0.20 } else { 0.13 })
                    } else {
                        theme.hover
                    })
                    .hover(theme.active_tab)
                    .on_press_tx(move |s: &mut S, _| {
                        (l_tag)(s, &mut |st| {
                            if st
                                .tag
                                .as_deref()
                                .is_some_and(|cur| cur.eq_ignore_ascii_case(&tag_val))
                            {
                                st.tag = None;
                            } else {
                                st.tag = Some(tag_val.clone());
                            }
                        });
                    })
                    .child(
                        text(format!("#{tag}"))
                            .font(TextStyle::new(10.5, 500.0).lh(14.0))
                            .color(if active { theme.accent } else { theme.muted })
                            .a11y_hidden(),
                    ),
            );
        }
        card = card.child(tag_strip);
    }

    let mut list = col().w_full().min_w(0.0).gap(6.0);
    if filtered.is_empty() {
        list = list.child(
            row().w_full().py(28.0).center().child(
                text(tr("glossary_browser.empty"))
                    .font(TextStyle::new(12.5, 450.0).lh(18.0))
                    .color(theme.muted),
            ),
        );
    } else {
        for (idx, rec) in filtered.into_iter().take(MAX_VISIBLE_ROWS).enumerate() {
            let is_legacy = rec
                .file_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == pica_workspace::LEGACY_GLOSSARY_FILE);
            let target_path = rec
                .relative_path
                .clone()
                .unwrap_or_else(|| rec.file_path.to_string_lossy().into_owned());
            let scope_badge = match rec.scope {
                GlossaryScope::Workspace => tr("glossary_browser.scope_local"),
                GlossaryScope::Global => tr("glossary_browser.scope_global"),
            };

            let mut row_actions = row().items_center().gap(6.0).shrink_by(0.0);
            if !is_legacy {
                let on_master = Rc::clone(&actions.on_toggle_mastered);
                let path_m = target_path.clone();
                let next_mastered = !rec.mastered;
                let master_label = if rec.mastered {
                    tr("definitions.unmark_mastered")
                } else {
                    tr("definitions.mark_mastered")
                };
                row_actions = row_actions.child(
                    row()
                        .key(format!("glossary-item-mastered-{idx}"))
                        .role("button")
                        .label(master_label.clone())
                        .h(22.0)
                        .px(8.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .fill(if rec.mastered {
                            theme.accent.alpha(if theme.dark { 0.18 } else { 0.12 })
                        } else {
                            theme.hover
                        })
                        .hover(theme.active_tab)
                        .on_press_tx(move |s: &mut S, tx| {
                            (on_master)(s, path_m.clone(), next_mastered, tx);
                        })
                        .child(
                            text(master_label)
                                .font(TextStyle::new(10.5, 540.0).lh(14.0))
                                .color(if rec.mastered {
                                    theme.accent
                                } else {
                                    theme.muted
                                })
                                .a11y_hidden(),
                        ),
                );
            }
            let on_open = Rc::clone(&actions.on_open_note);
            let path_open = target_path.clone();
            let open_label = tr("glossary_browser.open_note");
            row_actions = row_actions.child(
                row()
                    .key(format!("glossary-item-open-{idx}"))
                    .role("button")
                    .label(open_label.clone())
                    .h(22.0)
                    .px(8.0)
                    .shrink_by(0.0)
                    .center()
                    .radius(4.0)
                    .cursor(Cursor::Pointer)
                    .fill(Color::TRANSPARENT)
                    .hover(theme.hover)
                    .on_press_tx(move |s: &mut S, tx| (on_open)(s, path_open.clone(), tx))
                    .child(
                        text(open_label)
                            .font(TextStyle::new(10.5, 520.0).lh(14.0))
                            .color(theme.accent)
                            .a11y_hidden(),
                    ),
            );

            let mut item = col()
                .key(format!("glossary-item-{idx}"))
                .w_full()
                .min_w(0.0)
                .px(11.0)
                .py(9.0)
                .gap(4.0)
                .radius(7.0)
                .fill(theme.sunken.alpha(if theme.dark { 0.45 } else { 0.55 }))
                .border(1.0, theme.rule.alpha(0.60))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            row()
                                .grow(1.0)
                                .min_w(0.0)
                                .items_center()
                                .gap(6.0)
                                .child(
                                    text(rec.term.clone())
                                        .font(TextStyle::new(13.0, 620.0).lh(17.0))
                                        .color(theme.ink)
                                        .truncate()
                                        .min_w(0.0)
                                        .shrink(),
                                )
                                .child(
                                    row()
                                        .h(16.0)
                                        .px(5.0)
                                        .shrink_by(0.0)
                                        .center()
                                        .radius(3.0)
                                        .fill(theme.hover)
                                        .child(
                                            text(scope_badge)
                                                .font(TextStyle::new(9.5, 500.0).lh(12.0))
                                                .color(theme.muted)
                                                .a11y_hidden(),
                                        ),
                                ),
                        )
                        .child(row_actions),
                );

            if !rec.aliases.is_empty() {
                item = item.child(
                    text(rec.aliases.join(" · "))
                        .w_full()
                        .min_w(0.0)
                        .font(TextStyle::new(10.5, 450.0).lh(14.0))
                        .color(theme.muted)
                        .truncate(),
                );
            }

            item = item.child(
                text(rec.summary.clone())
                    .w_full()
                    .min_w(0.0)
                    .font(TextStyle::new(12.0, 420.0).lh(17.0))
                    .color(theme.ink.alpha(0.90))
                    .wrap_anywhere(),
            );

            if !rec.tags.is_empty() {
                let tag_line = rec
                    .tags
                    .iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join("  ");
                item = item.child(
                    text(tag_line)
                        .w_full()
                        .min_w(0.0)
                        .font(TextStyle::new(10.5, 500.0).lh(14.0))
                        .color(theme.accent.alpha(0.82))
                        .truncate(),
                );
            }

            list = list.child(item);
        }
    }

    let scroll_list = rune_kit::scroll_bar(
        &theme.kit(),
        "glossary-browser-list",
        "glossary-browser-scrollbar",
        list,
    )
    .w_full()
    .min_w(0.0)
    .h(340.0);

    card = card.child(scroll_list);

    let panel = frosted_surface(card, theme, 10.0).on_press(|_: &mut S| {});

    col()
        .key("glossary-browser-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .px(24.0)
        .py(24.0)
        .fill(Color::BLACK.alpha(if theme.dark { 0.45 } else { 0.25 }))
        .on_press_tx(move |s: &mut S, tx| (on_close_backdrop)(s, tx))
        .child(panel)
}
