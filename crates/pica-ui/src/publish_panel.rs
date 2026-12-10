//! Publish Sidebar Panel and 5-step Schema-Driven Publish Wizard (`site_publishing` plugin).
//!
//! Targets come strictly from [`pica_publish::Registry`]. Stored records in
//! `.pica-publish/state.json` are untrusted: every target is validated and
//! titled through [`Registry::restore`], one-shot and advanced flags reset on
//! load, URLs pass [`is_site_link`], and [`FieldKind::Secret`] inputs live
//! exclusively in [`pica_publish::CredentialStore`] (`MemoryCredentials`) and
//! never enter [`ConfigValues`] or `.pica-publish/state.json`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_export::{SiteBuildProgress, SiteIssue, SiteIssueKind};
use pica_publish::{
    Cancellation, Choice, ConfigError, ConfigSchema, ConfigValues, FailureKind, Field, FieldKind,
    GITHUB_PAGES_KIND, LastResult, Line, Notice, Outcome, Preview, ProgressSink, PublishError,
    PublishPlan, PublishService, Receipt, ReceiptNote, Registry, Restored, StateStore, Step,
    TargetId, TargetRecord,
};
use pica_workspace::WorkspaceConfig;
use rune::task::spawn;
use rune::{El, ScrollSpec, TextEdit, Tx, Waker, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, CopyButton, CopyButtonState,
    Dialog, Progress, SegmentedControl, TextInput,
};
use secrecy::SecretString;

use crate::i18n;
use crate::theme::WorkbenchTheme;

/// Stable element keys for keyboard focus and headless tests.
pub(crate) const PUBLISH_SIDEBAR_KEY: &str = "publish-sidebar";
pub(crate) const PUBLISH_WIZARD_DIALOG_KEY: &str = "publish-wizard-dialog";
pub(crate) const PUBLISH_REMOVE_DIALOG_KEY: &str = "publish-remove-dialog";

const DISCLOSURE_PAGE: usize = 25;

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn arg(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

fn wake(waker: &Option<Waker>) {
    if let Some(waker) = waker {
        waker();
    }
}

/// Safe HTTP(S) check for published site URLs before displaying or opening them.
#[must_use]
pub(crate) fn is_site_link(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && pica_markdown::is_safe_url(url, false)
}

/// Formats Unix seconds `at` relative to `now` (`just_now` / `minutes_ago` / `hours_ago` / `days_ago`).
#[must_use]
pub(crate) fn age_text_at(at: u64, now: u64) -> String {
    let age = now.saturating_sub(at);
    let (key, count) = if age >= 86_400 {
        ("site_publish.days_ago", age / 86_400)
    } else if age >= 3_600 {
        ("site_publish.hours_ago", age / 3_600)
    } else if age >= 60 {
        ("site_publish.minutes_ago", age / 60)
    } else {
        return i18n::tr("site_publish.just_now");
    };
    i18n::text(key, &[arg("count", &count.to_string())], "")
}

/// Formats Unix seconds `at` relative to the current wall clock.
#[must_use]
pub(crate) fn age_text(at: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    age_text_at(at, now)
}

/// Formats a target's last publish outcome (`never` / `published_ago` / `failed_ago`).
#[must_use]
pub(crate) fn result_text(last: Option<&LastResult>) -> String {
    let Some(last) = last else {
        return i18n::tr("publish_center.never");
    };
    let key = if last.ok {
        "publish_center.published_ago"
    } else {
        "publish_center.failed_ago"
    };
    i18n::text(key, &[arg("age", &age_text(last.at))], "")
}

fn issue_line(issue: &SiteIssue) -> String {
    let key = match issue.kind {
        SiteIssueKind::BrokenLink => "site_export.issue_broken_link",
        SiteIssueKind::MissingAnchor => "site_export.issue_missing_anchor",
        SiteIssueKind::SkippedResource => "site_export.issue_skipped",
        SiteIssueKind::HiddenTarget => "site_export.issue_hidden_target",
        SiteIssueKind::UnclearVisibility => "site_export.issue_unclear_visibility",
    };
    format!("{}: {} {}", issue.page, i18n::tr(key), issue.target)
}

fn format_line(line: &Line) -> String {
    match line {
        Line::Text(s) => s.clone(),
        Line::Message { key, args } => {
            let owned: Vec<_> = args
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect();
            i18n::text(key, &owned, key)
        }
    }
}

fn format_notice(notice: &Notice) -> String {
    match notice {
        Notice::Issue(issue) => issue_line(issue),
        Notice::Hidden(path) => i18n::text("site_publish.hidden_path", &[arg("path", path)], path),
        Notice::Unmatched(path) => {
            i18n::text("site_publish.unmatched_path", &[arg("path", path)], path)
        }
    }
}

fn format_publish_error(error: &PublishError) -> String {
    match (error.kind(), error) {
        (FailureKind::UploadTimedOut(d), _) => i18n::text(
            "publish_progress.upload_timeout",
            &[arg("seconds", &d.as_secs().max(1).to_string())],
            "The push timed out.",
        ),
        (FailureKind::TimedOut(d), _) => i18n::text(
            "publish_progress.git_timeout",
            &[arg("seconds", &d.as_secs().max(1).to_string())],
            "The Git command timed out.",
        ),
        (FailureKind::NeedsPreview, _) => i18n::tr("site_publish.stale"),
        (FailureKind::NeedsAuthentication, _) => i18n::tr("site_publish.auth"),
        (FailureKind::Rejected, _) => i18n::tr("site_publish.diverged"),
        (FailureKind::CredentialsInAddress, _) => i18n::tr("site_publish.credentials"),
        (_, PublishError::NoOrigin) => i18n::tr("site_publish.no_origin"),
        (_, PublishError::Config(ConfigError::InvalidUrl { .. })) => {
            i18n::tr("site_publish.invalid_site_address")
        }
        _ => i18n::text(
            "site_publish.failed",
            &[arg("error", &error.to_string())],
            "Publishing failed.",
        ),
    }
}

fn format_step_progress(step: Step) -> (String, Option<f32>) {
    match step {
        Step::CheckTarget => (i18n::tr("publish_progress.check_target"), Some(0.1)),
        Step::CollectPages => (i18n::tr("publish_progress.collect"), Some(0.2)),
        Step::Build(SiteBuildProgress::Preparing(p)) => (
            i18n::text(
                "publish_progress.prepare",
                &[
                    arg("done", &p.done.to_string()),
                    arg("total", &p.total.to_string()),
                ],
                "Preparing pages…",
            ),
            Some(0.25 + 0.25 * frac(p.done, p.total)),
        ),
        Step::Build(SiteBuildProgress::Writing(p)) => (
            i18n::text(
                "publish_progress.write",
                &[
                    arg("done", &p.done.to_string()),
                    arg("total", &p.total.to_string()),
                ],
                "Writing pages…",
            ),
            Some(0.5 + 0.3 * frac(p.done, p.total)),
        ),
        Step::Build(SiteBuildProgress::Finishing) => {
            (i18n::tr("publish_progress.finish"), Some(0.85))
        }
        Step::CheckVisibility => (i18n::tr("publish_progress.visibility"), Some(0.9)),
        Step::CompareBranch => (i18n::tr("publish_progress.compare"), Some(0.92)),
        Step::Upload => (i18n::tr("publish_progress.upload"), None),
    }
}

fn frac(done: usize, total: usize) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done.min(total) as f32) / (total as f32)
    }
}

/// Host-level actions emitted by [`PublishSidebarState`] and [`PublishWizardState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PublishHostAction {
    /// Open the publish wizard at Step 1 (Select Target).
    OpenNewTargetWizard,
    /// Open the publish wizard pre-filled with a validated saved target.
    OpenTargetWizard {
        kind: String,
        values: ConfigValues,
        preview_now: bool,
    },
    /// Hand off to the guided GitHub Docs Site flow (`GITHUB_PAGES_KIND`).
    LaunchGitHubDocsSite,
    /// Open the workspace site visibility manager (`.pica-site.toml` / front matter).
    ManageSiteVisibility,
    /// A publish completed; refresh sidebar and Git panels.
    TargetPublished { kind: String, url: Option<String> },
    /// A saved target was removed from `.pica-publish/state.json`.
    TargetRemoved { id: TargetId },
}

