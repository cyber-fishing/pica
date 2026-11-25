//! Local human review of Live-Attached Agent proposals.

use gpui::{
    Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use pica_mcp::{McpError, PreviewStatus, ProposalId, ProposalOutcome, ProposalPreview};

use crate::model::{ModelEvent, WorkspaceModel};
use crate::theme::Theme;

/// Events emitted by the review surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewEvent {
    /// A proposal was accepted or rejected; the workbench can announce it.
    Resolved,
}

impl EventEmitter<ReviewEvent> for ReviewPanel {}

/// Agent proposal list and bounded before/after preview.
pub struct ReviewPanel {
    model: Entity<WorkspaceModel>,
    previews: Vec<ProposalPreview>,
    selected: Option<ProposalId>,
    error: Option<SharedString>,
    _model_events: Subscription,
}

impl ReviewPanel {
    /// Creates a panel attached to the shared Live MCP proposal store.
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            if matches!(
                event,
                ModelEvent::ReviewChanged
                    | ModelEvent::DocumentChanged(_)
                    | ModelEvent::DiagnosticsChanged(_)
            ) {
                this.refresh(cx);
            }
        });
        let mut panel = Self {
            model,
            previews: Vec::new(),
            selected: None,
            error: None,
            _model_events: events,
        };
        panel.refresh(cx);
        panel
    }

    /// Current bounded previews, oldest first.
    #[must_use]
    pub fn previews(&self) -> &[ProposalPreview] {
        &self.previews
    }

    /// The proposal whose diff is expanded.
    #[must_use]
    pub fn selected(&self) -> Option<ProposalId> {
        self.selected
    }

    /// The latest revision/disk/acceptance error.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(SharedString::as_ref)
    }

    /// Rebuilds only bounded previews from the shared proposal store.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.previews = self.model.update(cx, |model, _| model.review_previews());
        if !self
            .selected
            .is_some_and(|selected| self.previews.iter().any(|preview| preview.id == selected))
        {
            self.selected = self.previews.first().map(|preview| preview.id);
        }
        cx.notify();
    }

    /// Selects a proposal for its detailed before/after view.
    pub fn select(&mut self, id: ProposalId, cx: &mut Context<Self>) {
        if self.previews.iter().any(|preview| preview.id == id) {
            self.selected = Some(id);
            self.error = None;
            cx.notify();
        }
    }

    /// Accepts through the server's human-only revision and disk gate.
    ///
    /// # Errors
    ///
    /// Returns and displays the existing revision/disk/proposal failure.
    pub fn accept(
        &mut self,
        id: ProposalId,
        cx: &mut Context<Self>,
    ) -> Result<ProposalOutcome, McpError> {
        let result = self
            .model
            .update(cx, |model, cx| model.accept_proposal(id, cx));
        self.error = result.as_ref().err().map(|error| error.to_string().into());
        if result.is_ok() {
            cx.emit(ReviewEvent::Resolved);
        }
        self.refresh(cx);
        result
    }

    /// Rejects a proposal without changing text or writing a file.
    ///
    /// # Errors
    ///
    /// Returns and displays [`McpError::ProposalNotFound`] when already resolved.
    pub fn reject(&mut self, id: ProposalId, cx: &mut Context<Self>) -> Result<(), McpError> {
        let result = self
            .model
            .update(cx, |model, cx| model.reject_proposal(id, cx));
        self.error = result.as_ref().err().map(|error| error.to_string().into());
        if result.is_ok() {
            cx.emit(ReviewEvent::Resolved);
        }
        self.refresh(cx);
        result
    }
}

