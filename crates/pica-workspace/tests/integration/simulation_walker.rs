//! Multi-seed, coverage-guided randomized simulation walker for `pica-workspace`.
//!
//! Interleaves real editing, two-phase atomic saves, external disk modifications,
//! disk reloads, reference-rewriting renames, crash recovery drafts/restarts,
//! multi-device zero-intrusion sidecar presentation & W3C comments, orphan scans,
//! and 10% illegal/fault probes against a lockstep shadow model with `ddmin`
//! shrinking.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::{
    BlockPresentation, CellMerge, CommentStatus, DiskState, DocumentId, NewCommentInput,
    NewReplyInput, RecoveryDraft, RecoveryError, RecoveryStore, SaveOutcome, SidecarError,
    SidecarStore, SidecarWorkspaceMode, TablePresentation, TextQuoteSelector, WorkspaceConfig,
    WorkspaceError, WorkspaceSession, compute_document_fingerprints, is_sidecar_rel,
    scan_orphaned_sidecars,
};

const ACTIVE_DOC_REL: &str = "notes/主文档.md";
const TARGET_A_REL: &str = "notes/link-target.md";
const TARGET_B_REL: &str = "notes/目标 笔记🙂.md";
const PINNED_REL: &str = "notes/pinned.md";
const PINNED_BYTES: &[u8] = b"\xEF\xBB\xBF# Pinned \xE5\x8F\x82\xE8\x80\x83\r\nNever mutated.\r\n";
const QUOTE_ANCHOR: &str = "核心契约绝不修改字节";

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self((seed) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn chance_percent(&mut self, pct: u64) -> bool {
        (self.next_u64() % 100) < pct
    }
}

