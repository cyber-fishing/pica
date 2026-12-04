//! Local human review of Live-Attached Agent proposals.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, IntoElement, ParentElement, Pixels,
    Point, Render, ScrollHandle, SharedString, Size, Subscription, Window, div, point, prelude::*,
    px,
};
use pica_buffer::BufferOffset;
use pica_mcp::{
    DecisionActor, McpError, PreviewHunk, PreviewStatus, ProposalId, ProposalManifest,
    ProposalOutcome, ProposalState, ReviewDecision,
};
use pica_workspace::WorkspacePath;

mod rename_notice;

use crate::components::{self, Button};
use crate::model::{ModelEvent, ReviewError, ReviewSession, WorkspaceModel};
use crate::sidebar::visibility::PanelGate;
use crate::theme::Theme;

/// Events emitted by the review surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewEvent {
    /// A proposal was accepted or rejected; the workbench can announce it.
    Resolved,
    /// Opens a Ready hunk's exact original path/range and briefly highlights it.
    Reveal {
        /// The MCP client recorded by the proposal.
        client: String,
        /// The proposal's exact workspace-relative path.
        path: WorkspacePath,
        /// The Ready hunk's range in the proposal's exact base revision.
        range: std::ops::Range<BufferOffset>,
    },
}

impl EventEmitter<ReviewEvent> for ReviewPanel {}

