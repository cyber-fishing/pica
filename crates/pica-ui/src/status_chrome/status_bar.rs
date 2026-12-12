//! Bottom status bar types, actions, badge helpers, and bar view assembly.

use pica_buffer::{BufferOffset, Rope};
use pica_media::MediaKind;
use pica_settings::PluginSettings;
use pica_workbench::plugins::ids::{AGENT_REVIEW, FEISHU, MARKDOWN_CHECKS};
use pica_workbench::tasks::TaskId;
use pica_workbench::{LineColumn, NoticeSeverity, line_column};
use pica_workspace::DocumentId;
use rune::{El, Icon, Tx, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, ControlSize, IconButton, IconButtonVariant, Kit, Spinner, glyphs, scrim_tx,
};

use super::notifications::{
    NotificationCenterHost, notice_severity_style, notification_center_popover_view,
};
use super::task_center::{TaskCenterHost, task_activity_summary};
use super::task_center_view::task_center_popover_view;
use super::{
    BADGE_COUNT_CAP, ICON_BOT, ICON_INBOX, ICON_PENCIL, ICON_REFRESH, ResultAction,
    STATUS_AGENT_LOCK_KEY, STATUS_BAR_HEIGHT, STATUS_BAR_KEY, STATUS_COMPACT_WIDTH,
    STATUS_FEISHU_KEY, STATUS_MEDIA_KEY, STATUS_NOTICE_KEY, STATUS_PDF_KEY, STATUS_PDF_ZOOM_KEY,
    STATUS_POSITION_KEY, STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY, STATUS_TASKS_ATTENTION_KEY,
    STATUS_TASKS_KEY, STATUS_WORD_COUNT_KEY, small_ghost_button, small_icon_button,
};
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;

/// Feishu sync status badge displayed for linked notes (`feishu` plugin).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeishuSyncBadge {
    /// Local note matches base and no remote change is known.
    Synced,
    /// Local edits differ from base.
    LocalChanges,
    /// Last check found newer remote changes.
    RemoteUpdated,
    /// Both local and remote sides changed.
    Conflict,
}

/// PDF zoom label shown in the status bar's clickable page/zoom readout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PdfZoomDisplay {
    /// Fit page width to viewport.
    FitWidth,
    /// Fit whole page inside viewport.
    FitPage,
    /// Explicit zoom percentage (e.g. `125` → `"125%"`).
    Percent(u16),
}

/// Read-only PDF status shown when a PDF tab is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PdfStatusInfo {
    /// 1-based active page index.
    pub page: usize,
    /// Total number of pages.
    pub page_count: usize,
    /// Current zoom display mode or percentage.
    pub zoom: PdfZoomDisplay,
}

impl PdfStatusInfo {
    /// Localized page label (e.g. `"Page 2 / 10"`).
    #[must_use]
    pub(crate) fn page_label(&self) -> String {
        tr_fmt!("pdf.page_status", page => self.page, count => self.page_count)
    }

    /// Localized zoom label (e.g. `"Fit width"` or `"125%"`).
    #[must_use]
    pub(crate) fn zoom_label(&self) -> String {
        match self.zoom {
            PdfZoomDisplay::FitWidth => tr("pdf.zoom_fit_width"),
            PdfZoomDisplay::FitPage => tr("pdf.zoom_fit_page"),
            PdfZoomDisplay::Percent(percent) => tr_fmt!("pdf.zoom_percent", percent => percent),
        }
    }
}

/// Active tab indicator rendered on the right half of the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveTargetStatus {
    /// Editable text or Markdown document with 1-based cursor coordinates.
    Editor {
        /// 1-based scalar line and column via [`pica_workbench::line_column`].
        position: LineColumn,
        /// Live cached word/character/reading-time count for the active document.
        word_count: Option<crate::usage_stats::ActiveDocWordCount>,
    },
    /// Read-only PDF tab (`pdf_reader` plugin).
    Pdf(PdfStatusInfo),
    /// Read-only image, audio, or video tab (`media_preview` plugin).
    Media(MediaKind),
}

impl ActiveTargetStatus {
    /// Computes an editor status directly from `rope` and `caret` using [`line_column`].
    #[must_use]
    pub(crate) fn from_editor_rope(rope: &Rope, caret: BufferOffset) -> Self {
        Self::Editor {
            position: line_column(rope, caret),
            word_count: None,
        }
    }

    /// Attaches live document word count statistics to an editor status readout.
    #[must_use]
    pub(crate) fn with_word_count(mut self, wc: crate::usage_stats::ActiveDocWordCount) -> Self {
        if let Self::Editor { word_count, .. } = &mut self {
            *word_count = Some(wc);
        }
        self
    }
}

