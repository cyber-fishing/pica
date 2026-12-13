use std::fmt;
use std::rc::Rc;

#[cfg(test)]
use pica_workspace::DocumentId;
use pica_workspace::WorkspacePath;
use rune::{Color, El, InputMode, ScrollSpec, Span, TextStyle, Tx, col, row, text, text_input};

use super::search::{OpenRequest, SearchPhase, SearchRow, WorkspaceSearch};
use super::{
    OUTLINE_EMPTY_KEY, OUTLINE_LOADING_KEY, OUTLINE_NO_DOCUMENT_KEY, SEARCH_CASE_KEY,
    SEARCH_EMPTY_KEY, SEARCH_FIELD_KEY, SEARCH_IDLE_KEY, SEARCH_KEY, SEARCH_REGEX_KEY,
    SEARCH_RESULTS_KEY, SEARCH_STATUS_KEY, SEARCH_WORD_KEY, search_file_key, search_hit_key,
};

/// Rune-native colours and type for the two panels.
///
/// These mirror the workbench's restrained tokens so the panels sit in the
/// same visual system without this module depending on the shell's private
/// theme type. A host may override any public field.
#[derive(Clone, Copy, Debug)]
pub struct SearchPalette {
    /// Whether dark surfaces are active.
    pub dark: bool,
    /// Panel background.
    pub canvas: Color,
    /// Field and row background.
    pub paper: Color,
    /// Primary text.
    pub ink: Color,
    /// Secondary text.
    pub muted: Color,
    /// Hover wash.
    pub hover: Color,
    /// Selected or active wash.
    pub active: Color,
    /// The single accent: focus, caret markers and match emphasis.
    pub accent: Color,
    /// Error text.
    pub error: Color,
    /// Row type.
    pub ui: TextStyle,
    /// Supporting type.
    pub detail: TextStyle,
}

impl SearchPalette {
    /// Derives the panel palette from the shared [`crate::theme::WorkbenchTheme`].
    #[must_use]
    pub fn from_theme(theme: crate::theme::WorkbenchTheme) -> Self {
        Self {
            dark: theme.dark,
            canvas: theme.canvas,
            paper: theme.paper,
            ink: theme.ink,
            muted: theme.muted,
            hover: theme.hover,
            active: theme.active_tab,
            accent: theme.accent,
            error: theme.error,
            ui: theme.ui,
            detail: theme.detail,
        }
    }

    /// Resolves the palette for the current system appearance.
    #[cfg(test)]
    #[must_use]
    pub fn new(dark: bool) -> Self {
        Self::from_theme(crate::theme::WorkbenchTheme::new(dark))
    }
}

type SearchLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut WorkspaceSearch>;
pub(super) type OpenAny<S> = Rc<dyn Fn(&mut S, OpenRequest, &mut Tx) -> Result<(), String>>;
pub(super) type ReportAny<S> = Rc<dyn Fn(&mut S, String, &mut Tx)>;
pub(super) type ScheduleAny<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// Builds the workspace search panel styled with an explicit [`SearchPalette`].
pub fn search_view_with_palette<S, E>(
    search: &WorkspaceSearch,
    palette: SearchPalette,
    search_lens: impl for<'a> Fn(&'a mut S) -> &'a mut WorkspaceSearch + 'static,
    schedule: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<(), E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    let lens: SearchLens<S> = Rc::new(search_lens);
    let schedule: ScheduleAny<S> = Rc::new(schedule);
    let open: OpenAny<S> = Rc::new(move |state, request, tx| {
        open(state, request, tx).map_err(|error| error.to_string())
    });
    let report: ReportAny<S> = Rc::new(report);

    let field = text_input(&search.query, palette.ui)
        .key(SEARCH_FIELD_KEY)
        .role("searchbox")
        .label(crate::i18n::tr("search.in_workspace"))
        .help(crate::i18n::tr("search.empty_description"))
        .placeholder(crate::i18n::tr("search.in_workspace"), palette.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(palette.ink)
        .caret(palette.accent, palette.active)
        .w_full()
        .px(10.0)
        .py(6.0)
        .fill(palette.paper)
        .radius(6.0)
        .focus_ring(1.5, 1.0, palette.accent)
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).query_edit()
        })
        .on_input_change({
            let schedule = Rc::clone(&schedule);
            move |host, tx| schedule(host, tx)
        })
        .on_key_preview({
            let lens = Rc::clone(&lens);
            move |host: &mut S, e, tx| {
                if matches!(e.key, rune::Key::Up | rune::Key::Down)
                    && let Some(key) = lens(host).step_hit(e.key == rune::Key::Down)
                {
                    tx.scroll_into_view(key);
                    true
                } else {
                    false
                }
            }
        })
        .on_submit({
            let lens = Rc::clone(&lens);
            let open = Rc::clone(&open);
            let report = Rc::clone(&report);
            move |host, tx| {
                if let Some(request) = lens(host).selected_request() {
                    activate(host, request, &open, &report, tx);
                }
            }
        });

    // Keep every source reachable without rendering hundreds of matching lines
    // from the first document. Expansion only changes presentation.
    let total = search
        .rows()
        .iter()
        .map(|item| match item {
            SearchRow::File { path, count } => 1 + if search.expanded(path) { *count } else { 1 },
            SearchRow::Hit { .. } => 0,
        })
        .sum();
    let mut body = col().w_full().min_w(0.).gap(6.);
    match search.phase() {
        SearchPhase::Idle => body = body.child(idle_guidance(palette)),
        SearchPhase::Ready { hits: 0, .. } => {
            body = body.child(no_matches(search.query(), palette));
        }
        _ => {}
    }
    let mut cursor = 0;
    let mut visible = 0;
    while let Some(SearchRow::File { path, count }) = search.rows().get(cursor) {
        let expanded = search.expanded(path);
        let mut group = col().w_full().min_w(0.).radius(9.).py(3.);
        let shown = if expanded { *count } else { 1 };
        for (offset, item) in search.rows()[cursor..=cursor + shown].iter().enumerate() {
            let mut result = result_row(
                item,
                visible,
                total,
                palette,
                Rc::clone(&open),
                Rc::clone(&report),
            );
            if search.selected_hit == Some(cursor + offset) {
                group = group.fill(palette.accent.alpha(0.09));
                result = result.a11y_selected(true).fill(palette.accent.alpha(0.07));
            }
            group = group.child(result);
            visible += 1;
        }
        if *count > 1 {
            let lens = Rc::clone(&lens);
            let target = path.clone();
            let title = if expanded {
                crate::i18n::tr("search.collapse_hits")
            } else {
                crate::i18n::tr_fmt!("search.more_hits", count => count - 1)
            };
            group = group.child(
                row()
                    .key(format!("search-more-{}", path.as_str()))
                    .role("button")
                    .label(title.clone())
                    .focusable(true)
                    .min_h(26.0)
                    .px(10.0)
                    .items_center()
                    .radius(5.0)
                    .hover(palette.hover)
                    .focus_ring(1.5, 1.0, palette.accent)
                    .on_press(move |s: &mut S| lens(s).toggle_group(&target))
                    .child(
                        text(title)
                            .font(palette.detail)
                            .color(palette.accent)
                            .a11y_hidden(),
                    ),
            );
        }
        body = body.child(group);
        cursor += count + 1;
    }

    let opts = search.options();
    let option_chip = |key: &'static str,
                       short: &'static str,
                       label: String,
                       active: bool,
                       toggle: Box<dyn Fn(&mut WorkspaceSearch)>| {
        let lens = Rc::clone(&lens);
        let schedule = Rc::clone(&schedule);
        row()
            .key(key)
            .role("checkbox")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .preserve_focus_on_press(true)
            .min_h(24.0)
            .px(7.0)
            .center()
            .radius(4.0)
            .fill(if active {
                palette.active
            } else {
                palette.paper
            })
            .checked(active)
            .hover(palette.hover)
            .focus_ring(1.5, 1.0, palette.accent)
            .on_press(move |host: &mut S, tx: &mut Tx| {
                if tx.focused() != Some(SEARCH_FIELD_KEY) {
                    tx.focus(SEARCH_FIELD_KEY, false);
                }
                toggle(lens(host));
                schedule(host, tx);
            })
            .child(
                text(short)
                    .font(palette.detail)
                    .color(if active {
                        palette.accent
                    } else {
                        palette.muted
                    })
                    .a11y_hidden(),
            )
    };
    let options_row = row()
        .w_full()
        .px(14.0)
        .pb(10.0)
        .gap(6.0)
        .items_center()
        .child(option_chip(
            SEARCH_CASE_KEY,
            "Aa",
            crate::i18n::tr("search.case"),
            opts.case_sensitive,
            Box::new(|s| {
                s.toggle_case_sensitive();
            }),
        ))
        .child(option_chip(
            SEARCH_WORD_KEY,
            "ab",
            crate::i18n::tr("search.whole_word"),
            opts.whole_word,
            Box::new(|s| {
                s.toggle_whole_word();
            }),
        ))
        .child(option_chip(
            SEARCH_REGEX_KEY,
            ".*",
            crate::i18n::tr("search.regex"),
            opts.regex,
            Box::new(|s| {
                s.toggle_regex();
            }),
        ));

    let (summary, failed) = summary(search);
    col()
        .key(SEARCH_KEY)
        .role("region")
        .label(crate::i18n::tr("search.in_workspace"))
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(palette.canvas)
        .child(
            row()
                .w_full()
                .px(14.0)
                .pt(14.0)
                .pb(10.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(crate::i18n::tr("search.sources"))
                        .font(palette.ui)
                        .color(palette.ink),
                )
                .child(
                    text(summary.clone())
                        .key(SEARCH_STATUS_KEY)
                        .role("status")
                        .label(summary)
                        .min_w(0.0)
                        .shrink()
                        .wrap_anywhere()
                        .font(palette.detail)
                        .color(if failed { palette.error } else { palette.muted }),
                ),
        )
        .child(row().w_full().px(14.0).pb(8.0).child(field))
        .child(options_row)
        .child(
            col()
                .key(SEARCH_RESULTS_KEY)
                .role("listbox")
                .label(crate::i18n::tr("search.in_workspace"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(8.0)
                .py(8.0)
                .scroll(ScrollSpec::default())
                .scroll_anchor()
                .child(body),
        )
}

pub(super) fn activate<S>(
    host: &mut S,
    request: OpenRequest,
    open: &OpenAny<S>,
    report: &ReportAny<S>,
    tx: &mut Tx,
) -> bool {
    match open(host, request, tx) {
        Ok(_) => true,
        Err(error) => {
            report(host, error, tx);
            false
        }
    }
}

fn result_row<S: 'static>(
    row_value: &SearchRow,
    index: usize,
    count: usize,
    palette: SearchPalette,
    open: OpenAny<S>,
    report: ReportAny<S>,
) -> El {
    match row_value {
        SearchRow::File { path, count: hits } => {
            let request = OpenRequest::new(path.clone(), None);
            row()
                .key(search_file_key(path))
                .role("option")
                .label(crate::i18n::tr_fmt!("search.source_hits", path => path.as_str(), count => hits))
                .position_in_set(index + 1, count)
                .focusable(true)
                .w_full()
                .min_h(30.0)
                .px(10.0)
                .items_center()
                .radius(4.0)
                .hover(palette.hover)
                .press(palette.hover)
                .focus_ring(1.5, 1.0, palette.accent)
                .on_press(move |host: &mut S, tx: &mut Tx| {
                    activate(host, request.clone(), &open, &report, tx);
                })
                .gap(6.)
                .child(text(path.file_name()).font(palette.ui).color(palette.ink).truncate().min_w(0.).grow(1.).a11y_hidden())
                .child(text(hits.to_string()).font(palette.detail).color(palette.muted).shrink_by(0.).a11y_hidden())
        }
        SearchRow::Hit {
            path,
            range,
            line,
            preview,
        } => {
            let request = OpenRequest::new(path.clone(), Some(range.clone()));
            let mut spans = Vec::new();
            if preview.match_range.start < preview.match_range.end {
                spans.push(
                    Span::new(preview.match_range.start, preview.match_range.end)
                        .color(palette.accent)
                        .bold(),
                );
            }
            let location = crate::i18n::tr_fmt!("search.line_location", path => path.as_str(), line => line.saturating_add(1));
            let number = line.saturating_add(1);
            let detail = match path.as_str().rsplit_once('/') {
                Some((dir, _)) => {
                    crate::i18n::tr_fmt!("search.row_location", line => number, path => dir)
                }
                None => crate::i18n::tr_fmt!("search.row_line", line => number),
            };
            row()
                .key(search_hit_key(path, range))
                .role("option")
                .label(format!("{location}: {}", preview.text))
                .position_in_set(index + 1, count)
                .focusable(true)
                .w_full()
                .min_h(44.0)
                .px(10.0)
                .gap(8.0)
                .items_center()
                .radius(4.0)
                .hover(palette.hover)
                .press(palette.hover)
                .focus_ring(1.5, 1.0, palette.accent)
                .on_press(move |host: &mut S, tx: &mut Tx| {
                    activate(host, request.clone(), &open, &report, tx);
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(preview.text.clone())
                                .font(palette.detail)
                                .color(palette.ink)
                                .truncate()
                                .spans(spans)
                                .a11y_hidden(),
                        )
                        .child(
                            text(detail)
                                .font(palette.detail)
                                .color(palette.muted)
                                .truncate()
                                .a11y_hidden(),
                        ),
                )
        }
    }
}

