//! Inspector controls, draft actions and pagination.
use super::*;

pub(super) fn render_input_footer<S: 'static>(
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
    let copy = submit_action == CommentPanelAction::CopyDraft;
    let can_post = !value.text.trim().is_empty();
    let input = single_line_input(
        input_key,
        value,
        InputMode::Text,
        placeholder,
        false,
        theme,
        move |s| edit_fn(s),
    )
    .label(label)
    .fill(theme.canvas)
    .on_submit(move |s, tx| {
        if can_post && !copy && !tx.key_repeat() {
            submit_enter(s, sa_enter.clone(), tx);
        }
    });
    let footer = wrap_row(5.0)
        .child(action_chip_tx(
            if copy {
                "comments-reply-copy"
            } else {
                submit_key
            },
            if copy {
                tr("comments.copy_draft")
            } else {
                tr("comments.post")
            },
            Tone::Primary,
            true,
            !can_post,
            theme,
            move |s, tx| submit_click(s, submit_action.clone(), tx),
        ))
        .child(text_button(
            cancel_key,
            tr("comments.cancel"),
            theme.muted,
            theme,
            on_action,
            cancel_action,
        ));
    full_col().gap(5.0).child(input).child(footer)
}

pub(super) fn reply_form<S: 'static>(
    panel: &CommentsPanelState,
    id: &str,
    unavailable: bool,
    theme: WorkbenchTheme,
    hooks: &CommentsPanelHooks<S>,
) -> El {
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
            if unavailable {
                CommentPanelAction::CopyDraft
            } else {
                CommentPanelAction::SubmitReply(id.to_owned())
            },
            CommentPanelAction::CancelReply,
        ],
    )
    .key(format!("comment-reply-form-{id}"))
}

pub(super) fn text_button<S: 'static>(
    key: impl Into<String>,
    label: String,
    ink: rune::Color,
    theme: WorkbenchTheme,
    on_action: &CommentActionFn<S>,
    action: CommentPanelAction,
) -> El {
    let act = Rc::clone(on_action);
    button_base(key, label.clone(), theme)
        .h(28.)
        .px(7.)
        .center()
        .radius(6.)
        .on_press(move |s: &mut S, tx: &mut Tx| act(s, action.clone(), tx))
        .child(text(label).font(theme.detail).color(ink).truncate())
}

pub(super) fn icon_action<S: 'static>(
    key: impl Into<String>,
    label: String,
    symbol: &'static Icon,
    theme: WorkbenchTheme,
    hooks: &CommentActionFn<S>,
    action: CommentPanelAction,
) -> El {
    let act = Rc::clone(hooks);
    button_base(key, label.clone(), theme)
        .help(label)
        .size(28., 28.)
        .shrink_by(0.)
        .center()
        .radius(6.)
        .on_press(move |s: &mut S, tx: &mut Tx| act(s, action.clone(), tx))
        .child(icon(symbol, 15.).color(theme.muted).a11y_hidden())
}

pub(super) fn new_button<S: 'static>(
    show_label: bool,
    theme: WorkbenchTheme,
    actions: &CommentActionFn<S>,
) -> El {
    let act = Rc::clone(actions);
    let label = tr("comments.new");
    let mut button = button_base(COMMENTS_NEW_BTN_KEY, label.clone(), theme)
        .help(label.clone())
        .h(28.)
        .px(6.)
        .gap(4.)
        .shrink_by(0.)
        .center()
        .radius(6.)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            act(s, CommentPanelAction::StartNewFromSelection, tx)
        })
        .child(icon(&glyphs::PLUS, 16.).color(theme.accent).a11y_hidden());
    if show_label {
        button = button
            .fill(theme.accent.alpha(0.10))
            .child(text(label).font(theme.label_sm).color(theme.accent));
    }
    button
}

