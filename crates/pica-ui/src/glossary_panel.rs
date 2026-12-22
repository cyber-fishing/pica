//! Glossary Vault browser & search overlay (`crates/pica-ui`).
//!
//! Lets the user review terms like a personal vocabulary notebook: filter by
//! tag, recently added/updated, and mastered/unmastered status, search across
//! canonical terms/aliases/summaries/notes, toggle mastered state in place, or
//! jump straight into any `.pica-glossary/<slug>.md` term note.

use std::collections::BTreeSet;
use std::rc::Rc;

use pica_workspace::{GlossaryRecord, GlossaryScope};
use rune::{Color, El, InputMode, TextEdit, Tx, col, row, text};

use crate::i18n::{tr, tr_fmt};
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::ui_kit::{
    Tone, action_chip_tx, empty_state, icon_button_tx, single_line_input, status_badge,
};

/// Focus key for the glossary browser search field.
pub(crate) const GLOSSARY_SEARCH_KEY: &str = "glossary-browser-search";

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
    let count_label =
        tr_fmt!("glossary_browser.count_summary", shown => filtered.len(), total => records.len());

    let tags: Vec<String> = records
        .iter()
        .flat_map(|rec| rec.tags.iter())
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(12)
        .collect();

    let (on_close_backdrop, on_close_btn) =
        (Rc::clone(&actions.on_close), Rc::clone(&actions.on_close));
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
                        .font(theme.heading_md)
                        .color(theme.ink)
                        .truncate(),
                )
                .children(
                    (!records.is_empty()).then(|| status_badge(count_label, Tone::Subtle, theme)),
                ),
        )
        .child(icon_button_tx(
            "glossary-browser-close",
            "×",
            tr("definitions.close"),
            24.0,
            theme,
            move |s: &mut S, tx| (on_close_btn)(s, tx),
        ));

    let search_input = single_line_input(
        GLOSSARY_SEARCH_KEY,
        &browser.query,
        InputMode::Search,
        tr("glossary_browser.search_placeholder"),
        true,
        theme,
        move |s: &mut S| (edit_query)(s),
    )
    .label(tr("glossary_browser.search_placeholder"));

    let make_filter =
        |key: &'static str, label: String, active: bool, f: fn(&mut GlossaryBrowserState)| {
            let mutate = Rc::clone(&actions.mutate);
            let tone = if active { Tone::Accent } else { Tone::Subtle };
            action_chip_tx(
                key,
                label,
                tone,
                active,
                false,
                theme,
                move |s: &mut S, _| {
                    (mutate)(s, &mut |st| f(st));
                },
            )
        };

    let filter_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(make_filter(
            "glossary-filter-all",
            tr("glossary_browser.filter_all"),
            browser.mastered_filter.is_none(),
            |st| st.mastered_filter = None,
        ))
        .child(make_filter(
            "glossary-filter-unmastered",
            tr("glossary_browser.filter_unmastered"),
            browser.mastered_filter == Some(false),
            |st| st.mastered_filter = Some(false),
        ))
        .child(make_filter(
            "glossary-filter-mastered",
            tr("glossary_browser.filter_mastered"),
            browser.mastered_filter == Some(true),
            |st| st.mastered_filter = Some(true),
        ))
        .child(make_filter(
            "glossary-sort-recent",
            tr("glossary_browser.sort_recent"),
            browser.sort_recent,
            |st| st.sort_recent = !st.sort_recent,
        ));

    let mut card = col()
        .key("glossary-browser-card")
        .role("dialog")
        .label(tr("glossary_browser.title"))
        .w_full()
        .max_w(620.0)
        .max_h(580.0)
        .min_w(0.0)
        .px(18.0)
        .py(15.0)
        .gap(10.0)
        .child(header)
        .children((!records.is_empty()).then_some(search_input))
        .children((!records.is_empty()).then_some(filter_row));

    if !tags.is_empty() {
        let l_tag_clear = Rc::clone(&actions.mutate);
        let all_active = browser.tag.is_none();
        let mut tag_strip = row()
            .w_full()
            .min_w(0.0)
            .wrap()
            .items_center()
            .gap(5.0)
            .child(action_chip_tx(
                "glossary-tag-all",
                tr("glossary_browser.all_tags"),
                if all_active {
                    Tone::Accent
                } else {
                    Tone::Neutral
                },
                all_active,
                false,
                theme,
                move |s: &mut S, _| (l_tag_clear)(s, &mut |st| st.tag = None),
            ));
        for (idx, tag) in tags.into_iter().enumerate() {
            let active = browser
                .tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(&tag));
            let l_tag = Rc::clone(&actions.mutate);
            let tag_val = tag.clone();
            tag_strip = tag_strip.child(action_chip_tx(
                format!("glossary-tag-{idx}"),
                format!("#{tag}"),
                if active { Tone::Accent } else { Tone::Subtle },
                active,
                false,
                theme,
                move |s: &mut S, _| {
                    (l_tag)(s, &mut |st| {
                        st.tag = (!st
                            .tag
                            .as_deref()
                            .is_some_and(|cur| cur.eq_ignore_ascii_case(&tag_val)))
                        .then(|| tag_val.clone());
                    });
                },
            ));
        }
        card = card.child(tag_strip);
    }

    let mut list = col().w_full().min_w(0.0).gap(6.0);
    if filtered.is_empty() {
        list = list.child(empty_state(
            "glossary-browser-empty",
            if records.is_empty() {
                tr("glossary_browser.first_term")
            } else {
                tr("glossary_browser.empty")
            },
            records
                .is_empty()
                .then(|| tr("glossary_browser.collect_hint")),
            theme,
        ));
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
            let scope_badge = tr(match rec.scope {
                GlossaryScope::Workspace => "glossary_browser.scope_local",
                GlossaryScope::Global => "glossary_browser.scope_global",
            });

            let mut row_actions = row().items_center().gap(6.0).shrink_by(0.0);
            if !is_legacy {
                let on_master = Rc::clone(&actions.on_toggle_mastered);
                let path_m = target_path.clone();
                let next_mastered = !rec.mastered;
                let master_label = tr(if rec.mastered {
                    "definitions.unmark_mastered"
                } else {
                    "definitions.mark_mastered"
                });
                row_actions = row_actions.child(action_chip_tx(
                    format!("glossary-item-mastered-{idx}"),
                    master_label,
                    if rec.mastered {
                        Tone::Success
                    } else {
                        Tone::Subtle
                    },
                    rec.mastered,
                    false,
                    theme,
                    move |s: &mut S, tx| (on_master)(s, path_m.clone(), next_mastered, tx),
                ));
            }
            let on_open = Rc::clone(&actions.on_open_note);
            let path_open = target_path;
            row_actions = row_actions.child(action_chip_tx(
                format!("glossary-item-open-{idx}"),
                tr("glossary_browser.open_note"),
                Tone::Accent,
                false,
                false,
                theme,
                move |s: &mut S, tx| (on_open)(s, path_open.clone(), tx),
            ));

            let mut item = col()
                .key(format!("glossary-item-{idx}"))
                .w_full()
                .min_w(0.0)
                .px(4.0)
                .py(9.0)
                .gap(4.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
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
                                        .font(theme.ui_strong)
                                        .color(theme.ink)
                                        .truncate()
                                        .min_w(0.0)
                                        .shrink(),
                                )
                                .child(status_badge(scope_badge, Tone::Subtle, theme)),
                        )
                        .child(row_actions),
                );

            if !rec.aliases.is_empty() {
                item = item.child(
                    text(rec.aliases.join(" · "))
                        .w_full()
                        .min_w(0.0)
                        .font(theme.micro)
                        .color(theme.muted)
                        .truncate(),
                );
            }

            item = item.child(
                text(rec.summary.clone())
                    .w_full()
                    .min_w(0.0)
                    .font(theme.detail)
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
                        .font(theme.micro)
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
    .h(if records.is_empty() { 104.0 } else { 340.0 });

    let panel = frosted_surface(card.child(scroll_list), theme, 10.0)
        .w_full()
        .max_w(620.0)
        .on_press(|_: &mut S| {});

    col()
        .key("glossary-browser-overlay")
        .role("presentation")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .px(24.0)
        .py(24.0)
        .fill(Color::BLACK.alpha(if theme.dark { 0.45 } else { 0.25 }))
        .modal(true, |_: &mut S| {})
        .on_press(move |s: &mut S, tx: &mut Tx| (on_close_backdrop)(s, tx))
        .child(panel)
}
