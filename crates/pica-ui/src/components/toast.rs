//! Transient notifications in the window corner.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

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

/// How many toasts `window` currently shows.
#[must_use]
pub fn toast_count(window: &mut Window, cx: &mut App) -> usize {
    window.notifications(cx).len()
}

/// A progress toast owned by one running operation. Updating it replaces
/// its message and action while leaving other notifications in the window.
#[derive(Clone, Copy)]
pub(crate) struct ProgressToast(u64);

impl ProgressToast {
    pub(crate) fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_ID.fetch_add(1, Ordering::Relaxed))
    }

    #[cfg(test)]
    fn show(self, window: &mut Window, cx: &mut App, message: SharedString) {
        window.push_notification(self.notification(message), cx);
    }

    pub(crate) fn show_with_action(
        self,
        window: &mut Window,
        cx: &mut App,
        message: SharedString,
        label: SharedString,
        on_action: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        window.push_notification(
            with_action(self.notification(message), label, on_action),
            cx,
        );
    }

    pub(crate) fn dismiss(self, window: &mut Window, cx: &mut App) {
        window.remove_notification1::<Self>(self.0, cx);
    }

    fn notification(self, message: SharedString) -> Notification {
        Notification::info(message)
            .id1::<Self>(self.0)
            .autohide(false)
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use gpui::{AppContext as _, Context, IntoElement, Render, TestAppContext, div};

    struct Body;

    impl Render for Body {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn changing_and_dismissing_one_progress_toast_keeps_unrelated_toasts(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::Theme::light().install(cx);
            crate::components::init(cx);
        });
        let (_, visual) = cx.add_window_view(|window, cx| {
            let body = cx.new(|_| Body);
            crate::components::window_root(body, window, cx)
        });
        let first = ProgressToast::new();
        let second = ProgressToast::new();
        visual.update(|window, cx| {
            cx.set_reduce_motion(true);
            toast(window, cx, ToastKind::Error, "Unrelated save error");
            first.show(window, cx, "Check".into());
            second.show(window, cx, "Other task".into());
            first.show(window, cx, "Build".into());
        });
        visual.run_until_parked();
        assert_eq!(visual.update(toast_count), 3);
        visual.update(|window, cx| first.dismiss(window, cx));
        visual.executor().advance_clock(Duration::from_secs(1));
        visual.run_until_parked();
        assert_eq!(visual.update(toast_count), 2);
    }
}
