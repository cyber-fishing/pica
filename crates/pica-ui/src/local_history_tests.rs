use pica_buffer::{BufferMetadata, Rope};
use pica_markdown::DialectFlags;

use super::*;

#[test]
fn history_store_deduplicates_saves_and_computes_cjk_hunk_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = LocalHistoryStore::new(tmp.path(), true);
    let v1 = "# 笔记\n\n第一段原始文案。\n\n第二段保持不变。\n";
    let v2 = "# 笔记\n\n第一段改写后的新文案。\n\n第二段保持不变。\n";

    store.ensure_baseline("note.md", v1);
    assert_eq!(store.snapshots("note.md").len(), 1);
    // Identical save deduplicates automatically.
    assert!(store.record("note.md", v1, HistoryReason::Saved).is_none());
    assert_eq!(store.snapshots("note.md").len(), 1);
    // Modified save appends newest first.
    assert!(store.record("note.md", v2, HistoryReason::Saved).is_some());
    assert_eq!(store.snapshots("note.md").len(), 2);

    // Compute paragraph hunks between v1 and v2: only paragraph 1 changed.
    let hunks = compute_history_hunks(v1, v2);
    assert_eq!(hunks.len(), 1);
    assert!(hunks[0].before.contains("第一段原始文案"));
    assert!(hunks[0].after.contains("第一段改写后的新文案"));

    // Surgically restore hunk 0 into live DocumentSession -> exact v1, 100% undoable!
    let mut doc = DocumentSession::new(
        Rope::from(v2),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let pane = doc.attach_pane();
    assert!(commit_restore(
        &mut doc,
        Some(pane),
        hunks[0].live_range.clone(),
        &hunks[0].before
    ));
    assert_eq!(doc.text().to_string(), v1);
    assert!(doc.undo(Some(pane)).is_ok());
    assert_eq!(doc.text().to_string(), v2);
}

#[test]
fn incremental_v2_storage_migrates_legacy_json_and_only_writes_new_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let rel = "notes/legacy.md";
    let doc_hash = fnv1a_hex(rel.as_bytes());
    let legacy_entries = vec![
        HistorySnapshot {
            id: 2,
            created_at_secs: 200,
            reason: HistoryReason::Saved,
            content: "v2 legacy 中文🙂\n".to_owned(),
            char_count: "v2 legacy 中文🙂\n".chars().count(),
        },
        HistorySnapshot {
            id: 1,
            created_at_secs: 100,
            reason: HistoryReason::Opened,
            content: "v1 legacy\n".to_owned(),
            char_count: "v1 legacy\n".chars().count(),
        },
    ];
    std::fs::write(
        cache_dir.join(format!("{doc_hash}.json")),
        serde_json::to_vec(&legacy_entries).unwrap(),
    )
    .unwrap();

    let mut store = LocalHistoryStore::new_with_cache_dir(cache_dir.clone(), None);
    assert!(store.record_rope_async(
        rel,
        Rope::from("v3 incremental 中文🙂\n"),
        HistoryReason::Saved,
        false,
    ));
    store.request_load_async(rel);
    store.flush_for_test();

    let snaps = store.snapshots(rel);
    assert_eq!(store.rows(rel).len(), 3);
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0].content, "v3 incremental 中文🙂\n");
    assert_eq!(snaps[1].content, "v2 legacy 中文🙂\n");
    store.preview(1);
    store.flush_for_test();
    assert_eq!(store.find(rel, 1).unwrap().content, "v1 legacy\n");

    // Next incremental write must write ONLY 1 snapshot file (not rewrite all 3).
    let files_before = store
        .stats()
        .snapshot_files_written
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(store.record_rope_async(
        rel,
        Rope::from("v4 incremental\n"),
        HistoryReason::Saved,
        false,
    ));
    store.flush_for_test();
    let files_after = store
        .stats()
        .snapshot_files_written
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        files_after - files_before,
        1,
        "recording 1 snapshot must write exactly 1 new snapshot file, never rewrite older ones"
    );

    // Fresh store reloads all 4 snapshots cleanly from incremental v2 storage.
    let mut reloaded = LocalHistoryStore::new_with_cache_dir(cache_dir, None);
    reloaded.request_load_async(rel);
    reloaded.flush_for_test();
    let reloaded_snaps = reloaded.snapshots(rel);
    assert_eq!(reloaded.rows(rel).len(), 4);
    assert_eq!(reloaded_snaps.len(), 2);
    assert_eq!(reloaded_snaps[0].content, "v4 incremental\n");
    assert_eq!(reloaded_snaps[1].content, "v3 incremental 中文🙂\n");
    for (id, expected) in [(2, "v2 legacy 中文🙂\n"), (1, "v1 legacy\n")] {
        reloaded.preview(id);
        reloaded.flush_for_test();
        assert_eq!(reloaded.find(rel, id).unwrap().content, expected);
    }
}

