//! Cross-file search.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::{path, workspace, write};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_editor::FindOptions;
use pica_workspace::{SearchCancel, SearchQuery, WorkspaceError};

fn query(pattern: &str, options: FindOptions) -> SearchQuery {
    SearchQuery {
        pattern: pattern.to_owned(),
        options,
        limit: 100,
    }
}

const CJK: &str = "# 标题 🙂\r\n正文 needle 在这里 🎉 needle\r\nlast line\r\n";

#[test]
fn plain_hits_have_correct_range_line_and_preview() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", CJK);
    write(ws.root(), "b.md", "nothing here\n");
    let results = ws.search(&query("needle", FindOptions::default())).unwrap();
    assert!(!results.truncated && results.skipped.is_empty());
    assert_eq!(results.hits.len(), 2);
    let first = &results.hits[0];
    let start = CJK.find("needle").unwrap();
    assert_eq!(first.path.as_str(), "a.md");
    assert_eq!(
        first.range,
        BufferOffset::new(start)..BufferOffset::new(start + 6)
    );
    assert_eq!(first.line, 1);
    assert_eq!(first.preview, "正文 needle 在这里 🎉 needle");
    let second_start = CJK.rfind("needle").unwrap();
    assert_eq!(second_start, results.hits[1].range.start.get());
    assert_eq!(results.hits[1].line, 1);
}

#[test]
fn case_insensitive_and_regex_queries() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", "Hello 世界\r\nhello again\r\n");
    let sensitive = ws
        .search(&query(
            "hello",
            FindOptions {
                case_sensitive: true,
                ..FindOptions::default()
            },
        ))
        .unwrap();
    assert_eq!(sensitive.hits.len(), 1);
    assert_eq!(sensitive.hits[0].line, 1);
    let insensitive = ws.search(&query("hello", FindOptions::default())).unwrap();
    assert_eq!(insensitive.hits.len(), 2);
    let regex = ws
        .search(&query(
            r"h\w+ \p{Han}+",
            FindOptions {
                regex: true,
                ..FindOptions::default()
            },
        ))
        .unwrap();
    assert_eq!(regex.hits.len(), 1);
    assert_eq!(
        regex.hits[0].range,
        BufferOffset::ZERO..BufferOffset::new("Hello 世界".len())
    );
    assert_eq!(regex.hits[0].preview, "Hello 世界");
}

#[test]
fn invalid_regex_is_a_search_error() {
    let (_dir, ws) = workspace();
    let result = ws.search(&query(
        "(",
        FindOptions {
            regex: true,
            ..FindOptions::default()
        },
    ));
    assert!(matches!(result, Err(WorkspaceError::Search(_))));
}

#[test]
fn open_document_is_searched_from_memory() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "stale-on-disk\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    let transaction = Transaction::new(vec![TextEdit::insert(
        BufferOffset::ZERO,
        "fresh-in-memory 🙂\n",
    )]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
    let fresh = ws
        .search(&query("fresh-in-memory", FindOptions::default()))
        .unwrap();
    assert_eq!(fresh.hits.len(), 1);
    assert_eq!(fresh.hits[0].line, 0);
    let stale = ws
        .search(&query("stale-on-disk", FindOptions::default()))
        .unwrap();
    assert_eq!(stale.hits.len(), 1);
    assert_eq!(stale.hits[0].line, 1);
    // Rewrite the file on disk behind the open document's back.
    write(ws.root(), "a.md", "disk-only\n");
    assert!(
        ws.search(&query("disk-only", FindOptions::default()))
            .unwrap()
            .hits
            .is_empty()
    );
}

#[test]
fn limit_truncates() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", "x x x\n");
    write(ws.root(), "b.md", "x\n");
    let mut q = query("x", FindOptions::default());
    q.limit = 3;
    let results = ws.search(&q).unwrap();
    assert_eq!(results.hits.len(), 3);
    assert!(results.truncated);
    q.limit = 4;
    let exact = ws.search(&q).unwrap();
    assert_eq!(exact.hits.len(), 4);
    assert!(!exact.truncated);
    q.limit = 0;
    let none = ws.search(&q).unwrap();
    assert!(none.hits.is_empty() && none.truncated);
}

#[test]
fn limit_truncates_parallel() {
    let (_dir, ws) = workspace();
    for i in 0..10 {
        write(ws.root(), &format!("f{i:02}.md"), "x\n");
    }
    let mut q = query("x", FindOptions::default());
    q.limit = 3;
    let results = ws.search(&q).unwrap();
    assert_eq!(results.hits.len(), 3);
    assert!(results.truncated);
    q.limit = 10;
    let exact = ws.search(&q).unwrap();
    assert_eq!(exact.hits.len(), 10);
    assert!(!exact.truncated);
    q.limit = 0;
    let none = ws.search(&q).unwrap();
    assert!(none.hits.is_empty() && none.truncated);
}

#[test]
fn invalid_utf8_files_are_skipped_not_fatal() {
    let (_dir, ws) = workspace();
    write(ws.root(), "bad.md", [b'x', 0xff, 0xfe]);
    write(ws.root(), "good.md", "x\n");
    let results = ws.search(&query("x", FindOptions::default())).unwrap();
    assert_eq!(results.hits.len(), 1);
    assert_eq!(results.skipped.len(), 1);
    assert_eq!(results.skipped[0].as_str(), "bad.md");
}

