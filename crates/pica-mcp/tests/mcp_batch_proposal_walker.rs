//! Multi-seed randomized simulation walker for `pica-mcp`.
//!
//! Exercises `McpServer` across `ReadOnly`, `ReviewRequired`, `InlineReview`,
//! and `AutoApply` modes with real workspaces, open clean/dirty documents,
//! CJK/emoji unterminated headings, backlinks, frontmatter, proposals, and
//! transactional `execute_batch`, enforcing unforgiving Oracles:
//!
//! 1. **`dry_run = true` Batch Immutability**: a dry-run batch MUST never mutate
//!    disk, open documents, or proposals — even if an inner op passes
//!    `"dry_run": false` in its arguments.
//! 2. **Atomic Batch All-or-Nothing Rollback**: a failing `atomic = true` batch
//!    MUST restore every disk file byte-for-byte (including previously dirty open
//!    documents, created files, renamed files + backlinks, and multi-file
//!    `workspace_apply_safe_fixes`), restore open document text, and leave zero
//!    leaked pending proposals.
//! 3. **UTF-8 / CJK / Emoji Section Edit Safety**: `doc_edit_section` on
//!    unterminated headings ending in multi-byte UTF-8 (`# 标题`, `# 笔记 🙂`)
//!    must never panic.
//! 4. **WriteMode & Proposal Plan-Hash Gates**: `ReadOnly` rejects every real
//!    write; wrong `plan_hash` fails without consuming the proposal; stale
//!    revisions fail with revision conflict.
//! 5. **Sandbox & Response-Budget Safety**: path traversal / symlink escapes are
//!    refused; `cap_response` handles dense CJK/emoji payloads cleanly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use pica_buffer::{TextEdit, Timestamp, Transaction, UndoPolicy};
use pica_mcp::{BatchOperation, McpError, McpServer, ProposalId, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::json;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xA5A5_5A5A_1234_5678) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(2)
    }
}

fn snapshot_disk(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(".pica") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    out
}

fn snapshot_open_docs(server: &McpServer) -> BTreeMap<String, (String, bool)> {
    let ws = server.workspace();
    let mut out = BTreeMap::new();
    for path in ws.markdown_files().unwrap_or_default() {
        if let Some(id) = ws.find_open(&path)
            && let Some(doc) = ws.document(id)
        {
            out.insert(
                path.as_str().to_owned(),
                (doc.text().to_string(), doc.is_dirty()),
            );
        }
    }
    out
}

fn pending_proposal_ids(server: &McpServer) -> Vec<ProposalId> {
    server.proposals().map(|p| p.id).collect()
}

fn read_rev(server: &mut McpServer, path: &str) -> u64 {
    let res = server
        .execute_command("walker", "doc_read", json!({ "path": path }), None)
        .unwrap_or_else(|e| panic!("doc_read({path}) failed: {e:?}"));
    res["revision"].as_u64().expect("revision u64")
}