/// Severity for user notifications emitted by the publish wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PublishNoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

/// Toast notification emitted after publish completion or errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublishNotice {
    pub kind: PublishNoticeKind,
    pub message: String,
    pub open_url: Option<String>,
}

// ---------------------------------------------------------------------------
// Publish Sidebar Panel (`PublishSidebarState`)
// ---------------------------------------------------------------------------

/// One validated target row in the Publish sidebar.
///
/// `title()` is derived strictly from [`Registry::restore`] (`PublishTarget::describe`),
/// never from `record.name` stored in `.pica-publish/state.json`.
#[derive(Clone, Debug)]
pub(crate) struct TargetRow {
    pub id: TargetId,
    pub kind: String,
    pub last: Option<LastResult>,
    pub restored: Result<Restored, String>,
}

impl TargetRow {
    /// Restores and validates `record` against `registry`.
    #[must_use]
    pub(crate) fn of(record: &TargetRecord, registry: &Registry) -> Self {
        let restored = registry
            .restore(&record.kind, &record.values)
            .map_err(|err| err.to_string());
        Self {
            id: record.id.clone(),
            kind: record.kind.clone(),
            last: record.last.clone(),
            restored,
        }
    }

    /// Validated destination title, or `None` if stored settings failed schema restoration.
    #[must_use]
    pub(crate) fn title(&self) -> Option<&str> {
        self.restored.as_ref().ok().map(|r| r.title.as_str())
    }

    /// Validated last-published URL (`http://` or `https://` passing safe-URL checks).
    #[must_use]
    pub(crate) fn validated_url(&self) -> Option<&str> {
        self.last
            .as_ref()
            .and_then(|last| last.url.as_deref())
            .filter(|url| is_site_link(url))
    }
}

enum SidebarLoad {
    Idle,
    Loading,
    Ready(Vec<TargetRow>),
    Failed(String),
}

enum SidebarEvent {
    Loaded(Result<Vec<TargetRow>, String>),
    Removed {
        id: TargetId,
        result: Result<(), String>,
    },
}

/// Publish sidebar state with lazy `.pica-publish/state.json` loading and strict target validation.
pub(crate) struct PublishSidebarState {
    store: StateStore,
    registry: Arc<Registry>,
    load: SidebarLoad,
    visible: bool,
    confirm_remove: Option<TargetRow>,
    events_tx: mpsc::Sender<SidebarEvent>,
    events_rx: mpsc::Receiver<SidebarEvent>,
    waker: Option<Waker>,
    actions: Vec<PublishHostAction>,
}

impl PublishSidebarState {
    /// Creates a hidden Publish sidebar over `root`; state is loaded lazily on first show.
    #[must_use]
    pub(crate) fn new(root: PathBuf, config: WorkspaceConfig, registry: Arc<Registry>) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        Self {
            store: StateStore::new(&root, config),
            registry,
            load: SidebarLoad::Idle,
            visible: false,
            confirm_remove: None,
            events_tx,
            events_rx,
            waker: None,
            actions: Vec::new(),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Updates visibility; triggers lazy load/refresh whenever transitioning hidden -> visible.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        let became_visible = visible && !self.visible;
        self.visible = visible;
        if became_visible {
            self.refresh();
        }
    }

    /// Reloads `.pica-publish/state.json` on a background thread and validates every target.
    pub(crate) fn refresh(&mut self) {
        if matches!(self.load, SidebarLoad::Idle) {
            self.load = SidebarLoad::Loading;
        }
        let store = self.store.clone();
        let registry = Arc::clone(&self.registry);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("publish-sidebar-load".to_owned(), move || {
            let result = store
                .load()
                .map(|state| {
                    state
                        .targets()
                        .iter()
                        .map(|record| TargetRow::of(record, &registry))
                        .collect::<Vec<_>>()
                })
                .map_err(|err| err.to_string());
            let _ = tx.send(SidebarEvent::Loaded(result));
            wake(&waker);
        });
    }

    /// Synchronous reload helper (useful in deterministic unit tests).
    pub(crate) fn refresh_sync(&mut self) {
        self.load = match self.store.load() {
            Ok(state) => SidebarLoad::Ready(
                state
                    .targets()
                    .iter()
                    .map(|record| TargetRow::of(record, &self.registry))
                    .collect(),
            ),
            Err(err) => SidebarLoad::Failed(err.to_string()),
        };
    }

    /// Requests removal confirmation for `row`.
    pub(crate) fn request_remove(&mut self, row: TargetRow) {
        self.confirm_remove = Some(row);
    }

    pub(crate) fn cancel_remove(&mut self) {
        self.confirm_remove = None;
    }

    /// Confirms removal of the pending target in the background (remote content untouched).
    pub(crate) fn confirm_remove(&mut self) {
        let Some(row) = self.confirm_remove.take() else {
            return;
        };
        self.remove(row.id);
    }

    /// Removes `id` from `.pica-publish/state.json` on a background thread.
    pub(crate) fn remove(&mut self, id: TargetId) {
        let store = self.store.clone();
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("publish-sidebar-remove".to_owned(), move || {
            let result = store.remove(&id).map_err(|err| err.to_string());
            let _ = tx.send(SidebarEvent::Removed { id, result });
            wake(&waker);
        });
    }

    #[must_use]
    pub(crate) fn targets(&self) -> Option<&[TargetRow]> {
        match &self.load {
            SidebarLoad::Ready(rows) => Some(rows),
            SidebarLoad::Idle | SidebarLoad::Loading | SidebarLoad::Failed(_) => None,
        }
    }

    #[must_use]
    pub(crate) fn failure(&self) -> Option<&str> {
        match &self.load {
            SidebarLoad::Failed(msg) => Some(msg),
            SidebarLoad::Idle | SidebarLoad::Loading | SidebarLoad::Ready(_) => None,
        }
    }

    pub(crate) fn take_actions(&mut self) -> Vec<PublishHostAction> {
        std::mem::take(&mut self.actions)
    }

