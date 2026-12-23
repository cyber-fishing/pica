//! Integration tests for the zero-intrusion, fingerprint-guarded workspace
//! sidecar engine (`.pica-meta/` + `.pica-comments/`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_editor::FindOptions;
use pica_workspace::{
    AnchorMatch, BlockPresentation, CellMerge, CommentStatus, FoldBlockKind, NewCommentInput,
    NewReplyInput, SearchQuery, SidecarError, SidecarStore, SidecarWorkspaceMode,
    TablePresentation, TextQuoteSelector, WorkspaceConfig, WorkspaceSession,
    clean_orphaned_sidecars, compute_document_fingerprints, scan_orphaned_sidecars,
    shard_file_name,
};
use sha2::{Digest, Sha256};

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn new_comment(doc: &str, quote: &str, id: Option<&str>, body: &str) -> NewCommentInput {
    let start = doc.find(quote).expect("quote present");
    let selector = TextQuoteSelector::from_range(doc, start..start + quote.len(), None)
        .expect("valid selector");
    NewCommentInput {
        id: id.map(str::to_owned),
        selector,
        author: "Alice".into(),
        agent: None,
        body: body.to_owned(),
    }
}

fn new_reply(id: Option<&str>, author: &str, agent: Option<&str>, body: &str) -> NewReplyInput {
    NewReplyInput {
        id: id.map(str::to_owned),
        author: author.to_owned(),
        agent: agent.map(str::to_owned),
        body: body.to_owned(),
    }
}

fn tbl(widths: &[Option<f32>], nowrap: &[bool], merges: Vec<CellMerge>) -> TablePresentation {
    TablePresentation {
        widths: widths.to_vec(),
        nowrap: nowrap.to_vec(),
        merges,
    }
}

fn blk(code_wrap: bool, folded: bool) -> BlockPresentation {
    BlockPresentation {
        code_wrap: Some(code_wrap),
        folded: Some(folded),
    }
}

#[test]
fn sidecar_writes_never_mutate_markdown_sha256_bytes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let doc_rel = "notes/设计评审 🙂.md";
    let doc_abs = root.join(doc_rel);
    fs::create_dir_all(doc_abs.parent().expect("parent")).expect("mkdir");

    // Preserve CRLF + UTF-8 CJK + emoji byte-for-byte.
    let original = concat!(
        "# 架构评审 🙂\r\n\r\n",
        "核心原则是绝不修改 Markdown 正文中的任何字节。\r\n\r\n",
        "| 模块 | 负责人 | 状态 |\r\n| --- | --- | --- |\r\n",
        "| Workspace | Alice | Done |\r\n| Sync | Bob | Review |\r\n\r\n",
        "```rust\r\nfn zero_intrusion() -> bool { true }\r\n```\r\n\r\n",
        "> [!NOTE] 安全边界\r\n> 单文件模式严禁污染宿主目录。\r\n\r\n",
        ":::fold 详细记录\r\n这里保存折叠块详情。\r\n:::\r\n"
    );
    fs::write(&doc_abs, original.as_bytes()).expect("write md");
    let before_bytes = fs::read(&doc_abs).expect("read before");
    let before_hash = sha256_bytes(&before_bytes);

    let mut store = SidecarStore::open(root, "dev-mac").expect("open store");
    let fps = compute_document_fingerprints(original);
    assert_eq!(fps.tables.len(), 1);
    assert_eq!(fps.folds.len(), 4);
    assert_eq!(fps.folds[0].kind, FoldBlockKind::HeadingSection);
    assert_eq!(fps.folds[1].kind, FoldBlockKind::FencedCode);
    assert_eq!(fps.folds[2].kind, FoldBlockKind::Callout);
    assert_eq!(fps.folds[3].kind, FoldBlockKind::CustomFold);

    let merge = CellMerge {
        row: 1,
        col: 0,
        row_span: 1,
        col_span: 2,
    };
    let t_pres = tbl(
        &[Some(160.0), Some(120.0), Some(96.0)],
        &[false, true, true],
        vec![merge],
    );
    store
        .set_table_presentation(doc_rel, fps.tables[0].table_key.clone(), t_pres)
        .expect("set table");
    for fold in &fps.folds {
        store
            .set_block_presentation(doc_rel, fold.fold_key.clone(), blk(true, true))
            .expect("set block");
    }

    let target = "绝不修改 Markdown 正文中的任何字节";
    let start = original.find(target).expect("quote start");
    let mut input = new_comment(original, target, None, "确认 C-1..C-4 逐字节无损契约。");
    input.agent = Some("pica-reviewer".into());
    let thread = store.add_comment(doc_rel, input).expect("add comment");
    let reply = new_reply(None, "Bob", None, "已核对 SHA-256 校验通过。");
    store
        .reply_comment(doc_rel, &thread.id, reply)
        .expect("reply");
    store
        .set_comment_status(doc_rel, &thread.id, CommentStatus::Resolved)
        .expect("resolve");

    let after_bytes = fs::read(&doc_abs).expect("read after");
    assert_eq!(before_bytes, after_bytes);
    assert_eq!(before_hash, sha256_bytes(&after_bytes));

    let resolved = store
        .resolve_document_sidecar(doc_rel, original)
        .expect("resolve");
    assert_eq!(resolved.presentation.tables.len(), 1);
    assert_eq!(resolved.presentation.blocks.len(), 4);
    assert!(!resolved.presentation.has_stale_keys());
    assert_eq!(resolved.comments.len(), 1);
    assert_eq!(resolved.comments[0].thread.status, CommentStatus::Resolved);
    assert_eq!(resolved.comments[0].thread.replies.len(), 1);
    assert_eq!(
        resolved.comments[0].anchor,
        AnchorMatch::Exact {
            range: start..start + target.len()
        }
    );

    let shard = root
        .join(".pica-meta/dev-mac")
        .join(shard_file_name(doc_rel));
    assert!(shard.is_file());
}

