//! Rune-native Status Bar, Task Center, Notification Center, and Toast Stack.
//!
//! All lifecycle state is backed by Pica's framework-free workbench primitives
//! (`pica_workbench::tasks::Registry`, `pica_workbench::NoticeCollection`,
//! `pica_workbench::line_column`) and rendered with Rune's native components
//! (`rune_kit::{Toast, ToastRegion, ToastStack, Spinner, Progress, Badge, Button,
//! IconButton}`, `El::anchored_fit`, and `crate::theme::frosted_surface`).

mod notifications;
mod status_bar;
mod task_center;
mod task_center_view;
mod toasts;

use std::path::PathBuf;

use rune::{El, Icon, Spring, SpringPair, Transition, Tx, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, ToastRegion, glyphs,
};

use crate::i18n::{tr, tr_fmt};
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::ui_kit::button_base;

#[allow(unused_imports)]
pub(crate) use notifications::{NotificationCenterHost, notification_center_popover_view};
#[allow(unused_imports)]
pub(crate) use status_bar::{
    ActiveTargetStatus, FeishuSyncBadge, PdfStatusInfo, PdfZoomDisplay, StatusAction,
    StatusBarProps, format_badge_count, is_compact_status_bar, status_bar_view,
};
#[allow(unused_imports)]
pub(crate) use task_center::{
    TaskCenterHost, TaskEntry, TaskProgress, TaskRegistry, task_actor_label,
};
#[allow(unused_imports)]
pub(crate) use task_center_view::task_center_view;
#[allow(unused_imports)]
pub(crate) use toasts::{ToastHost, ToastItem, ToastPlacement, ToastSeverity};

/// Element key of the bottom status bar container.
pub(crate) const STATUS_BAR_KEY: &str = "status-bar";
/// Element key of the Workspace Problems status badge button.
pub(crate) const STATUS_PROBLEMS_KEY: &str = "status-problems";
/// Element key of the Agent Review status badge button.
pub(crate) const STATUS_REVIEW_KEY: &str = "status-review";
/// Element key of the Agent/MCP Read-Only Safety Lock toggle button.
pub(crate) const STATUS_AGENT_LOCK_KEY: &str = "status-agent-readonly";
/// Element key of the Feishu sync badge button.
pub(crate) const STATUS_FEISHU_KEY: &str = "status-feishu";
/// Element key of the editor cursor position readout.
pub(crate) const STATUS_POSITION_KEY: &str = "status-position";
/// Element key of the clickable live document word count chip.
pub(crate) const STATUS_WORD_COUNT_KEY: &str = "status-word-count";
/// Element key of the clickable PDF page button.
pub(crate) const STATUS_PDF_KEY: &str = "status-pdf";
/// Element key of the clickable PDF zoom-cycle button.
pub(crate) const STATUS_PDF_ZOOM_KEY: &str = "status-pdf-zoom";
/// Element key of the standalone media kind label.
pub(crate) const STATUS_MEDIA_KEY: &str = "status-media";
/// Element key of the Notification Center summary trigger in the collapsed workspace.
pub(crate) const STATUS_NOTICE_KEY: &str = "status-notice";
/// Element key of the Task Center trigger button (and popover anchor).
pub(crate) const STATUS_TASKS_KEY: &str = "status-tasks";
/// Element key of the Task Center attention indicator dot.
pub(crate) const STATUS_TASKS_ATTENTION_KEY: &str = "status-tasks-attention";
/// Element key of the Task Center page.
pub(crate) const TASK_PAGE_KEY: &str = "task-center-page";
/// Element key of the floating Notification Center popover dialog.
pub(crate) const NOTICE_POPOVER_KEY: &str = "notice-center-popover";

