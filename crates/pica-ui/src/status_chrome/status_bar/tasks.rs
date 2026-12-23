//! Task progress and unread notices in the status bar.
use super::*;
pub(super) fn task_center_trigger<S: 'static>(
    tasks: &TaskCenterHost,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let active = tasks.active();
    let count = active.len();
    let unread = tasks.unread_count();
    let tip = active.last().map_or_else(
        || {
            if unread > 0 {
                tr_fmt!("tasks.unread_label", count => unread)
            } else if tasks.attention() {
                tr("tasks.new_results")
            } else {
                tr("tasks.title")
            }
        },
        |task| tr_fmt!("tasks.active_label", count => count, status => task_activity_summary(task)),
    );

    if count > 0 {
        // State 1: Running tasks — live spinner + count.
        let count_text = format_badge_count(count);
        let spinner = Spinner::new().size(13.0).color(theme.accent).build(kit);
        small_ghost_button(format!("{} {count_text}", tr("tasks.title")))
            .expanded(tasks.is_open())
            .leading(spinner)
            .label_with(move |font, ink| text(count_text).font(font).color(ink))
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleTaskCenter, tx)
            })
            .build(kit)
            .cursor(rune::Cursor::Pointer)
            .key(STATUS_TASKS_KEY)
    } else if unread > 0 || tasks.attention() {
        // State 2: Completed & Unread — inbox icon + attention dot + unread count.
        let dot_color = if tasks.has_unread_failed() {
            theme.error
        } else if tasks.attention() {
            theme.accent
        } else {
            theme.saved
        };
        let glyph_el = el()
            .size(16.0, 16.0)
            .center()
            .child(icon(&ICON_INBOX, 14.0).color(theme.ink))
            .child(
                el().key(STATUS_TASKS_ATTENTION_KEY)
                    .pin(None, Some(0.0), Some(0.0), None)
                    .size(6.0, 6.0)
                    .radius(3.0)
                    .fill(dot_color),
            );
        if unread > 0 {
            let count_text = format_badge_count(unread);
            small_ghost_button(format!("{} {count_text}", tr("tasks.title")))
                .expanded(tasks.is_open())
                .leading(glyph_el)
                .label_with(move |font, _| text(count_text).font(font).color(dot_color))
                .help(tip)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::ToggleTaskCenter, tx)
                })
                .build(kit)
                .cursor(rune::Cursor::Pointer)
                .key(STATUS_TASKS_KEY)
        } else {
            IconButton::from_el(glyph_el)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .expanded(tasks.is_open())
                .label(tip.clone())
                .help(tip)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::ToggleTaskCenter, tx)
                })
                .build(kit)
                .cursor(rune::Cursor::Pointer)
                .key(STATUS_TASKS_KEY)
        }
    } else {
        // State 3 / Idle: Quiet muted inbox icon.
        let glyph_el = el()
            .size(16.0, 16.0)
            .center()
            .child(icon(&ICON_INBOX, 14.0).color(theme.muted));
        IconButton::from_el(glyph_el)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(tasks.is_open())
            .label(tip.clone())
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleTaskCenter, tx)
            })
            .build(kit)
            .cursor(rune::Cursor::Pointer)
            .key(STATUS_TASKS_KEY)
    }
}
