//! The status bar: path, dirty marker, caret position, diagnostics, the
//! Live/Source toggle and the notice area.

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px,
};
use pica_buffer::Revision;
use pica_editor::ProjectionPolicy;
use pica_media::MediaKind;
use pica_workspace::DocumentId;

use super::notices::NoticeCollection;
pub use super::notices::{NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity};
use super::position::{LineColumn, line_column};
use super::widgets::dirty_dot;
use crate::components::{Button, Icon, icon_button, test_target};
use crate::editor::EditorView;
use crate::model::{ModelEvent, WorkspaceModel};
use crate::pdf::{PdfStatus, PdfView, ZoomLabel};
use crate::resource::ResourceView;
use crate::sidebar::ProblemsPanel;
use crate::theme::Theme;

/// A command sent from the status bar to the workbench.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusBarEvent {
    /// Opens the Workspace Problems tab.
    ShowProblems,
    /// Opens pending proposals in the review tab.
    ShowReview,
    /// Collapses or expands the sidebar content.
    ToggleSidebar,
    /// Activates the document associated with a notice.
    OpenDocument(DocumentId),
    /// Returns focus to the active tab after its last notice is dismissed.
    RestoreFocus,
    /// A user changed the active tab's view mode.
    ProjectionChanged,
}

/// The status bar view; it follows one editor at a time.
pub struct StatusBar {
    model: Entity<WorkspaceModel>,
    target: Option<Entity<EditorView>>,
    pdf_target: Option<Entity<PdfView>>,
    resource_target: Option<Entity<ResourceView>>,
    notices: NoticeCollection<DocumentId>,
    tasks: Entity<crate::task_center::TaskCenter>,
    notice_center_open: bool,
    notice_focus: FocusHandle,
    notice_center_focus: FocusHandle,
    diagnostics: Option<(DocumentId, Revision, usize)>,
    problems: Option<(Entity<ProblemsPanel>, Subscription)>,
    feishu: Option<(Entity<super::feishu::FeishuStatus>, Subscription)>,
    _model_changed: Subscription,
    _model_events: Subscription,
}

impl EventEmitter<StatusBarEvent> for StatusBar {}