#[test]
fn external_edits_relocate_comments_and_safely_fallback_altered_tables() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let doc_rel = "spec.md";

    let v1 = concat!(
        "# Spec\n\n",
        "First paragraph mentioning the exact anchor phrase for review.\n\n",
        "Second paragraph with the quick brown fox jumps over the lazy dog today.\n\n",
        "Third paragraph that will be removed entirely later.\n\n",
        "| Metric | Target |\n| --- | --- |\n| Latency | 4ms |\n\n",
        "| Unchanged | Owner |\n| --- | --- |\n| CST | Core |\n\n",
        "```rust\nlet stable = 42;\n```\n"
    );
    fs::write(root.join(doc_rel), v1).expect("write v1");

    let mut store = SidecarStore::open(root, "dev-a").expect("open");
    let fp1 = compute_document_fingerprints(v1);
    let table0_key = fp1.tables[0].table_key.clone();
    let table1_key = fp1.tables[1].table_key.clone();
    let code_key = fp1
        .folds
        .iter()
        .find(|f| f.kind == FoldBlockKind::FencedCode)
        .expect("fenced code fold")
        .fold_key
        .clone();

    let m = CellMerge {
        row: 1,
        col: 0,
        row_span: 1,
        col_span: 2,
    };
    let t0 = tbl(&[Some(200.0), Some(150.0)], &[true, false], vec![m]);
    let t1 = tbl(&[Some(110.0), Some(140.0)], &[false, true], Vec::new());
    store
        .set_table_presentation(doc_rel, table0_key.clone(), t0)
        .expect("set table0");
    store
        .set_table_presentation(doc_rel, table1_key.clone(), t1)
        .expect("set table1");
    store
        .set_block_presentation(doc_rel, code_key.clone(), blk(false, true))
        .expect("set code");

    let t_exact = store
        .add_comment(
            doc_rel,
            new_comment(v1, "exact anchor phrase", Some("t-exact"), "Keep"),
        )
        .expect("add exact")
        .id;
    let t_fuzzy = store
        .add_comment(
            doc_rel,
            new_comment(v1, "the quick brown fox", Some("t-fuzzy"), "Fuzzy"),
        )
        .expect("add fuzzy")
        .id;
    let t_orphan = store
        .add_comment(
            doc_rel,
            new_comment(
                v1,
                "removed entirely later",
                Some("t-orphan"),
                "Preserve discussion",
            ),
        )
        .expect("add orphan")
        .id;

    // External editor shifts offsets, tweaks "brown" -> "silver", deletes para 3,
    // alters Table 0 structure (new column + renamed header), keeps Table 1 & code.
    let v2 = concat!(
        "<!-- external edit prelude -->\n\n# Spec\n\n",
        "First paragraph mentioning the exact anchor phrase for review.\n\n",
        "Second paragraph with the quick silver fox jumps over the lazy dog today.\n\n",
        "| Metric Name | Target | Actual |\n| --- | --- | --- |\n| Latency | 4ms | 2.1ms |\n\n",
        "| Unchanged | Owner |\n| --- | --- |\n| CST | Core Team |\n\n",
        "```rust\nlet stable = 42;\n```\n"
    );
    fs::write(root.join(doc_rel), v2).expect("write v2");

    let resolved = store
        .resolve_document_sidecar(doc_rel, v2)
        .expect("resolve v2");
    assert_eq!(resolved.presentation.tables.len(), 1);
    assert_eq!(
        resolved.presentation.tables[0].fingerprint.table_key,
        table1_key
    );
    assert_eq!(
        resolved.presentation.tables[0].presentation.widths,
        vec![Some(110.0), Some(140.0)]
    );
    assert_eq!(
        resolved.presentation.stale_table_keys,
        vec![table0_key.clone()]
    );
    assert_eq!(resolved.presentation.blocks.len(), 1);
    assert_eq!(
        resolved.presentation.blocks[0].fingerprint.fold_key,
        code_key
    );

    let by_id = |id: &str| {
        resolved
            .comments
            .iter()
            .find(|c| c.thread.id == id)
            .expect("comment present")
    };
    match &by_id(&t_exact).anchor {
        AnchorMatch::Exact { range } => assert_eq!(&v2[range.clone()], "exact anchor phrase"),
        other => panic!("expected Exact, got {other:?}"),
    }
    match &by_id(&t_fuzzy).anchor {
        AnchorMatch::Fuzzy { range, score } => {
            assert_eq!(&v2[range.clone()], "the quick silver fox");
            assert!(*score >= 0.58);
        }
        other => panic!("expected Fuzzy, got {other:?}"),
    }
    let orphan_hit = by_id(&t_orphan);
    assert_eq!(orphan_hit.anchor, AnchorMatch::Orphaned);
    assert_eq!(orphan_hit.thread.body, "Preserve discussion");

    let prune = store
        .prune_stale_presentation(doc_rel, v2)
        .expect("prune stale");
    assert_eq!(prune.pruned_table_keys, vec![table0_key]);
    assert!(prune.pruned_fold_keys.is_empty());

    let after_prune = store
        .resolve_document_sidecar(doc_rel, v2)
        .expect("after prune");
    assert!(!after_prune.presentation.has_stale_keys());
    assert_eq!(after_prune.presentation.tables.len(), 1);
}

