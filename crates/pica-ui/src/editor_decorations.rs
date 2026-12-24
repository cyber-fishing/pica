//! Editor visual decorations: crisp vector diagnostic squiggles (`rune::canvas`,
//! `Shape`, and `Path`), anchored QuickFix popovers (`El::anchored_fit`), and
//! transient 5-second Agent edit annotations (`DocumentSession::track`).

use std::ops::Range;
use std::time::{Duration, Instant};

use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_editor::{DocumentSession, TrackId};
use pica_markdown::{Diagnostic, DiagnosticSeverity};
use pica_mcp::AgentChange;
use rune::{
    Color, El, LineCap, Path, Shape, Spring, SpringPair, Transition, Tx, canvas, col, el, row, text,
};

use crate::i18n::{diagnostic_message, fix_title, tr};
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::ui_kit::{button_base, icon_button_tx};

/// Duration an Agent edit stays highlighted in the editor without mutating text.
pub(crate) const AGENT_DECORATION_TTL: Duration = Duration::from_secs(5);

/// Active QuickFix popover state anchored to a diagnostic leaf.
#[derive(Clone, Debug)]
pub(crate) struct QuickFixPopover {
    /// Element key of the leaf or marker triggering this popover.
    pub anchor_key: String,
    /// Target document owning the diagnostic when the popover was opened.
    pub doc_id: pica_workspace::DocumentId,
    /// Target pane from which the diagnostic badge was opened.
    pub pane_id: pica_editor::PaneId,
    /// Diagnostic index inside the active document's `DiagnosticSet`.
    pub diagnostic_index: usize,
}

/// One live Agent edit annotation tracked through `DocumentSession::track`.
#[derive(Clone, Debug)]
struct AgentDecoration {
    doc_id: Option<pica_workspace::DocumentId>,
    track: TrackId,
    client: String,
    expires_at: Instant,
}

/// Snapshot of an active Agent edit highlight for rendering and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentDecorationSnapshot {
    /// Real MCP client display name.
    pub client: String,
    /// Current mapped UTF-8 range after all committed transactions.
    pub range: Range<BufferOffset>,
}

/// Per-pane store of transient 5-second Agent edit annotations.
#[derive(Clone, Debug, Default)]
pub(crate) struct AgentDecorationStore {
    entries: Vec<AgentDecoration>,
}

/// Merges touching or overlapping non-empty UTF-8 buffer ranges into a sorted,
/// strictly disjoint list so translucent highlights never stack multiple alpha layers.
#[must_use]
pub(crate) fn merge_non_overlapping_ranges(
    ranges: impl IntoIterator<Item = Range<BufferOffset>>,
) -> Vec<Range<BufferOffset>> {
    let mut sorted: Vec<Range<BufferOffset>> =
        ranges.into_iter().filter(|r| r.start < r.end).collect();
    sorted.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<BufferOffset>> = Vec::with_capacity(sorted.len());
    for range in sorted {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            if range.end > last.end {
                last.end = range.end;
            }
        } else {
            merged.push(range);
        }
    }
    merged
}

#[allow(dead_code)]
impl AgentDecorationStore {
    /// Records ranges from an [`AgentChange`] scoped to `doc_id` with a 5-second TTL.
    pub(crate) fn record_change_for_doc(
        &mut self,
        doc_id: pica_workspace::DocumentId,
        document: &mut DocumentSession,
        change: &AgentChange,
    ) {
        let client = change.client().unwrap_or("pica-cli");
        let ranges: Vec<_> = change.edits.iter().map(|edit| edit.after.clone()).collect();
        self.add_ranges_for_doc(Some(doc_id), document, client, ranges);
    }

    /// Records ranges from an [`AgentChange`] with a 5-second TTL.
    pub(crate) fn record_change(&mut self, document: &mut DocumentSession, change: &AgentChange) {
        let Some(client) = change.client() else {
            return;
        };
        let ranges: Vec<_> = change.edits.iter().map(|edit| edit.after.clone()).collect();
        self.add_ranges_for_doc(None, document, client, ranges);
    }

    /// Highlights one review hunk range after jumping from Agent Review Center.
    pub(crate) fn add_ranges(
        &mut self,
        document: &mut DocumentSession,
        client: &str,
        ranges: impl IntoIterator<Item = Range<BufferOffset>>,
    ) {
        self.add_ranges_for_doc(None, document, client, ranges);
    }