/// Read-only snapshot rendered by [`status_bar_view`].
#[derive(Clone, Debug)]
pub(crate) struct StatusBarProps {
    /// Window width in logical points (`< 720.0` enables compact badge layout).
    pub viewport_width: f32,
    /// Active official plugin settings (`markdown_checks`, `agent_review`, `feishu`).
    pub plugins: PluginSettings,
    /// Workspace diagnostic count (`markdown_checks`).
    pub problem_count: usize,
    /// Pending Agent Review proposal count (`agent_review`).
    pub review_pending_count: usize,
    /// Whether the Agent/MCP Read-Only Safety Lock is currently engaged.
    pub agent_read_only: bool,
    /// Feishu sync status for the active linked note (`feishu`).
    pub feishu_status: Option<FeishuSyncBadge>,
    /// Active target readout (editor cursor/projection, PDF page/zoom, or Media kind).
    pub target: Option<ActiveTargetStatus>,
}

impl Default for StatusBarProps {
    fn default() -> Self {
        Self {
            viewport_width: 1200.0,
            plugins: PluginSettings::new(),
            problem_count: 0,
            review_pending_count: 0,
            agent_read_only: false,
            feishu_status: None,
            target: None,
        }
    }
}

/// User interactions emitted by the status bar and its floating popovers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StatusAction {
    /// Toggle left sidebar visibility (`Mod+Shift+B`).
    ToggleSidebar,
    /// Open or focus the Workspace Problems page.
    ShowProblems,
    /// Open or focus the Agent Review Center page.
    ShowReview,
    /// Toggle the persistent Agent/MCP Read-Only Safety Lock.
    ToggleAgentReadOnly,
    /// Open Settings directly to the Usage & Workspace Statistics section.
    OpenStatistics,
    /// Trigger Feishu sync for the active linked note.
    SyncFeishu,
    /// Open the PDF Go-to-Page dialog.
    OpenPdfGoToPage,
    /// Cycle the active PDF viewer's zoom preset (`FitWidth → 100% → 125% → 150% → FitPage`).
    CyclePdfZoom,
    /// Toggle the floating Notification Center popover (`Mod+Shift+N`).
    ToggleNotificationCenter,
    /// Close the floating Notification Center popover.
    CloseNotificationCenter,
    /// Open the document linked to a notice entry.
    OpenNoticeDocument(DocumentId),
    /// Dismiss one notice entry by its generation.
    DismissNotice(u64),
    /// Clear all notice entries.
    ClearAllNotices,
    /// Toggle the floating Task Center popover.
    ToggleTaskCenter,
    /// Close the floating Task Center popover.
    CloseTaskCenter,
    /// Request cancellation of an active task.
    CancelTask(TaskId),
    /// Dismiss one completed task from the Task Center.
    DismissTask(TaskId),
    /// Clear all completed tasks from the Task Center.
    ClearCompletedTasks,
    /// Expand or collapse error/warning details for a task row.
    ToggleTaskDetails(TaskId),
    /// Execute a completed task's or toast's [`ResultAction`].
    RunResultAction(ResultAction),
}