#[test]
fn long_lines_are_previewed_around_the_match_on_char_boundaries() {
    let (_dir, ws) = workspace();
    let line = format!("{}needle{}", "界".repeat(300), "🙂".repeat(300));
    write(ws.root(), "a.md", format!("{line}\n"));
    let results = ws.search(&query("needle", FindOptions::default())).unwrap();
    let preview = &results.hits[0].preview;
    assert_eq!(preview.chars().count(), 200);
    assert!(preview.contains("needle"));
    assert!(line.contains(preview.as_str()));
    // A match near the start keeps the start of the line.
    let near_start = format!("ab needle {}\n", "x".repeat(500));
    write(ws.root(), "b.md", near_start);
    let results = ws
        .search(&query("ab needle", FindOptions::default()))
        .unwrap();
    assert!(results.hits[0].preview.starts_with("ab needle"));
}

#[test]
fn a_cancelled_scan_stops_before_reading_more_files() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", "needle\n");
    write(ws.root(), "b.md", "needle\n");
    let cancel = SearchCancel::new();
    cancel.cancel();
    let results = ws
        .snapshot()
        .search_cancellable(&query("needle", FindOptions::default()), &cancel)
        .unwrap();
    assert!(results.cancelled);
    assert!(results.hits.is_empty());

    let live = ws
        .snapshot()
        .search_cancellable(
            &query("needle", FindOptions::default()),
            &SearchCancel::new(),
        )
        .unwrap();
    assert!(!live.cancelled);
    assert_eq!(live.hits.len(), 2);
}

#[test]
fn hits_carry_preview_relative_match_spans() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", CJK);
    let hit = &ws
        .search(&query("needle", FindOptions::default()))
        .unwrap()
        .hits[0];
    assert_eq!(hit.preview_start, 0);
    assert!(!hit.preview_cut_end);
    assert_eq!(&hit.preview[hit.preview_match.clone()], "needle");
    assert_eq!(hit.revision, None);
}

#[test]
fn long_row_spans_stay_on_the_match_and_report_the_cut() {
    let (_dir, ws) = workspace();
    let line = format!("{}needle{}", "界".repeat(300), "🙂".repeat(300));
    write(ws.root(), "a.md", format!("{line}\n"));
    let hit = &ws
        .search(&query("needle", FindOptions::default()))
        .unwrap()
        .hits[0];
    assert!(hit.preview_start > 0 && hit.preview_cut_end);
    assert_eq!(&hit.preview[hit.preview_match.clone()], "needle");
    assert_eq!(&line[hit.preview_start..][..hit.preview.len()], hit.preview);
}

#[test]
fn open_document_hits_name_their_snapshot_revision() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "needle\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    let revision = ws.document(id).unwrap().revision();
    let results = ws.search(&query("needle", FindOptions::default())).unwrap();
    assert_eq!(results.hits[0].revision, Some(revision));
    assert_eq!(results.open_revisions.get(&id), Some(&revision));
}

#[test]
fn cancelling_during_file_progress_never_reads_later_files() {
    use pica_workspace::ScanProgress;

    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", "needle\n");
    write(ws.root(), "b.md", "needle\n");
    let cancel = SearchCancel::new();
    let results = ws
        .snapshot()
        .search_with_progress(&query("needle", FindOptions::default()), &cancel, |stage| {
            if matches!(stage, ScanProgress::Files { done: 1, total: 2 }) {
                cancel.cancel();
            }
        })
        .unwrap();
    assert!(results.cancelled);
    assert_eq!(results.hits.len(), 1);
    assert_eq!(results.hits[0].path.as_str(), "a.md");
}

#[test]
fn long_previews_are_identical_on_disk_and_in_the_editor_at_both_ends() {
    let (_dir, mut ws) = workspace();
    let line = format!(
        "needle{}needle{}needle",
        "题🙂a".repeat(1400),
        "𝄞α字".repeat(920)
    );
    let text = format!("\u{feff}# 说明\r\n{line}\r\n");
    write(ws.root(), "notes.md", &text);
    let query = query("needle", FindOptions::default());
    let disk = ws.search(&query).unwrap();
    assert_eq!(disk.hits.len(), 3);
    let id = ws.open_document(&path(&ws, "notes.md")).unwrap();
    let open = ws.search(&query).unwrap();
    let revision = ws.document(id).unwrap().revision();
    let chars: Vec<char> = line.chars().collect();
    for (index, (a, b)) in disk.hits.iter().zip(&open.hits).enumerate() {
        assert_eq!(b.revision, Some(revision));
        let mut expected = a.clone();
        expected.revision = Some(revision);
        assert_eq!(&expected, b);
        assert_eq!(a.line, 1);
        assert_eq!(
            a.range.start.get(),
            "# 说明\r\n".len() + line.match_indices("needle").nth(index).unwrap().0
        );
        let first = [0, 6 + 4200 - 40, chars.len() - 200][index];
        assert_eq!(
            a.preview,
            chars[first..first + 200].iter().collect::<String>()
        );
        assert_eq!(&a.preview[a.preview_match.clone()], "needle");
        assert_eq!(a.preview_cut_end, index != 2);
    }
}

#[test]
fn invalid_utf8_after_a_match_never_publishes_a_partial_file() {
    let (_dir, ws) = workspace();
    std::fs::write(ws.root().join("bad.md"), b"\xef\xbb\xbfmatch\n\xff").unwrap();
    let result = ws.search(&query("match", FindOptions::default())).unwrap();
    assert!(result.hits.is_empty());
    assert_eq!(result.skipped.len(), 1);
}

#[test]
fn preview_clips_a_match_larger_than_the_window_at_a_character_boundary() {
    let (_dir, ws) = workspace();
    let needle = "😀".repeat(240);
    write(ws.root(), "wide.md", format!("前{needle}后"));
    let result = ws.search(&query(&needle, FindOptions::default())).unwrap();
    let hit = &result.hits[0];
    assert_eq!(&hit.preview[hit.preview_match.clone()], "😀".repeat(199));
    assert_eq!(hit.range.end.get(), "前".len() + needle.len());
}
