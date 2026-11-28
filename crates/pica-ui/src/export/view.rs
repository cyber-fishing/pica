//! How the export panel looks.
//!
//! The panel is a stack of sections; each is its own function, so one more
//! strategy or option is one more section.

use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use pica_export::{ExportStage, ExportTheme, PANDOC_INSTALL_URL, PandocStatus};

use super::keys::{CloseExport, KEY_CONTEXT, StartExport};
use super::messages;
use super::panel::{ExportEvent, ExportPanel};
use super::state::{Check, Failure, Run};
use crate::components::{Button, Icon, SegmentedControl, Switch, icon_button};
use crate::i18n;
use crate::theme::{ShellTheme, Theme};

impl Focusable for ExportPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExportPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = div().flex().flex_col().gap(px(shell.space_md));
        match &self.target {
            Err(reason) => {
                body = body.child(muted(&shell, messages::unavailable_message(*reason)));
            }
            Ok(_) => {
                body = body
                    .child(self.format_section(&shell))
                    .child(self.output_section(&shell, cx))
                    .child(self.theme_section(&shell, cx))
                    .children(self.option_sections(&shell, cx));
            }
        }
        body = body
            .child(self.pandoc_section(&shell, cx))
            .children(self.outcome_section(&shell, cx));
        // The panel hangs below the tab bar, so "full height" would push its
        // footer past the window's bottom edge.
        let top = shell.tab_height + shell.space_sm;
        let max_height =
            (f32::from(window.viewport_size().height) - top - shell.space_sm).max(shell.row_height);
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseExport, _, cx| cx.emit(ExportEvent::Close)))
            .on_action(cx.listener(|this, _: &StartExport, window, cx| {
                this.start_export(window, cx);
            }))
            .absolute()
            .top(px(top))
            .right(px(shell.space_lg))
            .w(px(shell.dialog_width))
            .max_h(px(max_height))
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .p(px(shell.panel_padding))
            .rounded(px(shell.radius_lg))
            .border_1()
            .border_color(shell.border)
            .bg(shell.surface)
            .text_color(shell.text)
            .shadow(shell.elevation())
            .occlude()
            .child(self.header(&shell, cx))
            .child(
                div()
                    .id("export-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(self.footer(cx))
    }
}

fn muted(shell: &ShellTheme, text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(px(shell.ui_font_size_small))
        .text_color(shell.text_muted)
        .child(text.into())
        .into_any_element()
}

fn labelled(shell: &ShellTheme, label: SharedString, content: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(shell.space_xs))
        .child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(label),
        )
        .child(content)
        .into_any_element()
}

