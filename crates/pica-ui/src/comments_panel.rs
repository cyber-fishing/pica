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
use rune::{Cursor, El, InputMode, ScrollSpec, TextEdit, TextStyle, Tx, col, row, spacer, text};

use crate::i18n::{tr, tr_fmt};
use crate::sidecar_host::ActiveDocSidecar;
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::{
    Tone, action_chip_tx, card, empty_state, icon_button_tx, notice_banner, single_line_input,
    status_badge, sunken_card,
};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CapturedCommentAnchor {
    pub doc_id: DocumentId,
    pub selector: TextQuoteSelector,
}

#[derive(Default)]
pub(crate) struct CommentsPanelState {
    pub filter: CommentFilter,
    pub selected_thread: Option<String>,
    pub composer_open: bool,
    pub composer_anchor: Option<CapturedCommentAnchor>,
    pub composer_body: TextEdit,
    pub replying_thread: Option<String>,
    pub reply_body: TextEdit,
    pub confirming_delete: Option<String>,
    drafts: std::collections::HashMap<DocumentId, Draft>,
}

mod drafts;
use drafts::Draft;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommentPanelAction {
    StartNewFromSelection,
    CancelComposer,
    SubmitNewComment,
    StartReply(String),
    CancelReply,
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
    let empty = threads.is_empty() && workspace_enabled && has_active_doc;
    let mut header_actions = row().shrink_by(0.0).items_center().gap(4.0);
    if !empty && workspace_enabled && has_active_doc {
        let act_new = Rc::clone(&hooks.on_action);
        let act_ref = Rc::clone(&hooks.on_action);
        header_actions = header_actions
            .child(icon_button_tx(
                COMMENTS_NEW_BTN_KEY,
                "+",
                tr("comments.new"),
                22.0,
                theme,
                move |s, tx| act_new(s, CommentPanelAction::StartNewFromSelection, tx),
            ))
            .child(icon_button_tx(
                "comments-refresh-btn",
                "↻",
                tr("comments.refresh"),
                22.0,
                theme,
                move |s, tx| act_ref(s, CommentPanelAction::Refresh, tx),
            ));
    }

    let header = row()
        .w_full()
        .min_w(0.0)
        .h(30.0)
        .px(10.0)
        .items_center()
        .gap(6.0)
        .child(
            text(tr("comments.title"))
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(spacer())
        .child(header_actions);

    let root = full_col()
        .key(COMMENTS_PANEL_KEY)
        .role("region")
        .label(tr("comments.title"))
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0)
        .child(header);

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

    if empty && !panel.composer_open {
        let action = Rc::clone(&hooks.on_action);
        return root.child(
            full_col()
                .key("comments-empty-state")
                .px(14.)
                .py(22.)
                .gap(12.)
                .items_center()
                .child(
                    text(tr("comments.empty_hint"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                )
                .child(action_chip_tx(
                    COMMENTS_NEW_BTN_KEY,
                    tr("comments.new"),
                    Tone::Accent,
                    false,
                    false,
                    theme,
                    move |s: &mut S, tx| action(s, CommentPanelAction::StartNewFromSelection, tx),
                )),
        );
    }
    let open_n = threads
        .iter()
        .filter(|c| c.thread.status == CommentStatus::Open)
        .count();
    let filter_bar = render_filter_bar(
        panel.filter,
        open_n,
        threads.len().saturating_sub(open_n),
        threads.len(),
        theme,
        &hooks.on_action,
    );

    let mut list = full_col()
        .key("comments-scroll-list")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(8.0)
        .py(8.0)
        .gap(8.0);
    if panel.composer_open {
        let anchor = panel.composer_anchor.as_ref();
        let quote = anchor.map_or_else(String::new, |a| truncate_quote(&a.selector.exact, 120));
        let path = anchor.and_then(|a| a.selector.block_path.as_deref());
        list = list.child(
            sunken_card(theme)
                .key("comments-composer-card")
                .role("region")
                .label(tr("comments.new"))
                .child(quote_excerpt(&quote, path, theme))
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
                        CommentPanelAction::SubmitNewComment,
                        CommentPanelAction::CancelComposer,
                    ],
                )),
        );
    }

    let mut shown = 0_usize;
    for item in threads {
        let keep = match panel.filter {
            CommentFilter::Open => item.thread.status == CommentStatus::Open,
            CommentFilter::Resolved => item.thread.status == CommentStatus::Resolved,
            CommentFilter::All => true,
        };
        if keep {
            shown += 1;
            list = list.child(render_thread_card(item, panel, theme, &hooks));
        }
    }
    if shown == 0 && !panel.composer_open {
        let heading = match panel.filter {
            CommentFilter::Open => tr("comments.empty_open"),
            CommentFilter::Resolved => tr("comments.empty_resolved"),
            CommentFilter::All => tr("comments.empty_all"),
        };
        list = list.child(empty_state(
            "comments-empty-state",
            heading,
            Some(tr("comments.empty_hint")),
            theme,
        ));
    }
    root.children((!empty).then_some(filter_bar)).child(list)
}