impl Render for ReviewPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let selected = self
            .previews
            .iter()
            .find(|preview| Some(preview.id) == self.selected);
        let list = div()
            .flex_none()
            .max_h(px(180.0))
            .overflow_hidden()
            .border_b_1()
            .border_color(shell.border)
            .children(self.previews.iter().map(|preview| {
                let id = preview.id;
                let active = Some(id) == self.selected;
                let title = format!("{} · {}", preview.kind, preview.paths.join(", "));
                div()
                    .id(("agent-proposal", id.get()))
                    .w_full()
                    .px(px(shell.panel_padding))
                    .py(px(shell.gap))
                    .cursor(gpui::CursorStyle::PointingHand)
                    .bg(if active {
                        shell.row_active
                    } else {
                        shell.sidebar_background
                    })
                    .hover(|style| style.bg(shell.row_hover))
                    .child(div().truncate().child(title))
                    .child(
                        div()
                            .text_color(theme.text_muted)
                            .text_size(px(shell.ui_font_size - 1.0))
                            .child(match preview.status {
                                PreviewStatus::Ready => crate::i18n::tr("review.ready"),
                                PreviewStatus::Stale { .. } => crate::i18n::tr("review.stale"),
                                PreviewStatus::FileOperation => {
                                    crate::i18n::tr("review.file_operation")
                                }
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
            }));
        let details = selected.map(|preview| {
            let id = preview.id;
            let stale = matches!(preview.status, PreviewStatus::Stale { .. });
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .gap(px(shell.gap))
                        .p(px(shell.panel_padding))
                        .child(
                            div()
                                .id("agent-accept")
                                .px(px(shell.panel_padding))
                                .py(px(shell.gap))
                                .rounded(px(theme.corner_radius))
                                .bg(if stale {
                                    shell.row_hover
                                } else {
                                    theme.callout_tip
                                })
                                .cursor(if stale {
                                    gpui::CursorStyle::Arrow
                                } else {
                                    gpui::CursorStyle::PointingHand
                                })
                                .text_color(if stale {
                                    theme.text_muted
                                } else {
                                    theme.editor_background
                                })
                                .child(crate::i18n::tr("review.accept"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !stale {
                                        let _ = this.accept(id, cx);
                                    }
                                })),
                        )
                        .child(
                            div()
                                .id("agent-reject")
                                .px(px(shell.panel_padding))
                                .py(px(shell.gap))
                                .rounded(px(theme.corner_radius))
                                .bg(shell.row_hover)
                                .cursor(gpui::CursorStyle::PointingHand)
                                .child(crate::i18n::tr("review.reject"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.reject(id, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .px(px(shell.panel_padding))
                        .children(preview.hunks.iter().enumerate().map(|(index, hunk)| {
                            div()
                                .id(("agent-hunk", index))
                                .py(px(shell.gap))
                                .border_b_1()
                                .border_color(shell.border)
                                .child(div().text_color(theme.text_muted).child(crate::i18n::text(
                                    "review.at_byte",
                                    &[
                                        ("kind".to_owned(), hunk.path.to_string()),
                                        ("offset".to_owned(), hunk.start.get().to_string()),
                                    ],
                                    &format!("{} @ byte {}", hunk.path, hunk.start.get()),
                                )))
                                .when(!hunk.before.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .font(gpui::Font {
                                                fallbacks: Some(theme.mono_font_fallbacks.clone()),
                                                ..gpui::font(theme.mono_font.clone())
                                            })
                                            .text_color(theme.callout_danger)
                                            .child(format!("− {}", hunk.before)),
                                    )
                                })
                                .child(
                                    div()
                                        .font(gpui::Font {
                                            fallbacks: Some(theme.mono_font_fallbacks.clone()),
                                            ..gpui::font(theme.mono_font.clone())
                                        })
                                        .text_color(theme.callout_tip)
                                        .child(format!("+ {}", hunk.after)),
                                )
                        })),
                )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .p(px(shell.panel_padding))
                    .child(crate::i18n::text(
                        "review.title",
                        &[("count".to_owned(), self.previews.len().to_string())],
                        &format!("Agent review · {} pending", self.previews.len()),
                    )),
            )
            .when(self.previews.is_empty(), |panel| {
                panel.child(
                    div()
                        .p(px(shell.panel_padding))
                        .text_color(theme.text_muted)
                        .child(crate::i18n::tr("review.empty")),
                )
            })
            .when(!self.previews.is_empty(), |panel| panel.child(list))
            .children(details)
            .children(self.error.clone().map(|error| {
                div()
                    .flex_none()
                    .p(px(shell.panel_padding))
                    .bg(shell.notice_background)
                    .text_color(shell.notice_text)
                    .child(error)
            }))
    }
}
