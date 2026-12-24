//! L4 Transient-frame & timeline visual-consistency auditor (`T1–T4`, #599 §6.1).
//!
//! Unlike `audit_runtime` (which runs after `rt.settle()` and filters out exiting
//! elements), [`audit_transition_frames`] steps frame-by-frame at `16.6ms`
//! (`FRAME_DT`) WITHOUT settling first, catching mid-transition exit fade ghosts,
//! unexpected spring slides on document blocks, lingering 5s afterimage
//! highlights, zombie review bars, and overlapping translucent highlight spans.

use pica_workspace::DocumentId;
use rune::Runtime;

use super::{LayoutAuditReport, is_descendant_of, key_of};
use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::test_support::FRAME_DT;

fn is_document_block_or_review_key(k: &str) -> bool {
    let base = k
        .strip_prefix("pane-")
        .and_then(|rest| rest.split_once('-').map(|(_, tail)| tail))
        .unwrap_or(k);
    base.starts_with("vrow-")
        || base.starts_with("block-")
        || base.starts_with("mblk-")
        || base.starts_with("leaf-")
        || base.starts_with("agent-hunk-")
        || base.starts_with("agent-proposal-")
        || base.starts_with("agent-conflict-")
}

/// Steps `rt` across `1..=frames` intermediate 16.6ms frames (without calling
/// `rt.settle()` beforehand) and enforces transient invariants **T1–T4**:
///
/// - **T1**: Zero `el.exiting == true` block/leaf/text/diff elements inside any
///   `document-reading-column` subtree on any intermediate frame.
/// - **T2**: Zero `el.moving == true` document blocks, virtual rows, leaves, or
///   diff cards inside `document-reading-column` on any intermediate frame.
/// - **T3**: Frame-1 zero lingering `agent_decorations` after a terminal action
///   (`expect_cleared == true`) AND continuous `inline_review.total_count() ==
///   active_tracked_hunks` across open documents (zero zombie review bar).
/// - **T4**: Every active `agent_decorations` set and merged `agent_ranges` vector
///   is strictly sorted and pairwise disjoint (`prev.end <= next.start`).
#[must_use]
pub(crate) fn audit_transition_frames(
    rt: &mut Runtime<WorkbenchState>,
    doc_id: DocumentId,
    frames: usize,
    expect_cleared: bool,
    scenario: &str,
) -> LayoutAuditReport {
    let mut report = LayoutAuditReport::default();

    for frame_idx in 1..=frames.max(1) {
        let _ = rt.frame(FRAME_DT);
        let elements = rt.elements();
        report.total_elements = report.total_elements.max(elements.len());

        // Duplicate-key regression guard (#591 / #599).
        let dup_keys = rt.duplicate_keys();
        if !dup_keys.is_empty() {
            report.push(
                "T0_duplicate_keys",
                format!("[{scenario}] frame {frame_idx}: duplicate sibling keys: {dup_keys:?}"),
            );
        }

        let reading_col_paths: Vec<&str> = elements
            .iter()
            .filter(|el| {
                let k = key_of(el);
                k == "document-reading-column" || k.ends_with("-document-reading-column")
            })
            .map(|el| el.path.as_str())
            .collect();

        for el in &elements {
            let in_doc_col = reading_col_paths
                .iter()
                .any(|col_path| is_descendant_of(&el.path, col_path));
            if !in_doc_col {
                continue;
            }
            let k = key_of(el);
            let is_doc_node = is_document_block_or_review_key(k);
            // T1: Zero exiting block/leaf/text/diff ghosts inside document column.
            if el.exiting && (is_doc_node || el.text.is_some()) {
                report.push(
                    "T1_exiting_ghost",
                    format!(
                        "[{scenario}] frame {frame_idx}: exiting document ghost key={:?} path={} opacity={:.2} text={:?}",
                        el.key,
                        el.path,
                        el.opacity,
                        el.text.as_deref().map(|t| t.chars().take(32).collect::<String>())
                    ),
                );
            }
            // T2: Zero unexpected spring sliding on document blocks, virtual rows, or diff cards.
            if !el.exiting && el.moving && is_doc_node {
                report.push(
                    "T2_block_moving",
                    format!(
                        "[{scenario}] frame {frame_idx}: moving document block/card key={:?} path={} rect={:?} target={:?}",
                        el.key, el.path, el.rect, el.target
                    ),
                );
            }
        }

        // T3: Zero afterimages on frame 1 after terminal actions + zero zombie review bar.
        let active_tracked_hunks: usize = rt
            .state
            .workspace
            .open_documents()
            .filter_map(|(did, _)| {
                let doc = rt.state.workspace.document(did)?;
                Some(rt.state.app.inline_review.snapshots_for_doc(did, doc).len())
            })
            .sum();
        let total_count = rt.state.app.inline_review.total_count();
        if total_count != active_tracked_hunks {
            report.push(
                "T3_zombie_review_count",
                format!(
                    "[{scenario}] frame {frame_idx}: inline_review.total_count()={total_count} != active_tracked_hunks={active_tracked_hunks}"
                ),
            );
        }

        if let Some(doc) = rt.state.workspace.document(doc_id)
            && let Some(win) = rt.state.windows.get(MAIN_WINDOW_KEY)
        {
            let deco_snaps = win.sub.agent_decorations.snapshots_for_doc(doc_id, doc);
            if expect_cleared && frame_idx == 1 && !deco_snaps.is_empty() {
                report.push(
                    "T3_afterimage_decorations",
                    format!(
                        "[{scenario}] frame 1: expected zero agent_decorations after terminal action, found {}",
                        deco_snaps.len()
                    ),
                );
            }
            // T4: Both raw agent_decorations and merged agent_ranges must be strictly disjoint.
            for pair in deco_snaps.windows(2) {
                if pair[0].range.end > pair[1].range.start {
                    report.push(
                        "T4_overlapping_decorations",
                        format!(
                            "[{scenario}] frame {frame_idx}: overlapping agent_decorations {:?} and {:?}",
                            pair[0].range, pair[1].range
                        ),
                    );
                }
            }
            let inline_hunks = rt.state.app.inline_review.snapshots_for_doc(doc_id, doc);
            let mut raw_ranges: Vec<_> = deco_snaps.into_iter().map(|s| s.range).collect();
            raw_ranges.extend(rt.state.app.inline_review.inserted_buffer_ranges_cached(
                doc_id,
                doc.revision().get(),
                &inline_hunks,
            ));
            let merged = crate::editor_decorations::merge_non_overlapping_ranges(raw_ranges);
            for pair in merged.windows(2) {
                if pair[0].end > pair[1].start {
                    report.push(
                        "T4_overlapping_agent_ranges",
                        format!(
                            "[{scenario}] frame {frame_idx}: overlapping merged agent_ranges {:?} and {:?}",
                            pair[0], pair[1]
                        ),
                    );
                }
            }
        }
    }

    report
}