/// Formats a badge count with the `99+` upper cap.
#[must_use]
pub(crate) fn format_badge_count(count: usize) -> String {
    if count > BADGE_COUNT_CAP {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

/// Whether `viewport_width` falls into the compact `< 720px` status bar layout.
#[must_use]
pub(crate) fn is_compact_status_bar(viewport_width: f32) -> bool {
    viewport_width < STATUS_COMPACT_WIDTH
}

/// Renders the bottom status bar and appends any open frosted popovers
/// (anchored above the bar via [`El::anchored_fit`]) to `overlays`.
pub(crate) fn status_bar_view<S: 'static>(
    props: &StatusBarProps,
    tasks: &TaskCenterHost,
    notices: &NotificationCenterHost,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let compact = is_compact_status_bar(props.viewport_width);

    // Single Source of Truth status bar: sidebar toggle lives in the titlebar,
    // document path lives in the location bar, and dirty state lives on the tab.
    let mut bar = row()
        .key(STATUS_BAR_KEY)
        .role("status")
        .w_full()
        .h(STATUS_BAR_HEIGHT)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .fill(theme.canvas)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.45));

    if props.plugins.enabled(FEISHU)
        && let Some(feishu_state) = props.feishu_status
    {
        bar = bar.child(feishu_badge_button(
            feishu_state,
            compact,
            &kit,
            on_action.clone(),
        ));
    }

    bar = bar.child(notice_summary_slot(notices, theme, &kit, on_action.clone()));

    if let Some(target) = props.target {
        bar = append_target_controls(bar, target, compact, theme, &kit, on_action.clone());
    }

    if props.plugins.enabled(MARKDOWN_CHECKS) {
        let summary = count_summary(
            &tr("status.workspace_problems"),
            props.problem_count,
            "status.workspace_problems_count",
        );
        let cb = on_action.clone();
        bar = bar.child(status_badge_button(
            STATUS_PROBLEMS_KEY,
            &glyphs::CIRCLE_X,
            tr("panels.problems"),
            summary,
            props.problem_count,
            BadgeVariant::Danger,
            compact,
            &kit,
            move |s: &mut S, tx| cb(s, StatusAction::ShowProblems, tx),
        ));
    }

    if props.plugins.enabled(AGENT_REVIEW) {
        let summary = count_summary(
            &tr("status.agent_review"),
            props.review_pending_count,
            "workbench.pending",
        );
        let cb = on_action.clone();
        bar = bar.child(status_badge_button(
            STATUS_REVIEW_KEY,
            &ICON_BOT,
            tr("status.review_short"),
            summary,
            props.review_pending_count,
            BadgeVariant::Accent,
            compact,
            &kit,
            move |s: &mut S, tx| cb(s, StatusAction::ShowReview, tx),
        ));
    }

    bar = bar.child(agent_read_only_button(
        props.agent_read_only,
        compact,
        &kit,
        on_action.clone(),
    ));

    bar = bar.child(task_center_trigger(tasks, theme, &kit, on_action.clone()));

    if notices.is_open() {
        let close_cb = on_action.clone();
        overlays.push(
            scrim_tx("notice-center-scrim", move |s: &mut S, tx| {
                close_cb(s, StatusAction::CloseNotificationCenter, tx);
            })
            .anchored_backdrop(STATUS_NOTICE_KEY),
        );
        overlays.push(notification_center_popover_view(
            notices,
            STATUS_NOTICE_KEY,
            theme,
            on_action.clone(),
        ));
    }

    if tasks.is_open() {
        let close_cb = on_action.clone();
        overlays.push(
            scrim_tx("task-center-scrim", move |s: &mut S, tx| {
                close_cb(s, StatusAction::CloseTaskCenter, tx);
            })
            .anchored_backdrop(STATUS_TASKS_KEY),
        );
        overlays.push(task_center_popover_view(
            tasks,
            STATUS_TASKS_KEY,
            theme,
            on_action,
        ));
    }

    bar
}

fn feishu_badge_button<S: 'static>(
    state: FeishuSyncBadge,
    compact: bool,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let (key, badge_icon, variant) = match state {
        FeishuSyncBadge::Synced => (
            "feishu_sync.state_synced",
            &glyphs::CHECK,
            BadgeVariant::Success,
        ),
        FeishuSyncBadge::LocalChanges => (
            "feishu_sync.state_local",
            &ICON_PENCIL,
            BadgeVariant::Warning,
        ),
        FeishuSyncBadge::RemoteUpdated => (
            "feishu_sync.state_remote",
            &ICON_REFRESH,
            BadgeVariant::Accent,
        ),
        FeishuSyncBadge::Conflict => (
            "feishu_sync.state_conflict",
            &glyphs::WARNING,
            BadgeVariant::Danger,
        ),
    };
    let label = tr(key);
    let tip = format!("{} · {label}", tr("feishu_sync.sync_title"));
    if compact {
        IconButton::new(badge_icon)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label(label)
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| on_action(s, StatusAction::SyncFeishu, tx))
            .build(kit)
            .key(STATUS_FEISHU_KEY)
    } else {
        let badge = Badge::new(label.clone())
            .variant(variant)
            .icon(badge_icon)
            .build(kit);
        small_ghost_button(label)
            .label_with(move |_, _| badge)
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| on_action(s, StatusAction::SyncFeishu, tx))
            .build(kit)
            .key(STATUS_FEISHU_KEY)
    }
}