/// Agent proposal list and one exact, bounded before/after preview page.
pub struct ReviewPanel {
    model: Entity<WorkspaceModel>,
    manifests: Vec<ProposalManifest>,
    recent_decisions: Vec<ReviewDecision>,
    selected: Option<ProposalId>,
    exporting: HashSet<ProposalId>,
    review: ReviewSession,
    proposal_focus: HashMap<ProposalId, FocusHandle>,
    page_focus: FocusHandle,
    error: Option<SharedString>,
    list_scroll: ScrollHandle,
    technical_details: bool,
    manifest_scroll: ScrollHandle,
    diff_scroll: ScrollHandle,
    gate: PanelGate,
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
            ) && this.gate.admit(None, None)
            {
                this.refresh(cx);
            }
        });
        let mut panel = Self {
            model,
            manifests: Vec::new(),
            recent_decisions: Vec::new(),
            selected: None,
            exporting: HashSet::new(),
            review: ReviewSession::default(),
            proposal_focus: HashMap::new(),
            page_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            error: None,
            list_scroll: ScrollHandle::new(),
            technical_details: false,
            manifest_scroll: ScrollHandle::new(),
            diff_scroll: ScrollHandle::new(),
            gate: PanelGate::new(),
            _model_events: events,
        };
        panel.refresh(cx);
        panel
    }

    /// Tells the panel whether it is on screen. A hidden panel keeps its last
    /// list and catches up once when shown again.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.gate.set_visible(visible).is_some() {
            self.refresh(cx);
        }
    }

    /// Focuses the selected proposal when possible, otherwise the page itself.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self
            .selected
            .and_then(|id| self.proposal_focus.get(&id))
            .unwrap_or(&self.page_focus);
        window.focus(handle, cx);
    }

    /// Focus handle used when no proposal is selected.
    #[must_use]
    pub fn focus_handle(&self) -> FocusHandle {
        self.page_focus.clone()
    }

    /// How many times the proposal list was reloaded.
    #[must_use]
    pub fn refreshes(&self) -> usize {
        self.gate.runs()
    }

    /// Complete lightweight manifests, oldest first. Diff text is not retained here.
    #[must_use]
    pub fn manifests(&self) -> &[ProposalManifest] {
        &self.manifests
    }

    /// The proposal whose exact page is expanded.
    #[must_use]
    pub fn selected(&self) -> Option<ProposalId> {
        self.selected
    }

    /// The selected proposal's current page and bounded sequential-review state.
    #[must_use]
    pub fn review_session(&self) -> &ReviewSession {
        &self.review
    }

    /// The latest revision/disk/review error.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(SharedString::as_ref)
    }

    /// The proposal-list scroll handle, independent of the diff viewport.
    #[must_use]
    pub fn list_scroll(&self) -> ScrollHandle {
        self.list_scroll.clone()
    }

    /// The diff viewport scroll handle, independent of the proposal list.
    #[must_use]
    pub fn diff_scroll(&self) -> ScrollHandle {
        self.diff_scroll.clone()
    }

    /// Current proposal-list offset. Scrolling it never moves the diff.
    #[must_use]
    pub fn list_scroll_offset(&self) -> Point<Pixels> {
        self.list_scroll.offset()
    }

    /// Current diff offset. Scrolling it never moves the proposal list.
    #[must_use]
    pub fn diff_scroll_offset(&self) -> Point<Pixels> {
        self.diff_scroll.offset()
    }

    /// Maximum diff offset, including content below a narrow viewport.
    #[must_use]
    pub fn diff_max_offset(&self) -> Size<Pixels> {
        self.diff_scroll.max_offset().into()
    }

    /// Whether Accept is disabled for the selected proposal.
    #[must_use]
    pub fn accept_disabled(&self) -> bool {
        self.selected.is_none()
            || self.selected.is_some_and(|id| self.exporting.contains(&id))
            || self.accept_block_reason().is_some()
    }

    /// The visible reason Accept is unavailable, if any.
    #[must_use]
    pub fn accept_block_reason(&self) -> Option<SharedString> {
        let id = self.selected?;
        let manifest = self.manifests.iter().find(|manifest| manifest.id == id)?;
        if matches!(manifest.status, PreviewStatus::Stale { .. }) {
            return Some(crate::i18n::tr("review.stale_reason"));
        }
        if !self.review.is_complete_for(id, &manifest.plan_hash) {
            return Some(crate::i18n::tr("review.incomplete"));
        }
        None
    }

    /// Reloads complete manifests while preserving same-plan page progress.
    /// Selecting another proposal or observing a new plan hash resets all
    /// cursors and terminal completion.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.gate.ran();
        let manifests = self.model.update(cx, |model, _| {
            self.recent_decisions = model.server().recent_review_decisions(5);
            model.review_manifests()
        });
        self.proposal_focus
            .retain(|id, _| manifests.iter().any(|manifest| manifest.id == *id));
        for id in manifests
            .iter()
            .map(|manifest| manifest.id)
            .filter(|id| !self.proposal_focus.contains_key(id))
            .collect::<Vec<_>>()
        {
            self.proposal_focus
                .insert(id, cx.focus_handle().tab_index(0).tab_stop(true));
        }
        let selected = self
            .selected
            .filter(|selected| manifests.iter().any(|manifest| manifest.id == *selected))
            .or_else(|| manifests.first().map(|manifest| manifest.id));
        let manifest = selected.and_then(|id| manifests.iter().find(|manifest| manifest.id == id));
        let plan_changed = selected != self.selected
            || manifest.is_some_and(|manifest| {
                self.review.page().is_none_or(|page| {
                    page.manifest.id != manifest.id || page.manifest.plan_hash != manifest.plan_hash
                })
            });
        self.manifests = manifests;
        self.selected = selected;
        if selected.is_none() {
            self.review = ReviewSession::default();
            self.reset_diff_scroll();
        } else if plan_changed {
            self.review = ReviewSession::default();
            self.reset_diff_scroll();
            self.load_selected(cx);
        } else if let Some(manifest) = self
            .manifests
            .iter()
            .find(|manifest| Some(manifest.id) == self.selected)
        {
            self.review.update_manifest(manifest);
        }
        cx.notify();
    }

    /// Selects a proposal and starts its exact review at page one.
    pub fn select(&mut self, id: ProposalId, cx: &mut Context<Self>) {
        let Some(index) = self.manifests.iter().position(|manifest| manifest.id == id) else {
            return;
        };
        self.list_scroll.scroll_to_item(index);
        if self.selected == Some(id) && self.review.page().is_some() {
            return;
        }
        self.selected = Some(id);
        self.review = ReviewSession::default();
        self.error = None;
        self.reset_diff_scroll();
        self.load_selected(cx);
        cx.notify();
    }

    /// Loads the next exact page, or revisits the retained forward cursor after
    /// Previous. No page text other than the new current page is retained.
    ///
    /// # Errors
    ///
    /// Returns and displays a proposal/cursor/exact-base failure without
    /// advancing the current page or granting completion.
    pub fn next_page(&mut self, cx: &mut Context<Self>) -> Result<(), McpError> {
        let Some(id) = self.selected else {
            return Ok(());
        };
        let Some(cursor) = self.review.next_cursor() else {
            return Ok(());
        };
        let result = self
            .model
            .update(cx, |model, _| model.review_preview_page(id, Some(&cursor)));
        match result {
            Ok(page) => {
                self.review.advance(page);
                self.error = None;
                self.reset_diff_scroll();
                cx.notify();
                Ok(())
            }
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
                Err(error)
            }
        }
    }

    /// Loads the preceding exact page through the bounded cursor history.
    /// Terminal completion for the same plan remains valid after going back.
    ///
    /// # Errors
    ///
    /// Returns and displays a proposal/cursor/exact-base failure without moving.
    pub fn previous_page(&mut self, cx: &mut Context<Self>) -> Result<(), McpError> {
        let Some(id) = self.selected else {
            return Ok(());
        };
        let Some(cursor) = self.review.previous_cursor() else {
            return Ok(());
        };
        let result = self.model.update(cx, |model, _| {
            model.review_preview_page(id, cursor.as_deref())
        });
        match result {
            Ok(page) => {
                self.review.go_back(page);
                self.error = None;
                self.reset_diff_scroll();
                cx.notify();
                Ok(())
            }
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
                Err(error)
            }
        }
    }

    /// Accepts only after this panel sequentially reached the terminal page for
    /// the selected proposal's current plan hash. Stale and incomplete requests
    /// are rejected by [`WorkspaceModel::accept_proposal`] before its apply path.
    ///
    /// # Errors
    ///
    /// Returns and displays the visible review/revision/disk/proposal failure.
    pub fn accept(
        &mut self,
        id: ProposalId,
        cx: &mut Context<Self>,
    ) -> Result<ProposalOutcome, ReviewError> {
        let result =
            if let Some(manifest) = self.manifests.iter().find(|manifest| manifest.id == id) {
                let hash = manifest.plan_hash.clone();
                let review = self.review.clone();
                self.model.update(cx, |model, cx| {
                    model.accept_proposal(id, &hash, &review, cx)
                })
            } else {
                Err(McpError::ProposalNotFound(id).into())
            };
        self.error = result.as_ref().err().map(review_error_text);
        if result.is_ok() {
            cx.emit(ReviewEvent::Resolved);
        }
        self.refresh(cx);
        if let Ok(outcome) = &result {
            self.error = rename_notice::partial_notice(outcome);
        }
        result
    }

    fn start_accept(&mut self, id: ProposalId, cx: &mut Context<Self>) {
        if self.exporting.contains(&id) {
            return;
        }
        let Some(manifest) = self.manifests.iter().find(|manifest| manifest.id == id) else {
            return;
        };
        let hash = manifest.plan_hash.clone();
        let review = self.review.clone();
        let prepared = self.model.update(cx, |model, _| {
            model.prepare_export_approval(id, &hash, &review)
        });
        let job = match prepared {
            Ok(Some(job)) => job,
            Ok(None) => {
                let _ = self.accept(id, cx);
                return;
            }
            Err(error) => {
                self.error = Some(review_error_text(&error));
                cx.notify();
                return;
            }
        };
        use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind};
        let cancel = pica_export::CancelToken::new();
        let stop = cancel.clone();
        let task = TaskHandle::start(
            self.model.read(cx).task_center(),
            TaskKind::Export,
            Scope::Plugin(crate::shell::desktop_plugins::AGENT_REVIEW.id),
            job.title().to_owned(),
            Progress::Indeterminate,
            move || stop.cancel(),
            cx,
        );
        self.exporting.insert(id);
        let model = self.model.downgrade();
        let stop = cancel.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { job.run(&stop) })
                .await;
            let result = if cancel.is_cancelled() {
                None
            } else {
                model
                    .update(cx, |model, cx| model.complete_export_approval(prepared, cx))
                    .ok()
            };
            if let Some(task) = task {
                let (outcome, message) = match &result {
                    Some(Ok(_)) => (Completion::Succeeded, String::new()),
                    Some(Err(error)) => (Completion::Failed, review_error_text(error).to_string()),
                    None => (Completion::Cancelled, String::new()),
                };
                cx.update(|cx| task.finish_simple(outcome, message, cx));
            }
            let _ = this.update(cx, |this, cx| {
                this.exporting.remove(&id);
                if let Some(result) = result {
                    this.error = result.as_ref().err().map(review_error_text);
                    if result.is_ok() {
                        cx.emit(ReviewEvent::Resolved);
                    }
                }
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Rejects a proposal without changing text or writing a file. Reject stays
    /// available while Accept is incomplete, disabled or stale.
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
            self.error = None;
            cx.emit(ReviewEvent::Resolved);
        }
        self.refresh(cx);
        result
    }

    /// Emits navigation for a Ready hunk. Stale historical offsets are never
    /// reinterpreted as positions in the document's current revision.
    pub fn reveal_hunk(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        let Some(manifest) = self.model.update(cx, |model, _| {
            model
                .review_manifests()
                .into_iter()
                .find(|manifest| manifest.id == id)
        }) else {
            return false;
        };
        if !matches!(manifest.status, PreviewStatus::Ready) {
            self.error = Some(crate::i18n::tr("review.navigation_stale"));
            cx.notify();
            return false;
        }
        let Some(hunk) = self
            .review
            .page()
            .and_then(|page| page.hunks.get(index))
            .cloned()
        else {
            return false;
        };
        let path = match self.model.read(cx).session().resolve(&hunk.path) {
            Ok(path) => path,
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
                return false;
            }
        };
        let start = hunk.start + hunk.before_offset.get();
        let range = start..start + hunk.before.len();
        self.error = None;
        cx.emit(ReviewEvent::Reveal {
            client: manifest.client.clone(),
            path,
            range,
        });
        true
    }

    fn load_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        match self
            .model
            .update(cx, |model, _| model.review_preview_page(id, None))
        {
            Ok(page) => self.review.start(page),
            Err(error) => self.error = Some(error.to_string().into()),
        }
    }

    fn reset_diff_scroll(&self) {
        self.diff_scroll.set_offset(point(px(0.0), px(0.0)));
        self.manifest_scroll.set_offset(point(px(0.0), px(0.0)));
    }
}

