//! Export capability and runtime verification in Settings.

use std::sync::Arc;

use gpui::{AppContext as _, Context, InteractiveElement, ParentElement, Styled, Task, div, px};
use pica_export::{BundledEnvironment, ExportEnvironment, RuntimeStatus};

use super::{SettingsPanel, SettingsSection};
use crate::components::{Button, test_target};
use crate::export::{Check, messages};
use crate::i18n;
use crate::theme::Theme;

pub(super) struct RuntimeProbe {
    environment: Arc<dyn ExportEnvironment>,
    check: Option<Check>,
    pending: Option<Task<()>>,
}

impl Default for RuntimeProbe {
    fn default() -> Self {
        Self {
            environment: Arc::new(BundledEnvironment::installed()),
            check: None,
            pending: None,
        }
    }
}

impl SettingsPanel {
    pub(crate) fn set_export_environment(
        &mut self,
        environment: Arc<dyn ExportEnvironment>,
        cx: &mut Context<Self>,
    ) {
        if Arc::ptr_eq(&self.export_runtime.environment, &environment) {
            return;
        }
        self.export_runtime = RuntimeProbe {
            environment,
            check: None,
            pending: None,
        };
        if self.section == SettingsSection::Export {
            self.check_export_runtime(false, cx);
        }
    }

    pub(super) fn check_export_runtime(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.export_runtime.pending.is_some() || (!force && self.export_runtime.check.is_some())
        {
            return;
        }
        self.export_runtime.check = Some(Check::Checking);
        let environment = self.export_runtime.environment.clone();
        let worker = cx.background_spawn(async move {
            if force {
                environment.recheck()
            } else {
                environment.status()
            }
        });
        self.export_runtime.pending = Some(cx.spawn(async move |this, cx| {
            let status = worker.await;
            let _ = this.update(cx, |panel, cx| {
                panel.export_runtime.check = Some(Check::Done(status));
                panel.export_runtime.pending = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn export_section(&self, cx: &Context<Self>) -> gpui::Div {
        let shell = Theme::current(cx).shell;
        let check = self
            .export_runtime
            .check
            .as_ref()
            .unwrap_or(&Check::Checking);
        let tone = match check {
            Check::Checking => shell.text_muted,
            Check::Done(RuntimeStatus::Ready(_)) => shell.success,
            Check::Done(_) => shell.danger,
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(shell.space_sm))
            .child(test_target(
                div()
                    .id("export-runtime-status")
                    .debug_selector(|| "export-runtime-status".to_owned())
                    .whitespace_normal()
                    .text_color(tone)
                    .child(messages::check_message(check)),
            ))
            .children(messages::needs_repair_hint(check).then(|| {
                div()
                    .text_color(shell.text_muted)
                    .child(i18n::tr("export.runtime_repair_hint"))
            }))
            .child(
                div().child(
                    Button::new("export-recheck")
                        .label(i18n::tr("export.recheck"))
                        .small()
                        .disabled(matches!(check, Check::Checking))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.check_export_runtime(true, cx)),
                        ),
                ),
            )
    }
}
