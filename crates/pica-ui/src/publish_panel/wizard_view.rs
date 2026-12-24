use pica_publish::{GITHUB_PAGES_KIND, Notice, Outcome};
use rune::{El, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, ControlSize, CopyButton, Dialog, Progress, SegmentedControl,
    TextInput,
};

use crate::i18n;
use crate::theme::WorkbenchTheme;

use super::form::FormFieldValue;
use super::format::{PublishHostAction, format_line, format_notice, format_publish_error};
use super::wizard::{PublishWizardState, WizardStep};
use super::{DISCLOSURE_PAGE, PUBLISH_WIZARD_DIALOG_KEY, is_site_link};

impl PublishWizardState {
    /// Pushes the 5-step Publish Wizard modal [`Dialog`] into `overlays` when open.
    pub(crate) fn overlay_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        if !self.open {
            return;
        }
        let kit = theme.kit();
        let (mut body, primary) = self.step_body_view(theme, access.clone());
        if let Some(error) = &self.error {
            body = body.child(
                Callout::danger()
                    .role("alert")
                    .description(crate::text_bounds::soft_break_unbreakable(
                        &format_publish_error(error),
                    ))
                    .build(&kit),
            );
            if let Some(cmd) = self.auth_command() {
                let a_copy = access.clone();
                body = body.child(
                    CopyButton::new(cmd)
                        .show_label(true)
                        .label(i18n::tr("site_publish.copy_auth"))
                        .variant(ButtonVariant::Outline)
                        .bind(&self.auth_copy_btn, move |s: &mut S| {
                            &mut a_copy(s).auth_copy_btn
                        })
                        .build(&kit),
                );
            }
        }

        let mut footer = row().gap(8.0);
        if !self.is_busy()
            && let Some(back) = self.back_button_view(&kit, access.clone())
        {
            footer = footer.child(back);
        }
        let cancel_label = if self.is_busy() {
            i18n::tr("tasks.cancel")
        } else if matches!(self.step, WizardStep::Completed(_)) {
            i18n::tr("components.close")
        } else {
            i18n::tr("components.cancel")
        };
        let a_cancel = access.clone();
        footer = footer.child(
            Button::new(cancel_label)
                .on_press(move |s: &mut S| a_cancel(s).cancel_and_close())
                .build(&kit)
                .key("publish-wizard-cancel"),
        );
        if let Some(primary_btn) = primary {
            footer = footer.child(primary_btn);
        }