fn review_error_text(error: &ReviewError) -> SharedString {
    match error {
        ReviewError::ReviewIncomplete(_) => crate::i18n::tr("review.incomplete"),
        ReviewError::Stale(_) => crate::i18n::tr("review.stale_reason"),
        ReviewError::Mcp(error) => error.to_string().into(),
    }
}

fn status_text(status: &PreviewStatus) -> SharedString {
    match status {
        PreviewStatus::Ready => crate::i18n::tr("review.ready"),
        PreviewStatus::Stale { .. } => crate::i18n::tr("review.stale"),
        PreviewStatus::FileOperation => crate::i18n::tr("review.file_operation"),
    }
}

fn render_hunk(
    index: usize,
    hunk: &PreviewHunk,
    navigable: bool,
    cx: &mut Context<ReviewPanel>,
) -> gpui::Stateful<gpui::Div> {
    let theme = Theme::current(cx);
    let shell = theme.shell;
    let before_start = hunk.before_offset.get();
    let after_start = hunk.after_offset.get();
    let continued = before_start > 0 || after_start > 0;
    let row = div()
        .id(("agent-hunk", index))
        .w_full()
        .min_w_0()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(shell.space_xs))
        .p(px(shell.panel_padding))
        .rounded(px(theme.corner_radius * 2.0))
        .border_1()
        .border_color(shell.border)
        .bg(shell.surface)
        .child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(hunk.path.clone())
                .child("  ")
                .child(crate::i18n::tr(
                    if hunk.before_complete && before_start == 0 && hunk.before.is_empty() {
                        "workbench.insert"
                    } else if hunk.after_complete && after_start == 0 && hunk.after.is_empty() {
                        "workbench.delete"
                    } else {
                        "workbench.replace"
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(shell.ui_font_size_small))
                .text_color(theme.text_muted)
                .child(crate::i18n::text(
                    if continued {
                        "review.continuation"
                    } else {
                        "review.change_offset"
                    },
                    &[
                        ("edit".to_owned(), (hunk.edit_index + 1).to_string()),
                        ("offset".to_owned(), hunk.start.get().to_string()),
                    ],
                    "Change",
                )),
        )
        .child(diff_chunk(
            "review.original_chunk",
            &hunk.before,
            before_start,
            hunk.before_complete,
            theme.callout_danger,
            &theme,
        ))
        .child(diff_chunk(
            "review.replacement_chunk",
            &hunk.after,
            after_start,
            hunk.after_complete,
            theme.callout_tip,
            &theme,
        ));
    if navigable {
        let navigate = cx.listener(move |this, _, _, cx| {
            this.reveal_hunk(index, cx);
        });
        row.cursor(gpui::CursorStyle::PointingHand)
            .on_click(navigate)
            .child(
                div().flex().justify_end().child(
                    Button::new(("agent-reveal-change", index))
                        .label(crate::i18n::tr("review.show_in_document"))
                        .ghost()
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.reveal_hunk(index, cx);
                        })),
                ),
            )
    } else {
        row
    }
}