fn render_doc(version: u32, link_target_name: &str, body_note: &str) -> String {
    format!(
        "# 架构模拟 v{version} 🙂\r\n\r\n\
         {QUOTE_ANCHOR}，查看 [目标]({link_target_name})。\r\n\r\n\
         | 列A | 列B |\r\n| --- | --- |\r\n| 值1 | {body_note} |\r\n\r\n\
         ```rust\r\nfn sim_step() -> u32 {{ {version} }}\r\n```\r\n"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SimOp {
    EditActiveDoc,
    SaveActiveDoc,
    ExternalDiskModify,
    ReloadFromDisk,
    RenameTargetWithRefs,
    CaptureRecoveryDraft,
    CrashRestartAndRestore,
    SidecarWritePresentation,
    SidecarCommentLifecycle,
    SidecarPruneAndOrphanScan,
    RestoreDiskBytesRollback,
    ReconcileWithDisk,
}

impl SimOp {
    const ALL: [Self; 12] = [
        Self::EditActiveDoc,
        Self::SaveActiveDoc,
        Self::ExternalDiskModify,
        Self::ReloadFromDisk,
        Self::RenameTargetWithRefs,
        Self::CaptureRecoveryDraft,
        Self::CrashRestartAndRestore,
        Self::SidecarWritePresentation,
        Self::SidecarCommentLifecycle,
        Self::SidecarPruneAndOrphanScan,
        Self::RestoreDiskBytesRollback,
        Self::ReconcileWithDisk,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum IllegalProbe {
    EscapeResolve,
    SingleFileSidecar,
    InvalidSidecarArgs,
    DirtyRecoveryRestore,
    CorruptRecoverySentinel,
}

impl IllegalProbe {
    const ALL: [Self; 5] = [
        Self::EscapeResolve,
        Self::SingleFileSidecar,
        Self::InvalidSidecarArgs,
        Self::DirtyRecoveryRestore,
        Self::CorruptRecoverySentinel,
    ];
}

struct WorkspaceSim {
    _tmp: tempfile::TempDir,
    ws: WorkspaceSession,
    recovery: RecoveryStore,
    recovery_dir: std::path::PathBuf,
    active_id: DocumentId,
    dev_a: SidecarStore,
    dev_b: SidecarStore,
    // Lockstep shadow model
    expected_disk_bytes: Vec<u8>,
    disk_diverged: bool,
    target_renamed: bool,
    has_draft: bool,
    draft_base_diverged: bool,
    live_comments: Vec<String>,
    has_sidecar_meta: bool,
    edit_seq: u32,
    ext_seq: u32,
    clock_ms: u64,
}

impl WorkspaceSim {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let ws_root = tmp.path().join("ws");
        let recovery_dir = tmp.path().join("recovery");
        fs::create_dir_all(ws_root.join("notes")).unwrap();
        let initial = render_doc(0, "link-target.md", "初始");
        let mut initial_bytes = b"\xEF\xBB\xBF".to_vec();
        initial_bytes.extend_from_slice(initial.as_bytes());
        fs::write(ws_root.join(ACTIVE_DOC_REL), &initial_bytes).unwrap();
        fs::write(ws_root.join(TARGET_A_REL), "# Target\r\n").unwrap();
        fs::write(ws_root.join(PINNED_REL), PINNED_BYTES).unwrap();
        fs::write(
            ws_root.join("bom-hidden.md"),
            "\u{FEFF}---\r\npublish: false\r\n---\r\n# Hidden BOM\r\n",
        )
        .unwrap();

        let mut ws =
            WorkspaceSession::open_unwatched(&ws_root, WorkspaceConfig::default()).unwrap();
        let active_path = ws.resolve(ACTIVE_DOC_REL).unwrap();
        let active_id = ws.open_document(&active_path).unwrap();
        let dev_a = ws.sidecar_store("dev-a").unwrap();
        let dev_b = ws.sidecar_store("dev-b").unwrap();

        Self {
            _tmp: tmp,
            ws,
            recovery: RecoveryStore::new(recovery_dir.clone()),
            recovery_dir,
            active_id,
            dev_a,
            dev_b,
            expected_disk_bytes: initial_bytes,
            disk_diverged: false,
            target_renamed: false,
            has_draft: false,
            draft_base_diverged: false,
            live_comments: Vec::new(),
            has_sidecar_meta: false,
            edit_seq: 0,
            ext_seq: 0,
            clock_ms: 1_000,
        }
    }

    fn current_target_name(&self) -> &'static str {
        if self.target_renamed {
            "目标%20笔记🙂.md"
        } else {
            "link-target.md"
        }
    }

    fn fingerprint(&self) -> String {
        let dirty = self.ws.document(self.active_id).unwrap().is_dirty();
        format!(
            "dirty={}|div={}|ren={}|draft={}|cm={}|meta={}",
            u8::from(dirty),
            u8::from(self.disk_diverged),
            u8::from(self.target_renamed),
            u8::from(self.has_draft),
            self.live_comments.len().min(3),
            u8::from(self.has_sidecar_meta),
        )
    }

    fn apply_op(&mut self, op: SimOp) -> Result<(), String> {
        self.clock_ms += 17;
        match op {
            SimOp::EditActiveDoc => {
                self.edit_seq += 1;
                let next_text = render_doc(
                    self.edit_seq,
                    self.current_target_name(),
                    &format!("编辑{}", self.edit_seq),
                );
                let doc = self.ws.document_mut(self.active_id).unwrap();
                let edit = TextEdit::replace(BufferOffset::ZERO..doc.text().end(), next_text);
                doc.commit(
                    None,
                    &Transaction::new(vec![edit]),
                    None,
                    Timestamp::from_millis(self.clock_ms),
                )
                .map_err(|e| format!("edit commit failed: {e}"))?;
            }
            SimOp::SaveActiveDoc => {
                let plan = self
                    .ws
                    .begin_save(self.active_id)
                    .map_err(|e| format!("begin_save failed: {e}"))?;
                let mem_bytes = self.ws.document(self.active_id).unwrap().to_bytes();
                match plan.write() {
                    Ok(receipt) => {
                        if self.disk_diverged {
                            return Err(
                                "atomic save overwrote externally modified disk file!".into()
                            );
                        }
                        let outcome = self
                            .ws
                            .finish_save(receipt)
                            .map_err(|e| format!("finish_save failed: {e}"))?;
                        if outcome != SaveOutcome::Saved {
                            return Err(format!("expected SaveOutcome::Saved, got {outcome:?}"));
                        }
                        self.expected_disk_bytes = mem_bytes;
                        if self.has_draft {
                            self.draft_base_diverged = true;
                        }
                    }
                    Err(WorkspaceError::DiskChanged { .. }) => {
                        self.ws.cancel_save(self.active_id);
                        if !self.disk_diverged {
                            return Err("spurious DiskChanged when disk did not diverge!".into());
                        }
                    }
                    Err(err) => return Err(format!("unexpected save error: {err}")),
                }
            }
            SimOp::ExternalDiskModify => {
                self.ext_seq += 1;
                let ext_text = render_doc(
                    1000 + self.ext_seq,
                    self.current_target_name(),
                    &format!("外部改写{}", self.ext_seq),
                );
                let mut bytes = b"\xEF\xBB\xBF".to_vec();
                bytes.extend_from_slice(ext_text.as_bytes());
                fs::write(self.ws.root().join(ACTIVE_DOC_REL), &bytes).unwrap();
                self.expected_disk_bytes = bytes;
                self.disk_diverged = true;
                if self.has_draft {
                    self.draft_base_diverged = true;
                }
            }
            SimOp::ReloadFromDisk => {
                self.ws
                    .reload_document_from_disk(self.active_id)
                    .map_err(|e| format!("reload_document_from_disk failed: {e}"))?;
                self.disk_diverged = false;
                let reloaded = self.ws.document(self.active_id).unwrap().to_bytes();
                if reloaded != self.expected_disk_bytes {
                    return Err("reloaded document bytes diverged from disk!".into());
                }
            }
            SimOp::RenameTargetWithRefs => {
                let (from_rel, to_rel) = if self.target_renamed {
                    (TARGET_B_REL, TARGET_A_REL)
                } else {
                    (TARGET_A_REL, TARGET_B_REL)
                };
                let from = self.ws.resolve(from_rel).unwrap();
                let to = self.ws.resolve(to_rel).unwrap();
                let plan = self
                    .ws
                    .plan_rename_references(&from, &to)
                    .map_err(|e| format!("plan_rename_references failed: {e}"))?;
                self.ws
                    .apply_rename_references(plan)
                    .map_err(|e| format!("apply_rename_references failed: {e}"))?;
                self.target_renamed = !self.target_renamed;
            }
            SimOp::CaptureRecoveryDraft => {
                if let Some(draft) = RecoveryDraft::capture(&self.ws, self.active_id, self.clock_ms)
                    .map_err(|e| format!("capture draft failed: {e}"))?
                {
                    let stored = self
                        .recovery
                        .save(&draft)
                        .map_err(|e| format!("save draft failed: {e}"))?;
                    if !stored.is_file() {
                        return Err("saved recovery draft missing on disk".into());
                    }
                    let path = self.ws.resolve(ACTIVE_DOC_REL).unwrap();
                    let loaded = self
                        .recovery
                        .load(self.ws.root(), &path)
                        .map_err(|e| format!("load draft failed: {e}"))?;
                    if loaded != draft {
                        return Err("roundtripped recovery draft mismatch".into());
                    }
                    self.has_draft = true;
                    self.draft_base_diverged = self.disk_diverged;
                }
            }
            SimOp::CrashRestartAndRestore => {
                if self.has_draft {
                    let path = self.ws.resolve(ACTIVE_DOC_REL).unwrap();
                    let draft = self
                        .recovery
                        .load(self.ws.root(), &path)
                        .map_err(|e| format!("load draft for restore failed: {e}"))?;
                    let mut restarted = WorkspaceSession::open_unwatched(
                        self.ws.root(),
                        WorkspaceConfig::default(),
                    )
                    .map_err(|e| format!("restarted session open failed: {e}"))?;
                    match self.recovery.restore(&mut restarted, &draft) {
                        Ok(restored_id) => {
                            if self.draft_base_diverged {
                                return Err(
                                    "recovery restored stale draft over diverged disk!".into()
                                );
                            }
                            let doc = restarted.document(restored_id).unwrap();
                            if !doc.is_dirty() {
                                return Err("restored draft should be marked dirty".into());
                            }
                        }
                        Err(RecoveryError::BaseChanged) => {
                            if !self.draft_base_diverged {
                                return Err("unexpected BaseChanged on fresh recovery draft".into());
                            }
                        }
                        Err(err) => return Err(format!("unexpected restore error: {err}")),
                    }
                    self.recovery
                        .discard(self.ws.root(), &path)
                        .map_err(|e| format!("discard draft failed: {e}"))?;
                    self.has_draft = false;
                    self.draft_base_diverged = false;
                }
            }
            SimOp::SidecarWritePresentation => {
                let doc_text = self.ws.document(self.active_id).unwrap().text().to_string();
                let fps = compute_document_fingerprints(&doc_text);
                let store = if self.clock_ms.is_multiple_of(2) {
                    &mut self.dev_a
                } else {
                    &mut self.dev_b
                };
                if let Some(table) = fps.tables.first() {
                    let pres = TablePresentation {
                        widths: vec![Some(140.0), Some(180.0)],
                        nowrap: vec![false, true],
                        merges: vec![CellMerge {
                            row: 0,
                            col: 0,
                            row_span: 1,
                            col_span: 1,
                        }],
                    };
                    store
                        .set_table_presentation(ACTIVE_DOC_REL, table.table_key.clone(), pres)
                        .map_err(|e| format!("set_table_presentation failed: {e}"))?;
                }
                if let Some(fold) = fps.folds.first() {
                    store
                        .set_block_presentation(
                            ACTIVE_DOC_REL,
                            fold.fold_key.clone(),
                            BlockPresentation {
                                code_wrap: Some(true),
                                folded: Some(self.clock_ms.is_multiple_of(3)),
                            },
                        )
                        .map_err(|e| format!("set_block_presentation failed: {e}"))?;
                }
                let shard_abs = store.meta_shard_path(ACTIVE_DOC_REL).unwrap();
                let rel = shard_abs
                    .strip_prefix(self.ws.root())
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if !is_sidecar_rel(&rel) {
                    return Err(format!("is_sidecar_rel rejected real meta shard {rel}"));
                }
                self.has_sidecar_meta = true;
            }
            SimOp::SidecarCommentLifecycle => {
                let doc_text = self.ws.document(self.active_id).unwrap().text().to_string();
                if self.live_comments.len() < 3
                    && let Some(start) = doc_text.find(QUOTE_ANCHOR)
                {
                    let selector = TextQuoteSelector::from_range(
                        &doc_text,
                        start..start + QUOTE_ANCHOR.len(),
                        None,
                    )
                    .unwrap();
                    let thread = self
                        .dev_a
                        .add_comment(
                            ACTIVE_DOC_REL,
                            NewCommentInput {
                                id: None,
                                selector,
                                author: "Alice".into(),
                                agent: None,
                                body: format!("模拟批注 {}", self.clock_ms),
                            },
                        )
                        .map_err(|e| format!("add_comment failed: {e}"))?;
                    self.dev_b
                        .reply_comment(
                            ACTIVE_DOC_REL,
                            &thread.id,
                            NewReplyInput {
                                id: None,
                                author: "Bob".into(),
                                agent: Some("sim-agent".into()),
                                body: "已复核".into(),
                            },
                        )
                        .map_err(|e| format!("reply_comment failed: {e}"))?;
                    self.live_comments.push(thread.id);
                } else if let Some(tid) = self.live_comments.first().cloned() {
                    if self.clock_ms.is_multiple_of(2) {
                        self.dev_a
                            .set_comment_status(ACTIVE_DOC_REL, &tid, CommentStatus::Resolved)
                            .map_err(|e| format!("set_comment_status failed: {e}"))?;
                    } else {
                        self.dev_b
                            .delete_comment(ACTIVE_DOC_REL, &tid)
                            .map_err(|e| format!("delete_comment failed: {e}"))?;
                        self.live_comments.remove(0);
                    }
                }
                let comments_abs = self.dev_a.comments_file_path(ACTIVE_DOC_REL).unwrap();
                let rel = comments_abs
                    .strip_prefix(self.ws.root())
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if !is_sidecar_rel(&rel) {
                    return Err(format!("is_sidecar_rel rejected real comments file {rel}"));
                }
                let resolved = self
                    .dev_a
                    .resolve_document_sidecar(ACTIVE_DOC_REL, &doc_text)
                    .map_err(|e| format!("resolve_document_sidecar failed: {e}"))?;
                if resolved.comments.len() != self.live_comments.len() {
                    return Err(format!(
                        "live comments mismatch: resolved {}, shadow {}",
                        resolved.comments.len(),
                        self.live_comments.len()
                    ));
                }
            }
            SimOp::SidecarPruneAndOrphanScan => {
                let doc_text = self.ws.document(self.active_id).unwrap().text().to_string();
                let _ = self
                    .dev_a
                    .prune_stale_presentation(ACTIVE_DOC_REL, &doc_text)
                    .map_err(|e| format!("prune_stale_presentation failed: {e}"))?;
                let orphans = scan_orphaned_sidecars(self.ws.root())
                    .map_err(|e| format!("scan_orphaned_sidecars failed: {e}"))?;
                if orphans
                    .orphaned_meta_docs
                    .iter()
                    .any(|d| d == ACTIVE_DOC_REL)
                    || orphans
                        .orphaned_comment_docs
                        .iter()
                        .any(|d| d == ACTIVE_DOC_REL)
                {
                    return Err("live document falsely classified as orphaned sidecar!".into());
                }
            }
            SimOp::RestoreDiskBytesRollback => {
                // Simulate transactional rollback restoring exact bytes to disk
                // without disturbing the live in-memory buffer or dirty flag,
                // while refreshing the tracked fingerprint so saves succeed.
                let mem_before = self.ws.document(self.active_id).unwrap().to_bytes();
                let dirty_before = self.ws.document(self.active_id).unwrap().is_dirty();
                let restore_bytes = self.expected_disk_bytes.clone();
                self.ws
                    .restore_document_disk_bytes(self.active_id, &restore_bytes)
                    .map_err(|e| format!("restore_document_disk_bytes failed: {e}"))?;
                self.disk_diverged = false;
                let mem_after = self.ws.document(self.active_id).unwrap().to_bytes();
                let dirty_after = self.ws.document(self.active_id).unwrap().is_dirty();
                if mem_after != mem_before || dirty_after != dirty_before {
                    return Err(
                        "restore_document_disk_bytes mutated in-memory buffer or dirty state!"
                            .into(),
                    );
                }
            }
            SimOp::ReconcileWithDisk => {
                let _stat_changed = self
                    .ws
                    .document_stat_changed(self.active_id)
                    .map_err(|e| format!("document_stat_changed failed: {e}"))?;
                let was_dirty = self.ws.document(self.active_id).unwrap().is_dirty();
                let state = self
                    .ws
                    .reconcile_with_disk(self.active_id)
                    .map_err(|e| format!("reconcile_with_disk failed: {e}"))?;
                match (self.disk_diverged, was_dirty, state) {
                    (false, _, DiskState::Unchanged) => {}
                    (true, true, DiskState::Diverged) => {}
                    (true, false, DiskState::Reloaded(id)) if id == self.active_id => {
                        self.disk_diverged = false;
                        let reloaded = self.ws.document(self.active_id).unwrap().to_bytes();
                        if reloaded != self.expected_disk_bytes {
                            return Err(
                                "reconcile_with_disk reloaded bytes diverging from disk!".into()
                            );
                        }
                    }
                    other => {
                        return Err(format!(
                            "unexpected reconcile_with_disk transition: {other:?}"
                        ));
                    }
                }
            }
        }
        self.assert_invariants()
    }

    fn apply_illegal_probe(&mut self, probe: IllegalProbe) -> Result<(), String> {
        match probe {
            IllegalProbe::EscapeResolve => {
                let err = self
                    .ws
                    .resolve("../escape.md")
                    .expect_err("path escape must be rejected");
                if err.to_string().is_empty() {
                    return Err("empty WorkspaceError display".into());
                }
                assert!(self.ws.resolve("/etc/passwd").is_err());
                let git_head = self.ws.resolve(".git/HEAD").unwrap();
                assert!(!self.ws.is_listed(&git_head).unwrap());
                // Closed/stale DocumentId must be rejected by restore_document_disk_bytes.
                let pinned = self.ws.resolve(PINNED_REL).unwrap();
                let stale_id = self.ws.open_document(&pinned).unwrap();
                self.ws.close_document(stale_id);
                let err = self
                    .ws
                    .restore_document_disk_bytes(stale_id, b"nope")
                    .expect_err("stale DocumentId must fail restore_document_disk_bytes");
                assert!(matches!(err, WorkspaceError::UnknownDocument(id) if id == stale_id));
            }
            IllegalProbe::SingleFileSidecar => {
                let err = SidecarStore::open_in_mode(
                    Some(self.ws.root()),
                    "dev-a",
                    SidecarWorkspaceMode::SingleFile,
                )
                .expect_err("SingleFile mode must reject SidecarStore");
                if !matches!(err, SidecarError::SingleFileModeDisallowed)
                    || err.to_string().is_empty()
                {
                    return Err(format!("unexpected single-file sidecar error: {err}"));
                }
            }
            IllegalProbe::InvalidSidecarArgs => {
                let bad_dev = SidecarStore::open(self.ws.root(), "../bad-dev")
                    .expect_err("traversal device id must fail");
                assert!(
                    matches!(bad_dev, SidecarError::InvalidDeviceId { .. })
                        && !bad_dev.to_string().is_empty()
                );
                let bad_doc = self
                    .dev_a
                    .list_comments("../escape.md")
                    .expect_err("traversal doc path must fail");
                assert!(
                    matches!(
                        bad_doc,
                        SidecarError::InvalidDocumentPath { .. }
                            | SidecarError::PathOutsideWorkspace { .. }
                            | SidecarError::Workspace(_)
                    ) && !bad_doc.to_string().is_empty(),
                    "unexpected bad_doc error: {bad_doc:?}"
                );
            }
            IllegalProbe::DirtyRecoveryRestore => {
                if self.has_draft && self.ws.document(self.active_id).unwrap().is_dirty() {
                    let path = self.ws.resolve(ACTIVE_DOC_REL).unwrap();
                    let draft = self.recovery.load(self.ws.root(), &path).unwrap();
                    let err = self
                        .recovery
                        .restore(&mut self.ws, &draft)
                        .expect_err("restore onto dirty document must be refused");
                    assert!(matches!(err, RecoveryError::DirtyDocument));
                }
            }
            IllegalProbe::CorruptRecoverySentinel => {
                fs::create_dir_all(&self.recovery_dir).unwrap();
                let corrupt_path = self.recovery_dir.join("corrupt-sentinel.json");
                let corrupt_bytes = b"{not valid recovery json";
                fs::write(&corrupt_path, corrupt_bytes).unwrap();
                let report = self
                    .recovery
                    .scan()
                    .map_err(|e| format!("recovery scan panicked/failed on corrupt file: {e}"))?;
                if report.warnings.is_empty() {
                    return Err("corrupt recovery sentinel produced zero warnings".into());
                }
                if fs::read(&corrupt_path).unwrap() != corrupt_bytes {
                    return Err("recovery scan mutated corrupt sentinel bytes!".into());
                }
                let _ = fs::remove_file(&corrupt_path);
            }
        }
        self.assert_invariants()
    }

    fn assert_invariants(&self) -> Result<(), String> {
        // 1. Sibling bit-for-bit isolation.
        if fs::read(self.ws.root().join(PINNED_REL)).unwrap() != PINNED_BYTES {
            return Err("pinned.md mutated by workspace simulation!".into());
        }
        // 1b. UTF-8 BOM + CRLF front-matter visibility must always stay hidden.
        let bom_hidden = self.ws.resolve("bom-hidden.md").unwrap();
        if !self.ws.front_matter_hides(&bom_hidden) {
            return Err("UTF-8 BOM front-matter publish:false note reported as published!".into());
        }
        // 2. Zero-intrusion disk byte contract for active doc.
        if fs::read(self.ws.root().join(ACTIVE_DOC_REL)).unwrap() != self.expected_disk_bytes {
            return Err("active doc disk bytes diverged from shadow model!".into());
        }
        // 3. Tree / markdown listings must never leak sidecar dirs, while `is_sidecar_rel` matches them.
        for p in self.ws.markdown_files().unwrap() {
            if is_sidecar_rel(p.as_str()) {
                return Err(format!(
                    "markdown_files leaked sidecar path: {}",
                    p.as_str()
                ));
            }
        }
        for entry in self.ws.list_dir(None).unwrap() {
            if is_sidecar_rel(entry.path.as_str()) {
                return Err(format!(
                    "list_dir leaked sidecar entry: {}",
                    entry.path.as_str()
                ));
            }
        }
        // 4. Zero stray temp files left in workspace root or `notes/`.
        for dir in [self.ws.root().to_path_buf(), self.ws.root().join("notes")] {
            for entry in fs::read_dir(&dir).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                if name.contains(".tmp") || name.contains(".pica-tmp") {
                    return Err(format!("stray temp file left in {}: {name}", dir.display()));
                }
            }
        }
        Ok(())
    }
}

fn novelty_weight(hits: usize) -> usize {
    match hits {
        0 => 64,
        1 => 24,
        2 => 10,
        3..=5 => 4,
        _ => 1,
    }
}

fn pick_weighted(weights: &[usize], rng: &mut SplitMix64) -> usize {
    let total: usize = weights.iter().sum();
    let mut ticket = rng.gen_range(total);
    for (idx, &w) in weights.iter().enumerate() {
        if ticket < w {
            return idx;
        }
        ticket -= w;
    }
    weights.len() - 1
}

fn shrink_1_minimal<Op: Clone>(
    ops: &[Op],
    max_probes: usize,
    fails: impl FnMut(&[Op]) -> bool,
) -> Vec<Op> {
    struct Budget<F> {
        used: usize,
        max: usize,
        fails: F,
    }
    impl<F> Budget<F> {
        fn exhausted(&self) -> bool {
            self.used >= self.max
        }
        fn check<Op>(&mut self, cand: &[Op]) -> bool
        where
            F: FnMut(&[Op]) -> bool,
        {
            if self.exhausted() {
                return false;
            }
            self.used += 1;
            (self.fails)(cand)
        }
    }
    let mut b = Budget {
        used: 0,
        max: max_probes,
        fails,
    };
    if ops.len() <= 1 || !b.check(ops) {
        return ops.to_vec();
    }
    let mut lo = 1usize;
    let mut hi = ops.len();
    while lo < hi && !b.exhausted() {
        let mid = lo + (hi - lo) / 2;
        if b.check(&ops[..mid]) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let mut cur = ops[..hi].to_vec();
    let mut changed = true;
    while changed && cur.len() > 1 && !b.exhausted() {
        changed = false;
        let mut i = cur.len();
        while i > 0 && !b.exhausted() {
            i -= 1;
            let mut cand = Vec::with_capacity(cur.len() - 1);
            cand.extend_from_slice(&cur[..i]);
            cand.extend_from_slice(&cur[i + 1..]);
            if b.check(&cand) {
                cur = cand;
                changed = true;
                break;
            }
        }
    }
    cur
}

fn assert_no_sidecar_leak_in_dir(root: &Path) {
    for sub in [".pica-meta", ".pica-comments"] {
        let dir = root.join(sub);
        if dir.is_dir() {
            assert!(is_sidecar_rel(sub));
        }
    }
}

#[test]
fn multi_seed_coverage_guided_workspace_simulation_preserves_all_invariants() {
    let mut global_ops: BTreeMap<SimOp, usize> = BTreeMap::new();
    let mut global_probes: BTreeMap<IllegalProbe, usize> = BTreeMap::new();
    let mut unique_fps: BTreeSet<String> = BTreeSet::new();

    for seed in [
        0xA05B_0001u64,
        0xA05B_0002u64,
        0xA05B_0003u64,
        0xA05B_0004u64,
    ] {
        let mut sim = WorkspaceSim::new();
        let mut rng = SplitMix64::new(seed);
        let mut fp_op_hits: BTreeMap<(String, SimOp), usize> = BTreeMap::new();

        for step in 0..170 {
            let fp = sim.fingerprint();
            unique_fps.insert(fp.clone());
            if rng.chance_percent(10) {
                let weights: Vec<usize> = IllegalProbe::ALL
                    .iter()
                    .map(|p| novelty_weight(*global_probes.get(p).unwrap_or(&0)))
                    .collect();
                let probe = IllegalProbe::ALL[pick_weighted(&weights, &mut rng)];
                *global_probes.entry(probe).or_insert(0) += 1;
                sim.apply_illegal_probe(probe).unwrap_or_else(|err| {
                    panic!("seed={seed:#x} step={step} illegal {probe:?}: {err}");
                });
            } else {
                let weights: Vec<usize> = SimOp::ALL
                    .iter()
                    .map(|&op| {
                        let global_h = *global_ops.get(&op).unwrap_or(&0);
                        let local_h = *fp_op_hits.get(&(fp.clone(), op)).unwrap_or(&0);
                        novelty_weight(global_h).max(novelty_weight(local_h))
                    })
                    .collect();
                let op = SimOp::ALL[pick_weighted(&weights, &mut rng)];
                *global_ops.entry(op).or_insert(0) += 1;
                *fp_op_hits.entry((fp, op)).or_insert(0) += 1;
                sim.apply_op(op).unwrap_or_else(|err| {
                    panic!("seed={seed:#x} step={step} op={op:?}: {err}");
                });
            }
        }
        assert_no_sidecar_leak_in_dir(sim.ws.root());
    }

    assert_eq!(global_ops.len(), SimOp::ALL.len(), "every SimOp must fire");
    assert_eq!(
        global_probes.len(),
        IllegalProbe::ALL.len(),
        "every illegal probe must fire"
    );
    assert!(
        unique_fps.len() >= 12,
        "simulation should explore rich compound workspace states, got {}",
        unique_fps.len()
    );
}

#[test]
fn workspace_simulation_ddmin_shrinks_planted_conflict_race_to_1_minimal() {
    let mut trace = Vec::with_capacity(60);
    for i in 0..60 {
        let op = match i {
            9 => SimOp::EditActiveDoc,
            27 => SimOp::ExternalDiskModify,
            45 => SimOp::SaveActiveDoc,
            _ => SimOp::SidecarPruneAndOrphanScan,
        };
        trace.push(op);
    }
    let oracle = |ops: &[SimOp]| -> bool {
        let mut saw_edit = false;
        let mut saw_ext = false;
        for &op in ops {
            match op {
                SimOp::EditActiveDoc => saw_edit = true,
                SimOp::ExternalDiskModify if saw_edit => saw_ext = true,
                SimOp::SaveActiveDoc if saw_ext => return true,
                _ => {}
            }
        }
        false
    };
    let min = shrink_1_minimal(&trace, 160, oracle);
    assert_eq!(
        min,
        vec![
            SimOp::EditActiveDoc,
            SimOp::ExternalDiskModify,
            SimOp::SaveActiveDoc
        ]
    );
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