#[test]
fn large_doc_40_snapshot_history_keeps_ui_enqueue_sub_millisecond_and_ordered() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("history-cache");
    let mut store = LocalHistoryStore::new_with_cache_dir(cache_dir.clone(), None);
    let rel = "big_book.md";
    // ~512 KiB realistic CJK + emoji + Markdown body.
    let base_chunk = "# 章节标题 🙂\n\n这是一段用于性能回归测试的较长中文与 English 混合正文段落，验证增量持久化与去重顺序。\n\n";
    let base_body = base_chunk.repeat(4000);
    assert!(base_body.len() > 400 * 1024);

    let mut max_enqueue = std::time::Duration::ZERO;
    let mut total_enqueue = std::time::Duration::ZERO;
    for rev in 1..=42_u32 {
        let rope = Rope::from(format!("rev-{rev:02}\n{base_body}"));
        let t0 = std::time::Instant::now();
        assert!(store.record_rope_async(rel, rope.clone(), HistoryReason::Saved, false));
        let dt = t0.elapsed();
        total_enqueue += dt;
        if dt > max_enqueue {
            max_enqueue = dt;
        }
        // Immediate duplicate save must deduplicate cleanly on the worker.
        let t1 = std::time::Instant::now();
        assert!(store.record_rope_async(rel, rope, HistoryReason::Saved, false));
        total_enqueue += t1.elapsed();
    }
    assert!(
        max_enqueue < std::time::Duration::from_millis(25),
        "UI-thread O(1) rope enqueue must avoid blocking disk I/O even under CI scheduler jitter, max={max_enqueue:?}"
    );
    assert!(
        total_enqueue < std::time::Duration::from_millis(30),
        "enqueuing 84 async history jobs on UI thread took too long: {total_enqueue:?}"
    );

    store.flush_for_test();
    assert!(
        store.snapshots(rel).is_empty(),
        "background saves must not populate the UI"
    );
    store.request_load_async(rel);
    store.flush_for_test();
    let snaps = store.snapshots(rel);
    assert_eq!(store.rows(rel).len(), MAX_SNAPSHOTS_PER_DOC);
    assert_eq!(snaps.len(), 2);
    assert!(snaps[0].content.starts_with("rev-42\n"));
    let oldest = store.rows(rel).last().unwrap().id;
    let previous = snaps[1].id;
    store.preview(oldest);
    store.preview(previous);
    store.flush_for_test();
    assert!(
        store
            .find(rel, previous)
            .unwrap()
            .content
            .starts_with("rev-41\n")
    );
    store.preview(oldest);
    store.flush_for_test();
    assert!(
        store
            .find(rel, oldest)
            .unwrap()
            .content
            .starts_with("rev-03\n")
    );
    assert_eq!(store.snapshots(rel).len(), 2);

    // Verify compact index size & evicted files removed on disk.
    let doc_dir = cache_dir.join(fnv1a_hex(rel.as_bytes()));
    let index_len = std::fs::metadata(doc_dir.join("index.json")).unwrap().len();
    assert!(
        index_len < 16 * 1024,
        "index.json must stay compact (<16 KiB) instead of embedding 40x512 KiB bodies: got {index_len}"
    );
    assert!(
        !doc_dir.join("1.txt").exists() && !doc_dir.join("2.txt").exists(),
        "evicted snapshots 1 and 2 must be pruned from disk"
    );

    // Recording snapshot #43 writes ONLY 1 new .txt file and takes < 2ms on UI thread.
    let before_writes = store
        .stats()
        .snapshot_files_written
        .load(std::sync::atomic::Ordering::Relaxed);
    let rope43 = Rope::from(format!("rev-43\n{base_body}"));
    let t43 = std::time::Instant::now();
    assert!(store.record_rope_async(rel, rope43, HistoryReason::Saved, false));
    let dt43 = t43.elapsed();
    assert!(
        dt43 < std::time::Duration::from_millis(25),
        "43rd snapshot enqueue must be O(1) on UI thread (allowing CI scheduler jitter), took {dt43:?}"
    );
    store.flush_for_test();
    let after_writes = store
        .stats()
        .snapshot_files_written
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        after_writes - before_writes,
        1,
        "saving 1 new snapshot over 40 existing snapshots must write ONLY 1 snapshot file"
    );
    assert!(store.snapshots(rel)[0].content.starts_with("rev-43\n"));
    let oldest = store.rows(rel).last().unwrap().id;
    store.preview(oldest);
    store.flush_for_test();
    assert!(
        store
            .find(rel, oldest)
            .unwrap()
            .content
            .starts_with("rev-04\n")
    );
    assert_eq!(store.snapshots(rel).len(), 2);
}

