//! Persistent Notification Center state host and floating popover views.

use pica_workbench::{NoticeCollection, NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity};
use pica_workspace::DocumentId;
use rune::{Align, Color, El, Icon, ScrollSpec, Side, Tx, col, row, text};
use rune_kit::{Kit, ScrollBar as _, glyphs};

use super::status_bar::StatusAction;
use super::{NOTICE_POPOVER_KEY, popover_transition, small_ghost_button, small_icon_button};
use crate::i18n::{tr, tr_fmt};
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::workbench_editorial::{editorial_popover_header, editorial_status_dot};

/// Per-window persistent Notification Center wrapping [`NoticeCollection<DocumentId>`].
#[derive(Clone, Debug, Default)]
pub(crate) struct NotificationCenterHost {
    notices: NoticeCollection<DocumentId>,
    /// Whether the floating Notification Center popover is open (`Mod+Shift+N`).
    pub open: bool,
}

impl NotificationCenterHost {
    /// Creates an empty, closed Notification Center.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Upserts a general informational notice.
    #[cfg(test)]
    pub(crate) fn show_notice(&mut self, text: impl Into<String>) -> u64 {
        let message = text.into();
        self.upsert(NoticeDraft::general(
            NoticeSeverity::Info,
            message.clone(),
            message,
        ))
    }

    /// Upserts a global notice of `kind` and `severity`.
    pub(crate) fn show_global(
        &mut self,
        kind: NoticeKind,
        severity: NoticeSeverity,
        summary: impl Into<String>,
        detail: impl Into<String>,
    ) -> u64 {
        self.upsert(NoticeDraft {
            document: None,
            kind,
            severity,
            path: None,
            summary: summary.into(),
            detail: detail.into(),
        })
    }

    /// Upserts a structured document notice, deduplicated by `(Option<DocumentId>, NoticeKind)`.
    pub(crate) fn show_document(&mut self, draft: NoticeDraft<DocumentId>) -> u64 {
        self.upsert(draft)
    }

    /// Upserts any [`NoticeDraft`] and returns its generation token.
    pub(crate) fn upsert(&mut self, draft: NoticeDraft<DocumentId>) -> u64 {
        self.notices.upsert(draft)
    }

    /// Captures the current generation for `(document, kind)` before an operation begins.
    #[must_use]
    pub(crate) fn generation(&self, document: DocumentId, kind: NoticeKind) -> u64 {
        self.notices.generation(document, kind)
    }

    /// Clears `(document, kind)` only if its generation still matches `generation`.
    pub(crate) fn clear_for(
        &mut self,
        document: DocumentId,
        kind: NoticeKind,
        generation: u64,
    ) -> bool {
        let cleared = self.notices.clear_for(document, kind, generation);
        if cleared && self.notices.is_empty() {
            self.open = false;
        }
        cleared
    }

    /// Dismisses the single entry identified by `generation`; auto-closes when empty.
    pub(crate) fn dismiss(&mut self, generation: u64) -> bool {
        let removed = self.notices.dismiss(generation);
        if removed && self.notices.is_empty() {
            self.open = false;
        }
        removed
    }

    /// Dismisses all entries and closes the popover; returns `true` if any existed.
    pub(crate) fn clear_all(&mut self) -> bool {
        let had = !self.notices.is_empty();
        self.notices.clear_all();
        self.open = false;
        had
    }

    /// All retained notices in chronological order.
    #[must_use]
    pub(crate) fn entries(&self) -> &[NoticeEntry<DocumentId>] {
        self.notices.entries()
    }

    /// Highest-severity notice (breaking ties by newest generation) shown in the status bar.
    #[must_use]
    pub(crate) fn prominent(&self) -> Option<&NoticeEntry<DocumentId>> {
        self.notices.entries().iter().max_by_key(|notice| {
            let rank = match notice.severity() {
                NoticeSeverity::Error => 2_u8,
                NoticeSeverity::Warning => 1,
                NoticeSeverity::Info => 0,
            };
            (rank, notice.generation())
        })
    }

    /// Number of retained notices.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.notices.entries().len()
    }

    /// Whether no notices are retained.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.notices.is_empty()
    }

    /// Whether the floating Notification Center popover is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Sets popover visibility (closing automatically if no notices exist).
    pub(crate) fn set_open(&mut self, open: bool) {
        self.open = open && !self.notices.is_empty();
    }

    /// Toggles popover visibility (`Mod+Shift+N`); stays closed when empty.
    pub(crate) fn toggle(&mut self) -> bool {
        if self.open {
            self.open = false;
        } else if !self.notices.is_empty() {
            self.open = true;
        }
        self.open
    }
}