/// Window width threshold below which status bar badges collapse to compact form.
pub(crate) const STATUS_COMPACT_WIDTH: f32 = 720.0;
/// Fixed logical height of the bottom status bar.
pub(crate) const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Maximum displayed numeric count before switching to `"99+"`.
pub(crate) const BADGE_COUNT_CAP: usize = 99;
/// Default auto-dismiss duration for instant top-center informational/success toasts (seconds).
pub(crate) const DEFAULT_TOAST_SECS: f64 = 3.0;
/// Auto-dismiss duration for toasts carrying a clickable primary action (seconds).
pub(crate) const ACTION_TOAST_SECS: f64 = 5.5;
/// Auto-dismiss duration for bottom-right error alert toasts (seconds).
pub(crate) const ERROR_TOAST_SECS: f64 = 8.0;
/// Element key of the single-slot screen top-center micro-toast pill.
pub(crate) const TOP_CENTER_TOAST_KEY: &str = "toast-top-center";

pub(super) static ICON_BOT: Icon = Icon {
    name: "pica-bot",
    view: 16.0,
    body: r#"<rect x="2.5" y="4.5" width="11" height="8" rx="2" stroke="currentColor"/><path d="M8 2V4.5M5.75 8.5H6.25M9.75 8.5H10.25" stroke="currentColor" stroke-linecap="round"/>"#,
};
pub(super) static ICON_INBOX: Icon = Icon {
    name: "pica-inbox",
    view: 16.0,
    body: r#"<path d="M2.5 9.5L4 3.5H12L13.5 9.5V12.5H2.5V9.5Z" stroke="currentColor" stroke-linejoin="round"/><path d="M2.5 9.5H5.5L6.5 11H9.5L10.5 9.5H13.5" stroke="currentColor" stroke-linejoin="round"/>"#,
};
pub(super) static ICON_REFRESH: Icon = Icon {
    name: "pica-refresh",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 1 1 11.4 4.35M13 2.5V5.5H10" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) static ICON_EXTERNAL_LINK: Icon = Icon {
    name: "pica-external-link",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5M11.5 9V12.5H3.5V4.5H7" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) static ICON_PENCIL: Icon = Icon {
    name: "pica-pencil",
    view: 16.0,
    body: r#"<path d="M11 2.5L13.5 5L5.5 13H3V10.5L11 2.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};
pub(super) static ICON_CLOUD_SYNC: Icon = Icon {
    name: "pica-cloud-sync",
    view: 16.0,
    body: r#"<path d="M4.2 12.2H11.6A2.6 2.6 0 0 0 11.9 7.05A3.9 3.9 0 0 0 4.4 6.1A2.9 2.9 0 0 0 4.2 12.2Z" stroke="currentColor" stroke-linejoin="round"/><path d="M6.4 9.6L8 8L9.6 9.6M8 8V11.2" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
/// Crisp bold checkmark rendered in white inside the green circular Saved badge.
static ICON_BADGE_CHECK: Icon = Icon {
    name: "pica-save-badge-check",
    view: 16.0,
    body: r#"<path d="M3.2 8.4L6.6 11.7L12.8 4.6" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
/// Matching sync-arrow glyph rendered in white inside the circular Saving badge.
static ICON_BADGE_SAVING: Icon = Icon {
    name: "pica-save-badge-saving",
    view: 16.0,
    body: r#"<path d="M12.4 7.8A4.4 4.4 0 1 1 11.1 4.7M12.4 3.2V5.8H9.8" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
/// Matching exclamation glyph rendered in white inside Failed / Conflict badges.
static ICON_BADGE_ALERT: Icon = Icon {
    name: "pica-save-badge-alert",
    view: 16.0,
    body: r#"<path d="M8 4.2V8.9" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" fill="none"/><circle cx="8" cy="11.8" r="1.15" fill="currentColor"/>"#,
};

/// Coarse display bucket for elapsed time since the active document last saved,
/// hashed directly into the status-bar region signature so updates fire once
/// per minute instead of every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SavedElapsedBucket {
    JustNow,
    Minutes(u32),
    Hours(u32),
}

impl SavedElapsedBucket {
    /// Classifies elapsed seconds since last save into a display bucket.
    #[must_use]
    pub(crate) fn from_elapsed(elapsed_secs: f64) -> Self {
        let secs = elapsed_secs.max(0.0);
        if secs < 60.0 {
            Self::JustNow
        } else if secs < 3600.0 {
            Self::Minutes((secs / 60.0).floor() as u32)
        } else {
            Self::Hours((secs / 3600.0).floor().min(999.0) as u32)
        }
    }

    /// Seconds from the original save timestamp until the next bucket boundary.
    #[must_use]
    pub(crate) fn next_boundary_secs(elapsed_secs: f64) -> f64 {
        let secs = elapsed_secs.max(0.0);
        if secs < 60.0 {
            60.0
        } else if secs < 3600.0 {
            ((secs / 60.0).floor() + 1.0) * 60.0
        } else {
            ((secs / 3600.0).floor() + 1.0) * 3600.0
        }
    }

    #[must_use]
    pub(crate) fn label(self, compact: bool) -> String {
        match (self, compact) {
            (Self::JustNow, false) => tr("save_state.saved_just_now"),
            (Self::JustNow, true) => tr("save_state.saved_just_now_short"),
            (Self::Minutes(count), false) => tr_fmt!("save_state.saved_mins_ago", count => count),
            (Self::Minutes(count), true) => {
                tr_fmt!("save_state.saved_mins_ago_short", count => count)
            }
            (Self::Hours(count), false) => tr_fmt!("save_state.saved_hours_ago", count => count),
            (Self::Hours(count), true) => {
                tr_fmt!("save_state.saved_hours_ago_short", count => count)
            }
        }
    }
}

/// Document save lifecycle state displayed prominently in the bottom status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SaveIndicatorKind {
    Saved,
    Unsaved,
    Saving,
    Failed,
    Conflict,
}

/// Renders the unified 14×14 circular badge: green circle + white check when
/// saved, accent circle + white sync glyph while saving, warm amber dot when
/// unsaved, and red/amber alert circle on failure or conflict.
#[must_use]
pub(crate) fn save_status_circle(kind: SaveIndicatorKind, theme: WorkbenchTheme) -> El {
    let green = if theme.dark {
        rune::oklch(0.60, 0.14, 148.0)
    } else {
        rune::oklch(0.54, 0.15, 148.0)
    };
    let (bg, inner) = match kind {
        SaveIndicatorKind::Saved => (
            green,
            icon(&ICON_BADGE_CHECK, 9.5)
                .color(rune::Color::WHITE)
                .a11y_hidden(),
        ),
        SaveIndicatorKind::Saving => (
            theme.accent,
            icon(&ICON_BADGE_SAVING, 9.5)
                .color(rune::Color::WHITE)
                .a11y_hidden(),
        ),
        SaveIndicatorKind::Unsaved => (
            theme.warning,
            el().size(4.5, 4.5)
                .radius(2.25)
                .fill(rune::Color::WHITE)
                .a11y_hidden(),
        ),
        SaveIndicatorKind::Failed => (
            theme.error,
            icon(&ICON_BADGE_ALERT, 9.5)
                .color(rune::Color::WHITE)
                .a11y_hidden(),
        ),
        SaveIndicatorKind::Conflict => (
            theme.warning,
            icon(&ICON_BADGE_ALERT, 9.5)
                .color(rune::Color::WHITE)
                .a11y_hidden(),
        ),
    };
    row()
        .size(14.0, 14.0)
        .radius(7.0)
        .fill(bg)
        .center()
        .shrink_by(0.0)
        .child(inner)
}

/// Renders the bottom status-bar save indicator combining the circular badge
/// with a concise live state / last-saved elapsed-time readout.
#[must_use]
pub(crate) fn save_status_view<S: 'static>(
    key: String,
    kind: SaveIndicatorKind,
    elapsed: Option<SavedElapsedBucket>,
    compact: bool,
    theme: WorkbenchTheme,
    on_save: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    let label = match kind {
        SaveIndicatorKind::Saved => {
            elapsed.map_or_else(|| tr("save_state.saved"), |b| b.label(compact))
        }
        SaveIndicatorKind::Saving => tr("save_state.saving"),
        SaveIndicatorKind::Unsaved => tr("shell.unsaved_changes"),
        SaveIndicatorKind::Failed => tr("save_state.failed"),
        SaveIndicatorKind::Conflict => tr("save_state.conflict"),
    };
    let tip = match kind {
        SaveIndicatorKind::Saved => {
            elapsed.map_or_else(|| tr("save_state.saved"), |b| b.label(false))
        }
        SaveIndicatorKind::Unsaved => tr("save_state.save_now_tip"),
        SaveIndicatorKind::Saving => tr("save_state.saving"),
        SaveIndicatorKind::Failed => tr("save_state.retry_save"),
        SaveIndicatorKind::Conflict => tr("save_state.conflict"),
    };
    let text_color = match kind {
        SaveIndicatorKind::Saved => theme.muted,
        SaveIndicatorKind::Saving => theme.accent,
        SaveIndicatorKind::Unsaved | SaveIndicatorKind::Conflict => theme.warning,
        SaveIndicatorKind::Failed => theme.error,
    };
    let badge = save_status_circle(kind, theme);
    let label_el = text(label.clone())
        .font(if matches!(kind, SaveIndicatorKind::Saved) {
            theme.caption
        } else {
            theme.caption_strong
        })
        .color(text_color)
        .single_line()
        .shrink_by(0.0);

    if let Some(cb) = on_save
        && matches!(
            kind,
            SaveIndicatorKind::Unsaved | SaveIndicatorKind::Failed | SaveIndicatorKind::Conflict
        )
    {
        button_base(key, label, theme)
            .help(tip)
            .preserve_focus_on_press(true)
            .h(20.0)
            .px(5.0)
            .gap(5.0)
            .items_center()
            .radius(4.0)
            .shrink_by(0.0)
            .on_press(cb)
            .child(badge)
            .child(label_el.a11y_hidden())
    } else {
        row()
            .key(key)
            .role("status")
            .label(label)
            .help(tip)
            .h(20.0)
            .px(3.0)
            .gap(5.0)
            .items_center()
            .shrink_by(0.0)
            .child(badge)
            .child(label_el)
    }
}

/// Action attached to a completed task row or terminal toast notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResultAction {
    /// Reveal a local file or directory in the OS file manager via [`Tx::reveal_path`].
    RevealPath(PathBuf),
    /// Open a safe external URL (`http:`, `https:`, `mailto:`) via [`Tx::open_url`].
    OpenUrl(String),
    /// Open a workspace-relative document path in the workbench.
    OpenDocument(String),
    /// Open the Agent Review Center to inspect pending external Agent edits.
    OpenReview,
    /// Review a new release in Settings without downloading anything.
    OpenUpdates,
}

