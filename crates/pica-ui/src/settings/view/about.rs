//! The About page, its user-triggered release check, the status page entry,
//! the planned-preferences list and the empty search result.

use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, px,
};
use pica_release::{UpdateCheck, UpdateError};

use super::SettingsPanel;
use super::guidance::{BuildInfo, STATUS_PAGE_URL};
use crate::components::{Button, ButtonKind};
use crate::i18n;
use crate::theme::Theme;

#[derive(Clone, Debug)]
pub(super) enum UpdateState {
    Idle,
    Checking,
    Checked(UpdateCheck),
    Unavailable,
}

impl SettingsPanel {
    /// Opens the maintained capability list through the same URL policy links
    /// in notes use; a URL the policy refuses is never handed to the platform.
    pub fn open_status_page(&mut self, cx: &mut Context<Self>) -> bool {
        if pica_markdown::is_safe_url(STATUS_PAGE_URL, false) {
            cx.open_url(STATUS_PAGE_URL);
            true
        } else {
            false
        }
    }

    /// Starts the fixed, bounded release check only when the user requests it.
    /// Repeated clicks while a request is running do not create more requests.
    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.check_for_updates_with(cx, pica_release::check_latest);
    }

    /// The test seam for the asynchronous state machine. Production callers
    /// use [`Self::check_for_updates`], which always selects the fixed endpoint.
    #[doc(hidden)]
    pub fn check_for_updates_with<F>(&mut self, cx: &mut Context<Self>, checker: F)
    where
        F: FnOnce() -> Result<UpdateCheck, UpdateError> + Send + 'static,
    {
        if matches!(self.update, UpdateState::Checking) {
            return;
        }
        self.update = UpdateState::Checking;
        let work = cx.background_spawn(async move { checker() });
        self.update_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(check) => UpdateState::Checked(check),
                    Err(_) => UpdateState::Unavailable,
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Opens a validated release page only after a newer stable version was
    /// returned. No package is downloaded or executed by the update checker.
    pub fn open_release_page(&mut self, cx: &mut Context<Self>) -> bool {
        let UpdateState::Checked(check) = &self.update else {
            return false;
        };
        if !check.is_update_available() || !pica_markdown::is_safe_url(&check.release_url, false) {
            return false;
        }
        let url = check.release_url.clone();
        cx.open_url(&url);
        true
    }

    /// Empties the search field so every category is listed again.
    pub fn clear_search(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_text(String::new(), window, cx));
        self.set_query(String::new(), cx);
    }

    pub(super) fn about_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let build = BuildInfo::current();
        let fact = |label: SharedString, value: String| {
            div()
                .debug_selector({
                    let value = value.clone();
                    move || format!("settings-about:{value}")
                })
                .flex()
                .gap(px(shell.space_sm))
                .child(div().w(px(shell.sidebar_width / 2.0)).child(label))
                .child(div().text_color(shell.text_muted).child(value))
        };
        let muted = |text: SharedString| {
            div()
                .debug_selector({
                    let text = text.clone();
                    move || format!("settings-about:{text}")
                })
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(text)
        };
        let checking = matches!(self.update, UpdateState::Checking);
        let update_message: SharedString = match &self.update {
            UpdateState::Idle => i18n::tr("settings.about_update_idle"),
            UpdateState::Checking => i18n::tr("settings.about_update_checking"),
            UpdateState::Checked(check) if check.is_update_available() => i18n::text(
                "settings.about_update_available",
                &[("version".to_owned(), check.latest.to_string())],
                &format!("Pica {} is available.", check.latest),
            ),
            UpdateState::Checked(_) => i18n::tr("settings.about_update_current"),
            UpdateState::Unavailable => i18n::tr("settings.about_update_unavailable"),
        };
        let update_available = matches!(
            &self.update,
            UpdateState::Checked(check) if check.is_update_available()
        );
        let mut update_controls = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(shell.space_sm))
            .child(
                Button::new("settings-check-updates")
                    .label(i18n::tr("settings.about_check_updates"))
                    .kind(ButtonKind::Secondary)
                    .disabled(checking)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.check_for_updates(cx);
                    })),
            )
            .child(muted(update_message));
        if update_available {
            update_controls = update_controls.child(
                Button::new("settings-open-release")
                    .label(i18n::tr("settings.about_open_release"))
                    .kind(ButtonKind::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_release_page(cx);
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .child(
                div()
                    .text_color(shell.text_muted)
                    .child(i18n::tr("settings.about")),
            )
            .child(fact(
                i18n::tr("settings.about_version"),
                build.version.to_owned(),
            ))
            .child(fact(i18n::tr("settings.about_platform"), build.platform()))
            .child(update_controls)
            .child(muted(i18n::tr("settings.about_status")))
            .child(
                div().child(
                    Button::new("settings-status-page")
                        .label(i18n::tr("settings.about_status_page"))
                        .kind(ButtonKind::Secondary)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_status_page(cx);
                        })),
                ),
            )
            .into_any_element()
    }
}