fn notice_summary_slot<S: 'static>(
    notices: &NotificationCenterHost,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let Some(notice) = notices.prominent() else {
        return el().key(STATUS_NOTICE_KEY).grow(1.0).min_w(0.0);
    };
    let (sev_icon, tone) = notice_severity_style(notice.severity(), theme);
    let summary = notice.summary().to_owned();
    let count = notices.len();
    let tip = format!("{summary} ({})", tr("menu.view_notifications"));
    let count_badge = (count > 1).then(|| {
        Badge::new(format_badge_count(count))
            .variant(match notice.severity() {
                NoticeSeverity::Error => BadgeVariant::Danger,
                NoticeSeverity::Warning => BadgeVariant::Warning,
                NoticeSeverity::Info => BadgeVariant::Subtle,
            })
            .mono()
            .build(kit)
    });
    let label_text = summary.clone();
    row().grow(1.0).min_w(0.0).items_center().child(
        small_ghost_button(summary)
            .expanded(notices.is_open())
            .leading(icon(sev_icon, 13.0).color(tone))
            .label_with(move |font, ink| {
                let mut inner = row().items_center().gap(6.0).min_w(0.0).shrink().child(
                    text(label_text)
                        .font(font)
                        .color(if tone == theme.error { tone } else { ink })
                        .truncate()
                        .shrink(),
                );
                if let Some(badge) = count_badge {
                    inner = inner.child(badge);
                }
                inner
            })
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleNotificationCenter, tx)
            })
            .build(kit)
            .key(STATUS_NOTICE_KEY)
            .max_w(420.0),
    )
}

fn append_target_controls<S: 'static>(
    mut bar: El,
    target: ActiveTargetStatus,
    compact: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    match target {
        ActiveTargetStatus::Editor {
            position,
            word_count,
        } => {
            if let Some(wc) = word_count {
                bar = bar.child(crate::usage_stats::status_word_count_chip(
                    STATUS_WORD_COUNT_KEY,
                    wc,
                    compact,
                    theme,
                    move |s: &mut S, tx| on_action(s, StatusAction::OpenStatistics, tx),
                ));
            }
            let pos_label =
                tr_fmt!("status.position", line => position.line, column => position.column);
            bar = bar.child(
                text(pos_label)
                    .key(STATUS_POSITION_KEY)
                    .font(theme.caption)
                    .color(theme.muted.alpha(0.82))
                    .shrink_by(0.0),
            );
        }
        ActiveTargetStatus::Pdf(pdf) => {
            let shared = std::rc::Rc::new(on_action);
            let on_goto = std::rc::Rc::clone(&shared);
            let on_zoom = shared;
            bar = bar
                .child(
                    small_ghost_button(pdf.page_label())
                        .help(tr("pdf.goto_title"))
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            on_goto(s, StatusAction::OpenPdfGoToPage, tx)
                        })
                        .build(kit)
                        .key(STATUS_PDF_KEY),
                )
                .child(
                    small_ghost_button(pdf.zoom_label())
                        .help(tr("pdf.zoom_cycle_tip"))
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            on_zoom(s, StatusAction::CyclePdfZoom, tx)
                        })
                        .build(kit)
                        .key(STATUS_PDF_ZOOM_KEY),
                );
        }
        ActiveTargetStatus::Media(kind) => {
            let label = tr(match kind {
                MediaKind::Audio => "resource.audio",
                MediaKind::Video => "resource.video",
                MediaKind::Image => "resource.image",
            });
            bar = bar.child(
                Badge::new(label)
                    .variant(BadgeVariant::Subtle)
                    .build(kit)
                    .key(STATUS_MEDIA_KEY),
            );
        }
    }
    bar
}

fn count_summary(title: &str, count: usize, count_key: &str) -> String {
    if count == 0 {
        return title.to_owned();
    }
    let detail = tr_fmt!(count_key, count => count);
    format!("{title} · {detail}")
}

#[allow(clippy::too_many_arguments)]
fn status_badge_button<S: 'static>(
    key: &'static str,
    glyph: &'static Icon,
    short: String,
    summary: String,
    count: usize,
    variant: BadgeVariant,
    compact: bool,
    kit: &Kit,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    if count == 0 {
        return if compact {
            small_icon_button(glyph, summary)
                .on_press(on_press)
                .build(kit)
                .key(key)
        } else {
            small_ghost_button(short)
                .icon(glyph)
                .help(summary)
                .on_press(on_press)
                .build(kit)
                .key(key)
        };
    }
    let capped = format_badge_count(count);
    let a11y_label = format!("{short} {capped}");
    let badge = Badge::new(capped).variant(variant).mono().build(kit);
    let btn = small_ghost_button(a11y_label)
        .icon(glyph)
        .help(summary)
        .on_press(on_press);
    let btn = if compact {
        btn.label_with(move |_, _| badge)
    } else {
        btn.label_with(move |font, ink| {
            row()
                .items_center()
                .gap(4.0)
                .child(text(short).font(font).color(ink))
                .child(badge)
        })
    };
    btn.build(kit).key(key)
}

