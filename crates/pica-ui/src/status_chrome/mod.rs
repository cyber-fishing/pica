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
/// Telegram-style double check glyph signifying a cleanly saved document.
pub(crate) static ICON_DOUBLE_CHECK: Icon = Icon {
    name: "pica-double-check",
    view: 16.0,
    body: r#"<path d="M1.6 8.6L4.9 11.9L11.2 4.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M6.4 10.4L7.9 11.9L14.4 4.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Compact icon-only save status rendered in Telegram style (no explanatory text):
/// double check when saved, blue/accent dot when unsaved, single check while saving.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SaveIndicatorKind {
    Saved,
    Unsaved,
    Saving,
    Failed,
    Conflict,
}

/// Renders a quiet, zero-text Telegram-style save status glyph with localized
/// tooltip and accessibility label.
#[must_use]
pub(crate) fn save_glyph_view(key: String, kind: SaveIndicatorKind, theme: WorkbenchTheme) -> El {
    let tip = match kind {
        SaveIndicatorKind::Saved => tr("save_state.saved"),
        SaveIndicatorKind::Unsaved => tr("shell.unsaved_changes"),
        SaveIndicatorKind::Saving => tr("save_state.saving"),
        SaveIndicatorKind::Failed => tr("save_state.failed"),
        SaveIndicatorKind::Conflict => tr("save_state.conflict"),
    };
    let visual = match kind {
        SaveIndicatorKind::Saved => icon(&ICON_DOUBLE_CHECK, 14.0)
            .color(theme.saved.alpha(0.86))
            .a11y_hidden(),
        SaveIndicatorKind::Unsaved => el()
            .size(6.0, 6.0)
            .radius(3.0)
            .fill(theme.accent)
            .a11y_hidden(),
        SaveIndicatorKind::Saving => icon(&glyphs::CHECK, 13.0)
            .color(theme.muted.alpha(0.78))
            .a11y_hidden(),
        SaveIndicatorKind::Failed => icon(&glyphs::CIRCLE_X, 13.0)
            .color(theme.error)
            .a11y_hidden(),
        SaveIndicatorKind::Conflict => icon(&glyphs::WARNING, 13.0)
            .color(theme.warning)
            .a11y_hidden(),
    };
    row()
        .key(key)
        .role("status")
        .label(tip.clone())
        .help(tip)
        .size(18.0, 18.0)
        .center()
        .shrink_by(0.0)
        .child(visual)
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

/// Renders the unified bottom-right region:
/// 1. Live progress cards for currently active long-running tasks (hidden whenever
///    the Task Center tab is visible to maintain Single Source of Truth), and
/// 2. Actionable Warning / Error alerts from [`ToastHost`].
pub(crate) fn bottom_right_status_stack_view<S: 'static>(
    toasts: &ToastHost,
    tasks: &TaskCenterHost,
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
    for alert_el in
        toasts.build_bottom_right_alert_cards(theme, &kit, now, toast_lens, on_result_action)
    {
        region = region.toast(alert_el);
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