fn chip_btn<S: 'static>(
    key: impl Into<String>,
    label: String,
    tone: Tone,
    active: bool,
    theme: WorkbenchTheme,
    on_action: &CommentActionFn<S>,
    action: CommentPanelAction,
) -> El {
    let act = Rc::clone(on_action);
    action_chip_tx(key, label, tone, active, false, theme, move |s, tx| {
        act(s, action.clone(), tx);
    })
}

fn render_input_footer<S: 'static>(
    keys: [&'static str; 3],
    texts: [String; 2],
    value: &TextEdit,
    theme: WorkbenchTheme,
    edit_fn: CommentEditFn<S>,
    on_action: &CommentActionFn<S>,
    actions: [CommentPanelAction; 2],
) -> El {
    let [input_key, submit_key, cancel_key] = keys;
    let [label, placeholder] = texts;
    let [submit_action, cancel_action] = actions;
    let (submit_enter, submit_click) = (Rc::clone(on_action), Rc::clone(on_action));
    let sa_enter = submit_action.clone();
    let can_post = !value.text.trim().is_empty();
    let input = single_line_input(
        input_key,
        value,
        InputMode::Text,
        placeholder,
        true,
        theme,
        move |s| edit_fn(s),
    )
    .label(label)
    .on_submit(move |s, tx| {
        if can_post && !tx.key_repeat() {
            submit_enter(s, sa_enter.clone(), tx);
        }
    });
    let footer = wrap_row(5.0)
        .child(action_chip_tx(
            submit_key,
            tr("comments.post"),
            Tone::Primary,
            true,
            !can_post,
            theme,
            move |s, tx| submit_click(s, submit_action.clone(), tx),
        ))
        .child(chip_btn(
            cancel_key,
            tr("comments.cancel"),
            Tone::Neutral,
            false,
            theme,
            on_action,
            cancel_action,
        ));
    full_col().gap(5.0).child(input).child(footer)
}

fn render_filter_bar<S: 'static>(
    cur: CommentFilter,
    open_n: usize,
    res_n: usize,
    all_n: usize,
    theme: WorkbenchTheme,
    on_action: &CommentActionFn<S>,
) -> El {
    let mut bar = wrap_row(4.0).px(8.0).py(6.0);
    let items = [
        (
            "comments-filter-open",
            tr_fmt!("comments.filter_open", count => open_n),
            CommentFilter::Open,
        ),
        (
            COMMENTS_FILTER_RESOLVED_KEY,
            tr_fmt!("comments.filter_resolved", count => res_n),
            CommentFilter::Resolved,
        ),
        (
            COMMENTS_FILTER_ALL_KEY,
            tr_fmt!("comments.filter_all", count => all_n),
            CommentFilter::All,
        ),
    ];
    for (key, label, f) in items {
        let active = cur == f;
        let tone = if active { Tone::Accent } else { Tone::Subtle };
        let act = CommentPanelAction::SetFilter(f);
        bar = bar.child(chip_btn(key, label, tone, active, theme, on_action, act));
    }
    bar
}