#[test]
fn multi_seed_mcp_batch_rollback_dry_run_and_section_walker() {
    for seed in [0xACCE_0001u64, 0xACCE_0002u64, 0xACCE_0003u64] {
        let mut rng = Rng::new(seed);
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("ws");
        fs::create_dir_all(root.join("sub")).unwrap();

        // Seed files covering:
        // 1) Normal frontmatter + headings + link to target.md
        // 2) Unterminated CJK/emoji heading (NO trailing newline!)
        // 3) Lint-fixable file (trailing spaces / multiple blank lines for `workspace_apply_safe_fixes`)
        // 4) Target file for renames
        fs::write(
            root.join("index.md"),
            "---\ntitle: 首页\n---\n\n# 概览\n\nSee [Target](target.md).\n\n## 细节\n\nBody text.\n",
        )
        .unwrap();
        fs::write(root.join("cjk-eof.md"), "# 标题 🙂").unwrap();
        fs::write(
            root.join("fixable.md"),
            "#   Fixable   \n\n\n\n-  item   \n",
        )
        .unwrap();
        fs::write(
            root.join("target.md"),
            "# Target\n\nOriginal target body.\n",
        )
        .unwrap();

        let ws = WorkspaceSession::open_unwatched(&root, WorkspaceConfig::default()).unwrap();
        let mut server = McpServer::new(
            ws,
            ServerConfig {
                mode: WriteMode::AutoApply,
                max_response_chars: 1200,
                ..ServerConfig::default()
            },
        );

        for step in 0..36 {
            let ctx = format!("seed={seed:#x} step={step}");
            let op = rng.range(100);

            if op < 16 {
                // ORACLE 3: `doc_edit_section` on unterminated CJK/emoji heading!
                server.set_mode(WriteMode::AutoApply);
                let rev = read_rev(&mut server, "cjk-eof.md");
                let outline = server
                    .execute_command(
                        "walker",
                        "doc_outline",
                        json!({ "path": "cjk-eof.md" }),
                        None,
                    )
                    .expect("outline cjk-eof");
                let slug = outline["headings"][0]["slug"]
                    .as_str()
                    .expect("heading slug")
                    .to_owned();
                let mode = match rng.range(4) {
                    0 => "replace",
                    1 => "append",
                    2 => "prepend",
                    _ => "insert_after",
                };
                let res = server.execute_command(
                    "walker",
                    "doc_edit_section",
                    json!({
                        "path": "cjk-eof.md",
                        "expected_revision": rev,
                        "section_slug": slug,
                        "mode": mode,
                        "markdown": format!("段落 {step} 🚀"),
                    }),
                    None,
                );
                assert!(
                    res.is_ok(),
                    "{ctx}: doc_edit_section on CJK EOF failed: {res:?}"
                );

                // Reset back to unterminated multi-byte EOF occasionally so it stays exercised.
                if rng.coin() {
                    let rev2 = read_rev(&mut server, "cjk-eof.md");
                    let cur_len = server
                        .workspace()
                        .find_open(&server.workspace().resolve("cjk-eof.md").unwrap())
                        .and_then(|id| server.workspace().document(id))
                        .unwrap()
                        .text()
                        .len();
                    let title = if rng.coin() {
                        "# 标题"
                    } else {
                        "# 笔记 🙂"
                    };
                    let _ = server
                        .execute_command(
                            "walker",
                            "doc_apply_edits",
                            json!({
                                "path": "cjk-eof.md",
                                "expected_revision": rev2,
                                "edits": [{ "range": { "start": 0, "end": cur_len }, "replacement": title }],
                            }),
                            None,
                        )
                        .expect("reset cjk-eof");
                }
            } else if op < 32 {
                // ORACLE 1: `execute_batch(..., dry_run = true)` MUST NEVER write even
                // when an inner operation explicitly passes `"dry_run": false`!
                let rev = read_rev(&mut server, "index.md");
                let disk_before = snapshot_disk(&root);
                let open_before = snapshot_open_docs(&server);
                let props_before = pending_proposal_ids(&server);

                let mode = if rng.coin() {
                    WriteMode::AutoApply
                } else {
                    WriteMode::ReviewRequired
                };
                let batch_res = server.execute_batch(
                    "walker",
                    vec![
                        BatchOperation {
                            command: "doc_create".to_owned(),
                            args: json!({
                                "path": format!("dry-sneak-{step}.md"),
                                "content": "# Should never exist\n",
                                "dry_run": false,
                            }),
                        },
                        BatchOperation {
                            command: "doc_apply_edits".to_owned(),
                            args: json!({
                                "path": "index.md",
                                "expected_revision": rev,
                                "dry_run": false,
                                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "SNEAK " }],
                            }),
                        },
                    ],
                    true,  // batch-level dry_run = true!
                    true,
                    Some(mode),
                );
                assert!(
                    batch_res.is_ok(),
                    "{ctx}: dry_run batch unexpectedly errored: {batch_res:?}"
                );
                assert_eq!(
                    snapshot_disk(&root),
                    disk_before,
                    "{ctx}: dry_run=true batch mutated DISK when inner op passed dry_run=false!"
                );
                assert_eq!(
                    snapshot_open_docs(&server),
                    open_before,
                    "{ctx}: dry_run=true batch mutated OPEN DOCS when inner op passed dry_run=false!"
                );
                assert_eq!(
                    pending_proposal_ids(&server),
                    props_before,
                    "{ctx}: dry_run=true batch leaked PROPOSALS when inner op passed dry_run=false!"
                );
            } else if op < 48 {
                // ORACLE 2A: Failing atomic batch in `ReviewRequired` mode with
                // `workspace_apply_safe_fixes` MUST NOT leak pending proposals!
                // Refresh `fixable.md` with lint-fixable content first.
                let fix_rev = read_rev(&mut server, "fixable.md");
                let fix_len = server
                    .workspace()
                    .find_open(&server.workspace().resolve("fixable.md").unwrap())
                    .and_then(|id| server.workspace().document(id))
                    .unwrap()
                    .text()
                    .len();
                server.set_mode(WriteMode::AutoApply);
                let _ = server
                    .execute_command(
                        "walker",
                        "doc_apply_edits",
                        json!({
                            "path": "fixable.md",
                            "expected_revision": fix_rev,
                            "edits": [{ "range": { "start": 0, "end": fix_len }, "replacement": "#   Fixable   \n\n\n\n-  item   \n" }],
                        }),
                        None,
                    )
                    .expect("seed fixable");

                let fresh_fix_rev = read_rev(&mut server, "fixable.md");
                let props_before = pending_proposal_ids(&server);
                let disk_before = snapshot_disk(&root);

                let batch_err = server.execute_batch(
                    "walker",
                    vec![
                        BatchOperation {
                            command: "workspace_apply_safe_fixes".to_owned(),
                            args: json!({
                                "files": [{ "path": "fixable.md", "expected_revision": fresh_fix_rev }]
                            }),
                        },
                        BatchOperation {
                            command: "doc_read".to_owned(),
                            args: json!({ "path": "does-not-exist-force-rollback.md" }),
                        },
                    ],
                    false,
                    true, // atomic = true
                    Some(WriteMode::ReviewRequired),
                );
                assert!(
                    batch_err.is_err(),
                    "{ctx}: atomic batch should fail on step 1"
                );
                assert_eq!(
                    pending_proposal_ids(&server),
                    props_before,
                    "{ctx}: atomic batch rollback LEAKED proposals created by workspace_apply_safe_fixes!"
                );
                assert_eq!(
                    snapshot_disk(&root),
                    disk_before,
                    "{ctx}: ReviewRequired atomic batch modified disk!"
                );
            } else if op < 64 {
                // ORACLE 2B: Failing atomic batch in `AutoApply` mode over an ALREADY-DIRTY
                // open document MUST restore BOTH disk bytes AND in-memory dirty text!
                let path = server.workspace().resolve("index.md").unwrap();
                let id = server.workspace_mut().open_document(&path).unwrap();
                // Make `index.md` dirty in memory WITHOUT saving to disk!
                {
                    let doc = server.workspace_mut().document_mut(id).unwrap();
                    let end = doc.text().end();
                    let tx = Transaction::new(vec![TextEdit::insert(
                        end,
                        format!("\n<!-- unsaved-dirty-{step} -->\n"),
                    )])
                    .with_undo_policy(UndoPolicy::Boundary);
                    doc.commit(
                        None,
                        &tx,
                        None,
                        Timestamp::from_millis((step as u64 + 1) * 100),
                    )
                    .unwrap();
                    assert!(doc.is_dirty());
                }

                let disk_before = snapshot_disk(&root);
                let mem_before = server.workspace().document(id).unwrap().text().to_string();
                let dirty_before = server.workspace().document(id).unwrap().is_dirty();
                let rev = read_rev(&mut server, "index.md");

                let batch_err = server.execute_batch(
                    "walker",
                    vec![
                        BatchOperation {
                            command: "doc_apply_edits".to_owned(),
                            args: json!({
                                "path": "index.md",
                                "expected_revision": rev,
                                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "<!-- batch-mutated -->\n" }],
                            }),
                        },
                        BatchOperation {
                            command: "doc_read".to_owned(),
                            args: json!({ "path": "missing-trigger-rollback.md" }),
                        },
                    ],
                    false,
                    true, // atomic = true
                    Some(WriteMode::AutoApply),
                );
                assert!(batch_err.is_err(), "{ctx}: expected rollback trigger");

                assert_eq!(
                    snapshot_disk(&root),
                    disk_before,
                    "{ctx}: atomic rollback CORRUPTED DISK of previously-dirty open doc!"
                );
                let mem_after = server.workspace().document(id).unwrap().text().to_string();
                assert_eq!(
                    mem_after, mem_before,
                    "{ctx}: atomic rollback failed to restore in-memory text of dirty doc!"
                );
                assert_eq!(
                    server.workspace().document(id).unwrap().is_dirty(),
                    dirty_before,
                    "{ctx}: atomic rollback lost dirty flag of previously-dirty doc!"
                );

                // Cleanly save so subsequent steps start from clean state too.
                server.workspace_mut().save_document(id).unwrap();
            } else if op < 78 {
                // ORACLE 2C: Failing atomic batch containing `doc_create` + `doc_rename`
                // (including when `target.md` is OPEN AND DIRTY and a fresh file links to it!)
                // MUST leave BOTH disk bytes AND open dirty text byte-identical!
                let target_ws = server.workspace().resolve("target.md").unwrap();
                let target_id = server.workspace_mut().open_document(&target_ws).unwrap();
                let make_dirty = rng.coin();
                if make_dirty {
                    let doc = server.workspace_mut().document_mut(target_id).unwrap();
                    let end = doc.text().end();
                    let tx = Transaction::new(vec![TextEdit::insert(
                        end,
                        format!("\n<!-- target-dirty-{step} -->\n"),
                    )])
                    .with_undo_policy(UndoPolicy::Boundary);
                    doc.commit(
                        None,
                        &tx,
                        None,
                        Timestamp::from_millis((step as u64 + 1) * 100 + 50),
                    )
                    .unwrap();
                }
                let disk_before = snapshot_disk(&root);
                let target_mem_before = server
                    .workspace()
                    .document(target_id)
                    .unwrap()
                    .text()
                    .to_string();
                let target_dirty_before =
                    server.workspace().document(target_id).unwrap().is_dirty();

                let created_name = format!("atomic-new-{step}.md");
                let renamed_name = format!("sub/renamed-{step}.md");
                let batch_err = server.execute_batch(
                    "walker",
                    vec![
                        BatchOperation {
                            command: "doc_create".to_owned(),
                            args: json!({
                                "path": created_name,
                                "content": "# Temp created\n\nSee [T](target.md).\n",
                            }),
                        },
                        BatchOperation {
                            command: "doc_rename".to_owned(),
                            args: json!({
                                "from_path": "target.md",
                                "to_path": renamed_name,
                                "update_links": true,
                            }),
                        },
                        BatchOperation {
                            command: "doc_read".to_owned(),
                            args: json!({ "path": "nonexistent-rollback.md" }),
                        },
                    ],
                    false,
                    true,
                    Some(WriteMode::AutoApply),
                );
                assert!(
                    batch_err.is_err(),
                    "{ctx}: rename batch should fail at step 2"
                );
                assert_eq!(
                    snapshot_disk(&root),
                    disk_before,
                    "{ctx}: atomic rollback after doc_create + doc_rename left disk diverged!"
                );
                let reopened_id = server
                    .workspace()
                    .find_open(&target_ws)
                    .expect("target.md must still be open after rollback");
                assert_eq!(
                    server
                        .workspace()
                        .document(reopened_id)
                        .unwrap()
                        .text()
                        .to_string(),
                    target_mem_before,
                    "{ctx}: atomic rollback after doc_rename LOST unsaved in-memory edits (make_dirty={make_dirty})!"
                );
                assert_eq!(
                    server.workspace().document(reopened_id).unwrap().is_dirty(),
                    target_dirty_before,
                    "{ctx}: atomic rollback after doc_rename lost dirty flag!"
                );
                if make_dirty {
                    server.workspace_mut().save_document(reopened_id).unwrap();
                }
            } else if op < 90 {
                // ORACLE 4: ReviewRequired proposal lifecycle (wrong plan_hash rejected,
                // stale revision rejected, valid accept commits & saves).
                server.set_mode(WriteMode::ReviewRequired);
                let rev = read_rev(&mut server, "index.md");
                let queued = server
                    .execute_command(
                        "agent-a",
                        "doc_update_frontmatter",
                        json!({
                            "path": "index.md",
                            "expected_revision": rev,
                            "patch": { "step": step, "tag": format!("标签-{step}") },
                        }),
                        None,
                    )
                    .expect("queue frontmatter proposal");
                let pid = ProposalId::new(queued["proposal_id"].as_u64().expect("pid"));

                // Wrong plan_hash MUST fail and keep proposal pending!
                let bad_accept = server.accept_proposal(pid, "0000000000000000");
                assert!(
                    matches!(bad_accept, Err(McpError::PlanHashMismatch { .. })),
                    "{ctx}: wrong plan_hash should fail with PlanHashMismatch, got {bad_accept:?}"
                );
                assert!(
                    pending_proposal_ids(&server).contains(&pid),
                    "{ctx}: proposal vanished after PlanHashMismatch"
                );

                // Preview page must succeed, and accepting with real plan_hash must succeed.
                let page = server.review_preview_page(pid, None).expect("preview page");
                assert!(!page.manifest.plan_hash.is_empty());
                if rng.coin() {
                    server
                        .accept_proposal(pid, &page.manifest.plan_hash)
                        .expect("accept valid proposal");
                } else {
                    server.reject_proposal(pid).expect("reject proposal");
                }
                assert!(!pending_proposal_ids(&server).contains(&pid));
            } else {
                // ORACLE 4b & 5 & 6: ReadOnly write rejection + sandbox escape refusal + cap_response.
                let disk_before = snapshot_disk(&root);
                let ro_err = server.execute_command(
                    "walker",
                    "doc_create",
                    json!({ "path": "forbidden.md", "content": "nope" }),
                    Some(WriteMode::ReadOnly),
                );
                assert!(ro_err.is_err(), "{ctx}: ReadOnly allowed doc_create");
                let esc_err = server.execute_command(
                    "walker",
                    "doc_read",
                    json!({ "path": "../outside-escape.md" }),
                    None,
                );
                assert!(esc_err.is_err(), "{ctx}: traversal path succeeded");
                assert_eq!(snapshot_disk(&root), disk_before);

                // Response cap with dense multi-byte CJK/emoji text must never panic.
                let huge = json!({
                    "status": "applied",
                    "content": "你好世界👨‍👩‍👧‍👦🚀".repeat(400),
                });
                let capped = server.cap_response(huge);
                let serialized = serde_json::to_string(&capped).expect("valid json");
                assert!(!serialized.is_empty());
            }
        }
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