impl StatusBar {
    /// Creates a status bar with no target.
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let tasks = model.read(cx).task_center().unwrap_or_else(|| {
            let tasks = cx.new(crate::task_center::TaskCenter::new);
            model.update(cx, |model, _| model.set_task_center(&tasks));
            tasks
        });
        let model_changed = cx.observe(&model, |_, _, cx| cx.notify());
        let model_events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            if matches!(event, ModelEvent::DiagnosticsChanged(_)) {
                this.diagnostics = None;
            }
            cx.notify();
        });
        Self {
            model,
            target: None,
            pdf_target: None,
            resource_target: None,
            notices: NoticeCollection::default(),
            tasks,
            notice_center_open: false,
            notice_focus: cx.focus_handle(),
            notice_center_focus: cx.focus_handle(),
            diagnostics: None,
            problems: None,
            feishu: None,
            _model_changed: model_changed,
            _model_events: model_events,
        }
    }

    pub(crate) fn tasks(&self) -> &Entity<crate::task_center::TaskCenter> {
        &self.tasks
    }

    pub(super) fn attach_problems(&mut self, panel: Entity<ProblemsPanel>, cx: &mut Context<Self>) {
        let changed = cx.observe(&panel, |_, _, cx| cx.notify());
        self.problems = Some((panel, changed));
        cx.notify();
    }

    /// Follows `editor` (or nothing). The bar repaints when the workspace
    /// model changes or the workbench calls [`StatusBar::refresh`] for an
    /// editor event; it does not watch the editor's repaints (caret blink).
    pub fn set_target(&mut self, editor: Option<Entity<EditorView>>, cx: &mut Context<Self>) {
        self.set_targets(editor, None, None, cx);
    }

    pub(super) fn set_targets(
        &mut self,
        editor: Option<Entity<EditorView>>,
        pdf: Option<Entity<PdfView>>,
        resource: Option<Entity<ResourceView>>,
        cx: &mut Context<Self>,
    ) {
        self.target = editor;
        self.pdf_target = pdf;
        self.resource_target = resource;
        self.diagnostics = None;
        cx.notify();
    }

    /// Shows the Feishu sync state of linked notes from `status`.
    pub(crate) fn set_feishu(
        &mut self,
        status: Option<Entity<super::feishu::FeishuStatus>>,
        cx: &mut Context<Self>,
    ) {
        self.feishu = status.map(|status| {
            let watch = cx.observe(&status, |_, _, cx| cx.notify());
            (status, watch)
        });
        cx.notify();
    }

    /// Repaints after the followed editor's text or selection changed.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// Shows a general informational notice. Document failures use
    /// [`Self::show_document_notice`] so unrelated saves cannot replace them.
    pub fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_global_notice(NoticeKind::General, NoticeSeverity::Info, text, cx);
    }

    /// Shows a persistent global warning or error of a specific kind.
    pub fn show_global_notice(
        &mut self,
        kind: NoticeKind,
        severity: NoticeSeverity,
        text: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let text = text.into().to_string();
        self.upsert(
            NoticeDraft {
                document: None,
                kind,
                severity,
                path: None,
                summary: text.clone(),
                detail: text,
            },
            cx,
        )
    }

    /// Adds or updates one document's structured notice and returns its
    /// generation. Identical content is de-duplicated without becoming newer.
    pub fn show_document_notice(
        &mut self,
        draft: NoticeDraft<DocumentId>,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.upsert(draft, cx)
    }

    fn upsert(&mut self, draft: NoticeDraft<DocumentId>, cx: &mut Context<Self>) -> u64 {
        let old = self.notices.latest().map(|entry| entry.generation);
        let generation = self.notices.upsert(draft);
        if old != self.notices.latest().map(|entry| entry.generation) {
            cx.notify();
        }
        generation
    }

    /// Removes only the latest notice. Kept for existing explicit dismissals;
    /// saving a document uses the guarded document/type API below instead.
    pub fn clear_notice(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.notices.latest().map(|entry| entry.generation) else {
            return;
        };
        self.dismiss_notice(generation, cx);
    }

    /// Dismisses exactly the notice whose close action was activated.
    pub fn dismiss_notice(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.notices.dismiss(generation) {
            if self.notices.entries().is_empty() {
                self.notice_center_open = false;
            }
            cx.notify();
        }
    }

    /// Captures the generation a document operation may clear on success.
    #[must_use]
    pub fn notice_generation(&self, document: DocumentId, kind: NoticeKind) -> u64 {
        self.notices.generation(document, kind)
    }

    /// Clears one document/type only if no newer notice replaced it.
    pub fn clear_document_notice(
        &mut self,
        document: DocumentId,
        kind: NoticeKind,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if self.notices.clear_for(document, kind, generation) {
            if self.notices.entries().is_empty() {
                self.notice_center_open = false;
            }
            cx.notify();
        }
    }

    /// The latest full summary; the rendered status control truncates it.
    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notices.latest().map(|entry| entry.summary())
    }

    /// Every retained notice in arrival/update order.
    #[must_use]
    pub fn notices(&self) -> &[NoticeEntry<DocumentId>] {
        self.notices.entries()
    }

    /// Whether the details center is expanded.
    #[must_use]
    pub fn notice_center_open(&self) -> bool {
        self.notice_center_open
    }

    /// Toggles the center and moves focus into it so Tab reaches the actions
    /// even when the editor consumes Tab as an indentation command.
    pub fn toggle_notice_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.notices.latest().is_none() {
            return;
        }
        self.notice_center_open = !self.notice_center_open;
        if self.notice_center_open {
            window.focus(&self.notice_center_focus, cx);
        } else {
            window.focus(&self.notice_focus, cx);
        }
        cx.notify();
    }

    fn focus_summary(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.notice_focus, cx);
    }

    fn target_is_markdown(&self, cx: &gpui::App) -> bool {
        let Some(editor) = self.target.as_ref() else {
            return false;
        };
        let model = self.model.read(cx);
        model
            .session()
            .document_path(editor.read(cx).document_id())
            .is_some_and(|path| path.is_markdown())
    }

    /// The caret's line and column in the followed editor.
    #[must_use]
    pub fn position(&self, cx: &gpui::App) -> Option<LineColumn> {
        let editor = self.target.as_ref()?.read(cx);
        let document = self.model.read(cx).document(editor.document_id())?;
        let head = editor.selections(cx).primary().head;
        Some(line_column(document.text(), head))
    }

    pub(super) fn reset_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.diagnostics = None;
        cx.notify();
    }

    /// The number of diagnostics of the followed document, recomputed only
    /// when its revision changed.
    pub fn diagnostic_count(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        if !crate::sidebar::CHECKS_PLUGIN.enabled(cx) || !self.target_is_markdown(cx) {
            return None;
        }
        let doc = self.target.as_ref()?.read(cx).document_id();
        let revision = self.model.read(cx).document(doc)?.revision();
        if let Some((id, seen, count)) = self.diagnostics
            && id == doc
            && seen == revision
        {
            return Some(count);
        }
        let counts = self.model.update(cx, |model, cx| {
            model.diagnostics(doc, cx).map(|set| set.len())
        })?;
        self.diagnostics = Some((doc, revision, counts));
        Some(counts)
    }

    /// Switches the followed editor between Live and Source.
    pub fn toggle_projection(&mut self, cx: &mut Context<Self>) {
        if !self.target_is_markdown(cx) {
            return;
        }
        let Some(editor) = self.target.clone() else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let next = match editor.projection(cx) {
                ProjectionPolicy::LiveWysiwyg => ProjectionPolicy::RawSource,
                ProjectionPolicy::RawSource => ProjectionPolicy::LiveWysiwyg,
            };
            editor.set_projection(next, cx);
        });
        cx.emit(StatusBarEvent::ProjectionChanged);
        cx.notify();
    }

    fn notice_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let corner_radius = Theme::current(cx).corner_radius;
        let title = crate::i18n::text(
            "status.notice_center",
            &[("count".to_owned(), self.notices.entries().len().to_string())],
            &format!("Notifications ({})", self.notices.entries().len()),
        );
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(shell.gap))
            .child(title)
            .child(
                Button::new("notice-center-close")
                    .icon(Icon::Close)
                    .label(crate::i18n::tr("status.notice_close"))
                    .ghost()
                    .small()
                    .track_focus(&self.notice_center_focus)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.notice_center_open = false;
                        this.focus_summary(window, cx);
                        cx.notify();
                    })),
            );
        let mut list = div()
            .id("notice-list")
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(shell.space_xs))
            .max_h(px(400.0))
            .overflow_y_scroll();
        for notice in self.notices.entries().iter().rev() {
            let generation = notice.generation();
            let icon = match notice.severity() {
                NoticeSeverity::Info => Icon::Info,
                NoticeSeverity::Warning => Icon::Warning,
                NoticeSeverity::Error => Icon::Error,
            };
            let kind = match notice.kind() {
                NoticeKind::General => crate::i18n::tr("status.notice_kind_general"),
                NoticeKind::Save => crate::i18n::tr("status.notice_kind_save"),
                NoticeKind::Conflict => crate::i18n::tr("status.notice_kind_conflict"),
                NoticeKind::Compare => crate::i18n::tr("status.notice_kind_compare"),
                NoticeKind::Recovery => crate::i18n::tr("status.notice_kind_recovery"),
                NoticeKind::Watch => crate::i18n::tr("status.notice_kind_watch"),
            };
            let summary = notice.summary().to_owned();
            let mut item = div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(shell.space_xs))
                .p(px(shell.space_xs))
                .rounded(px(corner_radius))
                .bg(shell.notice_background)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(shell.gap))
                        .child(
                            icon.element()
                                .size(shell.ui_font_size)
                                .color(shell.notice_text),
                        )
                        .child(kind),
                )
                .child(test_target(
                    div()
                        .id(format!("notice-summary-{generation}"))
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .aria_label(summary.clone())
                        .child(summary),
                ))
                .children(notice.path().map(|path| {
                    let path = path.to_owned();
                    test_target(
                        div()
                            .id(format!("notice-path-{generation}"))
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_color(shell.text_muted)
                            .aria_label(path.clone())
                            .child(path),
                    )
                }))
                .children((notice.detail() != notice.summary()).then(|| {
                    let detail = notice.detail().to_owned();
                    test_target(
                        div()
                            .id(format!("notice-detail-{generation}"))
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_color(shell.notice_text)
                            .aria_label(detail.clone())
                            .child(detail),
                    )
                }));
            let mut actions = div().flex().flex_row().flex_wrap().gap(px(shell.gap));
            if let Some(document) = notice.document().copied() {
                actions = actions.child(
                    Button::new(format!("notice-open-{generation}"))
                        .icon(Icon::FileText)
                        .label(crate::i18n::tr("status.notice_open_document"))
                        .ghost()
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.notice_center_open = false;
                            cx.emit(StatusBarEvent::OpenDocument(document));
                            cx.notify();
                        })),
                );
            }
            let copied = notice.clipboard_text();
            actions = actions
                .child(
                    Button::new(format!("notice-copy-{generation}"))
                        .icon(Icon::Copy)
                        .label(crate::i18n::tr("status.notice_copy"))
                        .ghost()
                        .small()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                )
                .child(
                    Button::new(format!("notice-dismiss-{generation}"))
                        .icon(Icon::Close)
                        .label(crate::i18n::tr("status.notice_dismiss"))
                        .ghost()
                        .small()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dismiss_notice(generation, cx);
                            if this.notices.entries().is_empty() {
                                cx.emit(StatusBarEvent::RestoreFocus);
                            } else {
                                window.focus(&this.notice_center_focus, cx);
                            }
                        })),
                );
            item = item.child(actions);
            list = list.child(item);
        }
        test_target(
            div()
                .id("notice-center")
                .flex()
                .flex_col()
                .gap(px(shell.space_xs))
                .w_full()
                .p(px(shell.space_xs))
                .bg(shell.chrome_background)
                .border_t_1()
                .border_color(shell.border)
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.notice_text)
                .child(header)
                .child(list),
        )
    }
}

