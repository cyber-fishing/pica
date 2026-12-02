//! Publish a saved workspace as a static site to a Git branch.

mod workflow;

use std::sync::Arc;

use gpui::{
    AppContext as _, ClipboardItem, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};
use pica_export::ExportTheme;
use pica_git::{GitConfig, GitError, PublishOutcome, PushCommand, Timeouts};

use super::WorkbenchView;
use crate::components::{
    self, Button, ButtonKind, Checkbox, SegmentedControl, TextInput, ToastKind,
};
use crate::task_center::work::{self, PublishProgress, WorkStatus};
use crate::{Theme, i18n};
use workflow::{Cancellation, Comparison, Destination, Failure, LocalPreview, Source};

gpui::actions!(pica_site, [PublishSite]);

impl WorkbenchView {
    pub(super) fn publish_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.model() else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        if components::has_dialog(window, cx) {
            return;
        }
        let session = model.read(cx).session();
        let push = match self.settings_manager().read(cx).settings().git.push_command {
            pica_settings::PushCommand::Push => PushCommand::Push,
            pica_settings::PushCommand::SendPack => PushCommand::SendPack,
        };
        let source = Source {
            root: session.root().to_path_buf(),
            config: *session.config(),
            environment: self.export.environment(),
            git: GitConfig::system()
                .with_push(push)
                .with_timeouts(Timeouts::site_publish()),
        };
        let root = source.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let record = cx
                .background_executor()
                .spawn(async move { last_publication(&root).and_then(Destination::from_record) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if components::has_dialog(window, cx)
                    || this
                        .model()
                        .is_none_or(|model| model.read(cx).session().root() != source.root)
                {
                    return;
                }
                this.show_site_publish(source, record, window, cx);
            });
        })
        .detach();
    }

    fn show_site_publish(
        &mut self,
        source: Source,
        record: Option<Destination>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git().map(Entity::downgrade);
        let dialog = cx.new(|cx| PublishDialog::new(source, record, git, window, cx));
        let weak = dialog.downgrade();
        components::open_guarded_content_dialog(
            window,
            cx,
            i18n::tr("site_publish.title"),
            dialog.into(),
            None,
            None,
            move |_, cx| {
                weak.update(cx, |dialog, _| dialog.pending.is_none())
                    .unwrap_or(true)
            },
        );
    }
}

enum Step {
    Settings,
    Local(Box<LocalPreview>),
    Compare(Arc<Comparison>),
    ConfirmReplace(Arc<Comparison>),
}

struct Pending {
    label: &'static str,
    cancellation: Cancellation,
    status: WorkStatus,
}