fn author_meta_row(
    author: &str,
    agent: Option<&str>,
    created_ms: u64,
    extra_badges: &[(String, Tone)],
    theme: WorkbenchTheme,
) -> El {
    let mut r = wrap_row(4.0).child(
        text(author.to_owned())
            .font(theme.caption_strong)
            .color(theme.ink)
            .truncate()
            .shrink(),
    );
    if let Some(a) = agent
        && !a.trim().is_empty()
    {
        r = r.child(status_badge(a.to_owned(), Tone::Accent, theme));
    }
    for (lbl, tone) in extra_badges {
        r = r.child(status_badge(lbl.clone(), *tone, theme));
    }
    let ts = format_comment_timestamp(created_ms);
    if !ts.is_empty() {
        r = r.child(text(ts).font(theme.micro).color(theme.muted));
    }
    r
}

fn render_thread_card<S: 'static>(
    item: &ResolvedCommentThread,
    panel: &CommentsPanelState,
    theme: WorkbenchTheme,
    hooks: &CommentsPanelHooks<S>,
) -> El {
    let thread = &item.thread;
    let id = &thread.id;
    let selected = panel.selected_thread.as_deref() == Some(id.as_str());
    let resolved = thread.status == CommentStatus::Resolved;
    let anchored = item.anchor.range().is_some();

    let mut badges: Vec<(String, Tone)> = Vec::new();
    if resolved {
        badges.push((tr("comments.badge_resolved"), Tone::Success));
    }
    match &item.anchor {
        AnchorMatch::Exact { .. } => {}
        AnchorMatch::Fuzzy { .. } => badges.push((tr("comments.badge_fuzzy"), Tone::Warning)),
        AnchorMatch::Orphaned => badges.push((tr("comments.badge_orphaned"), Tone::Warning)),
    }
    let meta = author_meta_row(
        &thread.author,
        thread.agent.as_deref(),
        thread.created_at_ms,
        &badges,
        theme,
    );

    let quote = truncate_quote(&thread.selector.exact, 140);
    let mut quote_box = quote_excerpt(&quote, thread.selector.block_path.as_deref(), theme);
    if anchored {
        let act = Rc::clone(&hooks.on_action);
        let jid = id.clone();
        quote_box = quote_box
            .role("button")
            .label(format!("{}: {quote}", tr("comments.jump")))
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover(theme.hover)
            .focus_ring(1.5, 1.0, focus_color(theme))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                act(s, CommentPanelAction::JumpToThread(jid.clone()), tx)
            });
    }

    let mut box_el = card(theme)
        .key(format!("comment-thread-{id}"))
        .role("region")
        .label(format!(
            "{}: {}",
            thread.author,
            truncate_quote(&thread.body, 60)
        ))
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { theme.accent } else { theme.rule },
        )
        .child(meta.key(format!("comment-meta-{id}")))
        .child(quote_box.key(format!("comment-quote-{id}")))
        .child(
            wrap_text(
                thread.body.clone(),
                theme.detail,
                if resolved { theme.muted } else { theme.ink },
            )
            .key(format!("comment-body-{id}")),
        );

    if !thread.replies.is_empty() {
        box_el = box_el
            .child(render_replies(&thread.replies, theme).key(format!("comment-replies-{id}")));
    }

    if panel.replying_thread.as_deref() == Some(id.as_str()) {
        box_el = box_el.child(
            render_input_footer(
                [
                    "comments-reply-input",
                    "comments-reply-submit",
                    "comments-reply-cancel",
                ],
                [tr("comments.reply"), tr("comments.reply_placeholder")],
                &panel.reply_body,
                theme,
                Rc::clone(&hooks.edit_reply),
                &hooks.on_action,
                [
                    CommentPanelAction::SubmitReply(id.clone()),
                    CommentPanelAction::CancelReply,
                ],
            )
            .key(format!("comment-reply-form-{id}")),
        );
    }

    let mut actions = wrap_row(4.0).key(format!("comment-actions-{id}"));
    let (resolve_lbl, resolve_tone) = if resolved {
        (tr("comments.reopen"), Tone::Neutral)
    } else {
        (tr("comments.resolve"), Tone::Success)
    };
    if anchored {
        actions = actions.child(chip_btn(
            format!("comment-jump-{id}"),
            tr("comments.jump"),
            Tone::Subtle,
            false,
            theme,
            &hooks.on_action,
            CommentPanelAction::JumpToThread(id.clone()),
        ));
    }
    for (k, lbl, tone, act) in [
        (
            format!("comment-reply-btn-{id}"),
            tr("comments.reply"),
            Tone::Subtle,
            CommentPanelAction::StartReply(id.clone()),
        ),
        (
            format!("comment-resolve-btn-{id}"),
            resolve_lbl,
            resolve_tone,
            CommentPanelAction::ToggleStatus {
                thread_id: id.clone(),
                resolved: !resolved,
            },
        ),
    ] {
        actions = actions.child(chip_btn(k, lbl, tone, false, theme, &hooks.on_action, act));
    }

    if panel.confirming_delete.as_deref() == Some(id.as_str()) {
        let cancel = Rc::clone(&hooks.on_action);
        actions = full_col()
            .gap(6.)
            .on_escape(move |s: &mut S, tx| cancel(s, CommentPanelAction::CancelDelete, tx))
            .child(
                text(tr("comments.confirm_delete"))
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                wrap_row(5.)
                    .child(chip_btn(
                        "comment-delete-cancel",
                        tr("comments.cancel"),
                        Tone::Neutral,
                        false,
                        theme,
                        &hooks.on_action,
                        CommentPanelAction::CancelDelete,
                    ))
                    .child(chip_btn(
                        "comment-delete-confirm",
                        tr("comments.delete"),
                        Tone::Danger,
                        false,
                        theme,
                        &hooks.on_action,
                        CommentPanelAction::DeleteThread(id.clone()),
                    )),
            );
    } else {
        actions = actions.child(chip_btn(
            format!("comment-delete-btn-{id}"),
            tr("comments.delete"),
            Tone::Subtle,
            false,
            theme,
            &hooks.on_action,
            CommentPanelAction::AskDelete(id.clone()),
        ));
    }
    let act_sel = Rc::clone(&hooks.on_action);
    let sel_id = id.clone();
    box_el
        .on_press(move |s: &mut S, tx: &mut Tx| {
            act_sel(s, CommentPanelAction::SelectThread(sel_id.clone()), tx)
        })
        .child(actions)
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

