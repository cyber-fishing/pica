//! Quick open: a palette that finds a workspace file by a few characters of
//! its path and opens it.
//!
//! The palette is chrome. It lists the files the tree lists (Markdown and
//! PDF), walked off the UI thread, ranks them with
//! [`pica_workspace::rank_paths`] and builds at most [`model::ROW_LIMIT`]
//! rows, so a very large workspace stays instant.

mod model;

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, KeyBinding, ParentElement, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, StyledText, Subscription, Task, Window, div,
    px,
};
use pica_workspace::{FileLister, WorkspacePath};

use crate::components::{EmptyState, Icon, ListRow, Palette, TextInput, TextInputEvent};
use crate::i18n;
use crate::keymap::{QuickOpenNext, QuickOpenPrevious};
use crate::theme::Theme;

pub(crate) use model::recent_files;
use model::{ROW_LIMIT, Row, highlight_ranges, rows_for, step};

const KEY_CONTEXT: &str = "PicaQuickOpen";

/// How many rows the list shows before it scrolls.
const VISIBLE_ROWS: f32 = 9.0;

/// Binds the palette's selection chords (Ctrl-N and Ctrl-P) while it has
/// focus. The Up and Down arrows reach it through its field.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
}

/// The palette's own bindings.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    // Match at the nested input's depth so these chords outrank context-free
    // global bindings such as Ctrl-N (New File) and Ctrl-P (Quick Open).
    let context = Some("PicaQuickOpen > Input");
    vec![
        KeyBinding::new("ctrl-n", QuickOpenNext, context),
        KeyBinding::new("ctrl-p", QuickOpenPrevious, context),
    ]
}

/// What the palette asks of the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickOpenEvent {
    /// Open this file in the active pane.
    Open(WorkspacePath),
    /// Close the palette without opening anything.
    Close,
}

/// The quick-open palette.
pub struct QuickOpen {
    input: Entity<TextInput>,
    /// Every openable file; empty until the background walk finishes.
    paths: Arc<Vec<WorkspacePath>>,
    loaded: bool,
    recent: Arc<Vec<WorkspacePath>>,
    rows: Vec<Row>,
    selected: usize,
    scroll: ScrollHandle,
    /// The ranking of the latest query; replacing it drops a stale one.
    ranking: Task<()>,
    _field_events: Subscription,
    _focus_out: Subscription,
    _walk: Task<()>,
}

impl EventEmitter<QuickOpenEvent> for QuickOpen {}

impl QuickOpen {
    /// A palette over the files `lister` finds, with `recent` (newest first)
    /// ranked first while the query is empty. Takes keyboard focus.
    pub fn new(
        lister: FileLister,
        recent: Vec<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .aria_label(i18n::tr("quick_open.title"))
                .on_vertical_arrow(move |down, _, cx| {
                    this.update(cx, |this, cx| this.move_selection(down, cx))
                        .ok();
                })
        });
        input.update(cx, |input, cx| {
            input.set_placeholder(i18n::tr("quick_open.placeholder"), window, cx);
            input.focus(window, cx);
        });
        let field_events =
            cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => this.refresh(cx),
                TextInputEvent::Submitted { .. } => this.confirm(cx),
                TextInputEvent::Cancelled => cx.emit(QuickOpenEvent::Close),
            });
        // Focus moving anywhere else (a tab switch, another panel) ends the
        // palette: it could no longer hear Escape.
        let focus_out = cx.on_focus_out(&input.focus_handle(cx), window, |_, _, _, cx| {
            cx.emit(QuickOpenEvent::Close);
        });
        let walk = cx.spawn(async move |this, cx| {
            let paths = cx
                .background_executor()
                .spawn(async move { lister.list() })
                .await;
            this.update(cx, |this, cx| {
                this.paths = Arc::new(paths);
                this.loaded = true;
                this.refresh(cx);
            })
            .ok();
        });
        Self {
            input,
            paths: Arc::new(Vec::new()),
            loaded: false,
            recent: Arc::new(recent),
            rows: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            ranking: Task::ready(()),
            _field_events: field_events,
            _focus_out: focus_out,
            _walk: walk,
        }
    }

    /// The listed files in display order.
    #[must_use]
    pub fn listed(&self) -> Vec<&WorkspacePath> {
        self.rows.iter().map(|row| &row.path).collect()
    }

    /// The index of the highlighted row.
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Whether the file list is still being walked.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        !self.loaded
    }

    /// Ranks the files for the current query on the background executor. A
    /// newer keystroke replaces the task, so a stale ranking never lands.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value(cx).to_string();
        let (paths, recent) = (Arc::clone(&self.paths), Arc::clone(&self.recent));
        self.ranking = cx.spawn(async move |this, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { rows_for(&query, &paths, &recent, ROW_LIMIT) })
                .await;
            this.update(cx, |this, cx| {
                this.rows = rows;
                this.selected = 0;
                this.scroll.scroll_to_item(0);
                cx.notify();
            })
            .ok();
        });
    }

    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        self.selected = step(self.selected, self.rows.len(), down);
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(self.selected) {
            cx.emit(QuickOpenEvent::Open(row.path.clone()));
        }
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> ListRow {
        let row = &self.rows[index];
        let shell = Theme::current(cx).shell;
        let name = row.path.file_name();
        let directory = &row.path.as_str()[..row.path.as_str().len() - name.len()];
        let name_start = directory.chars().count();
        let matched = HighlightStyle {
            color: Some(shell.accent),
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let styled = |text: &str, offset: usize| {
            let ranges = highlight_ranges(text, offset, &row.positions);
            StyledText::new(text.to_owned())
                .with_highlights(ranges.into_iter().map(|range| (range, matched)))
        };
        let content = div()
            .flex()
            .flex_row()
            .items_baseline()
            .gap(px(shell.space_sm))
            .min_w_0()
            .child(div().flex_none().child(styled(name, name_start)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(styled(directory.trim_end_matches('/'), 0)),
            );
        ListRow::new(("quick-open-row", index), row.path.as_str().to_owned())
            .icon(if row.path.is_pdf() {
                Icon::File
            } else {
                Icon::FileText
            })
            .rich_content(content)
            .active(index == self.selected)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = index;
                this.confirm(cx);
            }))
    }
}

impl Focusable for QuickOpen {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for QuickOpen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let rows: Vec<_> = (0..self.rows.len())
            .map(|index| self.render_row(index, cx))
            .collect();
        let list = if rows.is_empty() {
            let message = if !self.loaded {
                "quick_open.scanning"
            } else if self.paths.is_empty() {
                "quick_open.empty_workspace"
            } else {
                "quick_open.empty"
            };
            div()
                .id("quick-open-status")
                .debug_selector(move || format!("quick-open-status:{message}"))
                .py(px(shell.space_lg))
                .child(EmptyState::new(Icon::Search, i18n::tr(message)))
                .into_any_element()
        } else {
            div()
                .id("quick-open-rows")
                .max_h(px(shell.row_height * VISIBLE_ROWS))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element()
        };
        let this = cx.weak_entity();
        div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &QuickOpenNext, _, cx| {
                this.move_selection(true, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickOpenPrevious, _, cx| {
                this.move_selection(false, cx);
            }))
            .absolute()
            .inset_0()
            .child(
                Palette::new(move |_, cx| {
                    this.update(cx, |_, cx| cx.emit(QuickOpenEvent::Close)).ok();
                })
                .child(self.input.clone())
                .child(list),
            )
    }
}