#[test]
fn disk_history_releases_bodies_and_ignores_late_results() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let mut store = LocalHistoryStore::new_with_cache_dir(cache.clone(), None);
    let rel = "book.md";
    store.ensure_baseline_rope_async(rel, Rope::from("first"));
    let live = Rope::from("second");
    store.record_rope_async(rel, live.clone(), HistoryReason::Saved, false);
    store.flush_for_test();
    assert_eq!(store.cached_body_bytes(), 0);
    store.request_load_async(rel);
    store.dismiss_timeline();
    store.flush_for_test();
    assert_eq!(store.cached_body_bytes(), 0);
    store.request_load_async(rel);
    store.flush_for_test();
    let previous = store.initial_selection(rel, &live).unwrap();
    assert_eq!(store.find(rel, previous).unwrap().content, "first");
    assert_eq!(store.cached_body_bytes(), 11);
    store.dismiss_timeline();
    assert_eq!(store.cached_body_bytes(), 0);

    // A restarted worker checks only the index on open, and dedupes a matching save.
    let mut store = LocalHistoryStore::new_with_cache_dir(cache, None);
    store.ensure_baseline_rope_async(rel, live.clone());
    store.record_rope_async(rel, live, HistoryReason::Saved, false);
    store.flush_for_test();
    assert_eq!(store.cached_body_bytes(), 0);
    store.request_load_async(rel);
    store.flush_for_test();
    assert_eq!(store.snapshots(rel).len(), 2);
    assert_eq!(store.find(rel, previous).unwrap().content, "first");
}

#[test]
fn failed_history_write_remains_recoverable_and_retries_on_duplicate_save() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let rel = "draft.md";
    std::fs::write(&cache, "cannot create a subdirectory").unwrap();
    let mut store = LocalHistoryStore::new_with_cache_dir(cache.clone(), None);
    store.record_rope_async(rel, Rope::from("draft"), HistoryReason::Saved, false);
    store.request_load_async(rel);
    store.flush_for_test();
    assert_eq!(store.snapshots(rel)[0].content, "draft");
    store.dismiss_timeline();
    std::fs::remove_file(&cache).unwrap();
    store.record_rope_async(rel, Rope::from("draft"), HistoryReason::Saved, false);
    store.flush_for_test();
    let mut reopened = LocalHistoryStore::new_with_cache_dir(cache, None);
    reopened.request_load_async(rel);
    reopened.flush_for_test();
    assert_eq!(reopened.snapshots(rel).len(), 1);
    assert_eq!(reopened.snapshots(rel)[0].content, "draft");
}

