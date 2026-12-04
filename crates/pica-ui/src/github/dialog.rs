//! The sign-in dialog: a view of the account state. It shows the code and the
//! wait while the user authorises Pica, then the failure and what to do next.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Div, Entity, Font,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px,
};

use super::state::{AccountPhase, AccountState};
use super::{AccountError, AccountService, SignInCode, flow, links, text};
use crate::components::{self, Button, Icon};
use crate::i18n;
use crate::theme::{ShellTheme, Theme};

/// The size of the code in its box.
const CODE_SIZE: f32 = 22.0;

/// The dialog's body. It re-renders whenever the account state does.
pub(super) struct SignInView {
    state: Entity<AccountState>,
    service: Arc<dyn AccountService>,
}

impl SignInView {
    /// A view of `state`. It reads from `service` whether a sign-in survives a
    /// restart, when it draws.
    fn new(
        state: Entity<AccountState>,
        service: Arc<dyn AccountService>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { state, service }
    }
}

/// Opens the sign-in dialog over `state`. Escape and the backdrop cancel the
/// sign-in in progress, as Cancel does.
pub(super) fn open(
    window: &mut Window,
    cx: &mut App,
    state: &Entity<AccountState>,
    service: Arc<dyn AccountService>,
    for_site: bool,
) {
    let view = cx.new(|cx| {
        if !for_site {
            cx.observe_global_in::<crate::official_plugins::ActivePlugins>(
                window,
                |_: &mut SignInView, window, cx| {
                    if !super::PLUGIN.enabled(cx) {
                        flow::cancel_sign_in(cx);
                        components::close_dialog(window, cx);
                    }
                },
            )
            .detach();
        }
        SignInView::new(state.clone(), service, cx)
    });
    components::open_content_dialog(
        window,
        cx,
        i18n::tr("github.sign_in"),
        view.into(),
        |_, cx| flow::cancel_sign_in(cx),
    );
}

impl Render for SignInView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::new(cx);
        let phase = self.state.read(cx).phase().clone();
        let time_left = phase.time_left().unwrap_or_default();
        // Only a store known to keep nothing earns the reminder: until the store
        // is open, nothing is known about the sign-in.
        let memory_only = self.service.persistent() == Some(false);
        match phase {
            AccountPhase::RequestingCode => requesting(&look),
            AccountPhase::WaitingForUser { code, .. } => {
                waiting(&look, &code, time_left, memory_only)
            }
            AccountPhase::Failed(error) => failed(&look, &error, memory_only),
            AccountPhase::SignedOut | AccountPhase::SignedIn(_) | AccountPhase::Unreadable => {
                div().into_any_element()
            }
        }
    }
}

/// The theme tokens and the monospace face the dialog draws with.
struct Look {
    shell: ShellTheme,
    mono: Font,
}

impl Look {
    fn new(cx: &App) -> Self {
        let theme = Theme::current(cx);
        Self {
            shell: theme.shell,
            mono: Font {
                fallbacks: Some(theme.mono_font_fallbacks.clone()),
                ..gpui::font(theme.mono_font.clone())
            },
        }
    }
}

/// The body while the sign-in request is in flight.
fn requesting(look: &Look) -> AnyElement {
    column(look)
        .child(line(look, i18n::tr("github.requesting_code")))
        .child(footer(look, vec![cancel_button().into_any_element()]))
        .into_any_element()
}

/// The body while the user has to enter the code on GitHub.
fn waiting(look: &Look, code: &SignInCode, time_left: Duration, memory_only: bool) -> AnyElement {
    let mut body = column(look)
        .child(muted_line(look, i18n::tr("github.enter_code")))
        .child(code_box(look, code.user_code.clone()))
        .child(
            row(look)
                .child(copy_button(code.user_code.clone()))
                .child(open_button(code.verification_uri.clone())),
        )
        .child(muted_line(look, i18n::tr("github.waiting")))
        .child(muted_line(look, text::expires_in(time_left)));
    if memory_only {
        body = body.child(note(look));
    }
    body.child(footer(look, vec![cancel_button().into_any_element()]))
        .into_any_element()
}

/// The body after a failed sign-in: what went wrong, and what to do next.
fn failed(look: &Look, error: &AccountError, memory_only: bool) -> AnyElement {
    let message = div()
        .debug_selector(|| "github-error".to_owned())
        .text_size(px(look.shell.ui_font_size))
        .text_color(look.shell.danger)
        .child(text::explain(error));
    let mut body = column(look).child(message);
    if memory_only {
        body = body.child(note(look));
    }
    body.child(footer(
        look,
        vec![
            close_button().into_any_element(),
            retry_button().into_any_element(),
        ],
    ))
    .into_any_element()
}

/// A column of the dialog's lines and controls.
fn column(look: &Look) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(look.shell.space_md))
        .min_w_0()
}

/// A row of controls that wraps when the dialog is narrow.
fn row(look: &Look) -> Div {
    div().flex().flex_wrap().gap(px(look.shell.space_sm))
}

/// The right-aligned row of buttons that ends the dialog.
fn footer(look: &Look, buttons: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .justify_end()
        .gap(px(look.shell.space_sm))
        .children(buttons)
}

fn line(look: &Look, text: gpui::SharedString) -> Div {
    div()
        .text_size(px(look.shell.ui_font_size))
        .text_color(look.shell.text)
        .child(text)
}

fn muted_line(look: &Look, text: gpui::SharedString) -> Div {
    div()
        .text_size(px(look.shell.ui_font_size))
        .text_color(look.shell.text_muted)
        .child(text)
}

/// The reminder shown when a sign-in lives only in memory.
fn note(look: &Look) -> Div {
    div()
        .debug_selector(|| "github-persistent-note".to_owned())
        .text_size(px(look.shell.ui_font_size_small))
        .text_color(look.shell.text_muted)
        .child(i18n::tr("github.not_persistent"))
}

/// The code, in large monospace type inside a bordered box.
fn code_box(look: &Look, code: String) -> Div {
    div()
        .debug_selector(|| "github-user-code".to_owned())
        .font(look.mono.clone())
        .text_size(px(CODE_SIZE))
        .text_color(look.shell.text)
        .px(px(look.shell.space_md))
        .py(px(look.shell.space_sm))
        .rounded(px(look.shell.radius_md))
        .bg(look.shell.surface)
        .border_1()
        .border_color(look.shell.border)
        .child(code)
}

fn copy_button(code: String) -> Button {
    Button::new("github-copy-code")
        .icon(Icon::Copy)
        .label(i18n::tr("github.copy_code"))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(code.clone())))
}

fn open_button(uri: String) -> Button {
    Button::new("github-open-verification")
        .icon(Icon::ExternalLink)
        .label(i18n::tr("github.open_github"))
        .primary()
        .on_click(move |_, window, cx| links::open_or_refuse(&uri, window, cx))
}

fn cancel_button() -> Button {
    Button::new("github-cancel")
        .label(i18n::tr("github.cancel"))
        .on_click(|_, window, cx| {
            flow::cancel_sign_in(cx);
            components::close_dialog(window, cx);
        })
}

fn retry_button() -> Button {
    Button::new("github-retry")
        .label(i18n::tr("github.retry"))
        .primary()
        .on_click(|_, window, cx| flow::retry(window, cx))
}

fn close_button() -> Button {
    Button::new("github-close")
        .label(i18n::tr("github.close"))
        .on_click(|_, window, cx| components::close_dialog(window, cx))
}