    /// Highlights ranges scoped to an optional [`pica_workspace::DocumentId`],
    /// merging overlapping or touching intervals so repeated Agent edits never
    /// stack multiple translucent highlight layers on the same prose span.
    pub(crate) fn add_ranges_for_doc(
        &mut self,
        doc_id: Option<pica_workspace::DocumentId>,
        document: &mut DocumentSession,
        client: &str,
        ranges: impl IntoIterator<Item = Range<BufferOffset>>,
    ) {
        let now = Instant::now();
        let expires_at = now + AGENT_DECORATION_TTL;
        let mut combined: Vec<Range<BufferOffset>> =
            ranges.into_iter().filter(|r| r.start < r.end).collect();
        if combined.is_empty() {
            return;
        }
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.doc_id == doc_id {
                if entry.expires_at > now
                    && let Some(cur) = document.tracked(entry.track).map(|s| s.primary().range())
                    && cur.start < cur.end
                {
                    combined.push(cur);
                }
                document.untrack(entry.track);
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        for range in merge_non_overlapping_ranges(combined) {
            let track =
                document.track(SelectionSet::single(Selection::new(range.start, range.end)));
            self.entries.push(AgentDecoration {
                doc_id,
                track,
                client: client.to_owned(),
                expires_at,
            });
        }
    }

    /// Immediately clears and untracks every transient Agent highlight belonging to `doc_id`
    /// (called on Keep, Undo/Revert, Accept/Reject, Reload, and Close so no 5-second ghost
    /// highlight ever survives after a terminal review action).
    pub(crate) fn clear_for_doc(
        &mut self,
        doc_id: pica_workspace::DocumentId,
        mut document: Option<&mut DocumentSession>,
    ) -> bool {
        let before = self.entries.len();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.doc_id == Some(doc_id) {
                if let Some(doc) = document.as_deref_mut() {
                    doc.untrack(entry.track);
                }
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        self.entries.len() != before
    }

    /// Removes expired entries across all open workspace documents. Returns `true`
    /// if any decoration expired.
    pub(crate) fn prune_expired_in_workspace(
        &mut self,
        workspace: &mut pica_workspace::WorkspaceSession,
        _active_doc: Option<pica_workspace::DocumentId>,
        now: Instant,
    ) -> bool {
        let before = self.entries.len();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.expires_at <= now {
                if let Some(id) = entry.doc_id
                    && let Some(doc) = workspace.document_mut(id)
                {
                    doc.untrack(entry.track);
                }
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        self.entries.len() != before
    }

    /// Removes expired entries and untracks them from `document`. Returns `true`
    /// if any decoration expired.
    pub(crate) fn prune_expired(&mut self, document: &mut DocumentSession, now: Instant) -> bool {
        let before = self.entries.len();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.expires_at <= now {
                document.untrack(entry.track);
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        self.entries.len() != before
    }

    /// Clears all entries and releases their tracks from `document`.
    pub(crate) fn clear(&mut self, document: &mut DocumentSession) {
        for entry in self.entries.drain(..) {
            document.untrack(entry.track);
        }
    }

    /// Returns currently valid mapped decoration ranges for `doc_id`.
    #[must_use]
    pub(crate) fn snapshots_for_doc(
        &self,
        doc_id: pica_workspace::DocumentId,
        document: &DocumentSession,
    ) -> Vec<AgentDecorationSnapshot> {
        let now = Instant::now();
        self.entries
            .iter()
            .filter(|entry| entry.expires_at > now && entry.doc_id == Some(doc_id))
            .filter_map(|entry| {
                let range = document.tracked(entry.track)?.primary().range();
                Some(AgentDecorationSnapshot {
                    client: entry.client.clone(),
                    range,
                })
            })
            .collect()
    }

    /// Returns currently valid mapped decoration ranges.
    #[must_use]
    pub(crate) fn snapshots(&self, document: &DocumentSession) -> Vec<AgentDecorationSnapshot> {
        let now = Instant::now();
        self.entries
            .iter()
            .filter(|entry| entry.expires_at > now)
            .filter_map(|entry| {
                let range = document.tracked(entry.track)?.primary().range();
                Some(AgentDecorationSnapshot {
                    client: entry.client.clone(),
                    range,
                })
            })
            .collect()
    }

    /// Next expiration deadline for scheduling `tx.wake_at(...)`.
    #[must_use]
    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        self.entries.iter().map(|entry| entry.expires_at).min()
    }

    /// Whether there are no active annotations.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Builds a crisp Rune vector wavy squiggle underline (`canvas` + `Shape` + `Path`)
/// spanning `width` logical pixels in the severity color.
#[must_use]
pub(crate) fn diagnostic_squiggle(
    width: f32,
    severity: DiagnosticSeverity,
    theme: WorkbenchTheme,
) -> El {
    let color = severity_color(severity, theme);
    let w = width.max(8.0);
    let mut path = Path::new();
    let step = 4.0_f32;
    let mut x = 0.0_f32;
    let mut high = false;
    path = path.move_to([0.0, 2.0]);
    while x < w {
        let next_x = (x + step).min(w);
        let mid_x = (x + next_x) * 0.5;
        let ctrl_y = if high { 0.4 } else { 3.6 };
        path = path.quad_to([mid_x, ctrl_y], [next_x, 2.0]);
        x = next_x;
        high = !high;
    }
    let shape = Shape::new().stroke_path(&path, 1.25, LineCap::Round, color);
    canvas(shape).w(w).h(4.0)
}

/// Builds an anchored, frosted QuickFix popover for `diagnostic` using Rune's
/// `El::anchored_fit` (automatic flip/clamp inside window bounds).
pub(crate) fn quickfix_popover_view<S: 'static>(
    anchor_key: &str,
    diagnostic: &Diagnostic,
    read_only: bool,
    theme: WorkbenchTheme,
    on_apply_fix: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> El {
    let sev_color = severity_color(diagnostic.severity, theme);
    let sev_label = match diagnostic.severity {
        DiagnosticSeverity::Error => tr("problems.severity_error"),
        DiagnosticSeverity::Warning => tr("problems.severity_warning"),
        DiagnosticSeverity::Info => tr("problems.severity_info"),
    };
    let message = diagnostic_message(diagnostic);
    let mut card = col()
        .key("quickfix-popover-card")
        .w(360.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0);
    card = card.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                text(format!("{} · {}", diagnostic.code.as_str(), sev_label))
                    .font(theme.detail)
                    .color(sev_color),
            )
            .child(icon_button_tx(
                "quickfix-close",
                "×",
                tr("components.close"),
                20.0,
                theme,
                move |state: &mut S, tx| on_close(state, tx),
            )),
    );
    card = card.child(
        text(message)
            .font(theme.ui)
            .color(theme.ink)
            .wrap_anywhere(),
    );

    if !diagnostic.fixes.is_empty() {
        card = card.child(el().w_full().h(1.0).fill(theme.rule));
        if read_only {
            card = card.child(
                row()
                    .key("quickfix-readonly-notice")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .radius(5.0)
                    .child(
                        text(tr("problems.quickfix_read_only"))
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap_anywhere(),
                    ),
            );
        } else {
            for (action_idx, action) in diagnostic.fixes.iter().enumerate() {
                let apply = on_apply_fix.clone();
                let title = fix_title(diagnostic, action);
                card = card.child(
                    button_base(
                        format!("quickfix-action-{action_idx}"),
                        title.clone(),
                        theme,
                    )
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .radius(5.0)
                    .hover_fill(theme.hover)
                    .on_press(move |state: &mut S, tx: &mut Tx| apply(state, action_idx, tx))
                    .child(text(title).font(theme.ui).color(theme.accent).a11y_hidden()),
                );
            }
        }
    }

    let transition = Transition::scale(0.96)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    frosted_surface(card, theme, 8.0)
        .transition(transition)
        .anchored_fit(anchor_key, rune::Side::Bottom, rune::Align::Start, 4.0)
}

/// Maps diagnostic severity to its accessible theme color.
#[must_use]
pub(crate) fn severity_color(severity: DiagnosticSeverity, theme: WorkbenchTheme) -> Color {
    match severity {
        DiagnosticSeverity::Error => theme.error,
        DiagnosticSeverity::Warning => theme.warning,
        DiagnosticSeverity::Info => theme.info,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::{BufferMetadata, Rope, TextEdit, Timestamp, Transaction, TransactionOrigin};
    use pica_workspace::WorkspaceConfig;

    #[test]
    fn agent_decorations_track_subsequent_edits_and_expire_cleanly() {
        let mut doc = DocumentSession::new(
            Rope::from("hello world"),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        let mut store = AgentDecorationStore::default();
        store.add_ranges(
            &mut doc,
            "Claude",
            [BufferOffset::new(6)..BufferOffset::new(11)],
        );

        // Insert 3 bytes at start; tracked range shifts right by 3 bytes.
        let tx = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "hi ")])
            .with_origin(TransactionOrigin::User);
        doc.commit(
            Some(pane),
            &tx,
            Some(doc.revision()),
            Timestamp::from_millis(1),
        )
        .expect("commit");

        let snaps = store.snapshots(&doc);
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].client, "Claude");
        assert_eq!(snaps[0].range, BufferOffset::new(9)..BufferOffset::new(14));

        // After TTL expires, pruning removes and untracks.
        let future = Instant::now() + AGENT_DECORATION_TTL + Duration::from_secs(1);
        assert!(store.prune_expired(&mut doc, future));
        assert!(store.is_empty());
    }
}