fn diff_chunk(
    label: &'static str,
    text: &str,
    start: usize,
    complete: bool,
    tint: gpui::Hsla,
    theme: &Theme,
) -> gpui::Div {
    let shell = theme.shell;
    let mono = gpui::Font {
        fallbacks: Some(theme.mono_font_fallbacks.clone()),
        ..gpui::font(theme.mono_font.clone())
    };
    let heading = crate::i18n::text(
        label,
        &[
            ("start".to_owned(), start.to_string()),
            ("end".to_owned(), (start + text.len()).to_string()),
            (
                "state".to_owned(),
                crate::i18n::tr(if complete {
                    "review.complete"
                } else {
                    "review.continues"
                })
                .to_string(),
            ),
        ],
        "",
    );
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(shell.space_xs))
        .rounded(px(theme.corner_radius))
        .p(px(shell.space_xs))
        .bg(tint.opacity(0.09))
        .child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(shell.text)
                .child(heading),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .font(mono)
                .text_color(shell.text)
                .child(if text.is_empty() {
                    crate::i18n::tr("review.empty_chunk")
                } else {
                    SharedString::from(text)
                }),
        )
}

fn decision_rows(decisions: &[ReviewDecision], theme: &Theme) -> Option<AnyElement> {
    if decisions.is_empty() {
        return None;
    }
    let shell = theme.shell;
    Some(
        div()
            .id("agent-review-decisions")
            .w_full()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .p(px(shell.panel_padding))
            .child(
                div()
                    .text_color(theme.text_muted)
                    .text_size(px(shell.ui_font_size_small))
                    .child(crate::i18n::tr("review.recent_decisions")),
            )
            .children(decisions.iter().map(|decision| {
                let status = crate::i18n::tr(if decision.save_failed {
                    "review.decision_save_failed"
                } else {
                    match decision.state {
                        ProposalState::Accepted => "review.decision_accepted",
                        ProposalState::PartiallyApplied => "review.decision_partial",
                        ProposalState::Rejected => "review.decision_rejected",
                        ProposalState::Pending => "review.decision_pending",
                    }
                });
                let actor = match &decision.actor {
                    DecisionActor::Human => crate::i18n::tr("review.decision_human"),
                    DecisionActor::Reviewer { client, principal } => {
                        let identity: String = principal.chars().take(8).collect();
                        crate::i18n::text(
                            "review.decision_reviewer",
                            &[
                                ("client".to_owned(), client.clone()),
                                ("id".to_owned(), identity.clone()),
                            ],
                            &format!("Reviewer {client} · {identity}"),
                        )
                    }
                };
                let author = crate::i18n::text(
                    "review.decision_author",
                    &[("author".to_owned(), decision.author.clone())],
                    &format!("Author {}", decision.author),
                );
                components::test_target(
                    div()
                        .id(("agent-review-decision", decision.id.get()))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(px(shell.space_xs))
                        .border_1()
                        .border_color(shell.border)
                        .rounded(px(theme.corner_radius * 2.0))
                        .bg(shell.surface)
                        .p(px(shell.panel_padding))
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(status))
                        .children(decision.path.clone())
                        .child(div().text_color(theme.text_muted).child(author))
                        .child(div().text_color(theme.text_muted).child(actor))
                        .children(decision.reason.clone()),
                )
            }))
            .into_any_element(),
    )
}