struct PublishDialog {
    source: Source,
    remote: Entity<TextInput>,
    branch: Entity<TextInput>,
    folder: Entity<TextInput>,
    url: Entity<TextInput>,
    title: Entity<TextInput>,
    theme: ExportTheme,
    show_advanced: bool,
    strict: bool,
    replace_history: bool,
    step: Step,
    pending: Option<Pending>,
    failed_step: Option<(&'static str, WorkStatus)>,
    error: Option<Failure>,
    git_panel: Option<gpui::WeakEntity<crate::git::GitPanel>>,
    cleanup: gpui::BackgroundExecutor,
    remembered: bool,
    disclosed: [usize; 4],
}

impl PublishDialog {
    fn new(
        source: Source,
        record: Option<Destination>,
        git_panel: Option<gpui::WeakEntity<crate::git::GitPanel>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = source.root.file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let input =
            |name: &'static str, value: String, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut input = TextInput::new(window, cx).aria_label(i18n::tr(name));
                    input.set_value(value, window, cx);
                    input
                })
            };
        let remembered = record.is_some();
        let target = record.unwrap_or(Destination {
            remote: String::new(),
            branch: "gh-pages".to_owned(),
            folder: None,
            url: None,
            title,
            theme: ExportTheme::Light,
            strict: false,
            replace_history: false,
        });
        Self {
            source,
            remote: input("site_publish.remote", target.remote, window, cx),
            branch: input("site_publish.branch", target.branch, window, cx),
            folder: input(
                "site_publish.folder",
                target.folder.unwrap_or_default(),
                window,
                cx,
            ),
            url: input(
                "site_publish.url",
                target.url.unwrap_or_default(),
                window,
                cx,
            ),
            title: input("site_publish.site_title", target.title, window, cx),
            theme: target.theme,
            show_advanced: false,
            strict: target.strict,
            replace_history: false,
            step: Step::Settings,
            pending: None,
            failed_step: None,
            error: None,
            git_panel,
            cleanup: cx.background_executor().clone(),
            remembered,
            disclosed: [0; 4],
        }
    }

    fn set_step(&mut self, step: Step) {
        let previous = std::mem::replace(&mut self.step, step);
        if !matches!(previous, Step::Settings) {
            self.cleanup.spawn(async move { drop(previous) }).detach();
        }
    }

    fn cancel(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancellation.cancel();
        }
    }

    fn destination(&self, cx: &gpui::App) -> Destination {
        let field = |input: &Entity<TextInput>| input.read(cx).value(cx).trim().to_owned();
        let optional = |input| {
            let value = field(input);
            (!value.is_empty()).then_some(value)
        };
        Destination {
            remote: field(&self.remote),
            branch: field(&self.branch),
            folder: optional(&self.folder),
            url: optional(&self.url),
            title: field(&self.title),
            theme: self.theme,
            strict: self.strict,
            replace_history: self.replace_history,
        }
    }

    fn start<R: Send + 'static>(
        &mut self,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Cancellation, &PublishProgress) -> Result<R, Failure> + Send + 'static,
        done: impl FnOnce(&mut Self, R, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        self.disclosed = [0; 4];
        let cancel = Cancellation::default();
        self.failed_step = None;
        self.pending = Some(Pending {
            label,
            cancellation: cancel.clone(),
            status: WorkStatus::default(),
        });
        cx.spawn_in(window, async move |this, cx| {
            let worker_cancel = cancel.clone();
            let progress = PublishProgress::default();
            let worker_progress = progress.clone();
            let executor = cx.background_executor().clone();
            let worker = executor.spawn(async move { work(&worker_cancel, &worker_progress) });
            let result = work::observe(executor, worker, progress, |status| {
                if !cancel.cancelled() {
                    let _ = this.update_in(cx, |this, _, cx| {
                        if let Some(pending) = &mut this.pending {
                            pending.status = status;
                            cx.notify();
                        }
                    });
                }
            })
            .await;
            if cancel.cancelled() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let finished = this.pending.take();
                match result {
                    Ok(value) => done(this, value, window, cx),
                    Err(error) => {
                        if matches!(
                            error,
                            Failure::Git(GitError::StalePlan) | Failure::VisibilityChanged
                        ) {
                            this.set_step(Step::Settings);
                            this.preview_with_notice(Some(error), window, cx);
                        } else {
                            if matches!(
                                error,
                                Failure::Git(GitError::PushRejected { .. })
                                    | Failure::PushTimeout(_)
                            ) {
                                this.set_step(Step::Settings);
                                this.replace_history = false;
                            }
                            this.failed_step = finished.map(|step| (step.label, step.status));
                            this.error = Some(error);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_with_notice(None, window, cx);
    }

    fn preview_with_notice(
        &mut self,
        notice: Option<Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (source, destination) = (self.source.clone(), self.destination(cx));
        self.start(
            "site_publish.reading",
            window,
            cx,
            move |cancel, _| source.preview(destination, cancel),
            move |this, preview, _, _| {
                this.set_step(Step::Local(Box::new(preview)));
                this.error = notice;
            },
        );
    }

    fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Step::Local(preview) = &self.step else {
            return;
        };
        let (source, destination) = (self.source.clone(), preview.destination.clone());
        self.start(
            "site_publish.comparing",
            window,
            cx,
            move |cancel, progress| source.compare(destination, cancel, progress),
            |this, comparison, _, _| this.set_step(Step::Compare(Arc::new(comparison))),
        );
    }

    fn publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let comparison = match &self.step {
            Step::Compare(comparison) if comparison.plan.replaces_history => {
                self.set_step(Step::ConfirmReplace(Arc::clone(comparison)));
                cx.notify();
                return;
            }
            Step::Compare(comparison) | Step::ConfirmReplace(comparison) => Arc::clone(comparison),
            _ => return,
        };
        let url = comparison.destination.url.clone();
        self.start(
            "site_publish.pushing",
            window,
            cx,
            move |cancel, progress| comparison.publish(cancel, progress),
            move |this, (outcome, remembered), window, cx| {
                if let Some(panel) = &this.git_panel {
                    let _ = panel.update(cx, |panel, cx| panel.refresh(cx));
                }
                components::close_dialog(window, cx);
                let PublishOutcome::Published(receipt) = outcome else {
                    components::toast(
                        window,
                        cx,
                        ToastKind::Info,
                        i18n::tr("site_publish.up_to_date"),
                    );
                    return;
                };
                if !remembered {
                    components::toast(
                        window,
                        cx,
                        ToastKind::Warning,
                        i18n::tr("site_publish.save_failed"),
                    );
                }
                let message = i18n::text(
                    "site_publish.published",
                    &[(
                        "commit".to_owned(),
                        receipt.commit.chars().take(12).collect(),
                    )],
                    "Website published",
                );
                if let Some(url) = url.filter(|url| {
                    (url.starts_with("https://") || url.starts_with("http://"))
                        && pica_markdown::is_safe_url(url, false)
                }) {
                    components::toast_with_action(
                        window,
                        cx,
                        ToastKind::Success,
                        message,
                        i18n::tr("site_publish.open"),
                        move |_, cx| cx.open_url(&url),
                    );
                } else {
                    components::toast(window, cx, ToastKind::Success, message);
                }
            },
        );
    }

    fn disclosure(
        &self,
        index: usize,
        label: SharedString,
        count: usize,
        warning: bool,
        rows: impl Iterator<Item = gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        const PAGE: usize = 25;
        let shell = Theme::current(cx).shell;
        let shown = self.disclosed[index];
        let mut group = div().flex().flex_col().gap(px(shell.gap));
        if count == 0 {
            return group.child(label);
        }
        let disclosure = Button::new(("site-publish-disclosure", index))
            .kind(ButtonKind::Ghost)
            .label(i18n::text(
                if shown == 0 {
                    "site_publish.show_paths"
                } else {
                    "site_publish.hide_paths"
                },
                &[("group".to_owned(), label.to_string())],
                &label,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.disclosed[index] = if this.disclosed[index] == 0 { PAGE } else { 0 };
                cx.notify();
            }));
        if warning {
            group = group.child(div().text_color(shell.danger).child(label));
        }
        group = group
            .child(div().child(disclosure))
            .children(rows.take(shown));
        if shown > 0 && shown < count {
            group = group.child(
                div().child(
                    Button::new(("site-publish-more", index))
                        .kind(ButtonKind::Ghost)
                        .label(i18n::tr("site_publish.more"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.disclosed[index] += PAGE;
                            cx.notify();
                        })),
                ),
            );
        }
        group
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let view = cx.entity();
        let theme = SegmentedControl::new("publish-site-theme")
            .option(i18n::tr("site_publish.light"))
            .option(i18n::tr("site_publish.dark"))
            .selected(usize::from(self.theme == ExportTheme::Dark))
            .on_change(move |choice, _, cx| {
                view.update(cx, |view, cx| {
                    view.theme = if choice == 0 {
                        ExportTheme::Light
                    } else {
                        ExportTheme::Dark
                    };
                    cx.notify();
                });
            });
        let mut form = div().flex().flex_col().gap(px(shell.space_sm));
        for (name, field) in [
            ("site_publish.remote", &self.remote),
            ("site_publish.branch", &self.branch),
            ("site_publish.folder", &self.folder),
            ("site_publish.url", &self.url),
            ("site_publish.site_title", &self.title),
        ] {
            form = form.child(div().child(i18n::tr(name)).child(field.clone()));
        }
        let other = Button::new("publish-site-advanced")
            .kind(ButtonKind::Ghost)
            .label(i18n::tr("site_publish.advanced"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_advanced = !this.show_advanced;
                cx.notify();
            }));
        form = form.child(theme).child(div().child(other));
        if self.show_advanced {
            let view = cx.entity();
            let force_view = view.clone();
            form = form
                .child(
                    Checkbox::new("publish-site-strict")
                        .checked(self.strict)
                        .label(i18n::tr("site_publish.strict"))
                        .on_change(move |checked, _, cx| {
                            view.update(cx, |view, cx| {
                                view.strict = checked;
                                cx.notify();
                            })
                        }),
                )
                .child(
                    Checkbox::new("publish-site-force")
                        .checked(self.replace_history)
                        .label(i18n::tr("site_publish.replace"))
                        .on_change(move |checked, _, cx| {
                            force_view.update(cx, |view, cx| {
                                view.replace_history = checked;
                                cx.notify();
                            })
                        }),
                );
        }
        form
    }
}

