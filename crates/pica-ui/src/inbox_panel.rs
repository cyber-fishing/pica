//! Lightweight virtualized Quick Note Inbox sidebar.
//!
//! Scans the configured Inbox directory off the UI thread through
//! [`crate::async_slot::TaskSlot`] and [`pica_workspace::list_inbox_notes_cancellable`]
//! (strictly honoring Invariant C-9: zero synchronous `Waker` calls inside `poll()`),
//! renders arbitrarily large note lists via `El::virtual_rows`, displays CST-extracted
//! titles without ever renaming files on disk, and lets the user create or switch
//! between Inbox notes smoothly inside Quick Note mode.

use std::borrow::Cow;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike as _, Local};
use pica_workspace::{InboxNoteEntry, ScanCancel, WorkspaceError};
use rune::{Color, El, GrowthSpec, ScrollSpec, Tx, Waker, col, el, row, text};
use rune_kit::ScrollBar as _;

use crate::async_slot::TaskSlot;
use crate::i18n::tr;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, button_base, empty_state, notice_banner};

/// Default logical width of the lightweight Quick Note Inbox sidebar.
pub(crate) const INBOX_SIDEBAR_DEFAULT_W: f32 = 240.0;
/// Minimum drag-resizable logical width of the Inbox sidebar.
pub(crate) const INBOX_SIDEBAR_MIN_W: f32 = 180.0;
/// Maximum drag-resizable logical width of the Inbox sidebar.
pub(crate) const INBOX_SIDEBAR_MAX_W: f32 = 360.0;

/// Rune element key for the Quick Note Inbox sidebar container.
pub(crate) const INBOX_SIDEBAR_KEY: &str = "inbox-sidebar";
/// Rune element key for the scrollable listbox viewport.
pub(crate) const INBOX_SCROLL_KEY: &str = "inbox-note-scroll";
/// Rune element key for the `El::virtual_rows` container.
pub(crate) const INBOX_LIST_KEY: &str = "inbox-note-list";
/// Rune element key for the `+ New` Quick Note button in the Inbox header.
pub(crate) const INBOX_NEW_BTN_KEY: &str = "inbox-new-note-btn";

/// Fixed virtual row height (including vertical gap) for smooth `El::virtual_rows` scrolling.
const INBOX_ROW_HEIGHT: f32 = 62.0;

/// User interaction emitted by [`view`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InboxAction {
    /// Open or switch to an existing Inbox Markdown file (normalized relative path).
    OpenNote(String),
    /// Atomically create and open a new timestamped Quick Note in the Inbox.
    NewNote,
}

/// Stable Rune element key for an Inbox list row (percent-encoding `/` and `%` so nested
/// relative paths never collide with Rune's element path separator).
#[must_use]
pub(crate) fn inbox_row_key(rel_path: &str) -> String {
    let mut out = String::with_capacity("inbox-row-".len() + rel_path.len() + 6);
    out.push_str("inbox-row-");
    for ch in rel_path.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '/' => out.push_str("%2F"),
            other => out.push(other),
        }
    }
    out
}

struct LiveSummary {
    key: (pica_workspace::DocumentId, pica_buffer::Revision),
    prefix: String,
    row: Rc<LiveRow>,
}

struct LiveRow {
    title: Option<String>,
    preview: String,
    empty: bool,
}

/// Per-window controller for the lightweight Quick Note Inbox sidebar.
pub(crate) struct InboxPanel {
    inbox_root: Option<PathBuf>,
    entries: Vec<InboxNoteEntry>,
    active_rel: Option<String>,
    live: RefCell<Option<LiveSummary>>,
    list_version: u64,
    scan_task: TaskSlot<Result<Vec<InboxNoteEntry>, String>>,
    active_cancel: Option<ScanCancel>,
    error: Option<String>,
    has_loaded: bool,
}