    /// Drains background load/remove replies; returns `true` when state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events_rx.try_recv() {
            changed = true;
            match event {
                SidebarEvent::Loaded(Ok(rows)) => self.load = SidebarLoad::Ready(rows),
                SidebarEvent::Loaded(Err(err)) => self.load = SidebarLoad::Failed(err),
                SidebarEvent::Removed { id, result } => match result {
                    Ok(()) => {
                        self.actions.push(PublishHostAction::TargetRemoved { id });
                        self.refresh();
                    }
                    Err(err) => self.load = SidebarLoad::Failed(err),
                },
            }
        }
        changed
    }

    fn emit_open_target(&mut self, kind: String, values: ConfigValues, preview_now: bool) {
        if self
            .registry
            .get(&kind)
            .is_some_and(|t| t.capabilities().guided_flow)
        {
            self.actions.push(PublishHostAction::LaunchGitHubDocsSite);
        } else {
            self.actions.push(PublishHostAction::OpenTargetWizard {
                kind,
                values,
                preview_now,
            });
        }
    }

    /// Renders the Publish sidebar panel and any remove-confirmation dialog into `overlays`.
    pub(crate) fn view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        let a_new_header = access.clone();
        let header = row()
            .px(12.0)
            .py(8.0)
            .center_y()
            .gap(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
            .child(
                text(i18n::tr("publish_center.panel"))
                    .font(theme.ui)
                    .color(theme.ink),
            )
            .child(spacer())
            .child(
                Button::new(i18n::tr("publish_center.new"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        a_new_header(s)
                            .actions
                            .push(PublishHostAction::OpenNewTargetWizard);
                    })
                    .build(&kit)
                    .key("publish-panel-new"),
            );

        let body = match &self.load {
            SidebarLoad::Idle | SidebarLoad::Loading => col().grow(1.0).px(12.0).py(16.0).child(
                text(i18n::tr("site_publish.reading"))
                    .font(theme.detail)
                    .color(theme.muted),
            ),
            SidebarLoad::Failed(detail) => col().grow(1.0).px(12.0).py(12.0).child(
                Callout::danger()
                    .title(i18n::tr("publish_center.failed_title"))
                    .description(crate::text_bounds::soft_break_unbreakable(detail))
                    .build(&kit),
            ),
            SidebarLoad::Ready(rows) if rows.is_empty() => {
                let a_new_empty = access.clone();
                col()
                    .grow(1.0)
                    .px(16.0)
                    .py(24.0)
                    .gap(10.0)
                    .items_start()
                    .child(
                        text(i18n::tr("publish_center.empty"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        text(i18n::tr("publish_center.empty_description"))
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap_anywhere(),
                    )
                    .child(
                        Button::new(i18n::tr("publish_center.new"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| {
                                a_new_empty(s)
                                    .actions
                                    .push(PublishHostAction::OpenNewTargetWizard);
                            })
                            .build(&kit)
                            .key("publish-panel-new-empty"),
                    )
            }
            SidebarLoad::Ready(rows) => {
                let mut list = col()
                    .key("publish-panel-list")
                    .grow(1.0)
                    .min_h(0.0)
                    .px(10.0)
                    .py(8.0)
                    .gap(8.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    });
                for (index, row_item) in rows.iter().enumerate() {
                    list =
                        list.child(self.target_card_view(index, row_item, theme, access.clone()));
                }
                list
            }
        };

        if let Some(target) = &self.confirm_remove {
            let name = target
                .title()
                .map_or_else(|| target.kind.clone(), str::to_owned);
            let a_close = access.clone();
            let a_cancel = access.clone();
            let a_confirm = access;
            Dialog::new(
                PUBLISH_REMOVE_DIALOG_KEY,
                i18n::tr("publish_center.remove_title"),
            )
            .open(true)
            .width(420.0)
            .fit()
            .body_padded(true)
            .on_close(move |s: &mut S| a_close(s).cancel_remove())
            .child(
                text(i18n::text(
                    "publish_center.remove_message",
                    &[arg("name", &name)],
                    "Pica forgets this target's settings and results.",
                ))
                .font(theme.ui)
                .color(theme.ink)
                .wrap_anywhere(),
            )
            .footer(
                row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("components.cancel"))
                            .on_press(move |s: &mut S| a_cancel(s).cancel_remove())
                            .build(&kit),
                    )
                    .child(
                        Button::new(i18n::tr("publish_center.remove"))
                            .variant(ButtonVariant::Danger)
                            .on_press(move |s: &mut S| a_confirm(s).confirm_remove())
                            .build(&kit),
                    ),
            )
            .build(&kit, overlays);
        }

        col()
            .key(PUBLISH_SIDEBAR_KEY)
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(header)
            .child(body)
    }

    fn target_card_view<S: 'static, F>(
        &self,
        index: usize,
        row_item: &TargetRow,
        theme: WorkbenchTheme,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Clone + 'static,
    {
        let kit = theme.kit();
        let kind_label = self
            .registry
            .get(&row_item.kind)
            .map_or_else(|| row_item.kind.clone(), |entry| i18n::tr(entry.name()));
        let title = row_item
            .title()
            .map_or_else(|| i18n::tr("publish_center.invalid_target"), str::to_owned);
        let detail = match &row_item.restored {
            Ok(_) => format!("{kind_label} · {}", result_text(row_item.last.as_ref())),
            Err(reason) => format!("{kind_label} · {reason}"),
        };
        let status_variant = match (&row_item.restored, &row_item.last) {
            (Err(_), _) => BadgeVariant::Danger,
            (Ok(_), Some(last)) if last.ok => BadgeVariant::Success,
            (Ok(_), Some(_)) => BadgeVariant::Warning,
            (Ok(_), None) => BadgeVariant::Neutral,
        };

        let mut card = col()
            .key(format!("publish-target-row-{index}"))
            .px(10.0)
            .py(8.0)
            .gap(6.0)
            .radius(8.0)
            .fill(theme.raised)
            .border(1.0, theme.rule)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(title)
                            .font(theme.ui)
                            .color(theme.ink)
                            .truncate()
                            .shrink(),
                    )
                    .child(spacer())
                    .child(Badge::new(kind_label).variant(status_variant).build(&kit)),
            )
            .child(
                text(detail)
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );

        if let Some(url) = row_item.validated_url() {
            let open_url = url.to_owned();
            card = card.child(
                Button::new(url.to_owned())
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |_: &mut S, tx: &mut Tx| {
                        let _ = tx.open_url(&open_url);
                    })
                    .build(&kit)
                    .key(format!("publish-panel-url-{index}")),
            );
        }

        let offline = self
            .registry
            .get(&row_item.kind)
            .is_some_and(|t| t.capabilities().offline_preview);
        let usable = row_item.restored.as_ref().ok().map(|r| r.values.clone());
        let mut actions_row = row().gap(6.0).flex_wrap();
        if let Some(values) = usable.clone() {
            let kind = row_item.kind.clone();
            let a_pub = access.clone();
            actions_row = actions_row.child(
                Button::new(i18n::tr("publish_center.publish"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        a_pub(s).emit_open_target(kind.clone(), values.clone(), false);
                    })
                    .build(&kit)
                    .key(format!("publish-panel-publish-{index}")),
            );
        }
        if let Some(values) = usable.filter(|_| offline) {
            let kind = row_item.kind.clone();
            let a_prev = access.clone();
            actions_row = actions_row.child(
                Button::new(i18n::tr("publish_center.preview"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| {
                        a_prev(s).emit_open_target(kind.clone(), values.clone(), true);
                    })
                    .build(&kit)
                    .key(format!("publish-panel-preview-{index}")),
            );
        }
        let remove_row = row_item.clone();
        actions_row = actions_row.child(
            Button::new(i18n::tr("publish_center.remove"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S| access(s).request_remove(remove_row.clone()))
                .build(&kit)
                .key(format!("publish-panel-remove-{index}")),
        );
        card.child(actions_row)
    }
}

// ---------------------------------------------------------------------------
// Schema-Driven Dynamic Form (`SchemaFormState`)
// ---------------------------------------------------------------------------

enum FormFieldValue {
    Text(TextEdit),
    /// Held in memory only; persisted strictly to [`CredentialStore`], never [`ConfigValues`].
    Secret(TextEdit),
    Choice(&'static [Choice], usize),
    Flag(bool),
}

struct FormEntry {
    field: Field,
    value: FormFieldValue,
}

/// Dynamic form state built purely from a target's [`ConfigSchema`].
pub(crate) struct SchemaFormState {
    schema: ConfigSchema,
    entries: Vec<FormEntry>,
    show_advanced: bool,
}

impl SchemaFormState {
    /// Builds form controls for every field in `schema`, seeded from `values`
    /// (secret fields start empty and are never read from `ConfigValues`).
    #[must_use]
    pub(crate) fn new(schema: &ConfigSchema, values: &ConfigValues) -> Self {
        let entries = schema
            .fields
            .iter()
            .map(|field| {
                let value = match field.kind {
                    FieldKind::Text | FieldKind::Url => {
                        FormFieldValue::Text(TextEdit::new(values.text(field.key)))
                    }
                    FieldKind::Secret => FormFieldValue::Secret(TextEdit::default()),
                    FieldKind::Choice(choices) => {
                        let selected = choices
                            .iter()
                            .position(|c| c.value == values.text(field.key))
                            .unwrap_or(0);
                        FormFieldValue::Choice(choices, selected)
                    }
                    FieldKind::Flag => FormFieldValue::Flag(values.flag(field.key)),
                };
                FormEntry {
                    field: *field,
                    value,
                }
            })
            .collect();
        Self {
            schema: schema.clone(),
            entries,
            show_advanced: false,
        }
    }

