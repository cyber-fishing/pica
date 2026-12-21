//! Comment content, quotes and replies.
use super::*;

static TRASH: Icon = Icon {
    name: "comments-delete",
    view: 16.,
    body: r#"<path d="M2.5 4h11M6 4V2.25h4V4M4 4l.6 9.5h6.8L12 4M7 6.5v4.5M9 6.5v4.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static JUMP: Icon = Icon {
    name: "comments-jump",
    view: 16.,
    body: r#"<path d="M4 12l8-8M5 4h7v7" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

fn author_meta_row(
    author: &str,
    agent: Option<&str>,
    created_ms: u64,
    extra_badges: &[(String, Tone)],
    theme: WorkbenchTheme,
) -> El {
    let mut r = wrap_row(4.0).child(
        text(author.to_owned())
            .font(theme.label_sm)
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
        r = r.child(text(ts).font(theme.caption).color(theme.muted));
    }
    r
}

pub(super) fn render_thread_card<S: 'static>(
    item: &ResolvedCommentThread,
    panel: &CommentsPanelState,
    unavailable: bool,
    theme: WorkbenchTheme,
    hooks: &CommentsPanelHooks<S>,
) -> El {
    let thread = &item.thread;
    let id = &thread.id;
    let selected = panel.selected_thread.as_deref() == Some(id.as_str());
    let resolved = thread.status == CommentStatus::Resolved;
    let anchored = item.anchor.range().is_some();

    let mut badges: Vec<(String, Tone)> = Vec::new();
    if resolved && panel.filter != CommentFilter::Resolved {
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
    let mut quote_box = quote_excerpt(&quote, anchored, theme);
    if anchored {
        let act = Rc::clone(&hooks.on_action);
        let jid = id.clone();
        quote_box = quote_box
            .role("button")
            .label(format!("{} {quote}", tr("comments.jump")))
            .help(tr("comments.jump"))
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover(theme.hover)
            .focus_ring(1.5, 1.0, focus_color(theme))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                act(s, CommentPanelAction::JumpToThread(jid.clone()), tx)
            });
    }

    let mut box_el = col()
        .key(format!("comment-thread-{id}"))
        .role("region")
        .label(format!(
            "{}: {}",
            thread.author,
            truncate_quote(&thread.body, 60)
        ))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(10.0)
        .gap(8.0)
        .fill(if selected {
            theme.accent.alpha(if theme.dark { 0.09 } else { 0.06 })
        } else {
            rune::Color::TRANSPARENT
        })
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(meta.key(format!("comment-meta-{id}")))
        .child(quote_box.key(format!("comment-quote-{id}")))
        .child(
            wrap_text(thread.body.clone(), theme.ui, theme.ink).key(format!("comment-body-{id}")),
        );

    if !thread.replies.is_empty() {
        let expanded = panel.expanded_replies.as_deref() == Some(id);
        let hidden = thread.replies.len().saturating_sub(3);
        if hidden > 0 {
            let label = if expanded {
                tr("comments.collapse_replies")
            } else {
                tr_fmt!("comments.more_replies", count => hidden)
            };
            box_el = box_el.child(text_button(
                format!("comment-replies-toggle-{id}"),
                label,
                theme.accent,
                theme,
                &hooks.on_action,
                CommentPanelAction::ToggleReplies(id.to_owned()),
            ));
        }
        let from = if expanded { 0 } else { hidden };
        box_el = box_el.child(
            render_replies(&thread.replies[from..], theme).key(format!("comment-replies-{id}")),
        );
    }
    if panel.replying_thread.as_deref() == Some(id) {
        return box_el.child(reply_form(panel, id, unavailable, theme, hooks));
    }
    if unavailable {
        return box_el;
    }

    let actions = if panel.confirming_delete.as_deref() == Some(id) {
        let cancel = Rc::clone(&hooks.on_action);
        let delete = Rc::clone(&hooks.on_action);
        let tid = id.clone();
        full_col()
            .gap(6.)
            .on_escape(move |s: &mut S, tx| cancel(s, CommentPanelAction::CancelDelete, tx))
            .child(wrap_text(
                tr("comments.confirm_delete"),
                theme.detail,
                theme.ink,
            ))
            .child(
                wrap_row(5.)
                    .child(text_button(
                        "comment-delete-cancel",
                        tr("comments.cancel"),
                        theme.ink,
                        theme,
                        &hooks.on_action,
                        CommentPanelAction::CancelDelete,
                    ))
                    .child(action_chip_tx(
                        "comment-delete-confirm",
                        tr("comments.delete"),
                        Tone::Danger,
                        false,
                        false,
                        theme,
                        move |s, tx| delete(s, CommentPanelAction::DeleteThread(tid.clone()), tx),
                    )),
            )
    } else {
        wrap_row(2.)
            .child(text_button(
                format!("comment-reply-btn-{id}"),
                tr("comments.reply"),
                theme.accent,
                theme,
                &hooks.on_action,
                CommentPanelAction::StartReply(id.clone()),
            ))
            .child(text_button(
                format!("comment-resolve-btn-{id}"),
                if resolved {
                    tr("comments.reopen")
                } else {
                    tr("comments.resolve")
                },
                theme.muted,
                theme,
                &hooks.on_action,
                CommentPanelAction::ToggleStatus {
                    thread_id: id.clone(),
                    resolved: !resolved,
                },
            ))
            .child(spacer())
            .child(icon_action(
                format!("comment-delete-btn-{id}"),
                tr("comments.delete"),
                &TRASH,
                theme,
                &hooks.on_action,
                CommentPanelAction::AskDelete(id.clone()),
            ))
    };
    let act_sel = Rc::clone(&hooks.on_action);
    let sel_id = id.clone();
    box_el
        .on_press(move |s: &mut S, tx: &mut Tx| {
            act_sel(s, CommentPanelAction::SelectThread(sel_id.clone()), tx)
        })
        .child(actions.key(format!("comment-actions-{id}")))
}

pub(super) fn quote_excerpt(quote: &str, anchored: bool, theme: WorkbenchTheme) -> El {
    let mut quote_el = row()
        .w_full()
        .min_w(0.)
        .items_center()
        .gap(6.)
        .px(9.)
        .py(5.)
        .radius(4.)
        .border_sides([0., 0., 0., 2.], theme.accent.alpha(0.55))
        .child(
            text(quote.to_owned())
                .font(theme.detail)
                .color(theme.muted)
                .grow(1.)
                .min_w(0.)
                .wrap_anywhere(),
        );
    if anchored {
        quote_el = quote_el.child(
            icon(&JUMP, 13.)
                .color(theme.muted)
                .a11y_hidden()
                .shrink_by(0.),
        );
    }
    quote_el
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

// Display a compact quotation, preserving the original W3C selector on disk.
// Do not split or join every word of a selection spanning an entire document.
pub(super) fn truncate_quote(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim_start();
    let title = trimmed.trim_start_matches('#');
    let raw = if (1..=6).contains(&(trimmed.len() - title.len()))
        && title.starts_with([' ', '\t'])
        && !title.trim_start().is_empty()
    {
        title
    } else {
        trimmed
    };
    let mut text = String::new();
    let mut space = false;
    let mut count = 0;
    for c in raw.chars() {
        if c.is_whitespace() {
            space = !text.is_empty();
            continue;
        }
        if count + usize::from(space) >= max_chars {
            text.push('…');
            break;
        }
        if space {
            text.push(' ');
            count += 1;
            space = false;
        }
        text.push(c);
        count += 1;
    }
    text
}

fn format_comment_timestamp(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .map(|utc| utc.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}
