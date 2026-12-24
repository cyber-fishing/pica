//! Adversarial `proptest` property tests for `InlineReviewStore`,
//! `AgentDecorationStore`, `DocStableIds`, and `VirtualHeightTable` (#599 §6.3).
//!
//! Exercises random edit sequences featuring partial overlaps, reverse nesting,
//! enclosing 5+ existing hunks, zero-width pure deletions, pure insertions,
//! UTF-8 / CJK / emoji char boundaries, >32 `LINEAGE_DEPTH` bursts, >64-block
//! virtualization crossings, and interleaved disk reloads.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction, TransactionOrigin};
use pica_editor::ProjectionPolicy;
use pica_mcp::WriteMode;
use pica_workspace::WorkspaceConfig;
use proptest::prelude::*;

use crate::agent_inline_review::InlineReviewStore;
use crate::editor_decorations::AgentDecorationStore;
use crate::ipc_mcp_host::LiveWorkspace;
use crate::state::{HeightEnvStamp, VirtualHeightTable};
use crate::test_support::write_workspace_file;

#[derive(Clone, Debug)]
enum RawOp {
    /// Replace `[start_pct..end_pct]` with `replacement_idx` (covers partial overlap,
    /// enclosing N hunks, pure deletion when empty, and pure insertion when start==end).
    Edit {
        start_pct: u8,
        span_pct: u8,
        replacement_kind: u8,
    },
    /// Insert a brand-new Markdown paragraph at top or bottom (exercises structural shifts).
    InsertBlock { at_top: bool, salt: u8 },
}

fn replacement_for(kind: u8, step: usize) -> String {
    match kind % 6 {
        0 => String::new(), // pure deletion
        1 => format!("中文字段{step}🙂"),
        2 => format!("alpha_{step} $x_{{{step}}}^2$"),
        3 => format!("\n\n## 插入标题 {step}\n\n新段落内容 {step}。\n\n"),
        4 => format!("**强调{step}**"),
        _ => format!("v{step}"),
    }
}

