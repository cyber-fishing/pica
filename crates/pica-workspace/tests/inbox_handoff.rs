//! Comprehensive integration tests for Issue #482 Part 1:
//! - Atomic no-clobber Inbox creation under same-minute concurrency
//! - Deterministic `list_inbox_notes` sorting, exclusions, and CST title extraction
//! - Full Workspace handoff matrix (nested dirs, CJK/emoji/spaces, CRLF/BOM,
//!   reference links, HTML media attrs, query/fragment, dedup, PDF/generic files,
//!   code fences/inline code, remote URLs, preflight rejections)
//! - Provenance preservation (`origin`, `original_name`, `imported_at_secs`,
//!   `public_urls`, and `first_inserted_in` updated to final target path)
//! - Deterministic fault injection at EVERY stage with rollback & honest warnings

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::{Duration, UNIX_EPOCH};

use pica_workspace::{
    AssetImportMeta, AssetKind, AssetLedger, AssetOrigin, AssetStore, HandoffBlockingIssueKind,
    HandoffStage, ImportHooks, MANAGED_MEDIA_DIR, MEDIA_LEDGER_FILE, NoteHandoffOptions,
    ScanCancel, TargetCollisionPolicy, WorkspaceConfig, WorkspaceError, WorkspaceSession,
    create_quick_note_file_at, handoff_note_to_workspace, handoff_note_to_workspace_with_hooks,
    list_inbox_notes, list_inbox_notes_cancellable, migrate_note_to_workspace_with_options,
    plan_note_handoff, scan_media_vault,
};

/// Minimal valid 1×1 RGBA PNG (red pixel).
fn png_1x1(rgb: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbaImage::new(1, 1);
    img.put_pixel(0, 0, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    img.write_to(&mut cursor, image::ImageFormat::Png)
        .expect("encode png");
    bytes
}

/// Minimal valid WAV audio container recognized by `pica-media`.
fn minimal_wav(payload_len: usize) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend((36 + payload_len as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend((payload_len as u32).to_le_bytes());
    out.extend(vec![0x80_u8; payload_len]);
    out
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

/// Minimal valid ISO BMFF MP4 video container recognized by `pica-media`.
fn minimal_mp4() -> Vec<u8> {
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0_u8; 12]);
    let mdia = mp4_box(b"mdia", &mp4_box(b"hdlr", &hdlr));
    [
        mp4_box(b"ftyp", b"isom\0\0\0\0isom"),
        mp4_box(b"moov", &mp4_box(b"trak", &mdia)),
    ]
    .concat()
}

fn minimal_svg() -> &'static [u8] {
    br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle cx="8" cy="8" r="6"/></svg>"#
}

fn minimal_pdf() -> &'static [u8] {
    b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n"
}

fn set_mtime(path: &Path, unix_secs: u64) {
    let file = File::options().write(true).open(path).expect("open mtime");
    let ts = UNIX_EPOCH + Duration::from_secs(unix_secs);
    file.set_times(FileTimes::new().set_modified(ts))
        .expect("set_times");
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, bytes).expect("write file");
}

#[test]
fn concurrent_same_minute_inbox_creation_never_clobbers_and_assigns_unique_suffixes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let inbox = temp.path().join("inbox");
    std::fs::create_dir_all(&inbox).expect("inbox");

    // 2026-12-11 20:36:00 UTC -> stem "2026-12-11-2036"
    let fixed_unix_secs: u64 = 1_797_021_360;
    let sentinel_path = inbox.join("2026-12-11-2036.md");
    std::fs::write(&sentinel_path, "sentinel-existing-note").expect("seed sentinel");

    let threads = 16usize;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);

    for idx in 0..threads {
        let dir = inbox.clone();
        let bar = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            bar.wait();
            let created = create_quick_note_file_at(&dir, fixed_unix_secs).expect("create atomic");
            // Each thread writes a unique marker to verify zero post-create clobbering.
            std::fs::write(&created.abs_path, format!("thread-{idx}")).expect("write marker");
            created
        }));
    }

    let mut created_rels = BTreeSet::new();
    let mut seen_markers = BTreeSet::new();
    for handle in handles {
        let created = handle.join().expect("thread join");
        assert!(
            created_rels.insert(created.rel_path.clone()),
            "duplicate filename reserved: {}",
            created.rel_path
        );
        let marker = std::fs::read_to_string(&created.abs_path).expect("read marker");
        assert!(
            seen_markers.insert(marker.clone()),
            "thread content overwritten: {marker}"
        );
    }

    let expected_rels: BTreeSet<String> = (2..=(threads + 1))
        .map(|n| format!("2026-12-11-2036-{n}.md"))
        .collect();
    assert_eq!(created_rels, expected_rels);
    assert_eq!(
        std::fs::read_to_string(&sentinel_path).expect("read sentinel"),
        "sentinel-existing-note",
        "pre-existing note in the same minute must never be truncated or overwritten"
    );
    assert!(!inbox.join("2026-12-11-2036-copy.md").exists());
}