impl ResultAction {
    /// Default localized label for this action.
    #[must_use]
    pub(crate) fn label(&self) -> String {
        match self {
            Self::RevealPath(_) => tr("export.reveal"),
            Self::OpenUrl(_) => tr("github.docs_open_site"),
            Self::OpenDocument(_) => tr("status.notice_open_document"),
            Self::OpenReview => tr("status.review_short"),
            Self::OpenUpdates => tr("settings.update_review"),
        }
    }

    /// Vector glyph displayed beside this action's button label.
    #[must_use]
    pub(crate) fn icon(&self) -> &'static Icon {
        match self {
            Self::RevealPath(_) => &glyphs::FOLDER,
            Self::OpenUrl(_) => &ICON_EXTERNAL_LINK,
            Self::OpenDocument(_) => &glyphs::FILE_TEXT,
            Self::OpenReview => &ICON_BOT,
            Self::OpenUpdates => &glyphs::INFO,
        }
    }

    /// Whether invoking this action from the Task Center should close its tab.
    #[must_use]
    pub(crate) const fn closes_task_center(&self) -> bool {
        !matches!(self, Self::RevealPath(_))
    }

    /// Executes platform-level actions directly on [`Tx`].
    ///
    /// Returns `Ok(true)` when handled on `tx` (`RevealPath` or `OpenUrl`),
    /// `Ok(false)` for workbench-routed actions (`OpenDocument`, `OpenReview`),
    /// or `Err` when the path or URL is rejected.
    pub(crate) fn execute_platform(&self, tx: &mut Tx) -> Result<bool, String> {
        match self {
            Self::RevealPath(path) => tx
                .reveal_path(path)
                .map(|()| true)
                .map_err(|e| e.to_string()),
            Self::OpenUrl(url) => {
                let trimmed = url.trim();
                if !pica_markdown::is_safe_url(trimmed, false) {
                    return Err(format!("refused unsafe external URL: {trimmed}"));
                }
                tx.open_url(trimmed)
                    .map(|()| true)
                    .map_err(|e| e.to_string())
            }
            Self::OpenDocument(_) | Self::OpenReview | Self::OpenUpdates => Ok(false),
        }
    }
}