impl Drop for PublishDialog {
    fn drop(&mut self) {
        self.cancel();
        self.set_step(Step::Settings);
    }
}

impl Render for PublishDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = div().flex().flex_col().gap(px(shell.space_sm));
        let mut footer = div().flex().justify_end().gap(px(shell.gap));
        let mut primary = None;
        if let Some(pending) = &self.pending {
            body = body.child(i18n::tr(pending.label)).child(
                div()
                    .text_color(shell.text_muted)
                    .text_size(px(shell.ui_font_size_small))
                    .child(pending.status.detail()),
            );
        } else {
            match &self.step {
                Step::Settings => {
                    body = body.child(self.form(cx));
                    primary = Some(
                        Button::new("publish-site-preview")
                            .label(i18n::tr(if self.remembered {
                                "site_publish.preview_again"
                            } else {
                                "site_publish.preview"
                            }))
                            .kind(ButtonKind::Primary)
                            .on_click(cx.listener(|this, _, window, cx| this.preview(window, cx))),
                    );
                }
                Step::Local(preview) => {
                    body = body
                        .child(target(&preview.destination))
                        .child(i18n::text(
                            "site_publish.local_counts",
                            &[
                                ("pages".to_owned(), preview.report.pages.to_string()),
                                ("assets".to_owned(), preview.report.assets.to_string()),
                            ],
                            "Local website preview",
                        ))
                        .child(i18n::tr("site_publish.compare_explained"));
                    let count = preview.report.issues.len()
                        + preview.report.hidden.len()
                        + preview.report.unmatched.len();
                    if count > 0 {
                        let label = i18n::text(
                            "site_publish.warnings",
                            &[("count".to_owned(), count.to_string())],
                            "Site preview warnings",
                        );
                        let messages =
                            preview
                                .report
                                .issues
                                .iter()
                                .map(|issue| {
                                    super::site_export::issue_line(issue).into_any_element()
                                })
                                .chain(
                                    preview.report.hidden.iter().map(|path| {
                                        preview_message("site_publish.hidden_path", path)
                                    }),
                                )
                                .chain(preview.report.unmatched.iter().map(|path| {
                                    preview_message("site_publish.unmatched_path", path)
                                }));
                        body = body.child(self.disclosure(0, label, count, false, messages, cx));
                    }
                    primary = Some(
                        Button::new("publish-site-compare")
                            .label(i18n::tr("site_publish.compare"))
                            .kind(ButtonKind::Primary)
                            .on_click(cx.listener(|this, _, window, cx| this.compare(window, cx))),
                    );
                }
                Step::Compare(comparison) | Step::ConfirmReplace(comparison) => {
                    let confirm = matches!(self.step, Step::ConfirmReplace(_));
                    body = body.child(target(&comparison.destination));
                    if comparison.plan.replaces_history {
                        body = body.child(
                            div()
                                .text_color(shell.danger)
                                .child(i18n::tr("site_publish.replace_warning")),
                        );
                    }
                    for (index, (label, paths)) in [
                        ("site_publish.added", &comparison.plan.added),
                        ("site_publish.modified", &comparison.plan.modified),
                        ("site_publish.removed", &comparison.plan.removed),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let label =
                            i18n::text(label, &[("count".to_owned(), paths.len().to_string())], "");
                        let rows = paths
                            .iter()
                            .map(|path| div().child(path.clone()).into_any_element());
                        body = body.child(self.disclosure(
                            index + 1,
                            label,
                            paths.len(),
                            index == 2,
                            rows,
                            cx,
                        ));
                    }
                    if comparison.plan.is_empty() {
                        body = body.child(i18n::tr("site_publish.up_to_date"));
                    }
                    primary = Some(
                        Button::new("publish-site-send")
                            .label(i18n::tr(if confirm {
                                "site_publish.replace_publish"
                            } else {
                                "site_publish.publish"
                            }))
                            .kind(if confirm {
                                ButtonKind::Danger
                            } else {
                                ButtonKind::Primary
                            })
                            .disabled(comparison.plan.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| this.publish(window, cx))),
                    );
                }
            }
        }
        if let Some(error) = &self.error {
            if let Some((label, status)) = self.failed_step {
                body = body.child(
                    div()
                        .text_color(shell.text_muted)
                        .text_size(px(shell.ui_font_size_small))
                        .child(format!("{} · {}", i18n::tr(label), status.detail())),
                );
            }
            body = body.child(div().text_color(shell.danger).child(error_text(error)));
            if matches!(error, Failure::Git(GitError::AuthenticationNeeded { .. })) {
                let target = match &self.step {
                    Step::Local(preview) => Some(&preview.destination),
                    Step::Compare(comparison) | Step::ConfirmReplace(comparison) => {
                        Some(&comparison.destination)
                    }
                    Step::Settings => None,
                };
                if let Some(target) = target {
                    let url = target.remote.replace('\'', "'\"'\"'");
                    body = body.child(
                        div().child(
                            Button::new("publish-site-copy-auth-command")
                                .kind(ButtonKind::Ghost)
                                .label(i18n::tr("site_publish.copy_auth"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                        "git ls-remote -- '{url}'"
                                    )));
                                }),
                        ),
                    );
                }
            }
        }
        if !matches!(self.step, Step::Settings) && self.pending.is_none() {
            footer = footer.child(
                Button::new("publish-site-back")
                    .label(i18n::tr("site_publish.back"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.error = None;
                        this.set_step(Step::Settings);
                        cx.notify();
                    })),
            );
        }
        footer = footer.child(
            Button::new("publish-site-cancel")
                .label(i18n::tr(if self.pending.is_some() {
                    "tasks.cancel"
                } else {
                    "documents.cancel"
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    let was_pushing = this
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.label == "site_publish.pushing");
                    this.cancel();
                    components::close_dialog(window, cx);
                    if was_pushing {
                        components::toast(
                            window,
                            cx,
                            ToastKind::Warning,
                            i18n::tr("publish_progress.upload_cancelled"),
                        );
                    }
                })),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .child(
                div()
                    .id("publish-site-body")
                    .max_h(px(
                        (f32::from(window.viewport_size().height) - 160.0).max(120.0)
                    ))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(footer.children(primary))
            .into_any_element()
    }
}