#[test]
fn list_inbox_notes_is_deterministic_excludes_bookkeeping_and_extracts_cst_titles() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing_inbox = temp.path().join("does-not-exist-yet");
    assert!(
        list_inbox_notes(&missing_inbox)
            .expect("missing inbox returns empty")
            .is_empty()
    );

    let inbox = temp.path().join("inbox");
    std::fs::create_dir_all(&inbox).expect("inbox");

    // Valid notes.
    let newest = inbox.join("2026-12-11-2000.md");
    write_file(
        &newest,
        "\u{FEFF}---\r\ntitle: \"前端架构 笔记\"\r\n---\r\n\r\n# 次级标题\r\n\r\n第一行正文。\r\n"
            .as_bytes(),
    );
    let tie_b = inbox.join("2026-12-11-1900.md");
    write_file(
        &tie_b,
        b"```md\n# Code Block Fake H1\n```\n\n# Real **H1** Title\n\nBody preview line.\n",
    );
    let tie_a = inbox.join("2026-12-11-1800.md");
    write_file(&tie_a, b"+++\ntitle = \"TOML Quick Note\"\n+++\n\nHello.\n");
    let nested = inbox.join("scratch/sub-note.md");
    write_file(&nested, b"Plain body without heading or frontmatter.\n");
    let empty_note = inbox.join("2026-12-10-0800.md");
    write_file(&empty_note, b"");

    // Excluded directories & bookkeeping entries that MUST NEVER appear.
    write_file(
        &inbox.join(".pica-assets/images/pica-abc.png"),
        &png_1x1([1, 2, 3]),
    );
    write_file(&inbox.join(".pica-assets/leak.md"), b"# Must Not Appear\n");
    write_file(&inbox.join(".pica-assets/ledger.json"), b"{}");
    write_file(&inbox.join(".pica-meta/device/00.json"), b"{}");
    write_file(&inbox.join(".pica-meta/leak.md"), b"# Must Not Appear\n");
    write_file(&inbox.join(".pica-comments/device/doc.json"), b"{}");
    write_file(
        &inbox.join(".pica-comments/leak.md"),
        b"# Must Not Appear\n",
    );
    write_file(&inbox.join(".pica-cache/leak.md"), b"# Must Not Appear\n");
    write_file(&inbox.join(".git/leak.md"), b"# Must Not Appear\n");
    write_file(&inbox.join(".hidden-note.md"), b"# Hidden\n");
    write_file(&inbox.join(".hidden-dir/leak.md"), b"# Hidden Dir\n");
    write_file(&inbox.join("ledger.json"), b"{}");
    write_file(&inbox.join("scratch.md.tmp"), b"# Temp\n");
    write_file(&inbox.join("attachment.pdf"), minimal_pdf());

    #[cfg(unix)]
    {
        let outside = temp.path().join("outside.md");
        write_file(&outside, b"# Outside\n");
        std::os::unix::fs::symlink(&outside, inbox.join("escaped-link.md")).expect("symlink");
        std::os::unix::fs::symlink(
            inbox.join(".pica-assets/leak.md"),
            inbox.join("vault-link.md"),
        )
        .expect("vault symlink");
    }

    // Apply deterministic modification times:
    // newest (3000) > tie_a & tie_b (2000, tie broken by rel_path ascending) > nested (1500) > empty (1000).
    set_mtime(&newest, 1_700_003_000);
    set_mtime(&tie_a, 1_700_002_000);
    set_mtime(&tie_b, 1_700_002_000);
    set_mtime(&nested, 1_700_001_500);
    set_mtime(&empty_note, 1_700_001_000);

    let entries = list_inbox_notes(&inbox).expect("list inbox");
    let rels: Vec<&str> = entries.iter().map(|e| e.rel_path.as_str()).collect();
    assert_eq!(
        rels,
        vec![
            "2026-12-11-2000.md",
            "2026-12-11-1800.md",
            "2026-12-11-1900.md",
            "scratch/sub-note.md",
            "2026-12-10-0800.md",
        ]
    );

    assert_eq!(entries[0].title.as_deref(), Some("前端架构 笔记"));
    assert_eq!(entries[0].display_title, "前端架构 笔记");
    assert_eq!(entries[0].preview, "第一行正文。");
    assert!(!entries[0].is_empty);

    assert_eq!(entries[1].title.as_deref(), Some("TOML Quick Note"));
    assert_eq!(entries[1].display_title, "TOML Quick Note");

    assert_eq!(entries[2].title.as_deref(), Some("Real H1 Title"));
    assert_eq!(entries[2].display_title, "Real H1 Title");
    assert_eq!(entries[2].preview, "Body preview line.");

    assert_eq!(entries[3].title, None);
    assert_eq!(entries[3].display_title, "sub-note");

    assert_eq!(entries[4].title, None);
    assert_eq!(entries[4].display_title, "2026-12-10-0800");
    assert!(entries[4].is_empty);

    // Listing must never rename files on disk.
    assert!(newest.is_file());
    assert!(tie_a.is_file());
    assert!(tie_b.is_file());

    // Cancellation support.
    let cancel = ScanCancel::new();
    cancel.cancel();
    assert!(matches!(
        list_inbox_notes_cancellable(&inbox, &cancel),
        Err(WorkspaceError::Cancelled)
    ));
}

