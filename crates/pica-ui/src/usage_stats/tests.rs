use std::fs;

use super::*;

#[test]
fn counts_cjk_english_and_mixed_text_accurately() {
    let empty = count_text_stats("");
    assert_eq!(empty.words, 0);
    assert_eq!(empty.lines, 0);
    assert_eq!(empty.reading_seconds, 0);

    // "你好世界" (4 CJK) + "Pica" (1) + "2026" (1) = 6 words
    let mixed = count_text_stats("你好世界 Pica 2026\n第二行 hello-world");
    // Line 1: 你 好 世 界 Pica 2026 -> 6
    // Line 2: 第 二 行 hello world -> 5 (total 11)
    assert_eq!(mixed.words, 11);
    assert_eq!(mixed.lines, 2);
    assert!(mixed.reading_seconds > 0);
    assert_eq!(reading_seconds_for_words(600), 120);
}

#[test]
fn scans_workspace_markdown_media_and_git_size() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("a.md"), "# 标题\n\n第一段中文正文。\n").unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/pic.png"), vec![0_u8; 2048]).unwrap();
    fs::write(root.join("assets/demo.mp4"), vec![0_u8; 4096]).unwrap();
    fs::write(root.join("assets/voice.mp3"), vec![0_u8; 1024]).unwrap();
    fs::write(root.join("assets/paper.pdf"), vec![0_u8; 3072]).unwrap();
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    fs::write(root.join(".git/objects/pack"), vec![0_u8; 8192]).unwrap();
    // Ignored cache dir must not inflate workspace stats
    fs::create_dir_all(root.join(".pica-cache")).unwrap();
    fs::write(root.join(".pica-cache/tmp.bin"), vec![0_u8; 99999]).unwrap();

    let stats = scan_workspace_stats(root);
    assert_eq!(stats.markdown_files, 1);
    assert_eq!(stats.markdown_lines, 3);
    assert_eq!(stats.markdown_words, 9); // 标 题 第 一 段 中 文 正 文
    assert_eq!(stats.images.count, 1);
    assert_eq!(stats.images.bytes, 2048);
    assert_eq!(stats.videos.count, 1);
    assert_eq!(stats.videos.bytes, 4096);
    assert_eq!(stats.audio.count, 1);
    assert_eq!(stats.audio.bytes, 1024);
    assert_eq!(stats.pdfs.count, 1);
    assert_eq!(stats.pdfs.bytes, 3072);
    assert_eq!(stats.git_bytes, 8192);
    assert_eq!(
        stats.total_bytes,
        stats.markdown_bytes + 2048 + 4096 + 1024 + 3072 + 8192
    );
}

#[test]
fn tracker_persists_opens_edits_and_highwater_marks() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("usage_stats.json");
    let ws = tmp.path().join("notes");
    fs::create_dir(&ws).unwrap();

    {
        let mut t = AppUsageTracker::load_at(file.clone());
        t.record_edit_delta(42, 310);
        t.record_workspace_scan(
            &ws,
            &WorkspaceStats {
                markdown_lines: 500,
                markdown_words: 12_500,
                ..WorkspaceStats::default()
            },
        );
        t.persist_if_due(true);
    }

    // Reopen: total_opens increments to 2, lifetime processed lines preserved!
    let t2 = AppUsageTracker::load_at(file);
    let snap = t2.snapshot(None, false, false, false, false, None, false, None, None);
    assert_eq!(snap.total_opens, 2);
    assert_eq!(snap.today_opens, 2);
    assert_eq!(snap.active_days, 1);
    assert_eq!(snap.lifetime_lines_processed, 542);
    assert_eq!(snap.lifetime_words_processed, 12_810);
    assert_eq!(snap.last_7_days.len(), 7);
    assert_eq!(snap.last_7_days.last().unwrap().opens, 2);
}

#[test]
fn corrupt_usage_stats_file_is_never_overwritten_on_boot_or_drop() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("usage_stats.json");
    let corrupt = "{corrupt json bytes kept verbatim";
    fs::write(&file, corrupt).unwrap();
    {
        let mut tracker = AppUsageTracker::load_at(file.clone());
        tracker.record_edit_delta(10, 50);
        tracker.persist_if_due(true);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), corrupt);
}

#[test]
fn streaming_rope_stats_match_string_stats_across_chunks() {
    for sample in [
        "",
        "single line",
        "# 中文标题\n\nHello Pica 2026! 第二段🙂\n",
        "no trailing newline\nsecond line 中文 words",
        "crlf\r\nsecond\r\n",
        "\n\n",
    ] {
        let rope = pica_buffer::Rope::from(sample);
        assert_eq!(
            count_rope_stats(&rope),
            count_text_stats(sample),
            "{sample:?}"
        );
    }
    let multi_chunk = "# 章节\n\nHere is a multi-chunk document 混合统计 test.\n".repeat(400);
    let rope = pica_buffer::Rope::from(multi_chunk.as_str());
    assert_eq!(count_rope_stats(&rope), count_text_stats(&multi_chunk));
}

#[test]
fn incomplete_workspace_does_not_look_like_empty_content() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(scan_workspace_stats(&root.join("missing")).unavailable);
    let empty = scan_workspace_stats(root);
    assert!(!empty.unavailable);
    assert_eq!(empty.skipped_notes, 0);
    fs::File::create(root.join("large.md"))
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    fs::write(root.join("invalid.md"), [0xff, 0xfe]).unwrap();
    fs::write(root.join("valid.md"), "探索率 epsilon").unwrap();
    let w = scan_workspace_stats(root);
    assert_eq!(
        (w.markdown_files, w.skipped_notes, w.markdown_words),
        (3, 2, 4)
    );
    assert!(w.markdown_bytes > 8 * 1024 * 1024);
}