impl Render for ReviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let wide = window.viewport_size().width >= px(920.0);
        let shell = theme.shell;
        let selected = self
            .selected
            .and_then(|id| self.manifests.iter().find(|manifest| manifest.id == id));
        let error = self.error.clone().or_else(|| {
            self.model
                .read(cx)
                .server()
                .review_error(selected?.id)
                .map(SharedString::from)
        });
        let accept_reason = self.accept_block_reason();
        let accept_disabled = self.accept_disabled();
        let has_previous = self.review.has_previous();
        let has_next = self.review.has_next();
        let page_number = self.review.page_number().unwrap_or(1);

        let history = decision_rows(&self.recent_decisions, &theme);
        let list = components::test_target(
            div()
                .id("agent-proposals")
                .w_full()
                .h_full()
                .min_w_0()
                .overflow_y_scroll()
                .track_scroll(&self.list_scroll)
                .flex()
                .flex_col()
                .gap(px(shell.space_xs))
                .p(px(shell.space_xs))
                .children(self.manifests.iter().map(|manifest| {
                    let id = manifest.id;
                    let active = Some(id) == self.selected;
                    let focus = self.proposal_focus[&id].clone();
                    let row = div()
                        .id(("agent-proposal", id.get()))
                        .tab_index(0)
                        .tab_stop(true)
                        .aria_selected(active)
                        .w_full()
                        .min_w_0()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_xs))
                        .p(px(shell.panel_padding))
                        .rounded(px(theme.corner_radius * 2.0))
                        .border_1()
                        .border_color(if active {
                            shell.focus_ring
                        } else {
                            shell.border
                        })
                        .focus(|style| style.border_color(shell.focus_ring))
                        .cursor(gpui::CursorStyle::PointingHand)
                        .bg(if active {
                            shell.row_active
                        } else {
                            shell.sidebar_background
                        })
                        .hover(|style| style.bg(shell.row_hover))
                        .child(div().w_full().min_w_0().whitespace_normal().child(
                            crate::i18n::text(
                                "review.client_kind",
                                &[
                                    ("client".to_owned(), manifest.client.clone()),
                                    ("kind".to_owned(), manifest.kind.to_owned()),
                                ],
                                &format!("{} · {}", manifest.client, manifest.kind),
                            ),
                        ))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(manifest.paths.join(", ")),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(theme.text_muted)
                                .text_size(px(shell.ui_font_size - 1.0))
                                .child(crate::i18n::text(
                                    "review.files_edits",
                                    &[
                                        ("files".to_owned(), manifest.file_count.to_string()),
                                        ("edits".to_owned(), manifest.edit_count.to_string()),
                                    ],
                                    &format!(
                                        "{} files · {} edits",
                                        manifest.file_count, manifest.edit_count
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(theme.text_muted)
                                .text_size(px(shell.ui_font_size - 1.0))
                                .child(status_text(&manifest.status)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                        .on_key_down(cx.listener(
                            move |this, event: &gpui::KeyDownEvent, _, cx| {
                                if event.keystroke.key == "enter" {
                                    this.select(id, cx);
                                }
                            },
                        ));
                    components::focused_test_target(row, &focus)
                }))
                .children(history),
        );

        let details = selected.map(|manifest| {
            let id = manifest.id;
            let expected_hash = manifest.plan_hash.clone();
            let page = self
                .review
                .page()
                .filter(|page| page.manifest.id == id && page.manifest.plan_hash == expected_hash);
            let navigable = matches!(manifest.status, PreviewStatus::Ready);
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .flex()
                .flex_col()
                .child(components::test_target(
                    div()
                        .id("agent-manifest")
                        .flex_none()
                        .w_full()
                        .min_w_0()
                        .max_h(px(128.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.manifest_scroll)
                        .px(px(shell.panel_padding))
                        .py(px(shell.gap))
                        .bg(shell.surface)
                        .border_b_1()
                        .border_color(shell.border)
                        .child(div().w_full().min_w_0().whitespace_normal().child(
                            crate::i18n::text(
                                "review.paths",
                                &[("paths".to_owned(), manifest.paths.join(", "))],
                                &format!("Paths: {}", manifest.paths.join(", ")),
                            ),
                        ))
                        .children(rename_notice::skipped_notice(manifest).map(|notice| {
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(theme.text_muted)
                                .child(notice)
                        }))
                        .child(
                            Button::new("review-technical")
                                .small()
                                .ghost()
                                .label(crate::i18n::tr("workbench.tech"))
                                .selected(self.technical_details)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.technical_details = !this.technical_details;
                                    cx.notify();
                                })),
                        )
                        .children(self.technical_details.then(|| {
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(theme.text_muted)
                                .child(crate::i18n::text(
                                    "review.plan_hash",
                                    &[("hash".to_owned(), manifest.plan_hash.clone())],
                                    &format!("Plan: {}", manifest.plan_hash),
                                ))
                        }))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(theme.text_muted)
                                .child(status_text(&manifest.status)),
                        ),
                ))
                .children(accept_reason.clone().map(|reason| {
                    div()
                        .flex_none()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .px(px(shell.panel_padding))
                        .py(px(shell.gap))
                        .text_color(theme.text_muted)
                        .child(reason)
                }))
                .child(components::test_target(
                    div()
                        .id("agent-diff")
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .w_full()
                        .overflow_scroll()
                        .track_scroll(&self.diff_scroll)
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_xs))
                        .p(px(shell.panel_padding))
                        .bg(shell.chrome_background)
                        .children(page.into_iter().flat_map(|page| {
                            page.hunks
                                .iter()
                                .enumerate()
                                .map(|(index, hunk)| {
                                    components::test_target(render_hunk(index, hunk, navigable, cx))
                                        .into_any_element()
                                })
                                .collect::<Vec<_>>()
                        })),
                ))
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(shell.gap))
                        .px(px(shell.panel_padding))
                        .py(px(shell.gap))
                        .border_t_1()
                        .border_color(shell.border)
                        .child(
                            Button::new("agent-previous")
                                .label(crate::i18n::tr("review.previous"))
                                .small()
                                .disabled(!has_previous)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let _ = this.previous_page(cx);
                                })),
                        )
                        .child(div().text_color(theme.text_muted).child(crate::i18n::text(
                            "review.page",
                            &[("page".to_owned(), page_number.to_string())],
                            &format!("Page {page_number}"),
                        )))
                        .child(
                            Button::new("agent-next")
                                .label(crate::i18n::tr("review.next"))
                                .small()
                                .disabled(!has_next)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let _ = this.next_page(cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(shell.gap))
                        .px(px(shell.panel_padding))
                        .pb(px(shell.panel_padding))
                        .child(
                            Button::new("agent-reject")
                                .label(crate::i18n::tr("review.reject"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.reject(id, cx);
                                })),
                        )
                        .child(
                            Button::new("agent-accept")
                                .label(crate::i18n::tr("review.accept"))
                                .primary()
                                .disabled(accept_disabled)
                                .loading(self.exporting.contains(&id))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_accept(id, cx);
                                })),
                        ),
                )
        });

        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .track_focus(&self.page_focus)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .p(px(shell.panel_padding))
                    .border_b_1()
                    .border_color(shell.border)
                    .child(
                        div()
                            .text_size(px(shell.ui_font_size_title))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(crate::i18n::text(
                                "review.title",
                                &[("count".to_owned(), self.manifests.len().to_string())],
                                &format!("Agent review · {} pending", self.manifests.len()),
                            )),
                    )
                    .children(wide.then(|| {
                        div()
                            .text_color(theme.text_muted)
                            .child(crate::i18n::tr("review.page_description"))
                    })),
            )
            .children(error.map(|error| {
                div()
                    .flex_none()
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .p(px(shell.panel_padding))
                    .bg(shell.notice_background)
                    .text_color(shell.notice_text)
                    .child(error)
            }))
            .when(self.manifests.is_empty(), |panel| {
                panel.child(
                    div()
                        .id("agent-review-empty")
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .flex_col()
                        .overflow_y_scroll()
                        .p(px(shell.panel_padding))
                        .when(self.recent_decisions.is_empty(), |content| {
                            content.items_center().justify_center()
                        })
                        .child(
                            div()
                                .text_color(theme.text_muted)
                                .child(crate::i18n::tr("review.empty")),
                        )
                        .children(decision_rows(&self.recent_decisions, &theme)),
                )
            })
            .when(!self.manifests.is_empty(), |panel| {
                let body = if wide {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .child(
                            div()
                                .w(px(300.0))
                                .max_w(px(360.0))
                                .h_full()
                                .flex_none()
                                .border_r_1()
                                .border_color(shell.border)
                                .child(list),
                        )
                        .children(details)
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(128.0))
                                .w_full()
                                .flex_none()
                                .border_b_1()
                                .border_color(shell.border)
                                .child(list),
                        )
                        .children(details)
                };
                panel.child(body)
            })
    }
}