#[test]
fn handoff_matrix_preserves_crlf_bom_cjk_html_ref_query_dedup_pdf_and_skips_code_and_remotes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let inbox = temp.path().join("inbox");
    let target = temp.path().join("wiki");
    std::fs::create_dir_all(&inbox).expect("inbox");
    std::fs::create_dir_all(&target).expect("target");

    let img_red = png_1x1([220, 40, 40]);
    let img_blue = png_1x1([40, 80, 220]);
    let img_preexisting = png_1x1([10, 200, 120]);
    let wav_bytes = minimal_wav(32);
    let mp4_bytes = minimal_mp4();
    let pdf_bytes = minimal_pdf();
    let csv_bytes = b"col1,col2\n1,2\n";

    // Pre-seed one identical image in target workspace to test cross-workspace deduplication.
    let target_session = WorkspaceSession::open(&target, WorkspaceConfig::default()).expect("ws");
    let existing_doc_wp = target_session.resolve("existing.md").expect("existing wp");
    let target_store = AssetStore::new(&target, MANAGED_MEDIA_DIR).expect("target store");
    let pre_stored = target_store
        .import_bytes_with_meta(
            &existing_doc_wp,
            &img_preexisting,
            &AssetImportMeta {
                origin: AssetOrigin::FileDrop,
                original_name: Some("preexisting-target.png".to_owned()),
            },
        )
        .expect("seed target asset");

    // Seed inbox vault + scattered CJK/emoji/space files.
    let inbox_session = WorkspaceSession::open(&inbox, WorkspaceConfig::default()).expect("inbox");
    let source_wp = inbox_session.resolve("2026-12-11-2036.md").expect("src wp");
    let inbox_store = AssetStore::new(&inbox, MANAGED_MEDIA_DIR).expect("inbox store");
    let inbox_vault_img = inbox_store
        .import_bytes_with_meta(
            &source_wp,
            &img_red,
            &AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: Some("截图.png".to_owned()),
            },
        )
        .expect("store vault img");

    // Also place a duplicate of `img_red` at a different local path, plus pre-existing copy,
    // CJK/emoji/space filenames, SVG, WAV, MP4, PDF, and CSV.
    write_file(&inbox.join("附件/重复 图.png"), &img_red);
    write_file(&inbox.join("附件/已有 共享 🙂.png"), &img_preexisting);
    write_file(&inbox.join("附件/海报 cover.png"), &img_blue);
    write_file(&inbox.join("附件/矢量 图.svg"), minimal_svg());
    write_file(&inbox.join("附件/语音 备忘.wav"), &wav_bytes);
    write_file(&inbox.join("附件/演示 视频.mp4"), &mp4_bytes);
    write_file(&inbox.join("文档/季度 报告 🙂.pdf"), pdf_bytes);
    write_file(&inbox.join("文档/data.csv"), csv_bytes);

    // Build source note with UTF-8 BOM and CRLF line endings everywhere.
    let body_lf = format!(
        concat!(
            "---\n",
            "title: \"跨工作区 迁移测试 🚀\"\n",
            "---\n\n",
            "# 跨工作区 迁移测试 🚀\n\n",
            "1. Vault image + query/fragment: ![红点]({vault_img}?w=320&dpr=2#top)\n",
            "2. Duplicate content with spaces/CJK: ![重复](<附件/重复 图.png?dup=1>)\n",
            "3. Pre-existing target dedup: ![共享](附件/已有%20共享%20🙂.png#shared)\n",
            "4. Reference style image & PDF: ![矢量][svg-ref] and [季度报告][pdf-ref]\n",
            "5. Inline CSV attachment: [数据表](文档/data.csv?sheet=1#A1)\n",
            "6. Inline HTML img & audio: <img src=\"附件/海报%20cover.png?v=1\" alt=\"封面\"> ",
            "<audio src='附件/语音 备忘.wav#t=2'></audio>\n\n",
            "<video src=\"附件/演示 视频.mp4?auto=0#t=5\" poster=\"附件/海报 cover.png?p=1\">\n",
            "  <source src=\"附件/演示 视频.mp4#t=0\" type=\"video/mp4\">\n",
            "</video>\n\n",
            "Remote links untouched: [web](https://example.com/a.png?q=1#h) ",
            "![cdn](//cdn.example.com/x.png) [mail](mailto:hi@example.com) ",
            "[anchor](#跨工作区-迁移测试)\n\n",
            "Inline code untouched: `![missing](missing-inline.png)` and `<img src=\"missing-html.png\">`\n\n",
            "```markdown\n",
            "![fenced-missing](missing-fence.png)\n",
            "[fenced-pdf](missing-fence.pdf)\n",
            "<video src=\"missing-fence.mp4\" poster=\"missing-poster.png\"></video>\n",
            "```\n\n",
            "    ![indented-missing](missing-indented.png)\n\n",
            "[svg-ref]: <附件/矢量 图.svg?theme=dark>\n",
            "[pdf-ref]: <文档/季度 报告 🙂.pdf#page=4>\n"
        ),
        vault_img = inbox_vault_img.destination,
    );
    let body_crlf = body_lf.replace('\n', "\r\n");
    let mut raw_with_bom = b"\xEF\xBB\xBF".to_vec();
    raw_with_bom.extend_from_slice(body_crlf.as_bytes());
    let source_path = inbox.join("2026-12-11-2036.md");
    std::fs::write(&source_path, &raw_with_bom).expect("write source");

    let report = handoff_note_to_workspace(&NoteHandoffOptions {
        source_root: inbox.clone(),
        source_rel: "2026-12-11-2036.md".to_owned(),
        markdown_override: None,
        target_root: target.clone(),
        target_dir: "10-研究/2026 年度/🚀 笔记".to_owned(),
        desired_filename: "跨工作区 迁移测试 🚀.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: true,
    })
    .expect("handoff succeeds");

    assert_eq!(
        report.target_rel_path,
        "10-研究/2026 年度/🚀 笔记/跨工作区 迁移测试 🚀.md"
    );
    assert!(report.removed_source);
    assert!(report.source_cleanup_warning.is_none());
    assert_eq!(report.cleaned_source_orphans, 1);
    assert!(!source_path.exists());
    // Vault image in inbox was cleaned because it became orphaned.
    assert!(!inbox.join(inbox_vault_img.path.as_str()).exists());

    // Unique media: red (migrated 1 + 1 dup source), blue (migrated 1), svg (migrated 1),
    // wav (migrated 1), mp4 (migrated 1), preexisting (deduped 1) => migrated_media=5, deduplicated_media=2.
    assert_eq!(report.migrated_media, 5);
    assert_eq!(report.deduplicated_media, 2);
    // Generic files: pdf + csv => migrated_files=2, deduplicated_files=0.
    assert_eq!(report.migrated_files, 2);
    assert_eq!(report.deduplicated_files, 0);
    // Total rewritten spans: vault_img, dup_img, pre_img, csv, inline img, inline audio,
    // video src, video poster, source src, svg-ref, pdf-ref = 11.
    assert_eq!(report.rewritten_links, 11);

    // Byte-for-byte BOM & CRLF preservation check!
    let target_bytes = std::fs::read(&report.target_abs_path).expect("read target bytes");
    assert!(
        target_bytes.starts_with(b"\xEF\xBB\xBF"),
        "UTF-8 BOM must be preserved byte-for-byte"
    );
    let target_text = std::str::from_utf8(&target_bytes[3..]).expect("valid utf8");
    assert!(target_text.contains("\r\n"), "CRLF must be preserved");
    let bare_lf_count = target_text
        .as_bytes()
        .windows(2)
        .filter(|w| w[0] != b'\r' && w[1] == b'\n')
        .count();
    assert_eq!(bare_lf_count, 0, "no bare LF may be introduced");

    // Verify 3-level nested relative links (`../../../.pica-assets/...`) and preserved suffixes.
    assert!(target_text.contains("../../../.pica-assets/images/pica-"));
    assert!(target_text.contains("?w=320&dpr=2#top)"));
    assert!(target_text.contains("?dup=1>)"));
    assert!(target_text.contains("#shared)"));
    assert!(target_text.contains("../../../.pica-assets/audio/pica-"));
    assert!(target_text.contains("#t=2'></audio>"));
    assert!(target_text.contains("../../../.pica-assets/video/pica-"));
    assert!(target_text.contains("?auto=0#t=5\""));
    assert!(target_text.contains("?p=1\">"));
    assert!(target_text.contains("#t=0\" type=\"video/mp4\">"));
    assert!(target_text.contains("../../../.pica-assets/files/pica-"));
    assert!(target_text.contains(".pdf#page=4>"));
    assert!(target_text.contains(".csv?sheet=1#A1)"));
    assert!(target_text.contains(".svg?theme=dark>"));

    // Verify remote URLs, inline code, fenced code, and indented code stay verbatim.
    assert!(target_text.contains("[web](https://example.com/a.png?q=1#h)"));
    assert!(target_text.contains("![cdn](//cdn.example.com/x.png)"));
    assert!(target_text.contains("[mail](mailto:hi@example.com)"));
    assert!(target_text.contains("[anchor](#跨工作区-迁移测试)"));
    assert!(target_text.contains("`![missing](missing-inline.png)`"));
    assert!(target_text.contains("`<img src=\"missing-html.png\">`"));
    assert!(target_text.contains("![fenced-missing](missing-fence.png)"));
    assert!(target_text.contains("[fenced-pdf](missing-fence.pdf)"));
    assert!(
        target_text
            .contains("<video src=\"missing-fence.mp4\" poster=\"missing-poster.png\"></video>")
    );
    assert!(target_text.contains("    ![indented-missing](missing-indented.png)"));

    // Verify target media vault audit recognizes ALL categories including `files/` with 0 orphans!
    let vault_report =
        scan_media_vault(&target, &WorkspaceConfig::default(), MANAGED_MEDIA_DIR, &[])
            .expect("scan target vault");
    assert_eq!(vault_report.orphan_assets, 0);
    assert_eq!(vault_report.images.referenced_count, 4); // red, blue, preexisting, svg
    assert_eq!(vault_report.audio.referenced_count, 1);
    assert_eq!(vault_report.video.referenced_count, 1);
    assert_eq!(vault_report.files.referenced_count, 2); // pdf, csv
    assert_eq!(vault_report.total_assets, 8);

    // Pre-existing asset retained its original `first_inserted_in` ("existing.md").
    let target_ledger = AssetLedger::load(&target.join(MANAGED_MEDIA_DIR));
    let pre_entry = target_ledger
        .by_relative_path(pre_stored.path.as_str())
        .expect("preexisting ledger entry");
    assert_eq!(pre_entry.first_inserted_in.as_deref(), Some("existing.md"));
    assert_eq!(pre_entry.origin, AssetOrigin::FileDrop);
}