impl StatusBar {
    fn workspace_tools(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let workspace_count = self
            .problems
            .as_ref()
            .and_then(|(panel, _)| panel.read(cx).workspace_badge_count());
        let count = workspace_count.unwrap_or(0);
        let pending = self.model.read(cx).server().proposals().count();
        let full_labels = window.viewport_size().width >= px(720.0);
        let problem_title = crate::i18n::tr("status.workspace_problems");
        let review_title = crate::i18n::tr("status.agent_review");
        let problems = status_page_button(
            "status-problems",
            Icon::Error,
            crate::i18n::tr("panels.problems"),
            page_count_label(&problem_title, count, "status.workspace_problems_count"),
            count,
            full_labels,
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(StatusBarEvent::ShowProblems)));
        let review = status_page_button(
            "status-review",
            Icon::Bot,
            crate::i18n::tr("status.review_short"),
            page_count_label(&review_title, pending, "workbench.pending"),
            pending,
            full_labels,
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(StatusBarEvent::ShowReview)));
        test_target(
            div()
                .id("status-workspace-tools")
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(Theme::current(cx).shell.space_xs))
                .children(
                    crate::sidebar::CHECKS_PLUGIN
                        .enabled(cx)
                        .then_some(problems),
                )
                .children(
                    crate::sidebar::SidebarPanel::Review
                        .available(cx)
                        .then_some(review),
                ),
        )
    }
}