    /// Collects non-secret settings as [`ConfigValues`]. Secrets are NEVER included.
    #[must_use]
    pub(crate) fn config_values(&self) -> ConfigValues {
        let mut values = ConfigValues::new();
        for entry in &self.entries {
            match &entry.value {
                FormFieldValue::Text(edit) => {
                    values.set_text(entry.field.key, edit.text.trim());
                }
                FormFieldValue::Secret(_) => {}
                FormFieldValue::Choice(choices, idx) => {
                    if let Some(choice) = choices.get(*idx) {
                        values.set_text(entry.field.key, choice.value);
                    }
                }
                FormFieldValue::Flag(flag) => values.set_flag(entry.field.key, *flag),
            }
        }
        values
    }

    /// Collects entered secrets as `(field_key, SecretString)` pairs for [`CredentialStore`].
    #[must_use]
    pub(crate) fn secret_entries(&self) -> Vec<(&'static str, SecretString)> {
        let mut out = Vec::new();
        for entry in &self.entries {
            if let FormFieldValue::Secret(edit) = &entry.value {
                let trimmed = edit.text.trim();
                if !trimmed.is_empty() {
                    out.push((entry.field.key, SecretString::from(trimmed.to_owned())));
                }
            }
        }
        out
    }

    /// Validates non-secret fields via [`ConfigSchema::validate`] and verifies required secrets
    /// are either typed or already present in `credentials`.
    pub(crate) fn validate(
        &self,
        target_kind: &str,
        credentials: &dyn pica_publish::CredentialStore,
    ) -> Result<ConfigValues, ConfigError> {
        let checked = self.schema.validate(&self.config_values())?;
        for entry in &self.entries {
            if entry.field.kind == FieldKind::Secret && entry.field.required {
                let typed = matches!(&entry.value, FormFieldValue::Secret(edit) if !edit.text.trim().is_empty());
                let stored = credentials
                    .get(target_kind, entry.field.key)
                    .ok()
                    .flatten()
                    .is_some();
                if !typed && !stored {
                    return Err(ConfigError::Missing {
                        key: entry.field.key.to_owned(),
                    });
                }
            }
        }
        Ok(checked)
    }

    /// Persists entered secrets strictly into `credentials` (never `.pica-publish/state.json`).
    pub(crate) fn persist_secrets(
        &self,
        target_kind: &str,
        credentials: &dyn pica_publish::CredentialStore,
    ) -> Result<(), pica_publish::CredentialError> {
        for (key, secret) in self.secret_entries() {
            credentials.set(target_kind, key, secret)?;
        }
        Ok(())
    }

    /// Clears all in-memory secret input buffers.
    pub(crate) fn clear_secrets(&mut self) {
        for entry in &mut self.entries {
            if let FormFieldValue::Secret(edit) = &mut entry.value {
                *edit = TextEdit::default();
            }
        }
    }

    /// Resets one-shot flags (such as "replace branch history").
    pub(crate) fn clear_one_shots(&mut self) {
        for entry in &mut self.entries {
            if entry.field.one_shot
                && let FormFieldValue::Flag(flag) = &mut entry.value
            {
                *flag = false;
            }
        }
    }

    #[must_use]
    pub(crate) fn has_advanced(&self) -> bool {
        self.entries.iter().any(|e| e.field.advanced)
    }

    pub(crate) fn toggle_advanced(&mut self) {
        self.show_advanced = !self.show_advanced;
    }

    pub(crate) fn set_choice(&mut self, key: &str, idx: usize) {
        for entry in &mut self.entries {
            if entry.field.key == key
                && let FormFieldValue::Choice(choices, selected) = &mut entry.value
                && idx < choices.len()
            {
                *selected = idx;
            }
        }
    }

    pub(crate) fn toggle_flag(&mut self, key: &str) {
        for entry in &mut self.entries {
            if entry.field.key == key
                && let FormFieldValue::Flag(flag) = &mut entry.value
            {
                *flag = !*flag;
            }
        }
    }

    pub(crate) fn set_text_value(&mut self, key: &str, text: &str) {
        for entry in &mut self.entries {
            if entry.field.key == key {
                match &mut entry.value {
                    FormFieldValue::Text(edit) | FormFieldValue::Secret(edit) => {
                        *edit = TextEdit::new(text);
                    }
                    _ => {}
                }
            }
        }
    }

    fn edit_mut(&mut self, key: &str) -> Option<&mut TextEdit> {
        self.entries.iter_mut().find_map(|entry| {
            if entry.field.key != key {
                return None;
            }
            match &mut entry.value {
                FormFieldValue::Text(edit) | FormFieldValue::Secret(edit) => Some(edit),
                _ => None,
            }
        })
    }
}

// ---------------------------------------------------------------------------
// 5-Step Schema-Driven Publish Wizard (`PublishWizardState`)
// ---------------------------------------------------------------------------

/// How the wizard should open.
#[derive(Clone, Debug, Default)]
pub(crate) struct WizardLaunch {
    pub kind: Option<String>,
    pub values: Option<ConfigValues>,
    pub preview_now: bool,
}

/// The 5 logical steps of [`PublishWizardState`].
pub(crate) enum WizardStep {
    /// Step 1: pick a target (`GIT_REMOTE_KIND` or guided handoff to `GITHUB_PAGES_KIND`).
    SelectTarget,
    /// Step 2: schema-driven form (`Text`, `Url`, `Secret`, `Choice`, `Flag`).
    ConfigureForm,
    /// Step 3: offline preview (pages/assets/hidden/unmatched/issues + "Manage…" visibility).
    OfflinePreview(Box<Preview>),
    /// Step 4: read-only plan showing destination & remote diff summary before writing.
    ReviewPlan {
        plan: Arc<PublishPlan>,
        confirm_replace: bool,
    },
    /// Step 5: confirmed publish finished with receipt & live URL.
    Completed(Box<Receipt>),
}

struct SharedProgress {
    step: Mutex<Option<Step>>,
    started: Instant,
    waker: Option<Waker>,
}

impl SharedProgress {
    fn new(waker: Option<Waker>) -> Arc<Self> {
        Arc::new(Self {
            step: Mutex::new(None),
            started: Instant::now(),
            waker,
        })
    }