#[test]
fn handoff_preserves_source_ledger_provenance_updates_first_inserted_in_and_keeps_shared_inbox_assets()
 {
    let temp = tempfile::tempdir().expect("tempdir");
    let inbox = temp.path().join("inbox");
    let target = temp.path().join("wiki");
    std::fs::create_dir_all(&inbox).expect("inbox");
    std::fs::create_dir_all(&target).expect("target");

    let inbox_session = WorkspaceSession::open(&inbox, WorkspaceConfig::default()).expect("inbox");
    let note_wp = inbox_session.resolve("2026-12-11-1000.md").expect("wp");
    let inbox_store = AssetStore::new(&inbox, MANAGED_MEDIA_DIR).expect("store");

    let clip_img = inbox_store
        .import_bytes_with_meta(
            &note_wp,
            &png_1x1([11, 22, 33]),
            &AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: Some("clipboard-shot.png".to_owned()),
            },
        )
        .expect("clipboard img");
    let shared_img = inbox_store
        .import_bytes_with_meta(
            &note_wp,
            &png_1x1([44, 55, 66]),
            &AssetImportMeta {
                origin: AssetOrigin::FilePicker,
                original_name: Some("shared-diagram.png".to_owned()),
            },
        )
        .expect("shared img");

    // Seed a managed PDF inside inbox/.pica-assets/files/ as well.
    let pdf_src = temp.path().join("spec-v2.pdf");
    std::fs::write(&pdf_src, minimal_pdf()).expect("pdf");
    let managed_pdf = inbox_store
        .import_attachment_with_meta(
            &note_wp,
            &pdf_src,
            ImportHooks::default(),
            &AssetImportMeta {
                origin: AssetOrigin::FileDrop,
                original_name: Some("spec-v2.pdf".to_owned()),
            },
        )
        .expect("import managed pdf");
    assert_eq!(managed_pdf.kind, AssetKind::File);

    // Stamp a historical import timestamp and public URL into inbox's ledger.json.
    let inbox_vault = inbox.join(MANAGED_MEDIA_DIR);
    let mut inbox_ledger = AssetLedger::load(&inbox_vault);
    let clip_id = inbox_ledger
        .by_relative_path(clip_img.path.as_str())
        .expect("clip entry")
        .asset_id
        .clone();
    {
        let entry = inbox_ledger.entries.get_mut(&clip_id).expect("clip mut");
        entry.imported_at_secs = 1_700_000_123;
        entry.public_urls.insert(
            "cdn".to_owned(),
            "https://cdn.example.com/clip.png".to_owned(),
        );
    }
    inbox_ledger.save(&inbox_vault).expect("save inbox ledger");

    // Write the note being moved + a second Inbox note that STILL references `shared_img`.
    let note_md = format!(
        "# Provenance Test\n\n![clip]({})\n![shared]({})\n[spec]({})\n",
        clip_img.destination, shared_img.destination, managed_pdf.destination
    );
    write_file(&inbox.join("2026-12-11-1000.md"), note_md.as_bytes());
    write_file(
        &inbox.join("2026-12-11-1005.md"),
        format!("Still uses ![shared]({})\n", shared_img.destination).as_bytes(),
    );

    // Pre-create colliding destination file so AutoSuffix must pick `-2.md` without overwriting!
    write_file(&target.join("archive/spec.md"), b"EXISTING TARGET NOTE");

    let report = handoff_note_to_workspace(&NoteHandoffOptions {
        source_root: inbox.clone(),
        source_rel: "2026-12-11-1000.md".to_owned(),
        markdown_override: None,
        target_root: target.clone(),
        target_dir: "archive".to_owned(),
        desired_filename: "spec.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: true,
    })
    .expect("handoff");

    assert_eq!(report.target_rel_path, "archive/spec-2.md");
    assert_eq!(
        std::fs::read_to_string(target.join("archive/spec.md")).expect("read existing"),
        "EXISTING TARGET NOTE",
        "existing colliding target note must never be overwritten"
    );
    // `clip_img` and `managed_pdf` became orphaned and were cleaned; `shared_img` stayed!
    assert_eq!(report.cleaned_source_orphans, 2);
    assert!(!inbox.join(clip_img.path.as_str()).exists());
    assert!(!inbox.join(managed_pdf.path.as_str()).exists());
    assert!(
        inbox.join(shared_img.path.as_str()).is_file(),
        "source asset still referenced by another Inbox note must NOT be deleted"
    );

    // Verify target ledger preserved original provenance AND updated `first_inserted_in` to final path!
    let target_ledger = AssetLedger::load(&target.join(MANAGED_MEDIA_DIR));
    let clip_target = target_ledger
        .entries
        .get(&clip_id)
        .expect("clip in target ledger");
    assert_eq!(clip_target.origin, AssetOrigin::Clipboard);
    assert_eq!(
        clip_target.original_name.as_deref(),
        Some("clipboard-shot.png")
    );
    assert_eq!(clip_target.imported_at_secs, 1_700_000_123);
    assert_eq!(
        clip_target.public_urls.get("cdn").map(String::as_str),
        Some("https://cdn.example.com/clip.png")
    );
    assert_eq!(
        clip_target.first_inserted_in.as_deref(),
        Some("archive/spec-2.md")
    );

    let pdf_target = target_ledger
        .by_relative_path(managed_pdf.path.as_str())
        .expect("pdf in target ledger");
    assert_eq!(pdf_target.kind, AssetKind::File);
    assert_eq!(pdf_target.origin, AssetOrigin::FileDrop);
    assert_eq!(pdf_target.original_name.as_deref(), Some("spec-v2.pdf"));
    assert_eq!(
        pdf_target.first_inserted_in.as_deref(),
        Some("archive/spec-2.md")
    );

    let shared_target = target_ledger
        .by_relative_path(shared_img.path.as_str())
        .expect("shared in target ledger");
    assert_eq!(shared_target.origin, AssetOrigin::FilePicker);
    assert_eq!(
        shared_target.first_inserted_in.as_deref(),
        Some("archive/spec-2.md")
    );
}