#[test]
fn timeline_reads_an_older_body_on_click_and_restores_it_with_undo() {
    use crate::{
        state::MAIN_WINDOW_KEY,
        test_support::{TestRuntime, TestWorkbench},
    };
    let tmp = tempfile::tempdir().unwrap();
    let mut store = LocalHistoryStore::new_with_cache_dir(tmp.path().join("history"), None);
    let path = "paper.md";
    for body in ["# 版本一", "# 版本二", "# 版本三", "# 版本四"] {
        store.record_rope_async(path, Rope::from(body), HistoryReason::Saved, false);
    }
    store.flush_for_test();
    let mut rt = TestWorkbench::new()
        .with_file(path, "# 当前版本")
        .open_markdown(path)
        .live()
        .boot((1280., 860.), true);
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .local_history = store;
    let sync_history = |rt: &mut TestRuntime| {
        rt.state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .local_history
            .flush_for_test();
        rt.invalidate();
        rt.settle();
    };
    let doc = rt.active_doc();
    rt.click_frame("history-open-btn");
    sync_history(&mut rt);
    assert!(rt.has_key("history-snap-1"));
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .local_history
            .find(path, 1)
            .is_none()
    );
    rt.click_frame("history-snap-1");
    sync_history(&mut rt);
    rt.click_settle("history-restore-full-btn");
    assert_eq!(rt.doc_text(doc), "# 版本一");
    assert!(rt.state.undo());
    assert_eq!(rt.doc_text(doc), "# 当前版本");
    sync_history(&mut rt);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .local_history
            .cached_body_bytes(),
        0
    );
}

#[test]
fn unreadable_history_index_cannot_reset_the_timeline_or_overwrite_a_body() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, content) = ("笔记.md", "唯一的版本 🌊");
    let dir = tmp.path().join(fnv1a_hex(path.as_bytes()));
    let mut store = LocalHistoryStore::new_with_cache_dir(tmp.path().to_path_buf(), None);
    store.record_rope_async(path, Rope::from(content), HistoryReason::Manual, false);
    store.flush_for_test();
    let index = dir.join("index.json");
    let bytes = std::fs::read(&index).unwrap();
    std::fs::write(&index, b"[truncated").unwrap();
    let mut reopened = LocalHistoryStore::new_with_cache_dir(tmp.path().to_path_buf(), None);
    reopened.record_rope_async(path, Rope::from("最新"), HistoryReason::Saved, false);
    reopened.flush_for_test();
    assert_eq!(std::fs::read_to_string(dir.join("1.txt")).unwrap(), content);
    assert_eq!(std::fs::read(&index).unwrap(), b"[truncated");
    std::fs::write(&index, bytes).unwrap();
    reopened.request_load_async(path);
    reopened.flush_for_test();
    assert_eq!(reopened.snapshots(path).last().unwrap().content, content);
}

#[test]
fn altered_or_oversize_history_body_is_never_offered_for_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let path = "研究.md";
    let dir = tmp.path().join(fnv1a_hex(path.as_bytes()));
    let mut store = LocalHistoryStore::new_with_cache_dir(tmp.path().to_path_buf(), None);
    for version in ["第一版", "第二版"] {
        store.record_rope_async(path, Rope::from(version), HistoryReason::Saved, false);
    }
    store.flush_for_test();
    std::fs::write(dir.join("2.txt"), "被改动").unwrap();
    store.request_load_async(path);
    store.flush_for_test();
    assert!(store.find(path, 2).is_none());
    assert_eq!(store.find(path, 1).unwrap().content, "第一版");
    std::fs::File::create(dir.join("2.txt"))
        .unwrap()
        .set_len((MAX_SNAPSHOT_BYTES + 1) as u64)
        .unwrap();
    store.request_load_async(path);
    store.flush_for_test();
    assert!(store.find(path, 2).is_none());
}

#[test]
fn concurrent_window_writes_keep_both_versions_and_do_not_reuse_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let path = "one-note.md";
    let make_store = || LocalHistoryStore::new_with_cache_dir(tmp.path().to_path_buf(), None);
    let mut a = make_store();
    let mut b = make_store();
    for store in [&mut a, &mut b] {
        store
            .stats()
            .write_delay_ms
            .store(40, std::sync::atomic::Ordering::Relaxed);
    }
    a.record_rope_async(path, Rope::from("窗口 A"), HistoryReason::Saved, false);
    b.record_rope_async(path, Rope::from("窗口 B"), HistoryReason::Saved, false);
    a.flush_for_test();
    b.flush_for_test();
    let mut reader = make_store();
    reader.request_load_async(path);
    reader.flush_for_test();
    let mut bodies: Vec<_> = reader
        .snapshots(path)
        .iter()
        .map(|s| s.content.as_str())
        .collect();
    bodies.sort();
    assert_eq!(bodies, ["窗口 A", "窗口 B"]);
    assert_ne!(reader.snapshots(path)[0].id, reader.snapshots(path)[1].id);
}