    fn snapshot(&self) -> (String, Option<f32>) {
        let elapsed = self.started.elapsed().as_secs();
        let (base, frac) = lock_or_recover(&self.step)
            .map(format_step_progress)
            .unwrap_or_else(|| (String::new(), None));
        if elapsed >= 2 {
            let elapsed_str = i18n::text(
                "publish_progress.elapsed",
                &[arg("seconds", &elapsed.to_string())],
                &format!("{elapsed}s elapsed"),
            );
            let detail = if base.is_empty() {
                elapsed_str
            } else {
                format!("{base} · {elapsed_str}")
            };
            (detail, frac)
        } else {
            (base, frac)
        }
    }
}

impl ProgressSink for SharedProgress {
    fn report(&self, step: Step) {
        *lock_or_recover(&self.step) = Some(step);
        wake(&self.waker);
    }
}

struct PendingWork {
    run_id: u64,
    label_key: &'static str,
    cancel: Cancellation,
    progress: Arc<SharedProgress>,
}

#[allow(clippy::enum_variant_names)]
enum WizardEvent {
    PreviewFinished {
        run_id: u64,
        notice: Option<PublishError>,
        result: Result<Box<Preview>, PublishError>,
    },
    PlanFinished {
        run_id: u64,
        result: Result<Box<PublishPlan>, PublishError>,
    },
    PublishFinished {
        run_id: u64,
        kind: String,
        result: Result<Box<Receipt>, PublishError>,
    },
}

/// 5-step schema-driven Publish Wizard state with busy close-guard & cancellation.
pub(crate) struct PublishWizardState {
    service: Option<PublishService>,
    open: bool,
    kind: Option<String>,
    form: Option<SchemaFormState>,
    step: WizardStep,
    remembered: bool,
    run_id: u64,
    pending: Option<PendingWork>,
    error: Option<PublishError>,
    disclosed: [usize; 4],
    fallback_edit: TextEdit,
    auth_copy_btn: CopyButtonState,
    url_copy_btn: CopyButtonState,
    events_tx: mpsc::Sender<WizardEvent>,
    events_rx: mpsc::Receiver<WizardEvent>,
    waker: Option<Waker>,
    actions: Vec<PublishHostAction>,
    notices: Vec<PublishNotice>,
}

impl Default for PublishWizardState {
    fn default() -> Self {
        Self::new()
    }
}

impl PublishWizardState {
    /// Creates a closed wizard state.
    #[must_use]
    pub(crate) fn new() -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        Self {
            service: None,
            open: false,
            kind: None,
            form: None,
            step: WizardStep::SelectTarget,
            remembered: false,
            run_id: 0,
            pending: None,
            error: None,
            disclosed: [0; 4],
            fallback_edit: TextEdit::default(),
            auth_copy_btn: CopyButtonState::new(),
            url_copy_btn: CopyButtonState::new(),
            events_tx,
            events_rx,
            waker: None,
            actions: Vec::new(),
            notices: Vec::new(),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// True while preview, plan, or publish is running on a background thread.
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Busy close-guard: returns `false` while background work is in flight.
    #[must_use]
    pub(crate) fn can_close(&self) -> bool {
        !self.is_busy()
    }

    #[must_use]
    pub(crate) fn step(&self) -> &WizardStep {
        &self.step
    }

    #[must_use]
    pub(crate) fn form(&self) -> Option<&SchemaFormState> {
        self.form.as_ref()
    }

    #[must_use]
    pub(crate) fn form_mut(&mut self) -> Option<&mut SchemaFormState> {
        self.form.as_mut()
    }

    #[must_use]
    pub(crate) fn error(&self) -> Option<&PublishError> {
        self.error.as_ref()
    }

    pub(crate) fn take_actions(&mut self) -> Vec<PublishHostAction> {
        std::mem::take(&mut self.actions)
    }

    pub(crate) fn take_notices(&mut self) -> Vec<PublishNotice> {
        std::mem::take(&mut self.notices)
    }

    /// Opens the wizard against `service` using `launch`.
    /// Guided targets (`GITHUB_PAGES_KIND`) immediately hand off via [`PublishHostAction::LaunchGitHubDocsSite`].
    pub(crate) fn open(&mut self, service: PublishService, launch: WizardLaunch) {
        self.cancel_work();
        self.set_step(WizardStep::SelectTarget);
        self.service = Some(service);
        self.kind = None;
        self.form = None;
        self.error = None;
        self.remembered = launch.values.is_some();
        self.disclosed = [0; 4];
        self.open = true;

        if let Some(kind) = launch.kind {
            self.choose_target(&kind, launch.values);
            if self.open && launch.preview_now && self.kind.is_some() && self.error.is_none() {
                self.start_preview(None);
            }
        }
    }

    /// Attempts to close the wizard; blocked while [`Self::is_busy`] is true (busy close-guard).
    pub(crate) fn request_close(&mut self) -> bool {
        if !self.can_close() {
            return false;
        }
        self.force_close();
        true
    }

    /// Cancels any active operation and closes the wizard (used by Cancel button or plugin teardown).
    pub(crate) fn cancel_and_close(&mut self) {
        self.cancel_work();
        self.force_close();
    }

    fn force_close(&mut self) {
        if let Some(form) = self.form.as_mut() {
            form.clear_secrets();
        }
        self.open = false;
        self.error = None;
        self.disclosed = [0; 4];
        self.set_step(WizardStep::SelectTarget);
    }

    /// Cancels in-flight preview/plan/publish work without closing the wizard.
    pub(crate) fn cancel_work(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.cancel();
            self.run_id = self.run_id.saturating_add(1);
        }
    }

    /// Step 1 -> Step 2 (or guided flow handoff for `GITHUB_PAGES_KIND`).
    pub(crate) fn choose_target(&mut self, kind: &str, stored: Option<ConfigValues>) {
        let Some(service) = self.service.as_ref() else {
            return;
        };
        let Some(target) = service.registry().get(kind).cloned() else {
            self.error = Some(PublishError::UnknownTarget(kind.to_owned()));
            return;
        };
        if target.capabilities().guided_flow {
            self.force_close();
            if kind == GITHUB_PAGES_KIND {
                self.actions.push(PublishHostAction::LaunchGitHubDocsSite);
            }
            return;
        }
        self.error = None;
        let values = match stored.map(|s| service.registry().restore(kind, &s)) {
            Some(Ok(restored)) => restored.values,
            Some(Err(err)) => {
                self.remembered = false;
                self.error = Some(err);
                target.defaults(service.context())
            }
            None => target.defaults(service.context()),
        };
        self.form = Some(SchemaFormState::new(&target.schema(), &values));
        self.kind = Some(kind.to_owned());
        self.disclosed = [0; 4];
        self.set_step(WizardStep::ConfigureForm);
    }

    /// Step 2 -> Step 3: validates schema + secrets, then runs offline preview off-thread.
    pub(crate) fn start_preview(&mut self, notice: Option<PublishError>) {
        let (Some(service), Some(kind)) = (self.service.clone(), self.kind.clone()) else {
            return;
        };
        let values = match self.prepare_form_submission(&service, &kind) {
            Ok(values) => values,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        let (run_id, cancel, progress) = self.begin_pending("site_publish.reading");
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("publish-wizard-preview".to_owned(), move || {
            let result = service
                .preview(&kind, &values, &cancel, progress.as_ref())
                .map(Box::new);
            let _ = tx.send(WizardEvent::PreviewFinished {
                run_id,
                notice,
                result,
            });
            wake(&waker);
        });
    }

    /// Step 3 (or Step 2 without offline preview) -> Step 4: read-only remote plan.
    pub(crate) fn start_plan(&mut self) {
        let (Some(service), Some(kind)) = (self.service.clone(), self.kind.clone()) else {
            return;
        };
        let values = match &self.step {
            WizardStep::OfflinePreview(preview) => preview.values.clone(),
            _ => match self.prepare_form_submission(&service, &kind) {
                Ok(values) => values,
                Err(err) => {
                    self.error = Some(err);
                    return;
                }
            },
        };
        let (run_id, cancel, progress) = self.begin_pending("site_publish.comparing");
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("publish-wizard-plan".to_owned(), move || {
            let result = service
                .plan(&kind, &values, &cancel, progress.as_ref())
                .map(Box::new);
            let _ = tx.send(WizardEvent::PlanFinished { run_id, result });
            wake(&waker);
        });
    }

    /// Step 4 -> Step 5: confirms replacement if needed, then runs `PublishService::publish`.
    pub(crate) fn confirm_publish(&mut self) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let plan = match &mut self.step {
            WizardStep::ReviewPlan {
                plan,
                confirm_replace,
            } => {
                if plan.changes.is_empty() {
                    return;
                }
                if plan.replaces_history && !*confirm_replace {
                    *confirm_replace = true;
                    return;
                }
                Arc::clone(plan)
            }
            _ => return,
        };
        let kind = plan.kind.to_owned();
        let (run_id, cancel, progress) = self.begin_pending("site_publish.pushing");
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("publish-wizard-publish".to_owned(), move || {
            let result = service
                .publish(&plan, &cancel, progress.as_ref())
                .map(Box::new);
            let _ = tx.send(WizardEvent::PublishFinished {
                run_id,
                kind,
                result,
            });
            wake(&waker);
        });
    }