#[test]
fn preflight_rejects_missing_escaping_corrupt_and_peer_markdown_links_with_zero_mutations() {
    let temp = tempfile::tempdir().expect("tempdir");
    let inbox = temp.path().join("inbox");
    let target = temp.path().join("wiki");
    std::fs::create_dir_all(&inbox).expect("inbox");
    std::fs::create_dir_all(&target).expect("target");

    write_file(&inbox.join("good.png"), &png_1x1([9, 9, 9]));
    write_file(&inbox.join("corrupt.png"), b"not actually a png");
    write_file(&inbox.join("peer.md"), b"# Another Inbox Note\n");
    write_file(&temp.path().join("outside-secret.txt"), b"secret");

    // 1. Missing local attachment alongside a valid image -> MUST fail before copying good.png!
    write_file(
        &inbox.join("missing.md"),
        b"![ok](good.png)\n[broken](missing.pdf)\n",
    );
    let missing_opts = NoteHandoffOptions {
        source_root: inbox.clone(),
        source_rel: "missing.md".to_owned(),
        markdown_override: None,
        target_root: target.clone(),
        target_dir: String::new(),
        desired_filename: "missing.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: true,
    };
    let plan = plan_note_handoff(&missing_opts).expect("plan");
    assert!(!plan.is_ready());
    assert_eq!(plan.blocking_issues.len(), 1);
    assert_eq!(
        plan.blocking_issues[0].kind,
        HandoffBlockingIssueKind::MissingLocalFile
    );
    let err = handoff_note_to_workspace(&missing_opts);
    assert!(matches!(err, Err(WorkspaceError::NotFound { .. })));
    assert!(inbox.join("missing.md").is_file());
    assert!(!target.join("missing.md").exists());
    assert!(!target.join(MANAGED_MEDIA_DIR).exists());

    // 2. Escaping `../outside-secret.txt` -> OutsideWorkspace, zero mutations.
    write_file(
        &inbox.join("escape.md"),
        b"![ok](good.png)\n[escape](../outside-secret.txt)\n",
    );
    let escape_err = migrate_note_to_workspace_with_options(
        &inbox,
        "escape.md",
        None,
        &target,
        "escape.md",
        true,
        true,
    );
    assert!(matches!(
        escape_err,
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(inbox.join("escape.md").is_file());
    assert!(!target.join(MANAGED_MEDIA_DIR).exists());

    // 3. Corrupt media file with `.png` extension -> InvalidAsset, zero mutations.
    write_file(&inbox.join("corrupt.md"), b"![bad](corrupt.png)\n");
    let corrupt_plan = plan_note_handoff(&NoteHandoffOptions {
        source_root: inbox.clone(),
        source_rel: "corrupt.md".to_owned(),
        markdown_override: None,
        target_root: target.clone(),
        target_dir: String::new(),
        desired_filename: "corrupt.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: true,
    })
    .expect("plan corrupt");
    assert_eq!(
        corrupt_plan.blocking_issues[0].kind,
        HandoffBlockingIssueKind::InvalidAsset
    );
    assert!(
        handoff_note_to_workspace(&NoteHandoffOptions {
            source_root: inbox.clone(),
            source_rel: "corrupt.md".to_owned(),
            markdown_override: None,
            target_root: target.clone(),
            target_dir: String::new(),
            desired_filename: "corrupt.md".to_owned(),
            collision_policy: TargetCollisionPolicy::AutoSuffix,
            remove_source: true,
            clean_source_vault: true,
        })
        .is_err()
    );
    assert!(!target.join(MANAGED_MEDIA_DIR).exists());

    // 4. Cross-workspace link to another Markdown note -> UnsupportedLocalReference, zero mutations.
    write_file(&inbox.join("peer-link.md"), b"See [peer](peer.md)\n");
    let peer_plan = plan_note_handoff(&NoteHandoffOptions {
        source_root: inbox.clone(),
        source_rel: "peer-link.md".to_owned(),
        markdown_override: None,
        target_root: target.clone(),
        target_dir: String::new(),
        desired_filename: "peer-link.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: true,
    })
    .expect("plan peer");
    assert_eq!(
        peer_plan.blocking_issues[0].kind,
        HandoffBlockingIssueKind::UnsupportedLocalReference
    );
    assert!(inbox.join("peer-link.md").is_file());
    assert!(!target.join("peer-link.md").exists());

    // 5. Symlink inside Inbox pointing outside Inbox -> EscapesSourceRoot, zero mutations.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            temp.path().join("outside-secret.txt"),
            inbox.join("sneaky-link.txt"),
        )
        .expect("symlink");
        write_file(
            &inbox.join("symlink-escape.md"),
            b"[sneaky](sneaky-link.txt)\n",
        );
        let sym_opts = NoteHandoffOptions {
            source_root: inbox.clone(),
            source_rel: "symlink-escape.md".to_owned(),
            markdown_override: None,
            target_root: target.clone(),
            target_dir: String::new(),
            desired_filename: "symlink-escape.md".to_owned(),
            collision_policy: TargetCollisionPolicy::AutoSuffix,
            remove_source: true,
            clean_source_vault: true,
        };
        let sym_plan = plan_note_handoff(&sym_opts).expect("plan symlink");
        assert_eq!(
            sym_plan.blocking_issues[0].kind,
            HandoffBlockingIssueKind::EscapesSourceRoot
        );
        assert!(matches!(
            handoff_note_to_workspace(&sym_opts),
            Err(WorkspaceError::OutsideWorkspace { .. })
        ));
        assert!(!target.join(MANAGED_MEDIA_DIR).exists());
    }
}