/// Clickable follow-up action attached to a completed task or toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskActionPayload {
    /// Optional custom button label; falls back to [`ResultAction::label`] when `None`.
    pub label: Option<String>,
    /// Underlying action invoked on press.
    pub action: ResultAction,
}

impl TaskActionPayload {
    /// Creates an action payload using the default localized label for `action`.
    #[must_use]
    pub(crate) fn new(action: ResultAction) -> Self {
        Self {
            label: None,
            action,
        }
    }

    /// Convenience payload for `"Reveal in file manager"`.
    #[must_use]
    pub(crate) fn reveal(path: PathBuf) -> Self {
        Self::new(ResultAction::RevealPath(path))
    }

    /// Convenience payload for opening a safe external URL.
    #[must_use]
    pub(crate) fn open_url(url: impl Into<String>) -> Self {
        Self::new(ResultAction::OpenUrl(url.into()))
    }

    /// Convenience payload for opening a workspace document.
    #[must_use]
    pub(crate) fn open_document(path: impl Into<String>) -> Self {
        Self::new(ResultAction::OpenDocument(path.into()))
    }

    /// Convenience payload for opening the Agent Review Center.
    #[must_use]
    pub(crate) fn open_review() -> Self {
        Self::new(ResultAction::OpenReview)
    }

