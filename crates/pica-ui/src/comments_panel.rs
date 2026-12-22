//! W3C `TextQuoteSelector` Comments right-dock sidebar (`comments_panel`).
//!
//! Renders per-document sidecar comment threads without ever mutating `.md`
//! (`C-1..C-4`) and displays a read-only Workspace-required banner in
//! Single-File / Quick Note modes. Uses opaque tonal `ui_kit` cards with zero
//! `.backdrop_blur(...)` and avoids `role("option")` so Outline audits stay clean.

use std::rc::Rc;

use chrono::{DateTime, Local};
use pica_workspace::{
    AnchorMatch, CommentStatus, DocumentId, ResolvedCommentThread, TextQuoteSelector,
};
use rune::{
    Cursor, El, Icon, InputMode, ScrollSpec, TextEdit, TextStyle, Tx, col, icon, row, spacer, text,
};

use crate::i18n::{tr, tr_fmt};
use crate::sidecar_host::ActiveDocSidecar;
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::{
    Tone, action_chip_tx, button_base, card, empty_state, notice_banner, single_line_input,
    status_badge,
};
use rune_kit::{ScrollBar as _, glyphs};

pub(crate) const PAGE_SIZE: usize = 20;
pub(crate) const COMMENTS_PANEL_KEY: &str = "comments-panel";
pub(crate) const COMMENTS_NEW_BTN_KEY: &str = "comments-new-btn";
pub(crate) const COMMENTS_COMPOSER_INPUT_KEY: &str = "comments-composer-input";
pub(crate) const COMMENTS_COMPOSER_SUBMIT_KEY: &str = "comments-composer-submit";
pub(crate) const COMMENTS_FILTER_RESOLVED_KEY: &str = "comments-filter-resolved";
pub(crate) const COMMENTS_FILTER_ALL_KEY: &str = "comments-filter-all";
pub(crate) const COMMENTS_WORKSPACE_ONLY_KEY: &str = "comments-workspace-only";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum CommentFilter {
    #[default]
    Open,
    Resolved,
    All,
}