    fn prepare_form_submission(
        &self,
        service: &PublishService,
        kind: &str,
    ) -> Result<ConfigValues, PublishError> {
        let Some(form) = self.form.as_ref() else {
            return Ok(ConfigValues::new());
        };
        let values = form.validate(kind, service.context().credentials.as_ref())?;
        form.persist_secrets(kind, service.context().credentials.as_ref())
            .map_err(|err| PublishError::Temporary(std::io::Error::other(err)))?;
        Ok(values)
    }

    fn begin_pending(
        &mut self,
        label_key: &'static str,
    ) -> (u64, Cancellation, Arc<SharedProgress>) {
        self.cancel_work();
        self.error = None;
        self.run_id = self.run_id.saturating_add(1);
        let run_id = self.run_id;
        let cancel = Cancellation::new();
        let progress = SharedProgress::new(self.waker.clone());
        self.pending = Some(PendingWork {
            run_id,
            label_key,
            cancel: cancel.clone(),
            progress: Arc::clone(&progress),
        });
        (run_id, cancel, progress)
    }

    fn set_step(&mut self, next: WizardStep) {
        let prev = std::mem::replace(&mut self.step, next);
        if matches!(prev, WizardStep::ReviewPlan { .. }) {
            let _ = spawn("publish-plan-cleanup".to_owned(), move || drop(prev));
        }
    }

    fn offline_preview_supported(&self) -> bool {
        let (Some(service), Some(kind)) = (&self.service, self.kind.as_deref()) else {
            return false;
        };
        service
            .registry()
            .get(kind)
            .is_some_and(|t| t.capabilities().offline_preview)
    }

    fn auth_command(&self) -> Option<String> {
        if self.error.as_ref()?.kind() != FailureKind::NeedsAuthentication {
            return None;
        }
        let values = match &self.step {
            WizardStep::ReviewPlan { plan, .. } => &plan.values,
            WizardStep::OfflinePreview(preview) => &preview.values,
            _ => return None,
        };
        let target = self
            .service
            .as_ref()?
            .registry()
            .get(self.kind.as_deref()?)?;
        target.sign_in_command(values)
    }

    fn field_edit_mut(&mut self, key: &'static str) -> &mut TextEdit {
        if let Some(form) = self.form.as_mut()
            && let Some(edit) = form.edit_mut(key)
        {
            return edit;
        }
        &mut self.fallback_edit
    }

    /// Polls background wizard outcomes and transient copy/progress timers.
    pub(crate) fn poll(&mut self, now: f64, tx: Option<&mut Tx>) -> bool {
        let mut changed = false;
        if self.auth_copy_btn.poll(now) {
            changed = true;
        }
        if self.url_copy_btn.poll(now) {
            changed = true;
        }
        while let Ok(event) = self.events_rx.try_recv() {
            self.apply_event(event);
            changed = true;
        }
        if self.pending.is_some()
            && let Some(tx) = tx
        {
            tx.wake_after(Duration::from_secs(1));
        }
        changed
    }

    fn apply_event(&mut self, event: WizardEvent) {
        let event_run_id = match &event {
            WizardEvent::PreviewFinished { run_id, .. }
            | WizardEvent::PlanFinished { run_id, .. }
            | WizardEvent::PublishFinished { run_id, .. } => *run_id,
        };
        if self
            .pending
            .as_ref()
            .is_none_or(|p| p.run_id != event_run_id)
        {
            return;
        }
        self.pending = None;
        match event {
            WizardEvent::PreviewFinished { notice, result, .. } => match result {
                Ok(preview) => {
                    self.disclosed = [0; 4];
                    self.set_step(WizardStep::OfflinePreview(preview));
                    self.error = notice;
                }
                Err(PublishError::Cancelled) => {}
                Err(err) => self.error = Some(err),
            },
            WizardEvent::PlanFinished { result, .. } => match result {
                Ok(plan) => {
                    self.disclosed = [0; 4];
                    self.error = None;
                    self.set_step(WizardStep::ReviewPlan {
                        plan: Arc::from(plan),
                        confirm_replace: false,
                    });
                }
                Err(PublishError::Cancelled) => {}
                Err(err) => self.handle_step_error(err),
            },
            WizardEvent::PublishFinished { kind, result, .. } => match result {
                Ok(receipt) => {
                    self.error = None;
                    if let Some(form) = self.form.as_mut() {
                        form.clear_one_shots();
                        form.clear_secrets();
                    }
                    let valid_url = receipt.url.clone().filter(|u| is_site_link(u));
                    let msg = if receipt.outcome == Outcome::NothingToPublish {
                        i18n::tr("site_publish.up_to_date")
                    } else if receipt.notes.contains(&ReceiptNote::NotRemembered) {
                        i18n::tr("site_publish.save_failed")
                    } else {
                        valid_url
                            .clone()
                            .unwrap_or_else(|| i18n::tr("tasks.succeeded"))
                    };
                    self.notices.push(PublishNotice {
                        kind: if receipt.notes.contains(&ReceiptNote::NotRemembered) {
                            PublishNoticeKind::Warning
                        } else {
                            PublishNoticeKind::Success
                        },
                        message: msg,
                        open_url: valid_url.clone(),
                    });
                    self.actions.push(PublishHostAction::TargetPublished {
                        kind,
                        url: valid_url,
                    });
                    self.set_step(WizardStep::Completed(receipt));
                }
                Err(PublishError::Cancelled) => {}
                Err(err) => self.handle_step_error(err),
            },
        }
    }

    fn handle_step_error(&mut self, error: PublishError) {
        match error.kind() {
            FailureKind::NeedsPreview if self.offline_preview_supported() => {
                self.set_step(WizardStep::ConfigureForm);
                self.start_preview(Some(error));
            }
            FailureKind::Rejected => {
                if let Some(form) = self.form.as_mut() {
                    form.clear_one_shots();
                }
                self.set_step(WizardStep::ConfigureForm);
                self.error = Some(error);
            }
            _ => self.error = Some(error),
        }
    }

