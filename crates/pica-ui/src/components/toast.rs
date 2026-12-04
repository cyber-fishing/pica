//! Transient notifications in the window corner.

use std::rc::Rc;

use gpui::{App, SharedString, Window};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button as ComponentButton;
use gpui_kit::component::notification::Notification;

/// The tone of a toast.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastKind {
    /// Neutral information.
    #[default]
    Info,
    /// Something finished as asked.
    Success,
    /// Something needs attention but nothing was lost.
    Warning,
    /// Something failed.
    Error,
}

impl ToastKind {
    /// Whether the toast hides itself after a few seconds. An error stays
    /// until the user dismisses it, so it cannot vanish unread.
    #[must_use]
    pub fn hides_itself(self) -> bool {
        !matches!(self, Self::Error)
    }
}

/// Shows `message` as a toast in the corner of `window`.
pub fn toast(window: &mut Window, cx: &mut App, kind: ToastKind, message: impl Into<SharedString>) {
    let message = message.into();
    let note = match kind {
        ToastKind::Info => Notification::info(message),
        ToastKind::Success => Notification::success(message),
        ToastKind::Warning => Notification::warning(message),
        ToastKind::Error => Notification::error(message),
    };
    window.push_notification(note.autohide(kind.hides_itself()), cx);
}

pub(crate) fn show_hint<T: 'static>(window: &mut Window, cx: &mut App, message: SharedString) {
    window.push_notification(Notification::info(message).id::<T>().autohide(false), cx);
}

pub(crate) fn hide_hint<T: 'static>(window: &mut Window, cx: &mut App) {
    window.remove_notification::<T>(cx);
}

/// How many toasts `window` currently shows.
#[must_use]
pub fn toast_count(window: &mut Window, cx: &mut App) -> usize {
    window.notifications(cx).len()
}

/// Dismisses every toast in `window`.
pub fn clear_toasts(window: &mut Window, cx: &mut App) {
    window.clear_notifications(cx);
}

/// Shows `message` as a toast with one action button. The toast stays until
/// it is dismissed or the action ran.
pub fn toast_with_action(
    window: &mut Window,
    cx: &mut App,
    kind: ToastKind,
    message: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_action: impl Fn(&mut Window, &mut App) + 'static,
) {
    let message = message.into();
    let note = match kind {
        ToastKind::Info => Notification::info(message),
        ToastKind::Success => Notification::success(message),
        ToastKind::Warning => Notification::warning(message),
        ToastKind::Error => Notification::error(message),
    };
    window.push_notification(with_action(note, label.into(), on_action), cx);
}

fn with_action(
    note: Notification,
    label: SharedString,
    on_action: impl Fn(&mut Window, &mut App) + 'static,
) -> Notification {
    let on_action = Rc::new(on_action);
    note.action(move |_, _, _| {
        let on_action = on_action.clone();
        ComponentButton::new("pica-toast-action")
            .label(label.clone())
            .on_click(move |_, window, cx| on_action(window, cx))
    })
}
