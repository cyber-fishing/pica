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

#[test]
fn scans_workspace_directory_note_line_distribution() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("readme.md"), "root1\nroot2\n").unwrap();
    fs::create_dir_all(root.join("notes/sub/deep")).unwrap();
    fs::write(root.join("notes/a.md"), "l1\nl2\nl3\n").unwrap();
    fs::write(root.join("notes/sub/deep/b.md"), "l4\nl5\nl6\nl7\n").unwrap();
    fs::create_dir_all(root.join("papers")).unwrap();
    fs::write(root.join("papers/p.md"), "p1\n").unwrap();
    // Ignored directory must not appear in distribution.
    fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    fs::write(root.join("node_modules/pkg/README.md"), "x\ny\nz\n").unwrap();

    let stats = scan_workspace_stats(root);
    assert_eq!(stats.directory_notes.len(), 3);
    assert_eq!(stats.directory_notes[0].name, "notes");
    assert_eq!(stats.directory_notes[0].notes, 2);
    assert_eq!(stats.directory_notes[0].lines, 7);
    assert_eq!(stats.directory_notes[1].name, "");
    assert_eq!(stats.directory_notes[1].notes, 1);
    assert_eq!(stats.directory_notes[1].lines, 2);
    assert_eq!(stats.directory_notes[2].name, "papers");
    assert_eq!(stats.directory_notes[2].notes, 1);
    assert_eq!(stats.directory_notes[2].lines, 1);
    assert_eq!(
        stats.directory_notes.iter().map(|d| d.lines).sum::<u64>(),
        stats.markdown_lines
    );
    assert_eq!(
        stats.directory_notes.iter().map(|d| d.notes).sum::<usize>(),
        stats.markdown_files
    );
}

#[test]
fn donut_chart_slices_handle_single_multi_and_rollup() {
    let dark = crate::theme::WorkbenchTheme::new(true);
    let light = crate::theme::WorkbenchTheme::new(false);

    // Empty input produces no slices and empty shape.
    assert!(dir_chart::build_directory_slices(&[], dark).is_empty());
    assert!(dir_chart::build_donut_shape(&[], 144.0).is_empty());

    // Single directory renders a compound ring shape.
    let single = vec![DirectoryNoteStats {
        name: "notes".into(),
        notes: 4,
        lines: 120,
        words: 900,
        bytes: 4096,
    }];
    let single_slices = dir_chart::build_directory_slices(&single, dark);
    assert_eq!(single_slices.len(), 1);
    assert!((single_slices[0].share - 1.0).abs() < 1e-5);
    assert!(!dir_chart::build_donut_shape(&single_slices, 144.0).is_empty());

    // Nine directories fold tail 3 into one "Other" slice (6 named + 1 other).
    let nine: Vec<DirectoryNoteStats> = (0..9)
        .map(|i| DirectoryNoteStats {
            name: if i == 8 {
                String::new()
            } else {
                format!("dir-{i}")
            },
            notes: 10 - i,
            lines: ((9 - i) * 100) as u64,
            words: ((9 - i) * 500) as u64,
            bytes: 1024,
        })
        .collect();
    let rolled = dir_chart::build_directory_slices(&nine, light);
    assert_eq!(rolled.len(), 7);
    assert!(rolled[6].is_other);
    assert_eq!(rolled[6].lines, 300 + 200 + 100);
    assert_eq!(rolled[6].notes, 4 + 3 + 2);
    let share_sum: f32 = rolled.iter().map(|s| s.share).sum();
    assert!((share_sum - 1.0).abs() < 1e-4, "share_sum={share_sum}");
    assert!(!dir_chart::build_donut_shape(&rolled, 144.0).is_empty());
}