    // -----------------------------------------------------------------------
    // Desktop UI rendering
    // -----------------------------------------------------------------------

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
                .build(&kit),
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
                    .build(kit),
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
                            "Guided repository setup & GitHub Pages deployment"
                        } else {
                            "Push generated static site to any Git remote branch"
                        };
                        let a_choice = access.clone();
                        list = list.child(
                            row()
                                .key(format!("publish-target-choice-{idx}"))
                                .role("button")
                                .label(title.clone())
                                .focusable(true)
                                .w_full()
                                .px(14.0)
                                .py(12.0)
                                .gap(12.0)
                                .items_center()
                                .justify_between()
                                .radius(8.0)
                                .fill(theme.paper)
                                .border(1.0, theme.rule)
                                .hover(theme.hover)
                                .cursor(rune::Cursor::Pointer)
                                .on_press(move |s: &mut S| a_choice(s).choose_target(kind, None))
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(2.0)
                                        .child(
                                            text(title)
                                                .font(rune::TextStyle::new(13.5, 560.0).lh(19.0))
                                                .color(theme.ink),
                                        )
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
                        text(i18n::text(
                            "site_publish.local_counts",
                            &[
                                arg("pages", &preview.pages.to_string()),
                                arg("assets", &preview.assets.to_string()),
                            ],
                            "Local website preview",
                        ))
                        .font(theme.ui)
                        .color(theme.ink),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(i18n::text(
                                    "site_visibility.not_published",
                                    &[arg("count", &hidden_count.to_string())],
                                    "Hidden pages",
                                ))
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
                    let label = i18n::text(
                        "site_publish.warnings",
                        &[arg("count", &preview.notices.len().to_string())],
                        "Preview notices",
                    );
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
                    let label = i18n::text(key, &[arg("count", &paths.len().to_string())], "");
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
                if receipt.notes.contains(&ReceiptNote::NotRemembered) {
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
                                    .on_press_tx(move |_: &mut S, tx: &mut Tx| {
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
                        TextInput::new(edit)
                            .label(label)
                            .width(None)
                            .on_edit(move |s: &mut S| a_field(s).field_edit_mut(key))
                            .build(&kit),
                    ),
                FormFieldValue::Secret(edit) => col()
                    .gap(4.0)
                    .child(text(label.clone()).font(theme.ui).color(theme.ink))
                    .child(
                        TextInput::new(edit)
                            .label(label)
                            .secure()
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
            Button::new(i18n::text(toggle_key, &[arg("group", &label)], &label))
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Condvar;
    use std::thread;

    use pica_export::{BundledEnvironment, ExportEnvironment};
    use pica_git::GitConfig;
    use pica_publish::{
        Capabilities, Changes, CredentialStore, GIT_REMOTE_KIND, Initial, MemoryCredentials,
        PlanHandle, PublishContext, PublishTarget, Run, ThemeSupport,
    };
    use rune::{App, AppSpec, Env};
    use secrecy::ExposeSecret;

    use super::*;

    type PublishGate = Arc<(Mutex<bool>, Condvar)>;

    const SECRET_TARGET_KIND: &str = "secret-test-target";
    const TEST_CHOICES: &[Choice] = &[
        Choice {
            value: "light",
            label: "site_publish.light",
        },
        Choice {
            value: "dark",
            label: "site_publish.dark",
        },
    ];

    struct SecretTestTarget {
        replaces_history: bool,
        gate: Option<PublishGate>,
    }

    impl SecretTestTarget {
        fn new() -> Self {
            Self {
                replaces_history: false,
                gate: None,
            }
        }
    }

    impl PublishTarget for SecretTestTarget {
        fn kind(&self) -> &'static str {
            SECRET_TARGET_KIND
        }
        fn name(&self) -> &'static str {
            "publish_center.target_git_remote"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                whole_site: true,
                single_note: false,
                can_update: true,
                uploads_media: true,
                themes: ThemeSupport::Local,
                offline_preview: true,
                guided_flow: false,
            }
        }
        fn schema(&self) -> ConfigSchema {
            ConfigSchema {
                fields: vec![
                    Field::text("title", "site_publish.site_title")
                        .required()
                        .initial(Initial::Text("我的文档")),
                    Field::text("url", "site_publish.url").kind(FieldKind::Url),
                    Field::text("api_token", "site_publish.remote")
                        .kind(FieldKind::Secret)
                        .required(),
                    Field::text("theme", "site_publish.theme")
                        .kind(FieldKind::Choice(TEST_CHOICES))
                        .initial(Initial::Text("light")),
                    Field::text("replace", "site_publish.replace")
                        .kind(FieldKind::Flag)
                        .one_shot()
                        .advanced()
                        .initial(Initial::Flag(false)),
                ],
            }
        }
        fn describe(&self, values: &ConfigValues) -> String {
            format!("secret:{}", values.text("title"))
        }
        fn preview(&self, run: &Run<'_>, values: &ConfigValues) -> Result<Preview, PublishError> {
            run.progress.report(Step::CollectPages);
            Ok(Preview {
                values: values.clone(),
                pages: 4,
                assets: 2,
                notices: vec![
                    Notice::Hidden("private/秘密.md".to_owned()),
                    Notice::Unmatched("typo.md".to_owned()),
                ],
            })
        }
        fn plan(&self, run: &Run<'_>, values: &ConfigValues) -> Result<PublishPlan, PublishError> {
            run.progress.report(Step::CompareBranch);
            Ok(PublishPlan {
                values: values.clone(),
                destination: vec![Line::Text("https://docs.example.com/笔记/".to_owned())],
                changes: Changes {
                    added: vec!["index.html".to_owned()],
                    modified: vec!["notes.html".to_owned()],
                    removed: Vec::new(),
                },
                replaces_history: self.replaces_history || values.flag("replace"),
                kind: SECRET_TARGET_KIND,
                handle: PlanHandle::new(()),
            })
        }
        fn publish(&self, run: &Run<'_>, plan: &PublishPlan) -> Result<Receipt, PublishError> {
            run.progress.report(Step::Upload);
            if let Some(gate) = &self.gate {
                let (lock, cv) = &**gate;
                let mut released = lock_or_recover(lock);
                while !*released {
                    if run.cancel.is_cancelled() {
                        return Err(PublishError::Cancelled);
                    }
                    let (next, _) = cv
                        .wait_timeout(released, Duration::from_millis(10))
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    released = next;
                }
            }
            if run.cancel.is_cancelled() {
                return Err(PublishError::Cancelled);
            }
            assert!(
                plan.values.get("api_token").is_none(),
                "secret must never be present in ConfigValues"
            );
            let token = run
                .context
                .credentials
                .get(SECRET_TARGET_KIND, "api_token")
                .unwrap();
            assert!(
                token.is_some(),
                "secret must be readable from CredentialStore"
            );
            Ok(Receipt {
                outcome: Outcome::Published,
                url: Some("https://docs.example.com/笔记/".to_owned()),
                detail: Some("commit abc123".to_owned()),
                items: Vec::new(),
                notes: Vec::new(),
            })
        }
    }

    fn wait_wizard(wizard: &mut PublishWizardState, pred: impl Fn(&PublishWizardState) -> bool) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            let _ = wizard.poll(0.0, None);
            if pred(wizard) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for PublishWizardState condition");
    }

    fn test_service(
        root: &std::path::Path,
        extra: Option<Arc<dyn PublishTarget>>,
    ) -> (PublishService, Arc<MemoryCredentials>) {
        let mut registry = Registry::builtin();
        if let Some(target) = extra {
            registry.register(target).unwrap();
        }
        let creds = Arc::new(MemoryCredentials::new());
        let service = PublishService::new(
            Arc::new(registry),
            PublishContext {
                root: root.to_path_buf(),
                config: WorkspaceConfig::default(),
                environment: Arc::new(BundledEnvironment::installed())
                    as Arc<dyn ExportEnvironment>,
                git: GitConfig::system(),
                credentials: Arc::clone(&creds) as Arc<dyn CredentialStore>,
            },
        );
        (service, creds)
    }

    #[test]
    fn relative_age_covers_seconds_minutes_hours_and_days() {
        let now = 1_700_000_000;
        let just_now = age_text_at(now - 10, now);
        let mins = age_text_at(now - 5 * 60, now);
        let hours = age_text_at(now - 3 * 3600, now);
        let days = age_text_at(now - 2 * 86_400, now);
        assert!(!just_now.is_empty());
        assert!(mins.contains('5'), "{mins}");
        assert!(hours.contains('3'), "{hours}");
        assert!(days.contains('2'), "{days}");
    }