fn summary(search: &WorkspaceSearch) -> (String, bool) {
    match search.phase() {
        SearchPhase::Idle => (
            if search.query().trim().is_empty() {
                crate::i18n::tr("search.idle_hint")
            } else {
                crate::i18n::tr("search.press_enter")
            },
            false,
        ),
        SearchPhase::Searching => (crate::i18n::tr("search.searching"), false),
        SearchPhase::Cancelled => (crate::i18n::tr("search.stopped"), false),
        SearchPhase::Failed(error) => (error.clone(), true),
        SearchPhase::Ready { hits, files } => {
            let mut summary = if crate::i18n::current_locale() == crate::i18n::ENGLISH {
                let match_word = if *hits == 1 { "match" } else { "matches" };
                let file_word = if *files == 1 { "file" } else { "files" };
                format!("{hits} {match_word} in {files} {file_word}")
            } else {
                let more = if search.truncated() { "+" } else { "" };
                crate::i18n::tr_fmt!("search.summary", hits => hits, more => more, files => files)
            };
            if search.truncated() {
                summary.push_str(&crate::i18n::tr("search.limited_suffix"));
            }
            if !search.skipped().is_empty() {
                summary.push_str(&crate::i18n::tr_fmt!("search.unreadable_suffix", count => search.skipped().len()));
            }
            (summary, false)
        }
    }
}