struct FaultFixture {
    _temp: tempfile::TempDir,
    inbox: PathBuf,
    target: PathBuf,
    source_note_abs: PathBuf,
    shared_target_asset_abs: PathBuf,
    shared_asset_id: String,
    new_img_1_rel: String,
    new_img_2_rel: String,
    options: NoteHandoffOptions,
}

impl FaultFixture {
    fn setup(collision_policy: TargetCollisionPolicy) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let inbox = temp.path().join("inbox");
        let target = temp.path().join("wiki");
        std::fs::create_dir_all(&inbox).expect("inbox");
        std::fs::create_dir_all(&target).expect("target");

        let shared_png = png_1x1([100, 100, 100]);
        let new_png_1 = png_1x1([200, 10, 10]);
        let new_png_2 = png_1x1([10, 10, 200]);

        // Seed pre-existing shared asset + ledger in target workspace.
        let target_ws = WorkspaceSession::open(&target, WorkspaceConfig::default()).expect("ws");
        let existing_wp = target_ws.resolve("existing.md").expect("existing wp");
        let target_store = AssetStore::new(&target, MANAGED_MEDIA_DIR).expect("target store");
        let shared_stored = target_store
            .import_bytes_with_meta(
                &existing_wp,
                &shared_png,
                &AssetImportMeta {
                    origin: AssetOrigin::Clipboard,
                    original_name: Some("already-in-target.png".to_owned()),
                },
            )
            .expect("seed shared");
        let shared_target_asset_abs = target.join(shared_stored.path.as_str());
        let shared_ledger = AssetLedger::load(&target.join(MANAGED_MEDIA_DIR));
        let shared_asset_id = shared_ledger
            .by_relative_path(shared_stored.path.as_str())
            .expect("shared id")
            .asset_id
            .clone();

        // Seed source Inbox note with: new_png_1 (index 0), shared_png (reused), new_png_2 (index 2).
        let inbox_ws = WorkspaceSession::open(&inbox, WorkspaceConfig::default()).expect("inbox");
        let note_wp = inbox_ws.resolve("2026-12-11-2100.md").expect("note wp");
        let inbox_store = AssetStore::new(&inbox, MANAGED_MEDIA_DIR).expect("inbox store");
        let in_1 = inbox_store.import_bytes(&note_wp, &new_png_1).expect("in1");
        let in_shared = inbox_store
            .import_bytes(&note_wp, &shared_png)
            .expect("in shared");
        let in_2 = inbox_store.import_bytes(&note_wp, &new_png_2).expect("in2");

        let md = format!(
            "# Fault Injection Note\n\n![one]({})\n![shared]({})\n![two]({})\n",
            in_1.destination, in_shared.destination, in_2.destination
        );
        let source_note_abs = inbox.join("2026-12-11-2100.md");
        write_file(&source_note_abs, md.as_bytes());

        let options = NoteHandoffOptions {
            source_root: inbox.clone(),
            source_rel: "2026-12-11-2100.md".to_owned(),
            markdown_override: None,
            target_root: target.clone(),
            target_dir: "notes".to_owned(),
            desired_filename: "target-note.md".to_owned(),
            collision_policy,
            remove_source: true,
            clean_source_vault: true,
        };

        Self {
            _temp: temp,
            inbox,
            target,
            source_note_abs,
            shared_target_asset_abs,
            shared_asset_id,
            new_img_1_rel: in_1.path.as_str().to_owned(),
            new_img_2_rel: in_2.path.as_str().to_owned(),
            options,
        }
    }

    fn assert_clean_rollback(&self) {
        assert!(
            self.source_note_abs.is_file(),
            "source note must NEVER be lost on commit failure"
        );
        assert!(
            self.inbox.join(&self.new_img_1_rel).is_file(),
            "source vault assets must remain intact on commit failure"
        );
        assert!(
            self.shared_target_asset_abs.is_file(),
            "pre-existing shared target asset must NEVER be deleted by rollback"
        );
        assert!(
            !self.target.join(&self.new_img_1_rel).exists(),
            "newly created target asset 1 must be rolled back"
        );
        assert!(
            !self.target.join(&self.new_img_2_rel).exists(),
            "newly created target asset 2 must not exist"
        );
        let ledger = AssetLedger::load(&self.target.join(MANAGED_MEDIA_DIR));
        assert_eq!(
            ledger.entries.len(),
            1,
            "target ledger must be restored to pre-handoff entries: {ledger:?}"
        );
        let kept = ledger
            .entries
            .get(&self.shared_asset_id)
            .expect("shared ledger entry kept");
        assert_eq!(kept.first_inserted_in.as_deref(), Some("existing.md"));
        assert_eq!(kept.original_name.as_deref(), Some("already-in-target.png"));
    }
}

#[test]
fn fault_injection_asset_copy_rolls_back_previous_new_assets_without_deleting_shared() {
    let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);

    // Fail on copying the SECOND new asset (index 2; index 0 was copied, index 1 was pre-existing).
    let hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CopyAsset { index: 2, .. }) {
            return Err(std::io::Error::other("injected asset copy failure"));
        }
        Ok(())
    };

    let result = handoff_note_to_workspace_with_hooks(&fx.options, Some(&hook));
    assert!(result.is_err());
    fx.assert_clean_rollback();
    assert!(!fx.target.join("notes/target-note.md").exists());
}

#[test]
fn fault_injection_ledger_write_rolls_back_all_new_assets_and_preserves_shared() {
    let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);

    let hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CommitLedger) {
            return Err(std::io::Error::other("injected ledger write failure"));
        }
        Ok(())
    };

    let result = handoff_note_to_workspace_with_hooks(&fx.options, Some(&hook));
    assert!(result.is_err());
    fx.assert_clean_rollback();
    assert!(!fx.target.join("notes/target-note.md").exists());
}

#[test]
fn fault_injection_target_note_write_rolls_back_assets_and_restores_ledger() {
    let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);

    let hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CommitTargetNote { .. }) {
            return Err(std::io::Error::other("injected target note write failure"));
        }
        Ok(())
    };

    let result = handoff_note_to_workspace_with_hooks(&fx.options, Some(&hook));
    assert!(result.is_err());
    fx.assert_clean_rollback();
    assert!(!fx.target.join("notes/target-note.md").exists());
}