    #[test]
    fn sidebar_strictly_restores_targets_and_rejects_forged_names_and_flags() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path(), WorkspaceConfig::default());
        store
            .update(|state| {
                let mut vals = ConfigValues::new();
                vals.set_text("remote", "https://github.com/octo/site.git");
                vals.set_text("branch", "gh-pages");
                vals.set_flag("force", true); // forged one-shot flag
                let id = state.upsert(GIT_REMOTE_KIND, "FORGED FAKE NAME", &vals);
                state.record_result(
                    &id,
                    LastResult {
                        at: 1_700_000_000,
                        ok: true,
                        url: Some("javascript:alert(1)".to_owned()),
                        message: "ok".to_owned(),
                    },
                    &[],
                );
                // Invalid stored target (bad theme choice).
                let mut bad = ConfigValues::new();
                bad.set_text("remote", "https://github.com/octo/bad.git");
                bad.set_text("theme", "neon");
                let _ = state.upsert(GIT_REMOTE_KIND, "Looks fine", &bad);
            })
            .unwrap();

        let mut sidebar = PublishSidebarState::new(
            temp.path().to_path_buf(),
            WorkspaceConfig::default(),
            Arc::new(Registry::builtin()),
        );
        // Lazy: nothing loaded while hidden.
        assert!(sidebar.targets().is_none());

        sidebar.refresh_sync();
        let rows = sidebar.targets().expect("rows loaded");
        assert_eq!(rows.len(), 2);

        // Row 0: title comes from Registry::restore (describe), NOT "FORGED FAKE NAME".
        assert_ne!(rows[0].title(), Some("FORGED FAKE NAME"));
        assert_eq!(
            rows[0].title(),
            Some("https://github.com/octo/site.git:gh-pages")
        );
        // One-shot force flag was reset.
        assert!(!rows[0].restored.as_ref().unwrap().values.flag("force"));
        // Unsafe URL was stripped.
        assert_eq!(rows[0].validated_url(), None);

        // Row 1: invalid schema choice rejected.
        assert!(rows[1].restored.is_err());
        assert_eq!(rows[1].title(), None);

        // Removing a target updates state.json.
        let id = rows[1].id.clone();
        sidebar.remove(id);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            let _ = sidebar.poll();
            if sidebar.targets().is_some_and(|r| r.len() == 1) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sidebar.targets().unwrap().len(), 1);
    }

    #[test]
    fn guided_github_pages_target_emits_handoff_action_from_step_one() {
        let temp = tempfile::tempdir().unwrap();
        let (service, _) = test_service(temp.path(), None);
        let mut wizard = PublishWizardState::new();
        wizard.open(service, WizardLaunch::default());
        assert!(matches!(wizard.step(), WizardStep::SelectTarget));

        wizard.choose_target(GITHUB_PAGES_KIND, None);
        assert!(!wizard.is_open());
        assert_eq!(
            wizard.take_actions(),
            vec![PublishHostAction::LaunchGitHubDocsSite]
        );
    }

    #[test]
    fn schema_form_validates_all_field_kinds_keeps_secrets_only_in_credentials_and_runs_5_steps() {
        let temp = tempfile::tempdir().unwrap();
        let (service, creds) = test_service(temp.path(), Some(Arc::new(SecretTestTarget::new())));
        let mut wizard = PublishWizardState::new();
        wizard.open(service, WizardLaunch::default());

        // Step 1 -> Step 2
        wizard.choose_target(SECRET_TARGET_KIND, None);
        assert!(matches!(wizard.step(), WizardStep::ConfigureForm));

        // Missing required secret fails validation before preview.
        wizard.start_preview(None);
        assert!(matches!(
            wizard.error(),
            Some(PublishError::Config(ConfigError::Missing { key })) if key == "api_token"
        ));

        // Invalid URL rejected by schema.
        wizard
            .form_mut()
            .unwrap()
            .set_text_value("api_token", "tok_super_secret_123");
        wizard
            .form_mut()
            .unwrap()
            .set_text_value("url", "ftp://bad.invalid");
        wizard.start_preview(None);
        assert!(matches!(
            wizard.error(),
            Some(PublishError::Config(ConfigError::InvalidUrl { .. }))
        ));

        // Fix URL, toggle choice & flag, advance Step 2 -> Step 3 (Preview).
        {
            let form = wizard.form_mut().unwrap();
            form.set_text_value("url", "https://docs.example.com");
            form.set_choice("theme", 1); // dark
            form.toggle_advanced();
            form.toggle_flag("replace"); // one-shot replace history
        }
        wizard.start_preview(None);
        wait_wizard(&mut wizard, |w| {
            matches!(w.step(), WizardStep::OfflinePreview(_))
        });

        // Secret stored ONLY in MemoryCredentials, NEVER in ConfigValues or state.json!
        assert_eq!(
            creds
                .get(SECRET_TARGET_KIND, "api_token")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "tok_super_secret_123"
        );
        assert!(
            wizard
                .form()
                .unwrap()
                .config_values()
                .get("api_token")
                .is_none()
        );

        // Step 3 -> Step 4 (Read-only Plan).
        wizard.start_plan();
        wait_wizard(&mut wizard, |w| {
            matches!(
                w.step(),
                WizardStep::ReviewPlan {
                    confirm_replace: false,
                    ..
                }
            )
        });

        // Two-step replace confirmation guard: first click flips confirm_replace without publishing.
        wizard.confirm_publish();
        assert!(matches!(
            wizard.step(),
            WizardStep::ReviewPlan {
                confirm_replace: true,
                ..
            }
        ));
        assert!(!wizard.is_busy());

        // Second click runs Step 5 (Confirmed Publish) & persists state.json without the secret.
        wizard.confirm_publish();
        wait_wizard(&mut wizard, |w| {
            matches!(w.step(), WizardStep::Completed(_))
        });
        assert!(wizard.take_actions().iter().any(|a| matches!(
            a,
            PublishHostAction::TargetPublished { kind, .. } if kind == SECRET_TARGET_KIND
        )));

        // Verify state.json contains NO secret string and NO one-shot flag!
        let state_file = temp.path().join(".pica-publish/state.json");
        let raw = std::fs::read_to_string(&state_file).unwrap();
        assert!(
            !raw.contains("tok_super_secret_123"),
            "secret leaked to state.json!"
        );
        assert!(
            !raw.contains("api_token"),
            "secret key leaked to state.json!"
        );
    }

    #[test]
    fn busy_close_guard_blocks_dismissal_and_cancellation_stops_publish() {
        let temp = tempfile::tempdir().unwrap();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let target = SecretTestTarget {
            replaces_history: false,
            gate: Some(Arc::clone(&gate)),
        };
        let (service, _) = test_service(temp.path(), Some(Arc::new(target)));
        let mut wizard = PublishWizardState::new();
        wizard.open(service, WizardLaunch::default());
        wizard.choose_target(SECRET_TARGET_KIND, None);
        wizard
            .form_mut()
            .unwrap()
            .set_text_value("api_token", "secret");
        wizard.start_plan();
        wait_wizard(&mut wizard, |w| {
            matches!(w.step(), WizardStep::ReviewPlan { .. })
        });

        wizard.confirm_publish();
        assert!(wizard.is_busy());
        assert!(!wizard.can_close());
        assert!(
            !wizard.request_close(),
            "busy close-guard must block Escape/X close"
        );
        assert!(wizard.is_open());

        // Explicit cancel stops work and closes.
        wizard.cancel_and_close();
        assert!(!wizard.is_open());
        assert!(!wizard.is_busy());
    }

    #[test]
    fn headless_rune_runtime_renders_sidebar_and_wizard() {
        struct Harness {
            sidebar: PublishSidebarState,
            wizard: PublishWizardState,
        }
        let temp = tempfile::tempdir().unwrap();
        let (service, _) = test_service(temp.path(), Some(Arc::new(SecretTestTarget::new())));
        let mut sidebar = PublishSidebarState::new(
            temp.path().to_path_buf(),
            WorkspaceConfig::default(),
            Arc::new(Registry::builtin()),
        );
        sidebar.refresh_sync();
        let mut wizard = PublishWizardState::new();
        wizard.open(service, WizardLaunch::default());
        wizard.choose_target(SECRET_TARGET_KIND, None);

        let mut runtime = App::new(AppSpec::new(
            "publish-panel-smoke",
            (960.0, 640.0),
            || unreachable!(),
            |state: &Harness, _cx| {
                let theme = WorkbenchTheme::new(false);
                let mut overlays = Vec::new();
                let side = state
                    .sidebar
                    .view(theme, &mut overlays, |s: &mut Harness| &mut s.sidebar);
                state
                    .wizard
                    .overlay_view(theme, &mut overlays, |s: &mut Harness| &mut s.wizard);
                let mut root = col().w_full().h_full().child(side);
                for overlay in overlays {
                    root = root.child(overlay);
                }
                root
            },
        ))
        .init(move || Harness { sidebar, wizard })
        .args(Vec::<String>::new())
        .headless_runtime((960.0, 640.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        assert!(runtime.state.wizard.is_open());
    }
}