impl CommentFilter {
    pub(crate) fn includes(self, status: CommentStatus) -> bool {
        self == Self::All || (self == Self::Open) == (status == CommentStatus::Open)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CapturedCommentAnchor {
    pub doc_id: DocumentId,
    pub selector: TextQuoteSelector,
}

#[derive(Default)]
pub(crate) struct CommentsPanelState {
    pub filter: CommentFilter,
    pub page: usize,
    pub expanded_replies: Option<String>,
    pub selected_thread: Option<String>,
    pub composer_open: bool,
    pub composer_anchor: Option<CapturedCommentAnchor>,
    pub composer_body: TextEdit,
    pub replying_thread: Option<String>,
    pub reply_body: TextEdit,
    pub confirming_delete: Option<String>,
    drafts: std::collections::HashMap<DocumentId, Draft>,
}

mod controls;
mod drafts;
mod thread;
use controls::*;
use drafts::Draft;
use thread::{quote_excerpt, render_thread_card, truncate_quote};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommentPanelAction {
    StartNewFromSelection,
    CancelComposer,
    SubmitNewComment,
    StartReply(String),
    CancelReply,
    CopyDraft,
    Page(usize),
    ToggleReplies(String),
    SubmitReply(String),
    ToggleStatus { thread_id: String, resolved: bool },
    AskDelete(String),
    CancelDelete,
    DeleteThread(String),
    JumpToThread(String),
    SelectThread(String),
    Refresh,
    SetFilter(CommentFilter),
}

pub(crate) type CommentActionFn<S> = Rc<dyn Fn(&mut S, CommentPanelAction, &mut Tx)>;
pub(crate) type CommentEditFn<S> = Rc<dyn Fn(&mut S) -> &mut TextEdit>;

pub(crate) struct CommentsPanelHooks<S: 'static> {
    pub width: f32,
    pub on_action: CommentActionFn<S>,
    pub edit_composer: CommentEditFn<S>,
    pub edit_reply: CommentEditFn<S>,
}

pub(crate) fn view<S: 'static>(
    panel: &CommentsPanelState,
    active: Option<&ActiveDocSidecar>,
    workspace_enabled: bool,
    has_active_doc: bool,
    theme: WorkbenchTheme,
    hooks: CommentsPanelHooks<S>,
) -> El {
    let threads = active.map_or(&[][..], |a| a.resolved.comments.as_slice());
    let root = full_col()
        .key(COMMENTS_PANEL_KEY)
        .role("region")
        .label(tr("comments.title"))
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0);

    if !workspace_enabled {
        let msg = format!(
            "{} — {}",
            tr("comments.workspace_only_title"),
            tr("comments.workspace_only_body")
        );
        return root.child(full_col().px(10.0).py(10.0).child(notice_banner(
            COMMENTS_WORKSPACE_ONLY_KEY,
            msg,
            Tone::Subtle,
            theme,
        )));
    }
    if !has_active_doc {
        return root.child(empty_state(
            "comments-no-doc",
            tr("comments.no_document"),
            None,
            theme,
        ));
    }

    let unavailable = active.is_none_or(|a| a.comments_error.is_some());
    let mut root = root;
    if unavailable {
        let mut message = notice_banner(
            "comments-load-error",
            tr("comments.load_error"),
            Tone::Warning,
            theme,
        );
        if let Some(reason) = active.and_then(|a| a.comments_error.as_deref()) {
            message = message.help(reason.to_owned());
        }
        root = root.child(
            full_col()
                .key("comments-error-wrap")
                .px(10.)
                .py(6.)
                .child(message),
        );
    }
    let open = threads
        .iter()
        .filter(|c| c.thread.status == CommentStatus::Open)
        .count();
    let count = match panel.filter {
        CommentFilter::Open => open,
        CommentFilter::Resolved => threads.len() - open,
        CommentFilter::All => threads.len(),
    };
    let pages = count.div_ceil(PAGE_SIZE);
    let page = panel.page.min(pages.saturating_sub(1));
    let writing = panel.composer_open || panel.replying_thread.is_some();
    if !threads.is_empty() || unavailable {
        root = root.child(toolbar(
            panel,
            threads.len(),
            open,
            unavailable,
            theme,
            &hooks,
        ));
    }
    if pages > 1 {
        root = root.child(pagination(page, pages, theme, &hooks.on_action));
    }

    let mut list = full_col()
        .key("comments-scroll-list")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(10.)
        .py(8.)
        .gap(10.);
    if let Some(anchor) = panel
        .composer_anchor
        .as_ref()
        .filter(|_| panel.composer_open)
    {
        list = list.child(
            card(theme)
                .key("comments-composer-card")
                .role("region")
                .label(tr("comments.new"))
                .child(
                    text(tr("comments.new"))
                        .font(theme.label_sm)
                        .color(theme.ink),
                )
                .child(quote_excerpt(
                    &truncate_quote(&anchor.selector.exact, 100),
                    false,
                    theme,
                ))
                .child(render_input_footer(
                    [
                        COMMENTS_COMPOSER_INPUT_KEY,
                        COMMENTS_COMPOSER_SUBMIT_KEY,
                        "comments-composer-cancel",
                    ],
                    [tr("comments.new"), tr("comments.composer_placeholder")],
                    &panel.composer_body,
                    theme,
                    Rc::clone(&hooks.edit_composer),
                    &hooks.on_action,
                    [
                        if unavailable {
                            CommentPanelAction::CopyDraft
                        } else {
                            CommentPanelAction::SubmitNewComment
                        },
                        CommentPanelAction::CancelComposer,
                    ],
                )),
        );
    }

    // Keep a reply reachable when a filter, page or incoming edit hides
    // its parent. A deleted thread cannot accept another reply.
    let visible = threads
        .iter()
        .rev()
        .filter(|item| panel.filter.includes(item.thread.status))
        .skip(page * PAGE_SIZE)
        .take(PAGE_SIZE);
    if let Some(tid) = panel.replying_thread.as_deref()
        && !visible.clone().any(|item| item.thread.id == tid)
    {
        if let Some(item) = threads.iter().find(|item| item.thread.id == tid) {
            list = list.child(render_thread_card(item, panel, unavailable, theme, &hooks));
        } else {
            list = list.child(
                card(theme)
                    .key("comments-missing-thread")
                    .child(wrap_text(
                        tr("comments.reply_removed"),
                        theme.detail,
                        theme.muted,
                    ))
                    .child(reply_form(panel, tid, true, theme, &hooks)),
            );
        }
    }
    for item in visible {
        list = list.child(render_thread_card(item, panel, unavailable, theme, &hooks));
    }
    if count == 0 && !writing && !unavailable {
        let heading = match panel.filter {
            _ if threads.is_empty() => tr("comments.empty_all"),
            CommentFilter::Open => tr("comments.empty_open"),
            CommentFilter::Resolved => tr("comments.empty_resolved"),
            CommentFilter::All => tr("comments.empty_all"),
        };
        let mut empty = full_col()
            .key("comments-empty-state")
            .py(22.)
            .gap(10.)
            .items_center()
            .child(text(heading).font(theme.label_sm).color(theme.ink));
        if threads.is_empty() {
            empty = empty
                .child(
                    text(tr("comments.empty_hint"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                )
                .child(new_button(true, theme, &hooks.on_action));
        } else {
            empty = empty.child(text_button(
                "comments-show-all",
                tr("comments.show_all"),
                theme.accent,
                theme,
                &hooks.on_action,
                CommentPanelAction::SetFilter(CommentFilter::All),
            ));
        }
        list = list.child(empty);
    }
    root.child(list.scroll_bar(&theme.kit()))
}

fn full_col() -> El {
    col().w_full().min_w(0.0)
}

fn wrap_row(gap: f32) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(gap)
}

fn wrap_text(s: String, font: TextStyle, color: rune::Color) -> El {
    text(s)
        .font(font)
        .color(color)
        .w_full()
        .min_w(0.0)
        .wrap_anywhere()
}