fn page_count_label(title: &SharedString, count: usize, key: &str) -> SharedString {
    if count == 0 {
        return title.clone();
    }
    let count = crate::i18n::text(
        key,
        &[("count".into(), count.to_string())],
        &count.to_string(),
    );
    format!("{title} · {count}").into()
}

fn status_page_button(
    id: &'static str,
    icon: Icon,
    short: SharedString,
    summary: SharedString,
    count: usize,
    full_label: bool,
) -> Button {
    let button = Button::new(id).icon(icon).ghost().tooltip(summary);
    if count == 0 {
        return if full_label {
            button.small().label(short)
        } else {
            button.inline_icon()
        };
    }
    let count = if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    };
    let label = if full_label {
        format!("{short} {count}")
    } else {
        count
    };
    button.small().label(label)
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let (path, name, dirty, source, page, resource_kind) =
            if let Some(editor) = self.target.as_ref().map(|editor| editor.read(cx)) {
                let model = self.model.read(cx);
                let path = model
                    .session()
                    .document_path(editor.document_id())
                    .map(|path| path.as_str().to_owned())
                    .unwrap_or_default();
                let name = path.rsplit('/').next().unwrap_or(path.as_str()).to_owned();
                let dirty = model
                    .document(editor.document_id())
                    .is_some_and(|document| document.is_dirty());
                (
                    path,
                    name,
                    dirty,
                    editor.projection(cx) == ProjectionPolicy::RawSource,
                    None,
                    None,
                )
            } else if let Some(pdf) = self.pdf_target.as_ref().map(|pdf| pdf.read(cx)) {
                let path = pdf.path();
                (
                    path.as_str().to_owned(),
                    path.file_name().to_owned(),
                    false,
                    false,
                    pdf.status(),
                    None,
                )
            } else if let Some(resource) = self.resource_target.as_ref().map(|view| view.read(cx)) {
                let path = resource.path();
                (
                    path.as_str().to_owned(),
                    path.file_name().to_owned(),
                    false,
                    false,
                    None,
                    resource.resource_kind(),
                )
            } else {
                (String::new(), String::new(), false, false, None, None)
            };
        let has_target = self.target.is_some() && self.target_is_markdown(cx);
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(shell.gap))
            .h(px(shell.status_height))
            .px(px(shell.space_xs))
            .flex_none()
            .bg(shell.chrome_background)
            .border_t_1()
            .border_color(shell.border)
            .text_size(px(shell.ui_font_size))
            .text_color(theme.text_muted)
            .child(
                icon_button(
                    "status-sidebar",
                    Icon::Sidebar,
                    crate::i18n::tr("status.toggle_sidebar"),
                )
                .inline_icon()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(StatusBarEvent::ToggleSidebar))),
            )
            .children((!path.is_empty()).then(|| {
                let copy = path.clone();
                let details = crate::i18n::tr("workbench.document_details");
                let button = Button::new("status-path")
                    .icon(Icon::Info)
                    .ghost()
                    .small()
                    .tooltip(path.clone())
                    .accessibility_label(format!("{details} · {path}"));
                let button = if source && window.viewport_size().width > px(800.) {
                    button.label(name)
                } else {
                    button
                };
                button.dropdown_menu(move |_, _| {
                    let copy = copy.clone();
                    crate::components::Menu::new().item_with_icon(
                        Icon::Copy,
                        copy.clone(),
                        move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())),
                    )
                })
            }))
            .children(dirty.then(|| dirty_dot(&theme)));
        let latest_notice = self
            .notices
            .entries()
            .iter()
            .max_by_key(|notice| {
                (
                    match notice.severity() {
                        NoticeSeverity::Error => 2,
                        NoticeSeverity::Warning => 1,
                        NoticeSeverity::Info => 0,
                    },
                    notice.generation(),
                )
            })
            .cloned();
        bar = match latest_notice {
            Some(notice) => {
                let summary = notice.summary().to_owned();
                let icon = match notice.severity() {
                    NoticeSeverity::Info => Icon::Info,
                    NoticeSeverity::Warning => Icon::Warning,
                    NoticeSeverity::Error => Icon::Error,
                };
                bar.child(
                    Button::new("notice")
                        .icon(icon)
                        .label(summary.clone())
                        .tooltip(summary)
                        .ghost()
                        .small()
                        .flex_fill()
                        .track_focus(&self.notice_focus)
                        .toggled(self.notice_center_open)
                        .selected(self.notice_center_open)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_notice_center(window, cx);
                        })),
                )
            }
            None => bar.child(div().flex_1().min_w_0()),
        };
        if let (Some((feishu, _)), Some(editor)) = (&self.feishu, &self.target)
            && let Some(state) = feishu.read(cx).state(editor.read(cx).document_id(), cx)
        {
            bar = bar.child(super::feishu::badge(state));
        }
        if source && let Some(position) = self.position(cx) {
            let position = crate::i18n::text(
                "status.position",
                &[
                    ("line".to_owned(), position.line.to_string()),
                    ("column".to_owned(), position.column.to_string()),
                ],
                &format!("Ln {}, Col {}", position.line, position.column),
            );
            bar = bar.child(test_target(
                div()
                    .id("status-position")
                    .flex_none()
                    .whitespace_nowrap()
                    .child(position),
            ));
        }
        if let (Some(status), Some(pdf)) = (page, self.pdf_target.clone()) {
            bar = bar
                .child(zoom_button(status.zoom, &pdf))
                .child(page_button(status, &pdf));
        }
        if let Some(kind) = resource_kind {
            bar = bar.child(div().flex_none().child(crate::i18n::tr(match kind {
                MediaKind::Audio => "resource.audio",
                MediaKind::Video => "resource.video",
                MediaKind::Image => "resource.image",
            })));
        }
        if has_target {
            bar = bar.child(
                icon_button(
                    "projection",
                    Icon::FileText,
                    if source {
                        crate::i18n::tr("status.projection_source")
                    } else {
                        crate::i18n::tr("status.projection_live")
                    },
                )
                .inline_icon()
                .selected(source)
                .toggled(source)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_projection(cx))),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .children(self.notice_center_open.then(|| self.notice_center(cx)))
            .child(
                bar.child(self.workspace_tools(window, cx))
                    .child(self.tasks.clone()),
            )
    }
}

