use std::time::{Duration, Instant};

use pica_buffer::{BufferMetadata, TextEdit, Timestamp, Transaction, TransactionOrigin};

use super::*;
use crate::usage_stats::count_text_stats;

fn fixture(source: &str) -> (tempfile::TempDir, WorkspaceSession, DocumentId) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("湖.md"), source).unwrap();
    let mut ws = WorkspaceSession::open_unwatched(root.path(), Default::default()).unwrap();
    let id = ws.open_document(&ws.resolve("湖.md").unwrap()).unwrap();
    (root, ws, id)
}

fn edit(
    ws: &mut WorkspaceSession,
    id: DocumentId,
    range: Range<usize>,
    s: &str,
    origin: TransactionOrigin,
) {
    let tx = Transaction::new(vec![TextEdit::replace(offsets(range), s)]).with_origin(origin);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &tx, None, Timestamp::from_millis(0))
        .unwrap();
}

#[test]
fn index_and_partial_selection_match_full_scans_across_joins_and_repeated_replacements() {
    let mut text = format!(
        "{}中{}{}",
        "w".repeat(11_400),
        "カ타\r\n上海٣x 123👋🏿。\n\n".repeat(1200),
        "q".repeat(5402)
    );
    let (_root, mut ws, id) = fixture(&text);
    let mut index = Index::new(
        Snapshot::of(id, ws.document(id).unwrap()),
        ws.document(id).unwrap().text(),
    );
    let mut seed = 1731usize;
    let mut point = |text: &str| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        text.floor_char_boundary(seed % (text.len() + 1))
    };
    let inserts = ["x", "🔤\r\n", "", " 42", "手記", "\n\n", "œuvre", "\r", " "];
    for i in 0..96 {
        let begin = match i {
            0 | 94 | 95 => 0,
            1 => text.len(),
            2 | 3 => index.pieces[1].end,
            _ => point(&text),
        };
        let end = match i {
            94 => text.len(),
            _ => text.floor_char_boundary((begin + (i * 17 % 29)).min(text.len())),
        };
        let s = if i == 94 {
            ""
        } else {
            inserts[i % inserts.len()]
        };
        edit(&mut ws, id, begin..end, s, TransactionOrigin::User);
        text.replace_range(begin..end, s);
        let doc = ws.document(id).unwrap();
        if let Some(hull) = doc.syntax().changed_bytes_since(index.key.syntax) {
            index.update(Snapshot::of(id, doc), doc.text(), hull);
        } else {
            // Reparsing after an empty document is a full assembly.
            assert_eq!(i, 95);
            index = Index::new(Snapshot::of(id, doc), doc.text());
        }
        assert_eq!(index.total, count_text_stats(&text), "step {i}");
        assert_eq!(index.start_of(index.pieces.len()), text.len());
        assert!(index.pieces.len() <= 1 + text.len() * 2 / PIECE_BYTES);
        for _ in 0..4 {
            let (a, b) = (point(&text), point(&text));
            let range = a.min(b)..a.max(b);
            assert_eq!(
                index.selected_words(doc.text(), offsets(range.clone())),
                count_text_stats(&text[range]).words,
                "step {i}"
            );
        }
    }
}