#[test]
fn fault_injection_concurrent_target_race_never_overwrites_under_fail_or_auto_suffix() {
    // 1. FailIfExists: competing file created right before CommitTargetNote must NOT be clobbered.
    let fx_fail = FaultFixture::setup(TargetCollisionPolicy::FailIfExists);
    let race_target = fx_fail.target.join("notes/target-note.md");
    let race_hook_fail = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CommitTargetNote { .. }) {
            write_file(&race_target, b"COMPETING WRITER CONTENT");
        }
        Ok(())
    };
    let err = handoff_note_to_workspace_with_hooks(&fx_fail.options, Some(&race_hook_fail));
    assert!(
        matches!(err, Err(WorkspaceError::AlreadyExists { .. })),
        "expected AlreadyExists on concurrent target race, got {err:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&race_target).expect("read competing"),
        "COMPETING WRITER CONTENT"
    );
    fx_fail.assert_clean_rollback();

    // 2. AutoSuffix: competing file created right before CommitTargetNote -> lands at `-2.md`
    //    and patches target ledger `first_inserted_in` to `-2.md`!
    let fx_auto = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
    let race_target_auto = fx_auto.target.join("notes/target-note.md");
    let race_hook_auto = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CommitTargetNote { .. }) {
            write_file(&race_target_auto, b"COMPETING WRITER CONTENT");
        }
        Ok(())
    };
    let report = handoff_note_to_workspace_with_hooks(&fx_auto.options, Some(&race_hook_auto))
        .expect("auto-suffix resolves concurrent race");
    assert_eq!(report.target_rel_path, "notes/target-note-2.md");
    assert_eq!(
        std::fs::read_to_string(&race_target_auto).expect("read competing"),
        "COMPETING WRITER CONTENT"
    );
    assert!(fx_auto.target.join("notes/target-note-2.md").is_file());
    assert!(!fx_auto.source_note_abs.exists());

    let ledger = AssetLedger::load(&fx_auto.target.join(MANAGED_MEDIA_DIR));
    let new_entry = ledger
        .by_relative_path(&fx_auto.new_img_1_rel)
        .expect("new entry in ledger");
    assert_eq!(
        new_entry.first_inserted_in.as_deref(),
        Some("notes/target-note-2.md"),
        "ledger first_inserted_in must reflect the actual auto-suffixed final path"
    );
    let shared_entry = ledger
        .entries
        .get(&fx_auto.shared_asset_id)
        .expect("shared entry");
    assert_eq!(
        shared_entry.first_inserted_in.as_deref(),
        Some("existing.md"),
        "pre-existing target asset keeps its original first_inserted_in"
    );
}

#[test]
fn fault_injection_source_cleanup_failures_surface_explicit_warnings_without_corrupting_target() {
    // 1. Source note deletion fails -> target committed completely, source kept, warning set!
    let fx_del = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
    let hook_del = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::DeleteSourceNote) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected source delete denial",
            ));
        }
        Ok(())
    };
    let report_del = handoff_note_to_workspace_with_hooks(&fx_del.options, Some(&hook_del))
        .expect("target commit succeeded despite source cleanup failure");
    assert!(!report_del.removed_source);
    assert_eq!(report_del.cleaned_source_orphans, 0);
    let warning = report_del
        .source_cleanup_warning
        .as_deref()
        .expect("source_cleanup_warning must be surfaced");
    assert!(
        warning.contains("injected source delete denial"),
        "unexpected warning: {warning}"
    );
    assert!(report_del.target_abs_path.is_file());
    assert!(fx_del.target.join(&fx_del.new_img_1_rel).is_file());
    assert!(fx_del.target.join(&fx_del.new_img_2_rel).is_file());
    assert!(
        fx_del
            .target
            .join(MANAGED_MEDIA_DIR)
            .join(MEDIA_LEDGER_FILE)
            .is_file()
    );
    // Source note and source assets remain intact because source delete failed.
    assert!(fx_del.source_note_abs.is_file());
    assert!(fx_del.inbox.join(&fx_del.new_img_1_rel).is_file());

    // 2. Source orphan cleanup fails -> source note removed, target complete, warning set!
    let fx_gc = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
    let hook_gc = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CleanupSourceOrphans) {
            return Err(std::io::Error::other("injected orphan gc failure"));
        }
        Ok(())
    };
    let report_gc = handoff_note_to_workspace_with_hooks(&fx_gc.options, Some(&hook_gc))
        .expect("target commit succeeded despite orphan gc failure");
    assert!(report_gc.removed_source);
    assert_eq!(report_gc.cleaned_source_orphans, 0);
    let gc_warning = report_gc
        .source_cleanup_warning
        .as_deref()
        .expect("orphan cleanup warning must be surfaced");
    assert!(
        gc_warning.contains("injected orphan gc failure"),
        "unexpected warning: {gc_warning}"
    );
    assert!(report_gc.target_abs_path.is_file());
    assert!(!fx_gc.source_note_abs.exists());
}

#[test]
fn rollback_cleans_brand_new_target_ledger_and_self_link_follows_autosuffix() {
    let temp = tempfile::tempdir().expect("tempdir");
    let inbox = temp.path().join("inbox");
    let target = temp.path().join("wiki");
    std::fs::create_dir_all(&inbox).expect("inbox");
    std::fs::create_dir_all(&target).expect("target");

    write_file(&inbox.join("pic.png"), &png_1x1([7, 77, 177]));
    write_file(
        &inbox.join("2026-12-11-2200.md"),
        b"# Intro\n\n![p](pic.png)\n[jump](2026-12-11-2200.md#intro)\n",
    );

    let opts = NoteHandoffOptions {
        source_root: inbox.clone(),
        source_rel: "2026-12-11-2200.md".to_owned(),
        markdown_override: None,
        target_root: target.clone(),
        target_dir: "nested".to_owned(),
        desired_filename: "guide.md".to_owned(),
        collision_policy: TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: true,
    };

    // 1. Fail at CommitTargetNote when target had NO prior `.pica-assets` or `ledger.json`.
    let fail_target = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CommitTargetNote { .. }) {
            return Err(std::io::Error::other("injected note failure"));
        }
        Ok(())
    };
    assert!(handoff_note_to_workspace_with_hooks(&opts, Some(&fail_target)).is_err());
    assert!(
        !target.join(MANAGED_MEDIA_DIR).exists(),
        "rollback must clean brand-new .pica-assets/ and ledger.json completely"
    );
    assert!(
        !target.join("nested").exists(),
        "rollback must clean brand-new empty target subdirectory"
    );
    assert!(inbox.join("2026-12-11-2200.md").is_file());

    // 2. Now race a competing file at CommitTargetNote and verify self-link rewrites to `guide-2.md#intro`.
    let competing = target.join("nested/guide.md");
    let race_hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CommitTargetNote { .. }) {
            write_file(&competing, b"existing guide");
        }
        Ok(())
    };
    let report = handoff_note_to_workspace_with_hooks(&opts, Some(&race_hook)).expect("handoff");
    assert_eq!(report.target_rel_path, "nested/guide-2.md");
    let content = std::fs::read_to_string(&report.target_abs_path).expect("read target");
    assert!(
        content.contains("[jump](guide-2.md#intro)"),
        "self-link must follow final auto-suffixed filename: {content}"
    );
}