#[test]
fn multi_device_concurrent_writes_converge_deterministically() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let doc_rel = "team/roadmap.md";
    fs::create_dir_all(root.join("team")).expect("mkdir");
    let doc = "| Task | Status |\n| --- | --- |\n| Sidecar | WIP |\n\n```sh\necho hi\n```\n";
    fs::write(root.join(doc_rel), doc).expect("write");

    let mut dev_a = SidecarStore::open(root, "device-alpha").expect("dev a");
    let mut dev_b = SidecarStore::open(root, "device-beta").expect("dev b");
    let fps = compute_document_fingerprints(doc);
    let table_key = fps.tables[0].table_key.clone();
    let fold_key = fps.folds[0].fold_key.clone();

    dev_a.clock_mut().tick(1_000);
    let t_init = tbl(&[Some(100.0), Some(100.0)], &[false, false], Vec::new());
    dev_a
        .set_table_presentation(doc_rel, table_key.clone(), t_init)
        .expect("a set table");
    let shared_id = dev_a
        .add_comment(
            doc_rel,
            new_comment(doc, "Task", Some("thread-shared"), "Initial"),
        )
        .expect("a add shared")
        .id;
    let doomed_id = dev_a
        .add_comment(
            doc_rel,
            new_comment(doc, "Task", Some("thread-doomed"), "Tombstone"),
        )
        .expect("a add doomed")
        .id;

    // Concurrent updates across separate <device-id> directories.
    dev_a
        .set_block_presentation(doc_rel, fold_key.clone(), blk(true, true))
        .expect("a set fold");
    dev_a
        .reply_comment(
            doc_rel,
            &shared_id,
            new_reply(Some("rep-a"), "Alice", None, "From alpha"),
        )
        .expect("a reply");

    let t_beta = tbl(&[Some(220.0), Some(180.0)], &[true, false], Vec::new());
    dev_b
        .set_table_presentation(doc_rel, table_key.clone(), t_beta)
        .expect("b set table");
    let rep_b = new_reply(Some("rep-b"), "Bob", Some("agent-b"), "From beta");
    dev_b
        .reply_comment(doc_rel, &shared_id, rep_b)
        .expect("b reply");
    dev_b
        .set_comment_status(doc_rel, &shared_id, CommentStatus::Resolved)
        .expect("b resolve");
    dev_b.delete_comment(doc_rel, &doomed_id).expect("b delete");

    assert!(root.join(".pica-meta/device-alpha").is_dir());
    assert!(root.join(".pica-meta/device-beta").is_dir());
    assert!(root.join(".pica-comments/device-alpha").is_dir());
    assert!(root.join(".pica-comments/device-beta").is_dir());

    let view_a = dev_a
        .resolve_document_sidecar(doc_rel, doc)
        .expect("view a");
    let view_b = dev_b
        .resolve_document_sidecar(doc_rel, doc)
        .expect("view b");
    assert_eq!(view_a, view_b);

    assert_eq!(
        view_a
            .presentation
            .table(&table_key)
            .expect("table")
            .presentation
            .widths,
        vec![Some(220.0), Some(180.0)]
    );
    assert_eq!(
        view_a
            .presentation
            .block(&fold_key)
            .expect("block")
            .presentation
            .folded,
        Some(true)
    );
    assert_eq!(view_a.comments.len(), 1);
    let merged = &view_a.comments[0].thread;
    assert_eq!(merged.id, "thread-shared");
    assert_eq!(merged.status, CommentStatus::Resolved);
    let reply_ids: Vec<&str> = merged.replies.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(reply_ids.len(), 2);
    assert!(reply_ids.contains(&"rep-a") && reply_ids.contains(&"rep-b"));

    let all = dev_a.list_comments_including_deleted(doc_rel).expect("all");
    assert_eq!(all.len(), 2);
    assert!(
        all.iter()
            .any(|t| t.id == "thread-doomed" && t.is_deleted())
    );
}