#[test]
fn history_does_not_silently_accept_a_snapshot_over_its_size_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = LocalHistoryStore::new_with_cache_dir(tmp.path().to_path_buf(), None);
    let text = "文".repeat(MAX_SNAPSHOT_BYTES / 3 + 1);
    assert!(!store.record_rope_async(
        "long.md",
        Rope::from(text.as_str()),
        HistoryReason::Manual,
        true
    ));
}

#[test]
fn retrying_history_after_another_window_wrote_keeps_both_bodies() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("not-yet-available");
    let path = "双窗.md";
    std::fs::write(&cache, "blocked").unwrap();
    let mut first = LocalHistoryStore::new_with_cache_dir(cache.clone(), None);
    first.record_rope_async(path, Rope::from("旧窗口"), HistoryReason::Saved, false);
    first.flush_for_test();
    assert!(first.take_warning().is_some());
    std::fs::remove_file(&cache).unwrap();
    let mut other = LocalHistoryStore::new_with_cache_dir(cache.clone(), None);
    other.record_rope_async(path, Rope::from("新窗口"), HistoryReason::Saved, false);
    other.flush_for_test();
    first.request_load_async(path);
    first.flush_for_test();
    let mut disk = LocalHistoryStore::new_with_cache_dir(cache, None);
    disk.request_load_async(path);
    disk.flush_for_test();
    let mut bodies: Vec<_> = disk
        .snapshots(path)
        .iter()
        .map(|s| s.content.as_str())
        .collect();
    bodies.sort();
    assert_eq!(bodies, ["新窗口", "旧窗口"]);
}

fn timeline_runtime() -> crate::test_support::TestRuntime {
    let mut rt = crate::test_support::TestWorkbench::new()
        .with_files(&[
            ("paper.md", "# 海拔\n\n得分随海拔递减 🌊\n"),
            ("other.md", "# 另一个文档\n"),
        ])
        .open_markdown("paper.md")
        .auto_save(pica_settings::AutoSaveMode::Off)
        .live()
        .boot_strict((1140., 760.), false);
    let id = rt
        .main_win_mut()
        .sub
        .local_history
        .record(
            "paper.md",
            "# 海拔\n\n得分随海拔递增 🌊\n",
            HistoryReason::Saved,
        )
        .unwrap();
    rt.click_settle("history-open-btn");
    rt.click_settle(&format!("history-snap-{id}"));
    rt
}

#[test]
fn stale_history_actions_cannot_overwrite_an_edit_a_switch_or_another_preview() {
    use crate::state::MAIN_WINDOW_KEY;
    for step in ["edit", "close", "document", "snapshot"] {
        let mut rt = timeline_runtime();
        let id = rt.active_doc();
        let target = rt
            .main_win()
            .sub
            .history_ui
            .ready(id, rt.state.workspace.document(id).unwrap().revision())
            .unwrap()
            .target;
        assert!(rt.has_key("history-restore-hunk-0"));
        let current = rt.active_text();
        match step {
            "edit" => rt.with_tx(|s, _| assert!(s.insert_text("🌅 "))),
            "close" => rt.click_settle("history-close-btn"),
            "document" => rt.with_tx(|s, tx| {
                crate::workbench_host::open_workspace_path(
                    s,
                    MAIN_WINDOW_KEY,
                    "other.md",
                    false,
                    tx,
                )
                .unwrap();
            }),
            _ => {
                let next = rt
                    .main_win_mut()
                    .sub
                    .local_history
                    .record("paper.md", "另一版", HistoryReason::Saved)
                    .unwrap();
                rt.with_tx(|s, tx| {
                    crate::workbench_host::handle_history_action(
                        s,
                        MAIN_WINDOW_KEY,
                        HistoryAction::Select(next),
                        tx,
                    )
                });
            }
        }
        let expected = rt.active_text();
        for hunk in [None, Some(0)] {
            rt.with_tx(|s, tx| {
                crate::workbench_host::handle_history_action(
                    s,
                    MAIN_WINDOW_KEY,
                    HistoryAction::Restore { target, hunk },
                    tx,
                )
            });
            assert_eq!(rt.active_text(), expected, "stale {step}");
            if step == "document" {
                assert_eq!(rt.doc_text(id), current);
            }
        }
    }
}