fn zoom_button(zoom: ZoomLabel, pdf: &Entity<PdfView>) -> Button {
    let label = match zoom {
        ZoomLabel::FitWidth => crate::i18n::tr("pdf.zoom_fit_width"),
        ZoomLabel::FitPage => crate::i18n::tr("pdf.zoom_fit_page"),
        ZoomLabel::Percent(percent) => crate::i18n::text(
            "pdf.zoom_percent",
            &[("percent".to_owned(), percent.to_string())],
            &format!("{percent}%"),
        ),
    };
    let pdf = pdf.clone();
    Button::new("status-zoom")
        .label(label)
        .ghost()
        .small()
        .tooltip(crate::i18n::text(
            "pdf.zoom_toggle_fit",
            &[(
                "modifier".to_owned(),
                crate::keymap::PRIMARY_MODIFIER_LABEL.to_owned(),
            )],
            "Toggle Fit Width / Fit Page",
        ))
        .on_click(move |_, _, cx| pdf.update(cx, |pdf, cx| pdf.toggle_fit(cx)))
}

fn page_button(status: PdfStatus, pdf: &Entity<PdfView>) -> Button {
    let label = crate::i18n::text(
        "pdf.page_status",
        &[
            ("page".to_owned(), status.page.to_string()),
            ("count".to_owned(), status.count.to_string()),
        ],
        &format!("Page {} / {}", status.page, status.count),
    );
    let pdf = pdf.clone();
    Button::new("status-page")
        .label(label)
        .ghost()
        .small()
        .tooltip(crate::i18n::tr("pdf.goto_title"))
        .on_click(move |_, window, cx| crate::pdf::prompt_page(&pdf, window, cx))
}