#[test]
fn single_file_mode_and_outside_paths_never_create_sidecar_dirs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let host_dir = tmp.path().join("downloads");
    let scattered_md = host_dir.join("standalone.md");
    fs::create_dir_all(&host_dir).expect("mkdir");
    fs::write(&scattered_md, "# Loose file\n").expect("write");

    assert!(matches!(
        SidecarStore::open(&scattered_md, "dev-a"),
        Err(SidecarError::SingleFileModeDisallowed)
    ));
    assert!(matches!(
        SidecarStore::open_in_mode(Some(&host_dir), "dev-a", SidecarWorkspaceMode::SingleFile),
        Err(SidecarError::SingleFileModeDisallowed)
    ));
    assert!(matches!(
        SidecarStore::open_in_mode(None, "dev-a", SidecarWorkspaceMode::Workspace),
        Err(SidecarError::SingleFileModeDisallowed)
    ));
    assert!(!host_dir.join(".pica-meta").exists());
    assert!(!host_dir.join(".pica-comments").exists());

    let ws = tmp.path().join("workspace");
    fs::create_dir_all(&ws).expect("mkdir ws");
    let mut store = SidecarStore::open(&ws, "dev-a").expect("open ws");
    assert!(matches!(
        store.set_block_presentation(
            "../downloads/standalone.md",
            "k",
            BlockPresentation::default()
        ),
        Err(SidecarError::PathOutsideWorkspace { .. })
    ));
    assert!(!ws.join(".pica-meta").exists());
    assert!(!ws.join(".pica-comments").exists());
}