fn guidance_box(
    key: &'static str,
    title: String,
    desc: Option<String>,
    show_desc: bool,
    palette: SearchPalette,
) -> El {
    let label = match &desc {
        Some(d) => format!("{title}. {d}"),
        None => title.clone(),
    };
    let mut box_el = col()
        .key(key)
        .role("status")
        .label(label)
        .w_full()
        .px(12.0)
        .py(22.0)
        .gap(8.0)
        .child(
            text(title)
                .font(if desc.is_some() {
                    palette.ui
                } else {
                    palette.detail
                })
                .color(if desc.is_some() {
                    palette.ink
                } else {
                    palette.muted
                })
                .wrap_anywhere()
                .a11y_hidden(),
        );
    if show_desc && let Some(d) = desc {
        box_el = box_el.child(
            text(d)
                .font(palette.detail)
                .color(palette.muted)
                .wrap_anywhere()
                .a11y_hidden(),
        );
    }
    box_el
}

fn idle_guidance(palette: SearchPalette) -> El {
    guidance_box(
        SEARCH_IDLE_KEY,
        crate::i18n::tr("search.empty_title"),
        Some(crate::i18n::tr("search.empty_description")),
        true,
        palette,
    )
}

fn no_matches(_query: &str, palette: SearchPalette) -> El {
    guidance_box(
        SEARCH_EMPTY_KEY,
        crate::i18n::tr("search.no_results"),
        Some(crate::i18n::tr("search.no_results_description")),
        true,
        palette,
    )
}

pub(super) fn no_document(palette: SearchPalette) -> El {
    guidance_box(
        OUTLINE_NO_DOCUMENT_KEY,
        crate::i18n::tr("outline.no_document"),
        Some(crate::i18n::tr("outline.no_document_description")),
        false,
        palette,
    )
}

pub(super) fn no_headings(palette: SearchPalette) -> El {
    guidance_box(
        OUTLINE_EMPTY_KEY,
        crate::i18n::tr("outline.empty"),
        Some(crate::i18n::tr("outline.empty_description")),
        false,
        palette,
    )
}

pub(super) fn loading(path: &WorkspacePath, palette: SearchPalette) -> El {
    guidance_box(
        OUTLINE_LOADING_KEY,
        crate::i18n::tr_fmt!("outline.refreshing", path => path.as_str()),
        None,
        false,
        palette,
    )
}

/// Builds the workspace search panel.
///
/// `search_lens` locates the [`WorkspaceSearch`] inside the host state.
/// `schedule` is the host's scheduling hook: it should capture
/// `WorkspaceSession::snapshot()`, call [`WorkspaceSearch::begin`], run the
/// returned task off this thread and publish its result. It is called when the
/// native query field changes.
///
/// `open` receives the chosen path and byte range and must open or activate
/// the document; it returns the document id on success. `report` receives the
/// `Display` of a failed open. `dark` resolves the settings theme choice
/// against the system appearance ([`crate::settings::resolved_dark`]).
#[cfg(test)]
pub fn search_view<S, E>(
    search: &WorkspaceSearch,
    dark: bool,
    search_lens: impl for<'a> Fn(&'a mut S) -> &'a mut WorkspaceSearch + 'static,
    schedule: impl Fn(&mut S, &mut Tx) + 'static,
    open: impl Fn(&mut S, OpenRequest, &mut Tx) -> Result<DocumentId, E> + 'static,
    report: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El
where
    S: 'static,
    E: fmt::Display + 'static,
{
    search_view_with_palette(
        search,
        SearchPalette::new(dark),
        search_lens,
        schedule,
        move |s, request, tx| open(s, request, tx).map(drop),
        report,
    )
}
