//! Pandoc discovery controls for the Export settings category.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, PathPromptOptions, Styled as _, Window, div, px,
};
use pica_export::{PandocCheck, PandocEnvironment, validate_executable};

use super::{SettingsPanel, choice_row};
use crate::components::{Button, ButtonKind};
use crate::export::messages;
use crate::i18n;
use crate::theme::Theme;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

impl SettingsPanel {
    /// Replaces the machine used by the settings-page discovery check.
    pub(crate) fn set_export_environment(
        &mut self,
        environment: Arc<dyn PandocEnvironment>,
        cx: &mut Context<Self>,
    ) {
        self.export_environment = environment;
        self.recheck_export(cx);
    }

    /// The configured Pandoc path field.
    #[must_use]
    pub fn pandoc_path(&self) -> &Entity<crate::components::TextInput> {
        &self.pandoc_path
    }

    /// The latest completed check, including its selected path and source.
    #[must_use]
    pub fn pandoc_check(&self) -> Option<&PandocCheck> {
        self.export_check.as_ref()
    }

    /// Starts a new check of the committed setting, invalidating older tasks.
    pub fn recheck_export(&mut self, cx: &mut Context<Self>) {
        self.export_check_generation += 1;
        let generation = self.export_check_generation;
        self.export_check = None;
        let configured = self.manager.read(cx).settings().export.pandoc_path.clone();
        let environment = self.export_environment.clone();
        let work = cx.background_spawn(async move {
            PandocCheck::check(&*environment, Some(Path::new(&configured)), PROBE_TIMEOUT)
        });
        self.export_check_task = cx.spawn(async move |this, cx| {
            let check = work.await;
            this.update(cx, |this, cx| {
                if generation == this.export_check_generation {
                    this.export_check = Some(check);
                    cx.notify();
                }
            })
            .ok();
        });
        cx.notify();
    }

    /// Uses the platform file panel to fill the draft; Save applies it.
    pub fn choose_pandoc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::tr("export.choose_pandoc")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.set_pandoc_draft(path, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_pandoc_draft(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(value) = path.to_str().map(str::to_owned) else {
            self.error = Some(i18n::tr("export.pandoc_path_not_utf8"));
            cx.notify();
            return;
        };
        if let Err(invalid) = validate_executable(&path) {
            self.error = Some(messages::invalid_executable_message(&invalid));
            cx.notify();
            return;
        }
        // Only a usable selection replaces the draft. Updating the input emits
        // Changed, whose normal editing handler clears an earlier error.
        self.pandoc_path.update(cx, |field, cx| {
            field.set_text(value, window, cx);
        });
    }

    pub(super) fn export_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let controls = div().flex().flex_col().gap(px(shell.space_sm)).child(
            div()
                .flex()
                .items_start()
                .gap(px(shell.space_sm))
                .child(div().flex_1().min_w_0().child(self.pandoc_path.clone()))
                .child(
                    Button::new("settings-choose-pandoc")
                        .label(i18n::tr("settings.choose"))
                        .small()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.choose_pandoc(window, cx)),
                        ),
                )
                .child(
                    Button::new("settings-recheck-pandoc")
                        .label(i18n::tr("export.recheck"))
                        .kind(ButtonKind::Ghost)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.recheck_export(cx))),
                ),
        );
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(choice_row(
                "pandoc-path",
                i18n::tr("settings.pandoc_path"),
                i18n::tr("settings.pandoc_path_description"),
                controls.into_any_element(),
                &theme,
                cx.listener(|this, _, window, cx| {
                    this.pandoc_path.update(cx, |field, cx| {
                        field.set_text(String::new(), window, cx);
                    });
                }),
            ));
        let status = self.pandoc_check().map_or_else(
            || i18n::tr("export.status_checking"),
            |check| messages::status_message(check.status()),
        );
        section = section.child(
            div()
                .id("settings-pandoc-status")
                .debug_selector({
                    let status = status.clone();
                    move || format!("settings-pandoc-status:{status}")
                })
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(status),
        );
        if let Some(check) = self.pandoc_check() {
            if let Some(location) = check.location() {
                let message = messages::location_message(location);
                section = section.child(
                    div()
                        .id("settings-pandoc-location")
                        .debug_selector({
                            let message = message.clone();
                            move || format!("settings-pandoc-location:{message}")
                        })
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.text_muted)
                        .child(message),
                );
            }
            if let Some(warning) = check.warning() {
                section = section.child(
                    div()
                        .id("settings-pandoc-warning")
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.warning)
                        .child(messages::fallback_warning(warning)),
                );
            }
        }
        section.into_any_element()
    }
}