impl ExportPanel {
    fn header(&self, shell: &ShellTheme, cx: &mut Context<Self>) -> AnyElement {
        let name = self
            .target
            .as_ref()
            .map(|target| target.name())
            .unwrap_or_default();
        let close_tooltip = if self.is_running() {
            i18n::tr("export.close_cancels")
        } else {
            i18n::tr("export.close")
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(shell.ui_font_size_title))
                            .child(i18n::tr("export.title")),
                    )
                    .child(div().truncate().child(muted(shell, name))),
            )
            .child(
                icon_button("export-close", Icon::Close, close_tooltip)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ExportEvent::Close))),
            )
            .into_any_element()
    }

    fn format_section(&self, shell: &ShellTheme) -> AnyElement {
        labelled(shell, i18n::tr("export.format"), self.format_select.clone())
    }

    fn output_section(&self, shell: &ShellTheme, cx: &mut Context<Self>) -> AnyElement {
        let row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(shell.space_sm))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(shell.ui_font_size_small))
                    .child(self.output.display().to_string()),
            )
            .child(
                Button::new("export-choose")
                    .label(i18n::tr("export.choose"))
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.choose_output(window, cx))),
            );
        let label = if self.is_portable() {
            "export.output_directory"
        } else {
            "export.output"
        };
        labelled(shell, i18n::tr(label), row)
    }

    fn theme_section(&self, shell: &ShellTheme, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let control = SegmentedControl::new("export-theme")
            .option(i18n::tr("export.theme_light"))
            .option(i18n::tr("export.theme_dark"))
            .selected(usize::from(self.options.theme == ExportTheme::Dark))
            .on_change(move |index, _, cx| {
                let theme = if index == 1 {
                    ExportTheme::Dark
                } else {
                    ExportTheme::Light
                };
                this.update(cx, |this, cx| this.set_theme(theme, cx)).ok();
            });
        labelled(shell, i18n::tr("export.theme"), control)
    }

    /// The switches and choices that only some formats have.
    fn option_sections(&self, shell: &ShellTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let controls = self.controls();
        let mut sections = Vec::new();
        if controls.standalone {
            let this = cx.weak_entity();
            sections.push(
                Switch::new("export-standalone")
                    .label(i18n::tr("export.standalone"))
                    .checked(self.options.standalone)
                    .on_change(move |value, _, cx| {
                        this.update(cx, |this, cx| this.set_standalone(value, cx))
                            .ok();
                    })
                    .into_any_element(),
            );
        }
        if controls.portable {
            let this = cx.weak_entity();
            let mut portable = div().flex().flex_col().gap(px(shell.space_xs)).child(
                Switch::new("export-portable")
                    .label(i18n::tr("export.portable"))
                    .checked(self.is_portable())
                    .on_change(move |value, _, cx| {
                        this.update(cx, |this, cx| this.set_portable(value, cx))
                            .ok();
                    }),
            );
            if self.is_portable() {
                portable = portable.child(muted(shell, i18n::tr("export.portable_hint")));
            }
            sections.push(portable.into_any_element());
        }
        if controls.embed_resources {
            let this = cx.weak_entity();
            sections.push(
                Switch::new("export-embed")
                    .label(i18n::tr("export.embed"))
                    .checked(self.options.effective_embed())
                    .disabled(!self.options.effective_standalone() || self.is_portable())
                    .on_change(move |value, _, cx| {
                        this.update(cx, |this, cx| this.set_embed_resources(value, cx))
                            .ok();
                    })
                    .into_any_element(),
            );
        }
        if controls.pdf_engine {
            sections.push(self.engine_section(shell));
        }
        sections
    }

    fn engine_section(&self, shell: &ShellTheme) -> AnyElement {
        let content = match (&self.engine_select, self.ready()) {
            (Some(select), _) => select.clone().into_any_element(),
            (None, Some(ready)) if !ready.pdf_engines.is_empty() => {
                muted(shell, messages::engines_message(&ready.pdf_engines))
            }
            (None, Some(_)) => div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.warning)
                .child(i18n::tr("export.pdf_engine_missing"))
                .into_any_element(),
            (None, None) => muted(shell, i18n::tr("export.status_checking")),
        };
        labelled(shell, i18n::tr("export.pdf_engine"), content)
    }

    /// The pandoc check: its result, a re-check button and, when pandoc is
    /// missing or too old, how to get it.
    fn pandoc_section(&self, shell: &ShellTheme, cx: &mut Context<Self>) -> AnyElement {
        let check = self.check();
        let tone = match check {
            Check::Checking => shell.text_muted,
            Check::Done(PandocStatus::Available(_)) => shell.success,
            Check::Done(_) => shell.danger,
        };
        let mut section = div().flex().flex_col().gap(px(shell.space_xs)).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(shell.space_sm))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(tone)
                        .child(messages::check_message(check)),
                )
                .child(
                    Button::new("export-recheck")
                        .label(i18n::tr("export.recheck"))
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| this.recheck(window, cx))),
                ),
        );
        if let Some(details) = self.pandoc_details() {
            if let Some(location) = details.location() {
                let message = messages::location_message(location);
                section = section.child(
                    div()
                        .id("export-pandoc-location")
                        .debug_selector({
                            let message = message.clone();
                            move || format!("export-pandoc-location:{message}")
                        })
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.text_muted)
                        .child(message),
                );
            }
            if let Some(warning) = details.warning() {
                section = section.child(
                    div()
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.warning)
                        .child(messages::fallback_warning(warning)),
                );
            }
        }
        if messages::needs_install_hint(check) {
            section = section
                .child(muted(shell, i18n::tr("export.install_hint")))
                .child(
                    Button::new("export-install")
                        .label(i18n::tr("export.install_link"))
                        .small()
                        .on_click(|_, _, cx| cx.open_url(PANDOC_INSTALL_URL)),
                )
                .child(
                    Button::new("export-choose-pandoc")
                        .label(i18n::tr("export.choose_pandoc"))
                        .small()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.choose_pandoc(window, cx)),
                        ),
                );
        }
        if let Some(error) = &self.settings_error {
            section = section.child(
                div()
                    .id("export-pandoc-settings-error")
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.danger)
                    .child(error.clone()),
            );
        }
        section.into_any_element()
    }

    /// Progress, the result of the last export, or why Export is disabled.
    fn outcome_section(&self, shell: &ShellTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let blocked = self.blocker().and_then(messages::blocker_message);
        let line = |color, text: SharedString| {
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(color)
                .child(text)
        };
        match self.run() {
            Run::Running {
                name,
                revision,
                stage,
            } => {
                let key = match stage {
                    ExportStage::Preparing => "export.progress_preparing",
                    ExportStage::Converting => "export.progress_converting",
                };
                let progress = line(
                    shell.text,
                    i18n::text(
                        key,
                        &[
                            ("name".to_owned(), name.clone()),
                            ("revision".to_owned(), revision.get().to_string()),
                        ],
                        "Exporting…",
                    ),
                );
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_xs))
                        .child(progress)
                        .child(muted(shell, i18n::tr("export.closing_cancels_hint")))
                        .into_any_element(),
                )
            }
            Run::Succeeded(report) => {
                let mut column = div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .child(line(shell.success, messages::success_message(report)));
                if let Some(current) = self.current_revision(cx).filter(|c| *c != report.revision) {
                    column = column.child(line(
                        shell.text_muted,
                        messages::edited_since_message(current.get()),
                    ));
                }
                Some(
                    column
                        .child(
                            Button::new("export-reveal")
                                .label(i18n::tr("export.reveal"))
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| this.reveal_output(cx))),
                        )
                        .into_any_element(),
                )
            }
            Run::Failed(failure) => {
                let color = if *failure == Failure::Cancelled {
                    shell.text_muted
                } else {
                    shell.danger
                };
                Some(line(color, messages::failure_message(failure)).into_any_element())
            }
            Run::Idle => blocked.map(|text| line(shell.warning, text).into_any_element()),
        }
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = self.is_running();
        let action = if running {
            Button::new("export-cancel")
                .label(i18n::tr("export.cancel"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cancel_export();
                    cx.notify();
                }))
        } else {
            Button::new("export-run")
                .label(i18n::tr("export.export"))
                .primary()
                .disabled(self.blocker().is_some())
                .on_click(cx.listener(|this, _, window, cx| this.start_export(window, cx)))
        };
        div()
            .debug_selector(|| "export-footer".to_owned())
            .flex()
            .flex_row()
            .flex_none()
            .justify_end()
            .child(action)
            .into_any_element()
    }
}
