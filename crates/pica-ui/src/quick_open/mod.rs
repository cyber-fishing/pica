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
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, Styled, Subscription,
    Window, div, px,
};
use pica_workspace::{FileLister, ScanCancel, WorkspacePath};

use crate::components::{
    EmptyState, Icon, ListRow, Palette, PaletteSelection, TextInput, TextInputEvent,
    palette_match_text,
};
use crate::i18n;
use crate::keymap::{QuickOpenNext, QuickOpenPrevious, palette_navigation_bindings};
use crate::task_center::{Completion, Progress, Scope, TaskCenter, TaskHandle, TaskKind};
use crate::theme::Theme;

pub(crate) use model::recent_files;
use model::{ROW_LIMIT, Row, rows_for};

const KEY_CONTEXT: &str = "PicaQuickOpen";

/// The palette's own bindings.
#[must_use]
pub fn bindings() -> Vec<KeyBinding> {
    palette_navigation_bindings("PicaQuickOpen > Input")
}

/// What the palette asks of the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickOpenEvent {
    /// Open this file in the active pane.
    Open(WorkspacePath),
    /// Close the palette without opening anything.
    Close,
    /// Continue the same query in document contents.
    SearchText(String),
}

/// The quick-open palette.
pub struct QuickOpen {
    input: Entity<TextInput>,
    /// Every openable file; empty until the background walk finishes.
    paths: Arc<Vec<WorkspacePath>>,
    loaded: bool,
    ranking_pending: bool,
    recent: Arc<Vec<WorkspacePath>>,
    rows: Vec<Row>,
    selection: PaletteSelection,
    ranking: Option<ScanCancel>,
    walk: ScanCancel,
    tasks: Option<gpui::WeakEntity<TaskCenter>>,
    _field_events: Subscription,
    _focus_out: Subscription,
}

impl EventEmitter<QuickOpenEvent> for QuickOpen {}

impl Drop for QuickOpen {
    fn drop(&mut self) {
        self.walk.cancel();
        if let Some(cancel) = &self.ranking {
            cancel.cancel();
        }
    }
}

impl QuickOpen {
    /// A palette over the files `lister` finds, with `recent` (newest first)
    /// ranked first while the query is empty. Takes keyboard focus.
    pub fn new(
        lister: FileLister,
        recent: Vec<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_tasks(lister, recent, None, window, cx)
    }