#[test]
fn handoff_preserves_original_if_source_target_or_media_changes_at_cleanup() {
    for variant in ["source", "target", "copied asset", "source asset"] {
        let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
        let note = fx.target.join("notes/target-note.md");
        let src_asset = fx.inbox.join(&fx.new_img_1_rel);
        let dest_asset = fx.target.join(&fx.new_img_1_rel);
        let hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
            if matches!(stage, HandoffStage::DeleteSourceNote) {
                let modified = match variant {
                    "target" => &note,
                    "source" => &fx.source_note_abs,
                    "copied asset" => &dest_asset,
                    _ => &src_asset,
                };
                let mut bytes = std::fs::read(modified)?;
                bytes[0] ^= 1;
                std::fs::write(modified, bytes)?;
            }
            Ok(())
        };
        let report = handoff_note_to_workspace_with_hooks(&fx.options, Some(&hook)).unwrap();
        assert!(
            !report.removed_source,
            "unexpected source removal after {variant} changed"
        );
        assert!(report.source_cleanup_warning.is_some());
        assert!(fx.source_note_abs.is_file() && src_asset.is_file() && note.is_file());
    }
}

#[test]
fn handoff_never_deletes_new_vault_contents_at_the_last_step() {
    let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
    let source = fx.inbox.join(&fx.new_img_1_rel);
    let hook = |stage: &HandoffStage| -> Result<(), std::io::Error> {
        if matches!(stage, HandoffStage::CleanupSourceOrphans) {
            std::fs::write(&source, "another program's changes")?;
        }
        Ok(())
    };
    let report = handoff_note_to_workspace_with_hooks(&fx.options, Some(&hook)).unwrap();
    assert!(report.removed_source);
    assert_eq!(
        std::fs::read_to_string(source).unwrap(),
        "another program's changes"
    );
    assert!(report.source_cleanup_warning.is_some());
}

#[test]
fn rollback_respects_other_writers_to_new_assets_and_existing_ledger_rows() {
    let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
    let vault = fx.target.join(MANAGED_MEDIA_DIR);
    let changed = fx.target.join(&fx.new_img_1_rel);
    let hook = |stage: &HandoffStage| -> std::io::Result<()> {
        if matches!(stage, HandoffStage::CommitTargetNote { .. }) {
            fs::write(&changed, b"another file")?;
            let mut ledger = AssetLedger::load(&vault);
            assert!(ledger.set_public_url(
                &fx.shared_asset_id,
                "site",
                "https://cdn.example/updated"
            ));
            ledger.save(&vault).unwrap();
            return Err(std::io::Error::other("injected failure"));
        }
        Ok(())
    };
    assert!(handoff_note_to_workspace_with_hooks(&fx.options, Some(&hook)).is_err());
    assert!(fx.source_note_abs.is_file());
    assert_eq!(fs::read(changed).unwrap(), b"another file");
    assert_eq!(
        AssetLedger::load(&vault).entries[&fx.shared_asset_id].public_urls["site"],
        "https://cdn.example/updated"
    );
    assert!(!fx.target.join(&fx.new_img_2_rel).exists());
}

#[test]
fn handoff_does_not_replace_unreadable_or_future_ledger() {
    for raw in ["{invalid", r#"{"version":42, "entries":{}}"#] {
        let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
        let path = fx.target.join(MANAGED_MEDIA_DIR).join("ledger.json");
        fs::write(&path, raw).unwrap();
        assert!(handoff_note_to_workspace_with_hooks(&fx.options, None).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
        assert!(fx.source_note_abs.is_file());
        assert!(!fx.target.join(&fx.new_img_1_rel).exists());
        assert!(!fx.target.join("notes/target-note.md").exists());
    }
}

#[cfg(unix)]
#[test]
fn handoff_does_not_use_redirected_target_vault_or_ledger() {
    for redirect_vault in [true, false] {
        let fx = FaultFixture::setup(TargetCollisionPolicy::AutoSuffix);
        let vault = fx.target.join(MANAGED_MEDIA_DIR);
        let path = if redirect_vault {
            vault.clone()
        } else {
            vault.join("ledger.json")
        };
        let other = fx.target.join("other");
        fs::rename(&path, &other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(handoff_note_to_workspace_with_hooks(&fx.options, None).is_err());
        assert!(path.is_symlink());
        assert!(fx.source_note_abs.is_file());
        assert!(!fx.target.join(&fx.new_img_1_rel).exists());
        assert!(!fx.target.join("notes/target-note.md").exists());
    }
}

#[test]
fn note_preview_shows_readable_content_and_skips_markdown_destinations() {
    use pica_workspace::extract_markdown_preview as preview;
    assert_eq!(
        preview(
            "\u{feff}# 研究\r\n\r\n![**新**结果 🌊](.pica-assets/images/123.png)\r\n[数据](https://example.org) &amp; 说明\r\n",
            2
        ),
        "新结果 🌊\n数据 & 说明"
    );
    assert_eq!(
        preview(
            "![](raw.png)\n\n---\n\n- [ ] 整理 **两组** 结果\n- 去 [学校][link]\n\n[link]: /url\n",
            2
        ),
        "整理 两组 结果\n去 学校"
    );
    assert_eq!(
        preview(
            "> ![曲线](image.svg)\n\n| A | B |\n| --- | --- |\n| 甲 | 乙 |\n",
            4
        ),
        "曲线\n\nA · B\n甲 · 乙"
    );
    assert_eq!(
        preview(
            "[link]: /home/user/a.txt\n\n![](file.png)\n\n第一段\n\n第二段\n",
            2
        ),
        "第一段\n\n第二段"
    );
}