fn snap_char_boundary(s: &str, raw: usize) -> usize {
    let mut i = raw.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn raw_op_strategy() -> impl Strategy<Value = RawOp> {
    prop_oneof![
        (0u8..=100, 0u8..=45, 0u8..=12).prop_map(|(start_pct, span_pct, replacement_kind)| {
            RawOp::Edit {
                start_pct,
                span_pct,
                replacement_kind,
            }
        }),
        (any::<bool>(), any::<u8>()).prop_map(|(at_top, salt)| RawOp::InsertBlock { at_top, salt }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn prop_inline_review_and_decorations_coalesce_and_revert_exact(
        ops in prop::collection::vec(raw_op_strategy(), 8..42),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let initial = "# 初始标题 🙂\n\n第一段包含 **粗体** 和 $E=mc^2$ 公式。\n\n第二段正文 alpha beta gamma delta。\n\n第三段收尾内容，用于多段包覆与纯删除对抗。\n";
        write_workspace_file(tmp.path(), "prop.md", initial);
        let mut ws = LiveWorkspace::open_unwatched(
            tmp.path(),
            WorkspaceConfig::default(),
            WriteMode::InlineReview,
            true,
        )
        .unwrap();
        let path = ws.resolve("prop.md").unwrap();
        let doc_id = ws.open_document(&path).unwrap();
        let mut review = InlineReviewStore::default();
        let mut decos = AgentDecorationStore::default();

        for (step, op) in ops.iter().enumerate() {
            let text_now = ws.document(doc_id).unwrap().text().to_string();
            let (start, end, replacement) = match *op {
                RawOp::Edit {
                    start_pct,
                    span_pct,
                    replacement_kind,
                } => {
                    let s = snap_char_boundary(
                        &text_now,
                        (text_now.len() * usize::from(start_pct)) / 100,
                    );
                    let e = snap_char_boundary(
                        &text_now,
                        s.saturating_add((text_now.len() * usize::from(span_pct)) / 100),
                    )
                    .max(s);
                    (s, e, replacement_for(replacement_kind, step))
                }
                RawOp::InsertBlock { at_top, salt } => {
                    let pos = if at_top { 0 } else { text_now.len() };
                    (
                        pos,
                        pos,
                        format!("\n\n新增块-{step}-{salt}：包含中文与 emoji 🚀。\n\n"),
                    )
                }
            };
            if start == end && replacement.is_empty() {
                continue;
            }
            let rev = ws
                .mcp_mut()
                .execute_command(
                    "prop-agent",
                    "doc_read",
                    serde_json::json!({ "path": "prop.md" }),
                    None,
                )
                .unwrap()["revision"]
                .as_u64()
                .unwrap();
            let _ = ws
                .mcp_mut()
                .execute_command(
                    "prop-agent",
                    "doc_apply_edits",
                    serde_json::json!({
                        "path": "prop.md",
                        "expected_revision": rev,
                        "edits": [{
                            "range": { "start": start, "end": end },
                            "replacement": replacement,
                        }],
                    }),
                    Some(WriteMode::InlineReview),
                )
                .unwrap();
            let changes = ws.mcp_mut().take_agent_changes();
            for change in &changes {
                review.record_change(&mut ws, change);
                if let Some(doc) = ws.document_mut(doc_id) {
                    decos.record_change_for_doc(doc_id, doc, change);
                }
            }

            // Invariants after EVERY single step:
            let doc = ws.document(doc_id).unwrap();
            let snaps = review.snapshots_for_doc(doc_id, doc);
            prop_assert_eq!(
                review.total_count(),
                snaps.len(),
                "total_count must match live tracked snapshot count"
            );
            for pair in snaps.windows(2) {
                prop_assert!(
                    pair[0].range.end <= pair[1].range.start,
                    "coalesced inline review hunks must be strictly disjoint: {:?} vs {:?}",
                    pair[0].range,
                    pair[1].range
                );
            }
            let deco_snaps = decos.snapshots_for_doc(doc_id, doc);
            for pair in deco_snaps.windows(2) {
                prop_assert!(
                    pair[0].range.end <= pair[1].range.start,
                    "agent_decorations must be strictly disjoint: {:?} vs {:?}",
                    pair[0].range,
                    pair[1].range
                );
            }
        }

        // Reverting all pending hunks MUST restore the exact byte-for-byte initial document!
        let _ = review.revert_all(&mut ws, Timestamp::from_millis(999));
        let restored = ws.document(doc_id).unwrap().text().to_string();
        prop_assert_eq!(restored, initial);
        prop_assert_eq!(review.total_count(), 0);
    }

    #[test]
    fn prop_stable_ids_and_virtual_heights_survive_structural_bursts(
        edits in prop::collection::vec((0u8..=2, any::<bool>(), 0u8..=100), 10..48),
    ) {
        let mut md = String::new();
        for i in 0..70 {
            md.push_str(&format!("Paragraph {i}: baseline content.\n\n"));
        }
        let (_tmp, mut state, ids) = crate::test_support::TestWorkbench::new()
            .unwatched()
            .with_file("topo.md", &md)
            .open_markdown("topo.md")
            .into_state_and_ids();
        let doc_id = ids[0];
        let pane_id = state.windows[crate::state::MAIN_WINDOW_KEY]
            .active_pane_id(doc_id)
            .unwrap();
        let ws = &mut state.workspace;
        let stamp = HeightEnvStamp {
            width_bucket: 640,
            theme_epoch: 1,
            policy: ProjectionPolicy::LiveWysiwyg,
            inline_review_gen: 0,
            proposal_sig: 0,
            diff_mode_tag: 0,
        };
        let mut tbl = VirtualHeightTable::default();
        {
            let doc = ws.document(doc_id).unwrap();
            let _ = tbl.sync_syntax(doc_id, pane_id, stamp, doc.syntax(), doc.text());
            for idx in 0..doc.syntax().top_level_count() {
                tbl.record(doc_id, pane_id, stamp, idx, 24.0 + idx as f32);
            }
        }

        for (step, (kind, is_math, pos_pct)) in edits.into_iter().enumerate() {
            let edit_opt = {
                let doc = ws.document(doc_id).unwrap();
                let count = doc.syntax().top_level_count();
                if count == 0 {
                    None
                } else {
                    let target_blk = ((count - 1) * usize::from(pos_pct)) / 100;
                    doc.syntax().top_level_range(target_blk).map(|range| match kind {
                        0 => {
                            let body = if is_math {
                                format!("$$\nx_{{{step}}} = {step}\n$$\n\n")
                            } else {
                                format!("Inserted block {step} 中文.\n\n")
                            };
                            TextEdit::insert(range.start, body)
                        }
                        1 if count > 4 => TextEdit::replace(range, String::new()),
                        _ => {
                            let body = if is_math {
                                format!("$$\ny_{{{step}}} = {step} + 1\n$$\n")
                            } else {
                                format!("Updated block {step} text.\n")
                            };
                            TextEdit::replace(range, body)
                        }
                    })
                }
            };
            let Some(edit) = edit_opt else {
                continue;
            };

            let tx = Transaction::new(vec![edit]).with_origin(TransactionOrigin::Agent {
                client: "proptest".to_owned(),
            });
            ws.document_mut(doc_id)
                .unwrap()
                .commit(None, &tx, None, Timestamp::from_millis(10 + step as u64))
                .unwrap();

            let doc = ws.document(doc_id).unwrap();
            let _ = tbl.sync_syntax(doc_id, pane_id, stamp, doc.syntax(), doc.text());

            // Every block must have a unique monotonic stable_id and exact reverse lookup.
            let new_count = doc.syntax().top_level_count();
            let mut seen = HashSet::with_capacity(new_count);
            for i in 0..new_count {
                let sid = tbl.stable_id(doc_id, i);
                prop_assert!(seen.insert(sid), "duplicate stable_id {sid} at block {i}");
                prop_assert_eq!(tbl.block_index_of(doc_id, sid), Some(i));
            }
            for i in 0..new_count {
                if tbl.get(doc_id, pane_id, stamp, i).is_none() {
                    tbl.record(doc_id, pane_id, stamp, i, 28.0);
                }
            }
        }
    }
}

#[test]
fn disk_reload_clears_all_tracked_dependents_without_zombies() {
    let tmp = tempfile::tempdir().unwrap();
    write_workspace_file(
        tmp.path(),
        "reload.md",
        "# Title\n\nAlpha line.\n\nBeta line.\n",
    );
    let mut ws = LiveWorkspace::open_unwatched(
        tmp.path(),
        WorkspaceConfig::default(),
        WriteMode::InlineReview,
        true,
    )
    .unwrap();
    let path = ws.resolve("reload.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();
    let mut review = InlineReviewStore::default();
    let mut decos = AgentDecorationStore::default();

    for i in 0..5usize {
        let rev = ws
            .mcp_mut()
            .execute_command(
                "agent",
                "doc_read",
                serde_json::json!({ "path": "reload.md" }),
                None,
            )
            .unwrap()["revision"]
            .as_u64()
            .unwrap();
        let _ = ws
            .mcp_mut()
            .execute_command(
                "agent",
                "doc_apply_edits",
                serde_json::json!({
                    "path": "reload.md",
                    "expected_revision": rev,
                    "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": format!("Line {i}\n") }],
                }),
                Some(WriteMode::InlineReview),
            )
            .unwrap();
        for ch in ws.mcp_mut().take_agent_changes() {
            review.record_change(&mut ws, &ch);
            if let Some(doc) = ws.document_mut(doc_id) {
                decos.record_change_for_doc(doc_id, doc, &ch);
            }
        }
    }
    assert!(review.total_count() > 0);
    assert!(!decos.is_empty());

    // Simulate external disk reload and clear tracked dependents.
    write_workspace_file(tmp.path(), "reload.md", "# Fresh From Disk\n");
    let _ = ws.reload_document_from_disk(doc_id).unwrap();
    review.clear_document(&mut ws, doc_id);
    if let Some(doc) = ws.document_mut(doc_id) {
        decos.clear_for_doc(doc_id, Some(doc));
    }

    let doc = ws.document(doc_id).unwrap();
    assert_eq!(review.total_count(), 0);
    assert!(review.snapshots_for_doc(doc_id, doc).is_empty());
    assert!(decos.snapshots_for_doc(doc_id, doc).is_empty());

    // Verify fresh post-reload user edit does not panic or revive any zombie state.
    let doc_mut = ws.document_mut(doc_id).unwrap();
    let tx = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "X")]);
    doc_mut
        .commit(None, &tx, None, Timestamp::from_millis(100))
        .unwrap();
    assert_eq!(review.total_count(), 0);
}