impl Default for InboxPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl InboxPanel {
    /// Creates an idle Inbox panel with no entries loaded yet.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            inbox_root: None,
            entries: Vec::new(),
            active_rel: None,
            live: RefCell::default(),
            list_version: 1,
            scan_task: TaskSlot::new(),
            active_cancel: None,
            error: None,
            has_loaded: false,
        }
    }

    /// Attaches the Rune waker notified by background Inbox scan workers.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.scan_task.install_waker(waker);
    }

    /// Deterministically sorted Inbox entries (mtime descending, normalized rel_path ascending).
    #[must_use]
    pub(crate) fn entries(&self) -> &[InboxNoteEntry] {
        &self.entries
    }

    /// Currently active Inbox-relative path highlighted in the list.
    #[must_use]
    pub(crate) fn active_rel(&self) -> Option<&str> {
        self.active_rel.as_deref()
    }

    /// Updates the highlighted active Inbox note path without touching disk.
    pub(crate) fn set_active_rel(&mut self, rel: Option<String>) {
        if self.active_rel != rel {
            self.active_rel = rel;
            self.live.get_mut().take();
            self.list_version = self.list_version.wrapping_add(1);
        }
    }

    /// Never rescan the inbox on a keystroke. A dirty row must also survive
    /// a stale directory scan that finishes while the user is typing.
    fn summary(
        &self,
        id: pica_workspace::DocumentId,
        doc: &pica_editor::DocumentSession,
    ) -> Rc<LiveRow> {
        let mut live = self.live.borrow_mut();
        let key = (id, doc.revision());
        if let Some(old) = live.as_ref()
            && old.key == key
        {
            return Rc::clone(&old.row);
        }
        let prefix = pica_workspace::markdown_preview_prefix(doc.text());
        if let Some(old) = live.as_mut()
            && old.prefix == prefix
            && old.row.empty == (prefix.len() == doc.text().len() && prefix.trim().is_empty())
        {
            old.key = key;
            return Rc::clone(&old.row);
        }
        let summary = pica_workspace::extract_markdown_summary(&prefix, 0, 2);
        let row = Rc::new(LiveRow {
            title: summary.title,
            preview: summary.preview,
            empty: prefix.len() == doc.text().len() && prefix.trim().is_empty(),
        });
        *live = Some(LiveSummary {
            key,
            prefix,
            row: Rc::clone(&row),
        });
        row
    }

    /// Whether a background Inbox directory scan is currently running.
    #[must_use]
    pub(crate) const fn is_scanning(&self) -> bool {
        self.scan_task.is_running()
    }

    /// Whether at least one scan has finished (sync or async).
    #[must_use]
    pub(crate) const fn has_loaded(&self) -> bool {
        self.has_loaded
    }

    /// Last non-cancellation scan error, if any.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Monotonic version counter passed to `El::virtual_rows_version`.
    #[must_use]
    pub(crate) const fn list_version(&self) -> u64 {
        self.list_version
    }

    /// Cancels any in-flight background Inbox scan.
    pub(crate) fn cancel(&mut self) {
        if let Some(prev) = self.active_cancel.take() {
            prev.cancel();
        }
        self.scan_task.cancel();
    }

    /// Scans `inbox_dir` synchronously (used in deterministic headless tests or when
    /// no background waker is active).
    pub(crate) fn refresh_sync(&mut self, inbox_dir: &Path) {
        self.cancel();
        self.inbox_root = Some(inbox_dir.to_path_buf());
        match pica_workspace::list_inbox_notes(inbox_dir) {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
        self.has_loaded = true;
        self.list_version = self.list_version.wrapping_add(1);
    }

    /// Spawns a cancellable, generation-fenced background Inbox scan through [`TaskSlot`].
    ///
    /// Any previously running scan is signalled via [`ScanCancel`] and fenced by
    /// `TaskSlot`'s monotonic generation so stale results are silently dropped.
    pub(crate) fn refresh_async(&mut self, inbox_dir: PathBuf) {
        if let Some(prev) = self.active_cancel.take() {
            prev.cancel();
        }
        self.inbox_root = Some(inbox_dir.clone());
        let cancel = ScanCancel::new();
        self.active_cancel = Some(cancel.clone());
        let spawn_res = self.scan_task.start("pica-inbox-scan", move || {
            match pica_workspace::list_inbox_notes_cancellable(&inbox_dir, &cancel) {
                Ok(entries) => Ok(entries),
                Err(WorkspaceError::Cancelled) => Err(String::new()),
                Err(err) => Err(err.to_string()),
            }
        });
        if let Err(err) = spawn_res {
            self.active_cancel = None;
            self.error = Some(err.to_string());
            self.has_loaded = true;
            self.list_version = self.list_version.wrapping_add(1);
        }
    }

    /// Refreshes `inbox_dir`, choosing synchronous execution when `prefer_sync` is `true`
    /// (headless/isolated tests) and non-blocking [`TaskSlot`] execution otherwise.
    pub(crate) fn refresh(&mut self, inbox_dir: PathBuf, prefer_sync: bool) {
        if prefer_sync {
            self.refresh_sync(&inbox_dir);
        } else {
            self.refresh_async(inbox_dir);
        }
    }

    /// Drains completed background Inbox scan results on the UI thread.
    ///
    /// Strictly obeys Invariant C-9: never invokes a Rune `Waker` synchronously.
    pub(crate) fn poll(&mut self) -> bool {
        let Some(result) = self.scan_task.poll() else {
            return false;
        };
        self.active_cancel = None;
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
                self.has_loaded = true;
                self.list_version = self.list_version.wrapping_add(1);
                true
            }
            Err(err) if err.is_empty() => false,
            Err(err) => {
                self.error = Some(err);
                self.has_loaded = true;
                self.list_version = self.list_version.wrapping_add(1);
                true
            }
        }
    }
}