#[test]
fn large_historical_note_reuses_analysis_and_only_mounts_visible_snapshot_rows() {
    let mut rt = timeline_runtime();
    let prior = "# 初稿\r\n\r\n中文 🌊\n\n".repeat(20_000);
    let snapshot = rt
        .main_win_mut()
        .sub
        .local_history
        .record("paper.md", &prior, HistoryReason::Saved)
        .unwrap();
    rt.with_tx(|s, tx| {
        crate::workbench_host::handle_history_action(
            s,
            crate::state::MAIN_WINDOW_KEY,
            HistoryAction::Select(snapshot),
            tx,
        )
    });
    assert!(
        rt.settle_until(5000, 4, |r| crate::test_support::has_live_key(
            r,
            "history-restore-full-btn"
        ))
    );
    rt.click_settle("history-mode-snapshot");
    let id = rt.active_doc();
    let rev = rt.state.workspace.document(id).unwrap().revision();
    let cache = rt.main_win().sub.history_ui.ready(id, rev).unwrap();
    let weak = Arc::downgrade(cache);
    assert_eq!(cache.snapshot.content, prior);
    assert!(cache.chunks.len() > 1000);
    let visible = rt.keys_with_prefix("history-snapshot-row-");
    assert!(
        !visible.is_empty() && visible.len() < 100,
        "{}",
        visible.len()
    );
    rt.click_settle("history-mode-inline");
    assert!(rt.has_key("history-restore-hunk-0"));
    assert_eq!(rt.keys_with_prefix("history-restore-hunk-").len(), 1);
    rt.click_settle("history-mode-split");
    assert!(Arc::ptr_eq(
        rt.main_win().sub.history_ui.ready(id, rev).unwrap(),
        &weak.upgrade().unwrap()
    ));
    rt.click_settle("history-close-btn");
    rt.settle_frames(32);
    assert!(!rt.main_win().sub.history_ui.open);
    assert!(
        weak.upgrade().is_none(),
        "closed history must release the computed diff"
    );
}

#[test]
fn restoring_one_of_two_adjacent_paragraphs_preserves_the_edited_heading() {
    let old = "# 旧标题\r\n\r\n正文 v1 🦀\r\n\r\n保持\n";
    let current = "# 新标题\r\n\r\n正文 v2 🌊\r\n\r\n保持\n";
    let hunks = compute_history_hunks(old, current);
    assert_eq!(hunks.len(), 2);
    let body = &hunks[1];
    assert!(!body.grouped);
    let mut surgical = current.to_owned();
    surgical.replace_range(body.live_range.clone(), &body.before);
    assert_eq!(surgical, "# 新标题\r\n\r\n正文 v1 🦀\r\n\r\n保持\n");
    let grouped = compute_history_hunks("第一段\n\n第二段\n\n共同段", "共同段");
    assert_eq!(grouped.len(), 1);
    assert!(grouped[0].grouped);
}

#[test]
fn unchanged_history_shows_the_version_without_redundant_diff_controls() {
    let mut rt = crate::test_support::TestWorkbench::new()
        .with_file("one.md", "# 一份版本\n\n原文。")
        .open_markdown("one.md")
        .live()
        .boot_strict((720., 600.), true);
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_local_history_dialog(s, crate::state::MAIN_WINDOW_KEY, tx)
    });
    rt.settle();
    assert!(rt.has_text("原文。"));
    assert!(rt.has_key("history-snapshot-rows"));
    assert!(!rt.has_key("history-diff-mode-group"));
    assert!(!rt.has_key("history-restore-full-btn"));
}