#[test]
fn typing_during_a_cold_scan_is_reconciled_and_old_tab_results_are_never_shown() {
    let text = "一二 three 四, 5\n\n".repeat(8500);
    let (root, mut ws, id) = fixture(&text);
    std::fs::write(root.path().join("b.md"), "a b c").unwrap();
    let b = ws.open_document(&ws.resolve("b.md").unwrap()).unwrap();
    let mut cache = DocWordStatsCache::default();
    let mut tracker = AppUsageTracker::load(true);
    assert!(!cache.poll(&ws, Some(id), &mut tracker));
    assert_eq!(cache.pending, Some(id));
    for letter in ["甲", "乙", "丙"] {
        edit(&mut ws, id, 0..0, letter, TransactionOrigin::User);
    }
    assert!(cache.poll(&ws, Some(b), &mut tracker));
    assert_eq!(cache.peek(b, ws.document(b).unwrap()).unwrap().words, 3);
    assert_eq!(cache.peek(id, ws.document(id).unwrap()), None);
    let deadline = Instant::now() + Duration::from_secs(10);
    let doc = ws.document(id).unwrap();
    while cache.peek(id, doc).is_none() {
        cache.poll(&ws, Some(id), &mut tracker);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let wc = cache.status(id, doc, offsets(0..doc.text().len())).unwrap();
    assert_eq!(wc.total.words, 8500 * 5 + 3);
    assert_eq!(wc.selected_words, Some(wc.total.words));
    assert_eq!(
        cache.status(id, doc, offsets(0..0)).unwrap().selected_words,
        None
    );
    assert!(!cache.poll(&ws, Some(b), &mut tracker));
    assert!(!cache.poll(&ws, Some(id), &mut tracker));
    // No timer or further input is needed to see the last character.
    edit(&mut ws, id, 0..0, "字", TransactionOrigin::User);
    assert!(cache.poll(&ws, Some(id), &mut tracker));
    assert_eq!(
        cache.peek(id, ws.document(id).unwrap()).unwrap().words,
        8500 * 5 + 4
    );
    assert_eq!(
        tracker
            .snapshot(None, false, false, false, false, None, false, None, None)
            .lifetime_words_processed,
        4
    );
    cache.remove_doc(id);
    assert!(cache.peek(id, ws.document(id).unwrap()).is_none());
    assert!(cache.peek(b, ws.document(b).unwrap()).is_some());
}

#[test]
fn growth_is_shared_across_windows_and_excludes_reloads_agent_changes_undo_and_redo() {
    let (_root, mut ws, id) = fixture("字");
    let mut tracker = AppUsageTracker::load(true);
    let mut caches = [DocWordStatsCache::default(), DocWordStatsCache::default()];
    let mut check = |ws: &WorkspaceSession, n| {
        for c in &mut caches {
            assert!(c.poll(ws, Some(id), &mut tracker));
            let doc = ws.document(id).unwrap();
            assert_eq!(
                c.peek(id, doc),
                Some(count_text_stats(&doc.text().to_string()))
            );
        }
        assert_eq!(
            tracker
                .snapshot(None, false, false, false, false, None, false, None, None)
                .lifetime_words_processed,
            n
        );
    };
    check(&ws, 0);
    edit(&mut ws, id, 0..0, "三", TransactionOrigin::User);
    ws.document_mut(id).unwrap().mark_saved();
    check(&ws, 1);
    ws.document_mut(id)
        .unwrap()
        .replace_from_disk(Rope::from("外部修改了这一页\n"), BufferMetadata::default())
        .unwrap();
    check(&ws, 1);
    edit(
        &mut ws,
        id,
        0..0,
        "自动增加",
        TransactionOrigin::Agent {
            client: "test".into(),
        },
    );
    check(&ws, 1);
    ws.document_mut(id).unwrap().undo(None).unwrap().unwrap();
    check(&ws, 1);
    ws.document_mut(id).unwrap().redo(None).unwrap().unwrap();
    check(&ws, 1);
    edit(&mut ws, id, 0..0, "我写", TransactionOrigin::User);
    check(&ws, 3);
}

#[test]
fn evicts_inactive_indexes_and_discards_a_closed_documents_pending_scan() {
    let (root, mut ws, id) = fixture("字");
    let mut cache = DocWordStatsCache::default();
    let mut tracker = AppUsageTracker::load(true);
    for i in 0..MAX_DOCUMENTS + 2 {
        let file = format!("{i}.md");
        std::fs::write(root.path().join(&file), "中文 textarea").unwrap();
        let note = ws.open_document(&ws.resolve(&file).unwrap()).unwrap();
        assert!(cache.poll(&ws, Some(note), &mut tracker));
    }
    assert_eq!(cache.entries.len(), MAX_DOCUMENTS);
    edit(
        &mut ws,
        id,
        0..0,
        &"汉字和 also\n\n".repeat(8200),
        TransactionOrigin::User,
    );
    assert!(!cache.poll(&ws, Some(id), &mut tracker));
    assert!(cache.worker.is_running());
    cache.remove_doc(id);
    assert!(!cache.worker.is_running());
    assert_eq!(cache.pending, None);
    assert!(!cache.poll(&ws, None, &mut tracker));
    assert!(cache.peek(id, ws.document(id).unwrap()).is_none());
}