fn agent_read_only_button<S: 'static>(
    locked: bool,
    compact: bool,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let label = if locked {
        tr("status.agent_ro_locked_short")
    } else {
        tr("status.agent_ro_unlocked_short")
    };
    let tip = if locked {
        tr("status.agent_ro_locked_tip")
    } else {
        tr("status.agent_ro_unlocked_tip")
    };
    if compact {
        if locked {
            let badge = Badge::new(label.clone())
                .variant(BadgeVariant::Warning)
                .icon(&glyphs::LOCK)
                .build(kit);
            small_ghost_button(label)
                .label_with(move |_, _| badge)
                .help(tip)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::ToggleAgentReadOnly, tx)
                })
                .build(kit)
                .key(STATUS_AGENT_LOCK_KEY)
        } else {
            small_icon_button(&glyphs::LOCK, tip)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::ToggleAgentReadOnly, tx)
                })
                .build(kit)
                .key(STATUS_AGENT_LOCK_KEY)
        }
    } else if locked {
        let badge = Badge::new(label.clone())
            .variant(BadgeVariant::Warning)
            .icon(&glyphs::LOCK)
            .build(kit);
        small_ghost_button(label)
            .label_with(move |_, _| badge)
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleAgentReadOnly, tx)
            })
            .build(kit)
            .key(STATUS_AGENT_LOCK_KEY)
    } else {
        small_ghost_button(label)
            .icon(&glyphs::LOCK)
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleAgentReadOnly, tx)
            })
            .build(kit)
            .key(STATUS_AGENT_LOCK_KEY)
    }
}

fn task_center_trigger<S: 'static>(
    tasks: &TaskCenterHost,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + 'static,
) -> El {
    let active = tasks.active();
    let count = active.len();
    let unread = tasks.unread_count();
    let tip = active.last().map_or_else(
        || {
            if unread > 0 {
                tr_fmt!("tasks.unread_label", count => unread)
            } else if tasks.attention() {
                tr("tasks.new_results")
            } else {
                tr("tasks.title")
            }
        },
        |task| tr_fmt!("tasks.active_label", count => count, status => task_activity_summary(task)),
    );

    if count > 0 {
        // State 1: Running tasks — live spinner + count.
        let count_text = format_badge_count(count);
        let spinner = Spinner::new().size(13.0).color(theme.accent).build(kit);
        small_ghost_button(format!("{} {count_text}", tr("tasks.title")))
            .expanded(tasks.is_open())
            .leading(spinner)
            .label_with(move |font, ink| text(count_text).font(font).color(ink))
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleTaskCenter, tx)
            })
            .build(kit)
            .key(STATUS_TASKS_KEY)
    } else if unread > 0 || tasks.attention() {
        // State 2: Completed & Unread — inbox icon + attention dot + unread count.
        let dot_color = if tasks.has_unread_failed() {
            theme.error
        } else if tasks.attention() {
            theme.accent
        } else {
            theme.saved
        };
        let glyph_el = el()
            .size(16.0, 16.0)
            .center()
            .child(icon(&ICON_INBOX, 14.0).color(theme.ink))
            .child(
                el().key(STATUS_TASKS_ATTENTION_KEY)
                    .pin(None, Some(0.0), Some(0.0), None)
                    .size(6.0, 6.0)
                    .radius(3.0)
                    .fill(dot_color),
            );
        if unread > 0 {
            let count_text = format_badge_count(unread);
            small_ghost_button(format!("{} {count_text}", tr("tasks.title")))
                .expanded(tasks.is_open())
                .leading(glyph_el)
                .label_with(move |font, _| text(count_text).font(font).color(dot_color))
                .help(tip)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::ToggleTaskCenter, tx)
                })
                .build(kit)
                .key(STATUS_TASKS_KEY)
        } else {
            IconButton::from_el(glyph_el)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .expanded(tasks.is_open())
                .label(tip.clone())
                .help(tip)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::ToggleTaskCenter, tx)
                })
                .build(kit)
                .key(STATUS_TASKS_KEY)
        }
    } else {
        // State 3 / Idle: Quiet muted inbox icon.
        let glyph_el = el()
            .size(16.0, 16.0)
            .center()
            .child(icon(&ICON_INBOX, 14.0).color(theme.muted));
        IconButton::from_el(glyph_el)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(tasks.is_open())
            .label(tip.clone())
            .help(tip)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_action(s, StatusAction::ToggleTaskCenter, tx)
            })
            .build(kit)
            .key(STATUS_TASKS_KEY)
    }
}