    pub(crate) fn with_tasks(
        lister: FileLister,
        recent: Vec<WorkspacePath>,
        tasks: Option<gpui::WeakEntity<TaskCenter>>,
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
        let walk = ScanCancel::new();
        let cancel = walk.clone();
        let task = start_task(tasks.as_ref(), "tasks.discover", &walk, cx);
        cx.spawn(async move |this, cx| {
            let worker_cancel = cancel.clone();
            let paths = cx
                .background_executor()
                .spawn(async move { lister.list_cancellable(&worker_cancel) })
                .await;
            let cancelled = finish_task(task, &cancel, cx);
            this.update(cx, |this, cx| {
                this.loaded = true;
                if cancelled {
                    cx.notify();
                } else {
                    this.paths = Arc::new(paths);
                    this.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
        Self {
            input,
            paths: Arc::new(Vec::new()),
            loaded: false,
            ranking_pending: false,
            recent: Arc::new(recent),
            rows: Vec::new(),
            selection: PaletteSelection::default(),
            ranking: None,
            walk,
            tasks,
            _field_events: field_events,
            _focus_out: focus_out,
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
        self.selection.index()
    }

    /// Whether the file list is still being walked.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        !self.loaded
    }

    /// Ranks the files for the current query on the background executor. A
    /// newer keystroke replaces the task, so a stale ranking never lands.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        if let Some(cancel) = self.ranking.take() {
            cancel.cancel();
        }
        let query = self.input.read(cx).value(cx).to_string();
        self.ranking_pending = true;
        self.rows.clear();
        self.selection.reset();
        cx.notify();
        let (paths, recent) = (Arc::clone(&self.paths), Arc::clone(&self.recent));
        let cancel = ScanCancel::new();
        self.ranking = Some(cancel.clone());
        let task = start_task(self.tasks.as_ref(), "tasks.rank_files", &cancel, cx);
        cx.spawn(async move |this, cx| {
            let worker_cancel = cancel.clone();
            let rows = cx
                .background_executor()
                .spawn(async move { rows_for(&query, &paths, &recent, ROW_LIMIT, &worker_cancel) })
                .await;
            let cancelled = finish_task(task, &cancel, cx);
            this.update(cx, |this, cx| {
                if !this
                    .ranking
                    .as_ref()
                    .is_some_and(|active| active.same_operation(&cancel))
                {
                    return;
                }
                this.ranking = None;
                this.ranking_pending = false;
                if !cancelled {
                    this.rows = rows;
                }
                this.selection.reset();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn move_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        self.selection.step(self.rows.len(), down);
        cx.notify();
    }

    pub(crate) fn set_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text(query, window, cx));
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(self.selection.index()) {
            cx.emit(QuickOpenEvent::Open(row.path.clone()));
        } else if self.loaded
            && !self.ranking_pending
            && crate::shell::desktop_plugins::WORKSPACE_TOOLS.enabled(cx)
        {
            let query = self.input.read(cx).value(cx);
            if !query.trim().is_empty() {
                cx.emit(QuickOpenEvent::SearchText(query.to_string()));
            }
        }
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> ListRow {
        let row = &self.rows[index];
        let shell = Theme::current(cx).shell;
        let name = row.path.file_name();
        let directory = &row.path.as_str()[..row.path.as_str().len() - name.len()];
        let name_start = directory.chars().count();
        let styled =
            |text: &str, offset: usize| palette_match_text(text, offset, &row.positions, cx);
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
            .focus_indicator(index == self.selection.index())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selection.select(index);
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
            let message = if !self.loaded || self.ranking_pending {
                "quick_open.scanning"
            } else if self.paths.is_empty() {
                "quick_open.empty_workspace"
            } else {
                "quick_open.empty"
            };
            let mut state = EmptyState::new(Icon::Search, i18n::tr(message));
            if self.loaded
                && !self.ranking_pending
                && crate::shell::desktop_plugins::WORKSPACE_TOOLS.enabled(cx)
                && !self.input.read(cx).value(cx).trim().is_empty()
            {
                state = state.action(
                    crate::components::Button::new("quick-search-text")
                        .label(i18n::tr("workbench.search_text"))
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                );
            }
            div()
                .id("quick-open-status")
                .debug_selector(move || format!("quick-open-status:{message}"))
                .py(px(shell.space_lg))
                .child(state)
                .into_any_element()
        } else {
            self.selection
                .list("quick-open-rows", cx)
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

fn start_task(
    tasks: Option<&gpui::WeakEntity<TaskCenter>>,
    label: &'static str,
    cancel: &ScanCancel,
    cx: &mut gpui::App,
) -> Option<TaskHandle> {
    let stop = cancel.clone();
    TaskHandle::start(
        tasks.and_then(gpui::WeakEntity::upgrade),
        TaskKind::Search,
        Scope::Workspace,
        i18n::tr("quick_open.title").to_string(),
        Progress::Label(label),
        move || stop.cancel(),
        cx,
    )
}

fn finish_task(task: Option<TaskHandle>, cancel: &ScanCancel, cx: &gpui::AsyncApp) -> bool {
    let cancelled = cancel.is_cancelled();
    if let Some(task) = task {
        let outcome = if cancelled {
            Completion::Cancelled
        } else {
            Completion::Succeeded
        };
        cx.update(|cx| task.finish_simple(outcome, String::new(), cx));
    }
    cancelled
}