fn quote_excerpt(quote: &str, block_path: Option<&str>, theme: WorkbenchTheme) -> El {
    let mut box_el = full_col()
        .px(7.0)
        .py(4.0)
        .gap(2.0)
        .radius(4.0)
        .fill(theme.sunken)
        .border_sides([0.0, 0.0, 0.0, 2.5], theme.accent.alpha(0.7))
        .child(wrap_text(format!("“{quote}”"), theme.caption, theme.muted));
    if let Some(path) = block_path
        && !path.trim().is_empty()
    {
        box_el = box_el.child(
            text(path.to_owned())
                .font(theme.micro)
                .color(theme.muted.alpha(0.8))
                .w_full()
                .min_w(0.0)
                .truncate(),
        );
    }
    box_el
}

fn render_replies(replies: &[pica_workspace::CommentReply], theme: WorkbenchTheme) -> El {
    let mut list = full_col()
        .gap(5.0)
        .pl(8.0)
        .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.8));
    for r in replies {
        let meta = author_meta_row(&r.author, r.agent.as_deref(), r.created_at_ms, &[], theme);
        list = list.child(
            full_col()
                .key(format!("comment-reply-{}", r.id))
                .gap(2.0)
                .child(meta)
                .child(wrap_text(r.body.clone(), theme.detail, theme.ink)),
        );
    }
    list
}

fn truncate_quote(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn format_comment_timestamp(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .map(|utc| utc.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}
