#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_buffer::Rope;

use crate::artifact::{
    ArtifactRecordInput, ArtifactStore, ArtifactValidationIssueKind, compute_artifact_diff,
    validate_artifact_markdown,
};
use crate::inbox::{NoteHandoffOptions, TargetCollisionPolicy, plan_note_handoff};
use crate::sandbox;
use crate::session::WorkspaceConfig;
use crate::sidecar::{
    BlockPresentation, BookmarkRecord, CellMerge, DocumentPresentationRecord, HlcStamp, LwwEntry,
    MetaShardFile, PruneStalePresentationReport, ResolvedDocumentPresentation, TablePresentation,
    build_line_bookmark_record, compute_document_fingerprints, resolve_bookmarks,
    resolve_presentation,
};

#[test]
fn presentation_bookmarks_merges_and_resolution_cover_all_branches() {
    assert!(
        CellMerge {
            row: 0,
            col: 0,
            row_span: 1,
            col_span: 2
        }
        .fits_columns(2)
    );
    assert!(
        !CellMerge {
            row: 0,
            col: 1,
            row_span: 1,
            col_span: 2
        }
        .fits_columns(2)
    );
    assert!(
        !CellMerge {
            row: 0,
            col: 0,
            row_span: 0,
            col_span: 1
        }
        .fits_columns(2)
    );

    let empty_table = TablePresentation::default();
    assert!(empty_table.is_empty());
    let sanitized = TablePresentation {
        widths: vec![Some(f32::NAN), Some(-10.0), Some(0.0), Some(120.0)],
        nowrap: vec![true, false, true],
        merges: Vec::new(),
    }
    .sanitized_for_columns(2);
    assert_eq!(sanitized.widths, vec![None, None]);
    assert_eq!(sanitized.nowrap, vec![true, false]);

    assert!(BlockPresentation::default().is_empty());
    assert!(
        !(BlockPresentation {
            code_wrap: Some(true),
            folded: None
        })
        .is_empty()
    );

    let long_line = format!(
        "# {}\n\n---\n\n\nBody text after blank\n",
        "VeryLongTitle".repeat(6)
    );
    let rope = Rope::from(long_line.as_str());
    let bm_heading = build_line_bookmark_record("bm-1".to_owned(), 1, &rope, 100);
    assert!(bm_heading.label.ends_with('…'));
    let bm_sym = build_line_bookmark_record("bm-2".to_owned(), 3, &rope, 200);
    assert_eq!(bm_sym.label, "---");
    let bm_blank = build_line_bookmark_record("bm-3".to_owned(), 4, &rope, 300);
    assert!(bm_blank.label.contains("VeryLongTitle"));
    let bm_clamped = build_line_bookmark_record("bm-4".to_owned(), 999, &rope, 400);
    assert!(bm_clamped.line <= rope.line_count());

    assert!(resolve_bookmarks(&[], &rope).is_empty());
    let prepended = Rope::from(format!("# Prepended\n\n{long_line}"));
    let relocated = resolve_bookmarks(
        &[
            bm_sym.clone(),
            BookmarkRecord {
                id: "bm-orphan".to_owned(),
                line: 2,
                label: "gone".to_owned(),
                selector: Some(crate::sidecar::TextQuoteSelector {
                    exact: "definitely-not-present-anywhere".to_owned(),
                    prefix: String::new(),
                    suffix: String::new(),
                    block_path: None,
                }),
                created_at_ms: 500,
            },
        ],
        &prepended,
    );
    assert_eq!(relocated.len(), 2);
    assert!(relocated[0].line <= relocated[1].line);

    let mut rec_a = DocumentPresentationRecord::default();
    assert!(rec_a.is_empty());
    let md = "```rust\nfn demo() {}\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |\n";
    let fp = compute_document_fingerprints(md);
    let fold_key = fp.folds[0].fold_key.clone();
    let table_key = fp.tables[0].table_key.clone();
    rec_a.blocks.insert(
        fold_key.clone(),
        LwwEntry::live(
            BlockPresentation {
                code_wrap: Some(true),
                folded: Some(false),
            },
            HlcStamp::new(10, 0, "dev-a"),
        ),
    );
    rec_a.blocks.insert(
        "stale-fold".to_owned(),
        LwwEntry::live(
            BlockPresentation {
                code_wrap: None,
                folded: Some(true),
            },
            HlcStamp::new(11, 0, "dev-a"),
        ),
    );
    let mut rec_b = DocumentPresentationRecord::default();
    rec_b.tables.insert(
        table_key.clone(),
        LwwEntry::live(
            TablePresentation {
                widths: vec![Some(140.0), None],
                nowrap: Vec::new(),
                merges: Vec::new(),
            },
            HlcStamp::new(12, 0, "dev-b"),
        ),
    );
    rec_b.bookmarks.insert(
        "bm-2".to_owned(),
        LwwEntry::live(bm_sym, HlcStamp::new(13, 0, "dev-b")),
    );
    let merged = rec_a.merge(rec_b);
    assert!(!merged.is_empty());
    assert!(merged.live_table(&table_key).is_some());
    assert!(merged.live_block(&fold_key).is_some());
    assert_eq!(merged.live_bookmarks().len(), 1);

    let resolved: ResolvedDocumentPresentation = resolve_presentation(&merged, &fp);
    assert!(resolved.table(&table_key).is_some());
    assert!(resolved.block(&fold_key).is_some());
    assert!(resolved.has_stale_keys());
    assert_eq!(resolved.stale_fold_keys, vec!["stale-fold".to_owned()]);

    let shard = MetaShardFile::new("dev-a");
    assert_eq!(shard.device_id, "dev-a");
    assert!(shard.documents.is_empty());
    assert!(PruneStalePresentationReport::default().is_empty());
}