fn target(destination: &Destination) -> Div {
    div()
        .flex()
        .flex_col()
        .child(destination.remote.clone())
        .child(i18n::text(
            "site_publish.branch_receipt",
            &[
                ("branch".to_owned(), destination.branch.clone()),
                (
                    "folder".to_owned(),
                    destination.folder.clone().unwrap_or_else(|| "/".to_owned()),
                ),
            ],
            "Git destination",
        ))
}

pub(crate) fn last_publication(root: &std::path::Path) -> Option<pica_settings::SitePublishRecord> {
    pica_settings::SitePublishRecord::load(root)
        .filter(|record| Destination::from_record(record.clone()).is_some())
}

pub(crate) fn publication_age(record: &pica_settings::SitePublishRecord) -> SharedString {
    let age = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(record.published_at);
    let (key, amount) = if age >= 86_400 {
        ("site_publish.days_ago", age / 86_400)
    } else if age >= 3_600 {
        ("site_publish.hours_ago", age / 3_600)
    } else if age >= 60 {
        ("site_publish.minutes_ago", age / 60)
    } else {
        return i18n::tr("site_publish.just_now");
    };
    i18n::text(key, &[("count".to_owned(), amount.to_string())], "")
}

fn preview_message(label: &str, path: &str) -> gpui::AnyElement {
    div()
        .child(i18n::text(
            label,
            &[("path".to_owned(), path.to_owned())],
            path,
        ))
        .into_any_element()
}

fn error_text(error: &Failure) -> SharedString {
    match error {
        Failure::PushTimeout(duration) => work::push_timeout(*duration),
        Failure::Git(GitError::Timeout(duration)) => work::git_timeout(*duration),
        Failure::NoOrigin => i18n::tr("site_publish.no_origin"),
        Failure::VisibilityChanged | Failure::Git(GitError::StalePlan) => {
            i18n::tr("site_publish.stale")
        }
        Failure::Git(GitError::AuthenticationNeeded { .. }) => i18n::tr("site_publish.auth"),
        Failure::Git(GitError::PushRejected { .. }) => i18n::tr("site_publish.diverged"),
        Failure::Git(GitError::CredentialsInUrl) => i18n::tr("site_publish.credentials"),
        Failure::InvalidSiteAddress => i18n::tr("site_publish.invalid_site_address"),
        _ => i18n::text(
            "site_publish.failed",
            &[("error".to_owned(), error.to_string())],
            "Publishing failed",
        ),
    }
}