/// Formats an Inbox entry's modification timestamp into a concise localized-neutral date/time label.
#[must_use]
pub(crate) fn format_modified_label(modified_secs: u64, now_secs: u64) -> String {
    if modified_secs == 0 {
        return String::new();
    }
    let Some(entry_utc) = DateTime::from_timestamp(i64::try_from(modified_secs).unwrap_or(0), 0)
    else {
        return String::new();
    };
    let entry_local = entry_utc.with_timezone(&Local);
    let now_local = DateTime::from_timestamp(i64::try_from(now_secs).unwrap_or(0), 0)
        .map_or_else(Local::now, |dt| dt.with_timezone(&Local));
    if entry_local.year() == now_local.year() && entry_local.ordinal() == now_local.ordinal() {
        entry_local.format("%H:%M").to_string()
    } else if entry_local.year() == now_local.year() {
        entry_local.format("%m-%d").to_string()
    } else {
        entry_local.format("%Y-%m-%d").to_string()
    }
}

fn collapse_single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(120));
    let mut remaining = 100;
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                remaining -= 1;
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
            remaining -= 1;
        }
        if remaining == 0 {
            break;
        }
    }
    out.trim().to_owned()
}

fn row_subtitle(entry: &InboxNoteEntry, live: Option<&LiveRow>) -> String {
    let collapsed = collapse_single_line(live.map_or(&entry.preview, |row| &row.preview));
    if !collapsed.is_empty() {
        collapsed
    } else if !live.map_or(entry.is_empty, |row| row.empty) {
        entry.file_name.clone()
    } else {
        tr("inbox.empty_note_preview")
    }
}