#[test]
fn artifact_store_errors_metadata_and_diff_branches() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let store = ArtifactStore::new(&root);
    assert_eq!(store.workspace_root(), root.as_path());
    assert!(store.read_latest_content("missing").unwrap().is_none());
    assert!(store.diff_latest("missing").is_err());
    assert!(store.load_ledger().unwrap().artifacts.is_empty());

    let id1 = store.next_unique_id("Daily Brief!").unwrap();
    assert_eq!(id1, "daily-brief");
    let target = sandbox::resolve(&root, "brief.md").unwrap();
    store
        .record_publish(&ArtifactRecordInput {
            id: &id1,
            path: &target,
            template: "daily",
            title: "Daily Brief",
            content: "# Daily Brief\n\nline 1\n",
        })
        .unwrap();
    assert_eq!(
        store.next_unique_id("Daily Brief!").unwrap(),
        "daily-brief-2"
    );
    assert!(store.get("DAILY-BRIEF").unwrap().is_some());
    assert_eq!(
        store.read_latest_content("daily-brief").unwrap().as_deref(),
        Some("# Daily Brief\n\nline 1\n")
    );

    // Invalid IDs.
    assert!(
        store
            .record_publish(&ArtifactRecordInput {
                id: "../escape",
                path: &target,
                template: "daily",
                title: "Bad",
                content: "x",
            })
            .is_err()
    );
    assert!(
        store
            .record_publish(&ArtifactRecordInput {
                id: "   ",
                path: &target,
                template: "daily",
                title: "Bad",
                content: "x",
            })
            .is_err()
    );

    // Unchanged diff.
    let same = compute_artifact_diff("a", "a.md", 1, 2, "same\n", "same\n");
    assert!(!same.changed);
    assert_eq!(same.added_lines, 0);
    assert_eq!(same.removed_lines, 0);

    // Validation with frontmatter missing field + heading fallback title + escaping image.
    let report = validate_artifact_markdown(
        &root,
        WorkspaceConfig::default(),
        &target,
        "---\ntitle: \"\"\ndate: 2026-12-25\n---\n\n# Fallback Title\n\n![esc](../outside.png)\n",
        &["title".to_owned()],
        &["Overview".to_owned()],
    );
    assert!(!report.ok);
    assert_eq!(report.extracted_date.as_deref(), Some("2026-12-25"));
    assert_eq!(report.extracted_title.as_deref(), Some("Fallback Title"));
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.kind == ArtifactValidationIssueKind::MissingFrontmatterField)
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.kind == ArtifactValidationIssueKind::MissingHeading)
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.kind == ArtifactValidationIssueKind::BrokenLocalImage)
    );

    // Corrupt ledger fails explicitly.
    let ledger_path = root.join(".pica-cache/artifacts/ledger.json");
    fs::write(&ledger_path, b"{not json").unwrap();
    assert!(store.load_ledger().is_err());
}