#[test]
fn sidecar_dirs_are_hidden_from_tree_search_and_folder_browser() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    fs::write(root.join("note.md"), "# Visible Note\n\nneedle_token\n").expect("write note");
    fs::create_dir_all(root.join(".pica-meta/dev-a")).expect("mkdir meta");
    fs::write(root.join(".pica-meta/dev-a/fake.md"), "needle_token\n").expect("fake meta");
    fs::create_dir_all(root.join(".pica-comments/dev-a")).expect("mkdir comments");
    fs::write(root.join(".pica-comments/dev-a/fake.md"), "needle_token\n").expect("fake cmt");

    let cfg = WorkspaceConfig {
        show_hidden: true,
        respect_gitignore: false,
        ..WorkspaceConfig::default()
    };
    let session = WorkspaceSession::open_unwatched(root, cfg).expect("open session");

    let md_files = session.markdown_files().expect("md files");
    assert_eq!(md_files.len(), 1);
    assert_eq!(md_files[0].as_str(), "note.md");
    assert!(
        session.listed_files().expect("listed").iter().all(|p| {
            !p.as_str().contains(".pica-meta") && !p.as_str().contains(".pica-comments")
        })
    );
    assert!(
        session
            .list_dir(None)
            .expect("root")
            .iter()
            .all(|e| { e.name != ".pica-meta" && e.name != ".pica-comments" })
    );
    let lister = session.file_lister();
    let rules = lister.folder_view_rules(true);
    assert!(
        lister
            .folder_for_browser(None, &rules)
            .expect("browser")
            .iter()
            .all(|e| { e.name != ".pica-meta" && e.name != ".pica-comments" })
    );
    let query = SearchQuery {
        pattern: "needle_token".into(),
        options: FindOptions::default(),
        limit: 50,
    };
    let search = session.search(&query).expect("search");
    assert_eq!(search.hits.len(), 1);
    assert_eq!(search.hits[0].path.as_str(), "note.md");
}

#[test]
fn orphaned_sidecar_cleanup_supports_dry_run_and_apply_preserving_live_docs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let keep_md = "# Keep\n\nLive content.\n";
    let stale_md = "# Stale\n\nSoon deleted.\n";
    fs::write(root.join("keep.md"), keep_md).expect("keep");
    fs::write(root.join("stale.md"), stale_md).expect("stale");

    let mut dev_a = SidecarStore::open(root, "dev-a").expect("dev-a");
    let mut dev_b = SidecarStore::open(root, "dev-b").expect("dev-b");
    let overlay = blk(true, true);
    let seed = |store: &mut SidecarStore, doc: &str, text: &str, quote: &str| {
        store
            .set_block_presentation(doc, "fold:fenced_code:abc#0", overlay.clone())
            .expect("set block");
        store
            .add_comment(doc, new_comment(text, quote, None, "Note"))
            .expect("add comment");
    };
    seed(&mut dev_a, "keep.md", keep_md, "Live content");
    seed(&mut dev_a, "stale.md", stale_md, "Soon deleted");
    seed(&mut dev_b, "stale.md", stale_md, "Soon deleted");

    fs::remove_file(root.join("stale.md")).expect("remove stale.md");

    let plan = scan_orphaned_sidecars(root).expect("scan plan");
    assert!(!plan.is_empty());
    assert_eq!(plan.orphaned_meta_docs, vec!["stale.md"]);
    assert_eq!(plan.orphaned_comment_docs, vec!["stale.md"]);
    assert_eq!(plan.orphaned_meta_entries, 2);
    assert_eq!(plan.orphaned_comment_files, 2);

    let stale_a = dev_a.comments_file_path("stale.md").expect("path a");
    let stale_b = dev_b.comments_file_path("stale.md").expect("path b");
    let dry = clean_orphaned_sidecars(root, true).expect("dry run");
    assert!(dry.dry_run && dry.removed_meta_entries == 2 && dry.removed_comment_files == 2);
    assert!(stale_a.is_file() && stale_b.is_file());

    let report = clean_orphaned_sidecars(root, false).expect("apply clean");
    assert!(!report.dry_run && report.warnings.is_empty());
    assert_eq!(report.removed_meta_docs, vec!["stale.md"]);
    assert_eq!(report.removed_comment_docs, vec!["stale.md"]);
    assert_eq!(report.removed_meta_entries, 2);
    assert_eq!(report.removed_comment_files, 2);
    assert!(!stale_a.exists() && !stale_b.exists());

    assert_eq!(
        dev_a
            .get_block_presentation("keep.md", "fold:fenced_code:abc#0")
            .expect("keep"),
        Some(overlay)
    );
    assert_eq!(
        dev_a.list_comments("keep.md").expect("keep comments").len(),
        1
    );
    assert!(scan_orphaned_sidecars(root).expect("scan after").is_empty());
}