        Dialog::new(PUBLISH_WIZARD_DIALOG_KEY, i18n::tr("site_publish.title"))
            .open(true)
            .width(560.0)
            .fit()
            .body_padded(true)
            .body_scrollable(true)
            .close_button(false)
            .close_disabled(self.is_busy())
            .on_close(move |s: &mut S| {
                let _ = access(s).request_close();
            })
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }

    fn back_button_view<S: 'static, F>(&self, kit: &rune_kit::Kit, access: F) -> Option<El>
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        match &self.step {
            WizardStep::SelectTarget | WizardStep::Completed(_) => None,
            WizardStep::ConfigureForm => {
                let multiple = self
                    .service
                    .as_ref()
                    .is_some_and(|s| s.registry().iter().count() > 1);
                multiple.then(|| {
                    Button::new(i18n::tr("publish_center.change_target"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut S| {
                            let w = access(s);
                            w.error = None;
                            w.set_step(WizardStep::SelectTarget);
                        })
                        .build(kit)
                        .key("publish-wizard-back")
                })
            }
            WizardStep::OfflinePreview(_) | WizardStep::ReviewPlan { .. } => Some(
                Button::new(i18n::tr("site_publish.back"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut S| {
                        let w = access(s);
                        w.error = None;
                        w.set_step(WizardStep::ConfigureForm);
                    })
                    .build(kit)
                    .key("publish-wizard-back"),
            ),
        }
    }

    fn step_body_view<S: 'static, F>(&self, theme: WorkbenchTheme, access: F) -> (El, Option<El>)
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        if let Some(pending) = &self.pending {
            let (detail, frac) = pending.progress.snapshot();
            let mut body = col().gap(10.0).child(
                Progress::new(frac)
                    .label(i18n::tr(pending.label_key))
                    .show_value()
                    .build(&kit),
            );
            if !detail.is_empty() {
                body = body.child(text(detail).font(theme.detail).color(theme.muted));
            }
            return (body, None);
        }

        match &self.step {
            WizardStep::SelectTarget => {
                let mut list = col().w_full().gap(8.0);
                if let Some(service) = &self.service {
                    for (idx, target) in service.registry().iter().enumerate() {
                        let kind = target.kind();
                        let title = i18n::tr(target.name());
                        let subtitle = if kind == GITHUB_PAGES_KIND {
                            i18n::tr("publish_center.github_hint")
                        } else {
                            i18n::tr("publish_center.remote_hint")
                        };
                        let a_choice = access.clone();
                        list = list.child(
                            crate::ui_kit::button_base(
                                format!("publish-target-choice-{idx}"),
                                title.clone(),
                                theme,
                            )
                            .w_full()
                            .px(10.0)
                            .py(12.0)
                            .gap(12.0)
                            .items_center()
                            .justify_between()
                            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
                            .on_press(move |s: &mut S| a_choice(s).choose_target(kind, None))
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(2.0)
                                    .child(text(title).font(theme.heading_sm).color(theme.ink))
                                    .child(
                                        text(subtitle)
                                            .font(theme.detail)
                                            .color(theme.muted)
                                            .wrap_anywhere(),
                                    ),
                            )
                            .child(
                                rune::icon(&rune_kit::glyphs::CHEVRON_RIGHT, 14.0)
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            ),
                        );
                    }
                }
                (list, None)
            }
            WizardStep::ConfigureForm => {
                let body = self.form_view(theme, access.clone());
                let primary = if self.offline_preview_supported() {
                    Button::new(i18n::tr(if self.remembered {
                        "site_publish.preview_again"
                    } else {
                        "site_publish.preview"
                    }))
                    .variant(ButtonVariant::Submit)
                    .on_press(move |s: &mut S| access(s).start_preview(None))
                    .build(&kit)
                } else {
                    Button::new(i18n::tr("site_publish.compare"))
                        .variant(ButtonVariant::Submit)
                        .on_press(move |s: &mut S| access(s).start_plan())
                        .build(&kit)
                };
                (body, Some(primary))
            }
            WizardStep::OfflinePreview(preview) => {
                let hidden_count = preview
                    .notices
                    .iter()
                    .filter(|n| matches!(n, Notice::Hidden(_)))
                    .count();
                let a_vis = access.clone();
                let mut body = col()
                    .gap(10.0)
                    .child(
                        text(i18n::tr_fmt!("site_publish.local_counts", pages => preview.pages, assets => preview.assets))
                        .font(theme.ui)
                        .color(theme.ink),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(i18n::tr_fmt!("site_visibility.not_published", count => hidden_count))
                                .font(theme.detail)
                                .color(theme.muted),
                            )
                            .child(spacer())
                            .child(
                                Button::new(i18n::tr("site_visibility.manage"))
                                    .variant(ButtonVariant::Outline)
                                    .control_size(ControlSize::Small)
                                    .on_press(move |s: &mut S| {
                                        a_vis(s)
                                            .actions
                                            .push(PublishHostAction::ManageSiteVisibility);
                                    })
                                    .build(&kit)
                                    .key("publish-wizard-manage-visibility"),
                            ),
                    )
                    .child(
                        text(i18n::tr("site_publish.compare_explained"))
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap_anywhere(),
                    );
                if !preview.notices.is_empty() {
                    let label =
                        i18n::tr_fmt!("site_publish.warnings", count => preview.notices.len());
                    let items: Vec<String> = preview.notices.iter().map(format_notice).collect();
                    body = body.child(self.disclosure_view(
                        0,
                        label,
                        &items,
                        false,
                        theme,
                        access.clone(),
                    ));
                }
                let primary = Button::new(i18n::tr("site_publish.compare"))
                    .variant(ButtonVariant::Submit)
                    .on_press(move |s: &mut S| access(s).start_plan())
                    .build(&kit);
                (body, Some(primary))
            }
            WizardStep::ReviewPlan {
                plan,
                confirm_replace,
            } => {
                let mut body = col().gap(10.0);
                let mut dest = col().gap(4.0);
                for line in &plan.destination {
                    dest = dest.child(
                        text(format_line(line))
                            .font(theme.ui)
                            .color(theme.ink)
                            .wrap_anywhere(),
                    );
                }
                body = body.child(dest);
                if plan.replaces_history {
                    body = body.child(
                        Callout::danger()
                            .description(i18n::tr("site_publish.replace_warning"))
                            .build(&kit),
                    );
                }
                let groups = [
                    ("site_publish.added", &plan.changes.added, false),
                    ("site_publish.modified", &plan.changes.modified, false),
                    ("site_publish.removed", &plan.changes.removed, true),
                ];
                for (idx, (key, paths, warn)) in groups.into_iter().enumerate() {
                    let label = i18n::tr_fmt!(key, count => paths.len());
                    body = body.child(self.disclosure_view(
                        idx + 1,
                        label,
                        paths,
                        warn,
                        theme,
                        access.clone(),
                    ));
                }
                if plan.changes.is_empty() {
                    body = body.child(
                        Callout::info()
                            .description(i18n::tr("site_publish.up_to_date"))
                            .build(&kit),
                    );
                }
                let primary = Button::new(i18n::tr(if *confirm_replace {
                    "site_publish.replace_publish"
                } else {
                    "site_publish.publish"
                }))
                .variant(if *confirm_replace {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Submit
                })
                .disabled(plan.changes.is_empty())
                .on_press(move |s: &mut S| access(s).confirm_publish())
                .build(&kit);
                (body, Some(primary))
            }
            WizardStep::Completed(receipt) => {
                let mut body = col().gap(10.0);
                let summary = if receipt.outcome == Outcome::NothingToPublish {
                    i18n::tr("site_publish.up_to_date")
                } else {
                    receipt
                        .detail
                        .clone()
                        .unwrap_or_else(|| i18n::tr("tasks.succeeded"))
                };
                body = body.child(
                    Callout::success()
                        .description(crate::text_bounds::soft_break_unbreakable(&summary))
                        .build(&kit),
                );
                if receipt.not_remembered {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr("site_publish.save_failed"))
                            .build(&kit),
                    );
                }
                if let Some(url) = receipt.url.as_deref().filter(|u| is_site_link(u)) {
                    let open_url = url.to_owned();
                    let a_copy = access.clone();
                    body = body.child(
                        row()
                            .gap(8.0)
                            .child(
                                CopyButton::new(url.to_owned())
                                    .show_label(true)
                                    .label(i18n::tr("github.copy_code"))
                                    .bind(&self.url_copy_btn, move |s: &mut S| {
                                        &mut a_copy(s).url_copy_btn
                                    })
                                    .build(&kit),
                            )
                            .child(
                                Button::new(i18n::tr("site_publish.open"))
                                    .variant(ButtonVariant::Submit)
                                    .on_press(move |_: &mut S, tx: &mut Tx| {
                                        let _ = tx.open_url(&open_url);
                                    })
                                    .build(&kit),
                            ),
                    );
                }
                (body, None)
            }
        }
    }

    fn form_view<S: 'static, F>(&self, theme: WorkbenchTheme, access: F) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        let mut root = col().gap(10.0);
        let Some(form) = &self.form else {
            return root;
        };
        for entry in &form.entries {
            if entry.field.advanced && !form.show_advanced {
                continue;
            }
            let key = entry.field.key;
            let label = i18n::tr(entry.field.label);
            let a_field = access.clone();
            let field_el = match &entry.value {
                FormFieldValue::Text(edit) => col()
                    .gap(4.0)
                    .child(text(label.clone()).font(theme.ui).color(theme.ink))
                    .child(
                        TextInput::new(edit.as_ref())
                            .label(label)
                            .width(None)
                            .on_edit(move |s: &mut S| a_field(s).field_edit_mut(key))
                            .build(&kit),
                    ),
                FormFieldValue::Choice(choices, selected) => {
                    let labels: Vec<String> = choices.iter().map(|c| i18n::tr(c.label)).collect();
                    col()
                        .gap(4.0)
                        .child(text(label.clone()).font(theme.ui).color(theme.ink))
                        .child(
                            SegmentedControl::new(&labels, Some(*selected))
                                .label(label)
                                .fit()
                                .on_pick(move |s: &mut S, picked: usize, _: &mut Tx| {
                                    if let Some(form) = a_field(s).form.as_mut() {
                                        form.set_choice(key, picked);
                                    }
                                })
                                .build(&kit),
                        )
                }
                FormFieldValue::Flag(checked) => crate::theme::pica_switch(
                    *checked,
                    label,
                    true,
                    false,
                    theme,
                    move |s: &mut S| {
                        if let Some(form) = a_field(s).form.as_mut() {
                            form.toggle_flag(key);
                        }
                    },
                ),
            };
            root = root.child(field_el.key(format!("publish-field-{key}")));
        }
        if form.has_advanced() {
            root = root.child(
                Button::new(i18n::tr("site_publish.advanced"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        if let Some(form) = access(s).form.as_mut() {
                            form.toggle_advanced();
                        }
                    })
                    .build(&kit)
                    .key("publish-form-advanced"),
            );
        }
        root
    }

    fn disclosure_view<S: 'static, F>(
        &self,
        slot: usize,
        label: String,
        items: &[String],
        warning: bool,
        theme: WorkbenchTheme,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        let shown = self.disclosed[slot];
        if items.is_empty() {
            return text(label).font(theme.detail).color(theme.muted);
        }
        let toggle_key = if shown == 0 {
            "site_publish.show_paths"
        } else {
            "site_publish.hide_paths"
        };
        let mut group = col().gap(4.0);
        if warning {
            group = group.child(text(label.clone()).font(theme.detail).color(theme.error));
        }
        let a_toggle = access.clone();
        group = group.child(
            Button::new(i18n::tr_fmt!(toggle_key, group => &label))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S| {
                    let cur = &mut a_toggle(s).disclosed[slot];
                    *cur = if *cur == 0 { DISCLOSURE_PAGE } else { 0 };
                })
                .build(&kit),
        );
        for item in items.iter().take(shown) {
            group = group.child(
                el().pl(12.0).child(
                    text(item.clone())
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
            );
        }
        if shown > 0 && shown < items.len() {
            group = group.child(
                Button::new(i18n::tr("site_publish.more"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| access(s).disclosed[slot] += DISCLOSURE_PAGE)
                    .build(&kit),
            );
        }
        group
    }
}