#[test]
fn handoff_plan_covers_error_self_same_workspace_bom_and_dedup_branches() {
    let dir = tempfile::tempdir().unwrap();
    let src_root = dir.path().join("src");
    let dst_root = dir.path().join("dst");
    let file_as_dst = dir.path().join("not-a-dir");
    fs::create_dir_all(src_root.join("subdir")).unwrap();
    fs::create_dir_all(&dst_root).unwrap();
    fs::write(&file_as_dst, b"x").unwrap();

    fs::write(
        src_root.join("note.md"),
        "\u{feff}# Note\n\n[self](note.md)\n[other](other.md)\n[esc](../outside.png)\n[miss](missing.png)\n[dir](subdir)\n[miss2](missing.png)\n",
    )
    .unwrap();
    fs::write(src_root.join("other.md"), "# Other\n").unwrap();

    // Target root is a regular file.
    assert!(
        plan_note_handoff(&NoteHandoffOptions {
            source_root: src_root.clone(),
            source_rel: "note.md".to_owned(),
            markdown_override: None,
            target_root: file_as_dst,
            target_dir: String::new(),
            desired_filename: "moved.md".to_owned(),
            collision_policy: TargetCollisionPolicy::AutoSuffix,
            remove_source: false,
            clean_source_vault: false,
        })
        .is_err()
    );

    // Cross-workspace plan surfaces all blocking issues & strips UTF-8 BOM.
    let cross_plan = plan_note_handoff(&NoteHandoffOptions {
        source_root: src_root.clone(),
        source_rel: "note.md".to_owned(),
        markdown_override: None,
        target_root: dir.path().join("future-dst"),
        target_dir: String::new(),
        desired_filename: "moved.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: false,
        clean_source_vault: false,
    })
    .unwrap();
    assert!(cross_plan.has_bom);
    assert!(cross_plan.blocking_issues.len() >= 4);

    // Same-workspace plan with markdown_override and remove_source=true.
    let same_plan = plan_note_handoff(&NoteHandoffOptions {
        source_root: src_root.clone(),
        source_rel: "note.md".to_owned(),
        markdown_override: Some("# Override\n\n[other](other.md)\n[self](note.md)\n".to_owned()),
        target_root: src_root,
        target_dir: "moved".to_owned(),
        desired_filename: "renamed.md".to_owned(),
        collision_policy: TargetCollisionPolicy::FailIfExists,
        remove_source: true,
        clean_source_vault: false,
    })
    .unwrap();
    assert!(same_plan.blocking_issues.is_empty());
    assert_eq!(same_plan.planned_rewrites, 2);

    // `markdown_override` with `remove_source: true` on an absent source skips `source_base`.
    let absent_override = plan_note_handoff(&NoteHandoffOptions {
        source_root: dst_root.clone(),
        source_rel: "absent.md".to_owned(),
        markdown_override: Some("hi".to_owned()),
        target_root: dst_root.clone(),
        target_dir: String::new(),
        desired_filename: "out.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: false,
    })
    .unwrap();
    assert!(absent_override.blocking_issues.is_empty());

    // Missing source path without `markdown_override` returns an explicit error.
    assert!(
        plan_note_handoff(&NoteHandoffOptions {
            source_root: dst_root.clone(),
            source_rel: "absent.md".to_owned(),
            markdown_override: None,
            target_root: dst_root,
            target_dir: String::new(),
            desired_filename: "out.md".to_owned(),
            collision_policy: TargetCollisionPolicy::AutoSuffix,
            remove_source: false,
            clean_source_vault: false,
        })
        .is_err()
    );
}