fn render_inbox_row<S: 'static>(
    entry: &InboxNoteEntry,
    live: Option<&LiveRow>,
    is_active: bool,
    is_dirty: bool,
    now_secs: u64,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, InboxAction, &mut Tx) + 'static,
) -> El {
    let row_key = inbox_row_key(&entry.rel_path);
    let rel_click = entry.rel_path.clone();
    let time_label = format_modified_label(entry.modified_secs, now_secs);
    let subtitle = row_subtitle(entry, live);
    let title = match live {
        Some(row) => row.title.as_deref().unwrap_or_else(|| {
            Path::new(&entry.file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&entry.file_name)
        }),
        None => &entry.display_title,
    };
    let active_fill = theme.accent.alpha(if theme.dark { 0.16 } else { 0.10 });
    let active_hover = theme.accent.alpha(if theme.dark { 0.22 } else { 0.15 });
    let active_border = theme.accent.alpha(if theme.dark { 0.34 } else { 0.28 });

    let mut title_row = row().w_full().min_w(0.0).items_center().gap(6.0).child(
        text(title.to_owned())
            .key(format!("inbox-title-{row_key}"))
            .font(if is_active { theme.ui_strong } else { theme.ui })
            .color(theme.ink)
            .truncate()
            .grow(1.0)
            .min_w(0.0)
            .shrink(),
    );
    if is_active && is_dirty {
        title_row = title_row.child(
            el().size(5.0, 5.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(theme.accent),
        );
    }
    if !time_label.is_empty() {
        title_row = title_row.child(
            text(time_label)
                .font(theme.micro)
                .color(theme.muted)
                .shrink_by(0.0),
        );
    }

    let subtitle_key = format!("inbox-preview-{row_key}");
    let mut card = button_base(row_key, title.to_owned(), theme)
        .role("option")
        .a11y_selected(is_active)
        .w_full()
        .h_full()
        .min_w(0.0)
        .px(9.0)
        .py(6.0)
        .items_center()
        .radius(7.0)
        .clip_rounded(7.0)
        .fill(if is_active {
            active_fill
        } else {
            Color::TRANSPARENT
        })
        .hover(if is_active { active_hover } else { theme.hover })
        .on_press(move |state: &mut S, tx: &mut Tx| {
            on_action(state, InboxAction::OpenNote(rel_click.clone()), tx);
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .justify_center()
                .child(title_row)
                .child(
                    text(subtitle)
                        .key(subtitle_key)
                        .font(theme.caption)
                        .color(theme.muted)
                        .truncate()
                        .w_full()
                        .min_w(0.0),
                ),
        );
    if is_active {
        card = card.border(1.0, active_border);
    }

    row()
        .w_full()
        .min_w(0.0)
        .h(INBOX_ROW_HEIGHT)
        .px(2.0)
        .py(2.0)
        .child(card)
}

/// Renders the lightweight Quick Note Inbox sidebar using `El::virtual_rows` for
/// smooth navigation over arbitrarily large Inbox folders.
pub(crate) fn view<S: 'static>(
    panel: &InboxPanel,
    active: Option<(pica_workspace::DocumentId, &pica_editor::DocumentSession)>,
    theme: WorkbenchTheme,
    read_panel: impl Fn(&S) -> Option<&InboxPanel> + Clone + 'static,
    on_action: impl Fn(&mut S, InboxAction, &mut Tx) + Clone + 'static,
) -> El {
    let count = panel.entries.len();
    let on_new = on_action.clone();
    let mut header_left = row().grow(1.0).min_w(0.0).items_center().gap(6.0).child(
        text(tr("inbox.title"))
            .font(theme.label_sm)
            .color(theme.ink)
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    if count > 0 {
        header_left = header_left.child(
            row()
                .shrink_by(0.0)
                .px(6.0)
                .py(1.0)
                .radius(999.0)
                .fill(theme.sunken)
                .child(text(count.to_string()).font(theme.micro).color(theme.muted)),
        );
    }

    let header = row()
        .key("inbox-header")
        .w_full()
        .min_w(0.0)
        .h(38.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(header_left)
        .child(action_chip_tx(
            INBOX_NEW_BTN_KEY,
            tr("inbox.new_note"),
            Tone::Accent,
            true,
            false,
            theme,
            move |state: &mut S, tx| on_new(state, InboxAction::NewNote, tx),
        ));

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let list_body = if !panel.has_loaded() && panel.is_scanning() {
        col()
            .key("inbox-loading")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(18.0)
            .child(
                text(tr("inbox.loading"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    } else if count == 0 {
        empty_state(
            "inbox-empty-state",
            tr("inbox.empty"),
            Some(tr("inbox.empty_hint")),
            theme,
        )
    } else {
        let read_key = read_panel.clone();
        let read_row = read_panel;
        let active_dirty = active.is_some_and(|(_, doc)| doc.is_dirty());
        let live = active.map(|(id, doc)| panel.summary(id, doc));
        let version = panel.list_version().rotate_left(32)
            ^ active
                .map_or(0, |(_, doc)| doc.revision().get())
                .rotate_left(1)
            ^ u64::from(active_dirty);
        let selected_key = panel.active_rel.as_deref().map(inbox_row_key);
        col()
            .key(INBOX_LIST_KEY)
            .w_full()
            .min_w(0.0)
            .px(4.0)
            .py(4.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                count,
                INBOX_ROW_HEIGHT,
                move |state: &S, index: usize| {
                    read_key(state)
                        .and_then(|p| p.entries.get(index))
                        .map_or(Cow::Borrowed(""), |entry| {
                            Cow::Owned(inbox_row_key(&entry.rel_path))
                        })
                },
                move |state: &S, index: usize| {
                    let Some(p) = read_row(state) else {
                        return el().h(INBOX_ROW_HEIGHT);
                    };
                    let Some(entry) = p.entries.get(index) else {
                        return el().h(INBOX_ROW_HEIGHT);
                    };
                    let is_active = p.active_rel.as_deref() == Some(entry.rel_path.as_str());
                    let is_dirty = is_active && active_dirty;
                    render_inbox_row(
                        entry,
                        if is_active { live.as_deref() } else { None },
                        is_active,
                        is_dirty,
                        now_secs,
                        theme,
                        on_action.clone(),
                    )
                },
            )
            .virtual_rows_version(version)
            .reveal_selected(true)
            .virtual_selected_row(selected_key.as_deref())
    };

    let viewport = col()
        .key(INBOX_SCROLL_KEY)
        .role("listbox")
        .label(tr("inbox.title"))
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(10.0)
        .child(list_body)
        .scroll_bar(&theme.kit());

    let mut root = col()
        .key(INBOX_SIDEBAR_KEY)
        .role("navigation")
        .label(tr("inbox.title"))
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(header);
    if let Some(err) = panel.error() {
        root = root.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .pt(6.0)
                .child(notice_banner("inbox-scan-error", err, Tone::Danger, theme)),
        );
    }
    root.child(viewport)
}

#[cfg(test)]
#[path = "inbox_panel_tests.rs"]
mod tests;