    /// Effective button label shown to the user.
    #[must_use]
    pub(crate) fn display_label(&self) -> String {
        self.label.clone().unwrap_or_else(|| self.action.label())
    }
}

/// Key for the residual synchronous status notice card inside the bottom-right `ToastRegion`.
pub(crate) const STATUS_NOTICE_TOAST_KEY: &str = "toast-status-notice";
/// Key for the dismiss button on the residual status notice card.
pub(crate) const STATUS_NOTICE_DISMISS_KEY: &str = "toast-status-dismiss";

/// Synchronous residual window status / notice displayed inside the unified
/// bottom-right `ToastRegion` when no higher-priority bottom-right alert is active.
pub(crate) struct StatusNoticeOverlay<S: 'static> {
    pub text: String,
    pub is_error: bool,
    pub on_dismiss: Box<dyn Fn(&mut S)>,
}

/// Renders the unified bottom-right region:
/// 1. Live progress cards for currently active long-running tasks (hidden whenever
///    the Task Center tab is visible to maintain Single Source of Truth),
/// 2. Actionable Warning / Error alerts from [`ToastHost`], and
/// 3. Any residual synchronous window notice when no active bottom-right toast occupies the stack.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bottom_right_status_stack_view<S: 'static>(
    toasts: &ToastHost,
    tasks: &TaskCenterHost,
    status_notice: Option<StatusNoticeOverlay<S>>,
    theme: WorkbenchTheme,
    now: f64,
    toast_lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
    on_result_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    on_status_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let mut region = ToastRegion::new()
        .pin(None, None, Some(16.0), Some(STATUS_BAR_HEIGHT + 12.0))
        .gap(7.0);

    // 1. Active long-running tasks with live progress bars (only while Task Center is closed).
    if !tasks.is_open() {
        let active_long: Vec<&TaskEntry> = tasks
            .active()
            .iter()
            .filter(|t| t.kind.is_long_running())
            .collect();
        const MAX_LIVE_CARDS: usize = 2;
        for task in active_long.iter().take(MAX_LIVE_CARDS) {
            region = region.toast(task_center_view::live_task_progress_card_view(
                task,
                theme,
                on_status_action.clone(),
            ));
        }
        if active_long.len() > MAX_LIVE_CARDS {
            let extra = active_long.len() - MAX_LIVE_CARDS;
            let open_cb = on_status_action;
            let more_label = tr_fmt!("tasks.running_background_more", count => extra);
            let chip = frosted_surface(
                button_base("live-task-more", more_label.clone(), theme)
                    .px(10.0)
                    .py(5.0)
                    .gap(6.0)
                    .items_center()
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        open_cb(s, StatusAction::ToggleTaskCenter, tx);
                    })
                    .child(el().size(6.0, 6.0).radius(3.0).fill(theme.accent))
                    .child(text(more_label).font(theme.caption).color(theme.muted)),
                theme,
                8.0,
            );
            region = region.toast(chip);
        }
    }

    // 2. Bottom-right Warning / Error alerts.
    let alert_cards =
        toasts.build_bottom_right_alert_cards(theme, &kit, now, toast_lens, on_result_action);
    let has_alerts = !alert_cards.is_empty();
    for alert_el in alert_cards {
        region = region.toast(alert_el);
    }

    // 3. Residual synchronous window notice rendered as a unified Toast card.
    if !has_alerts && let Some(notice) = status_notice {
        let on_dismiss = notice.on_dismiss;
        let tone = if notice.is_error {
            theme.error
        } else {
            theme.info
        };
        let role = if notice.is_error { "alert" } else { "status" };
        let lead = if notice.is_error {
            &glyphs::WARNING
        } else {
            &glyphs::INFO
        };
        let card = kit
            .elevate(
                row()
                    .w(316.0)
                    .max_w(316.0)
                    .min_w(0.0)
                    .px(10.0)
                    .py(9.0)
                    .gap(9.0)
                    .items_start()
                    .radius(8.0)
                    .fill(kit.c.layer_01)
                    .child(
                        el().size(16.0, 18.0)
                            .shrink_by(0.0)
                            .center()
                            .a11y_hidden()
                            .child(icon(lead, 14.5).color(tone)),
                    )
                    .child(
                        text(notice.text.clone())
                            .font(theme.detail)
                            .color(if notice.is_error {
                                theme.error
                            } else {
                                kit.c.text_base
                            })
                            .wrap_anywhere()
                            .max_lines(2)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(
                        IconButton::new(&glyphs::CLOSE)
                            .variant(IconButtonVariant::GhostMuted)
                            .control_size(ControlSize::Small)
                            .label(tr("components.close"))
                            .help(tr("components.close"))
                            .on_press(move |s: &mut S| on_dismiss(s))
                            .build(&kit)
                            .key(STATUS_NOTICE_DISMISS_KEY)
                            .shrink_by(0.0),
                    ),
                &kit.elevation.floating,
            )
            .key(STATUS_NOTICE_TOAST_KEY)
            .role(role)
            .label(notice.text);
        region = region.toast(card);
    }

    region.build(&kit)
}

pub(super) fn small_ghost_button(label: impl Into<String>) -> Button {
    Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
}

pub(super) fn small_icon_button(glyph: &'static Icon, label: String) -> IconButton {
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(label.clone())
        .help(label)
}

pub(super) fn popover_transition() -> Transition {
    Transition::scale(0.97)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH))
}

#[cfg(test)]
use {
    pica_buffer::{BufferOffset, Rope},
    pica_media::MediaKind,
    pica_settings::PluginSettings,
    pica_workbench::plugins::ids::{AGENT_REVIEW, FEISHU, MARKDOWN_CHECKS},
    pica_workbench::tasks::{Completion, Phase, Scope, TaskKind},
    pica_workbench::{NoticeDraft, NoticeKind, NoticeSeverity},
    pica_workspace::DocumentId,
    rune::col,
    task_center::import_percent,
};

#[cfg(test)]
#[path = "../status_chrome_tests.rs"]
mod tests;