/// Renders the floating frosted Notification Center popover anchored above `anchor_key`
/// via [`El::anchored_fit`].
pub(crate) fn notification_center_popover_view<S: 'static>(
    notices: &NotificationCenterHost,
    anchor_key: &str,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let title = tr_fmt!("status.notice_center", count => notices.len());
    let close_cb = on_action.clone();
    let esc_cb = on_action.clone();

    let mut header_actions = row().items_center().gap(6.0);
    if !notices.is_empty() {
        let clear_cb = on_action.clone();
        header_actions = header_actions.child(
            small_ghost_button(tr("status.notice_dismiss"))
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    clear_cb(s, StatusAction::ClearAllNotices, tx)
                })
                .build(&kit)
                .key("notice-center-clear-all"),
        );
    }
    header_actions = header_actions.child(
        small_icon_button(&glyphs::CLOSE, tr("status.notice_close"))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                close_cb(s, StatusAction::CloseNotificationCenter, tx)
            })
            .build(&kit)
            .key("notice-center-close"),
    );

    let header = editorial_popover_header(
        "notice-center-header",
        tr("status.notice_eyebrow"),
        title.clone(),
        header_actions,
        theme,
    );

    let mut list = col()
        .key("notice-list")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .max_h(400.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for notice in notices.entries().iter().rev() {
        list = list.child(notice_card_view(notice, theme, &kit, on_action.clone()));
    }

    let panel = col()
        .key(NOTICE_POPOVER_KEY)
        .role("dialog")
        .label(title)
        .w(440.0)
        .min_h(0.0)
        .focus_return(anchor_key)
        .on_escape(move |s: &mut S, tx| esc_cb(s, StatusAction::CloseNotificationCenter, tx))
        .child(header)
        .child(list.scroll_bar(&kit));

    frosted_surface(panel, theme, 10.0)
        .transition(popover_transition())
        .anchored_fit(anchor_key, Side::Top, Align::Start, 6.0)
        .anchored_margin(8.0)
}

fn notice_card_view<S: 'static>(
    notice: &NoticeEntry<DocumentId>,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let gen_id = notice.generation();
    let (_sev_icon, tone) = notice_severity_style(notice.severity(), theme);
    let kind_label = tr(match notice.kind() {
        NoticeKind::General => "status.notice_kind_general",
        NoticeKind::Save => "status.notice_kind_save",
        NoticeKind::Conflict => "status.notice_kind_conflict",
        NoticeKind::Compare => "status.notice_kind_compare",
        NoticeKind::Recovery => "status.notice_kind_recovery",
        NoticeKind::Watch => "status.notice_kind_watch",
    });

    let left_rule = matches!(
        notice.severity(),
        NoticeSeverity::Error | NoticeSeverity::Warning
    );
    let mut card = col()
        .key(format!("notice-card-{gen_id}"))
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(12.0)
        .gap(5.0)
        .border_sides(
            [0.0, 0.0, 1.0, if left_rule { 2.0 } else { 0.0 }],
            if left_rule {
                tone.alpha(0.65)
            } else {
                theme.rule.alpha(0.42)
            },
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(7.0)
                .child(editorial_status_dot(tone))
                .child(
                    text(kind_label)
                        .font(theme.caption_strong)
                        .color(tone)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .child(
            text(notice.summary())
                .key(format!("notice-summary-{gen_id}"))
                .font(theme.ui_strong)
                .color(theme.ink)
                .wrap_in_box(),
        );

    if let Some(path) = notice.path() {
        card = card.child(
            text(path)
                .key(format!("notice-path-{gen_id}"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_in_box(),
        );
    }
    if notice.detail() != notice.summary() {
        card = card.child(
            text(notice.detail())
                .key(format!("notice-detail-{gen_id}"))
                .font(theme.detail)
                .color(theme.ink)
                .wrap_in_box(),
        );
    }

    let mut actions = row().w_full().flex_wrap().items_center().gap(6.0).pt(2.0);
    if let Some(&doc_id) = notice.document() {
        let cb = on_action.clone();
        actions = actions.child(
            small_ghost_button(tr("status.notice_open_document"))
                .icon(&glyphs::FILE_TEXT)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    cb(s, StatusAction::CloseNotificationCenter, tx);
                    cb(s, StatusAction::OpenNoticeDocument(doc_id), tx);
                })
                .build(kit)
                .key(format!("notice-open-{gen_id}")),
        );
    }
    let copied = notice.clipboard_text();
    actions = actions
        .child(
            small_ghost_button(tr("status.notice_copy"))
                .icon(&glyphs::COPY)
                .on_press(move |_s: &mut S, tx: &mut Tx| tx.copy(copied.clone()))
                .build(kit)
                .key(format!("notice-copy-{gen_id}")),
        )
        .child(
            small_ghost_button(tr("status.notice_dismiss"))
                .icon(&glyphs::CLOSE)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_action(s, StatusAction::DismissNotice(gen_id), tx)
                })
                .build(kit)
                .key(format!("notice-dismiss-{gen_id}")),
        );
    card.child(actions)
}

pub(super) fn notice_severity_style(
    severity: NoticeSeverity,
    theme: WorkbenchTheme,
) -> (&'static Icon, Color) {
    match severity {
        NoticeSeverity::Info => (&glyphs::INFO, theme.info),
        NoticeSeverity::Warning => (&glyphs::WARNING, theme.warning),
        NoticeSeverity::Error => (&glyphs::CIRCLE_X, theme.error),
    }
}