static REFRESH: Icon = Icon {
    name: "comments-refresh",
    view: 16.,
    body: r#"<path d="M13.75 6A6 6 0 1 0 13.5 10M13.75 2.25V6H10" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) fn toolbar<S: 'static>(
    panel: &CommentsPanelState,
    total: usize,
    open: usize,
    unavailable: bool,
    theme: WorkbenchTheme,
    hooks: &CommentsPanelHooks<S>,
) -> El {
    let narrow = hooks.width < 252.;
    let mut bar = full_col()
        .key("comments-toolbar")
        .px(10.)
        .py(5.)
        .gap(4.)
        .shrink_by(0.);
    let mut line = row()
        .key("comments-toolbar-line")
        .w_full()
        .min_w(0.)
        .items_center();
    if total > 0 {
        let mut filters = row()
            .key("comments-toolbar-filters")
            .min_w(0.)
            .flex_wrap()
            .items_center()
            .gap(2.);
        for (key, label, count, filter) in [
            (
                "comments-filter-open",
                tr("comments.filter_open"),
                open,
                CommentFilter::Open,
            ),
            (
                COMMENTS_FILTER_RESOLVED_KEY,
                tr("comments.filter_resolved"),
                total - open,
                CommentFilter::Resolved,
            ),
            (
                COMMENTS_FILTER_ALL_KEY,
                tr("comments.filter_all"),
                total,
                CommentFilter::All,
            ),
        ] {
            let act = Rc::clone(&hooks.on_action);
            let selected = panel.filter == filter;
            let accessible = format!("{label} ({count})");
            let mut button = button_base(key, accessible.clone(), theme)
                .help(accessible)
                .checked(selected)
                .h(28.)
                .px(if narrow { 4. } else { 6. })
                .gap(4.)
                .radius(6.)
                .center()
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    act(s, CommentPanelAction::SetFilter(filter), tx)
                })
                .child(
                    text(label)
                        .font(if selected {
                            theme.label_sm
                        } else {
                            theme.detail
                        })
                        .color(if selected { theme.ink } else { theme.muted }),
                );
            if selected {
                button = button.fill(theme.hover);
            }
            if filter == CommentFilter::Open && open > 0 && !narrow {
                let count = if open > 99 {
                    "99+".to_owned()
                } else {
                    open.to_string()
                };
                button = button.child(text(count).font(theme.caption_strong).color(theme.accent));
            }
            filters = filters.child(button);
        }
        if narrow {
            bar = bar.child(filters);
        } else {
            line = line.child(filters);
        }
    }
    if narrow && !panel.composer_open && !unavailable {
        line = line.child(new_button(true, theme, &hooks.on_action));
    }
    line = line.child(spacer().key("comments-toolbar-spacer"));
    if !narrow && !panel.composer_open && !unavailable {
        line = line.child(new_button(false, theme, &hooks.on_action));
    }
    bar.child(line.child(icon_action(
        "comments-refresh-btn",
        tr("comments.refresh"),
        &REFRESH,
        theme,
        &hooks.on_action,
        CommentPanelAction::Refresh,
    )))
}

pub(super) fn pagination<S: 'static>(
    page: usize,
    pages: usize,
    theme: WorkbenchTheme,
    actions: &CommentActionFn<S>,
) -> El {
    let mut bar = row()
        .key("comments-pagination")
        .w_full()
        .px(10.)
        .items_center()
        .shrink_by(0.);
    if page > 0 {
        bar = bar.child(icon_action(
            "comments-prev",
            tr("comments.previous"),
            &glyphs::CHEVRON_LEFT,
            theme,
            actions,
            CommentPanelAction::Page(page - 1),
        ));
    }
    bar = bar
        .child(spacer())
        .child(
            text(format!("{} / {pages}", page + 1))
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(spacer());
    if page + 1 < pages {
        bar = bar.child(icon_action(
            "comments-next",
            tr("comments.next"),
            &glyphs::CHEVRON_RIGHT,
            theme,
            actions,
            CommentPanelAction::Page(page + 1),
        ));
    }
    bar
}
