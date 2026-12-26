#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use pica_buffer::{BufferOffset, Rope, TextEdit, Timestamp, Transaction};
use pica_markdown::DialectFlags;

use super::{CATALOG_FILE_NAME, FileStamp, WorkspaceCatalog};
use crate::inbox::extract_markdown_summary;
use crate::index::LinkStatus;
use crate::session::{WorkspaceConfig, WorkspaceSession};
use crate::text_stats::{count_rope_stats, count_text_stats};

fn catalog_file(root: &Path) -> std::path::PathBuf {
    root.join(crate::WORKSPACE_CACHE_DIR)
        .join(CATALOG_FILE_NAME)
}

#[test]
fn persists_and_reloads_index_from_disk_and_updates_link_status_live() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("source.md"),
        "---\ntitle: Front Title\ntags: [cache, rust]\n---\n# H1 Title\n## Section A\n[t](target.md#h)\n[m](missing.png)\n",
    )
    .unwrap();
    fs::write(root.path().join("target.md"), "# Target\n").unwrap();

    let ws = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    let first = ws.workspace_index();
    assert_eq!(first.len(), 2);
    assert!(catalog_file(root.path()).is_file());
    assert_eq!(
        fs::read_to_string(
            root.path()
                .join(crate::WORKSPACE_CACHE_DIR)
                .join(".gitignore")
        )
        .unwrap(),
        "*\n"
    );

    // Force cold reload purely from `.pica-cache/catalog-v1.json`.
    WorkspaceCatalog::clear_memory_cache_for_tests(root.path());
    let second = ws.workspace_index();
    let src = ws.resolve("source.md").unwrap();
    let tgt = ws.resolve("target.md").unwrap();
    assert_eq!(
        first.document(&src).unwrap().outline(),
        second.document(&src).unwrap().outline()
    );
    assert_eq!(
        first.document(&src).unwrap().frontmatter(),
        second.document(&src).unwrap().frontmatter()
    );
    assert_eq!(
        first.document(&src).unwrap().links(),
        second.document(&src).unwrap().links()
    );
    assert_eq!(second.backlinks(&tgt).len(), 1);
    assert_eq!(second.broken_links().count(), 1);

    // Verify MarkdownSummary derived from cached index matches prefix extraction.
    let meta = fs::metadata(root.path().join("source.md")).unwrap();
    let stamp = FileStamp::from_metadata(&meta).unwrap();
    let catalog = WorkspaceCatalog::open(root.path());
    let cached_summary = catalog
        .get_markdown_summary("source.md", stamp, 12)
        .unwrap();
    let direct_summary = extract_markdown_summary(
        &fs::read_to_string(root.path().join("source.md")).unwrap(),
        12,
        0,
    );
    assert_eq!(cached_summary, direct_summary);

    // Deleting a target updates LinkStatus even when citing source.md is untouched.
    fs::remove_file(root.path().join("target.md")).unwrap();
    let third = ws.workspace_index();
    let target_link = third
        .document(&src)
        .unwrap()
        .links()
        .iter()
        .find(|l| l.destination == "target.md#h")
        .unwrap();
    assert_eq!(target_link.status, LinkStatus::Missing);
}

#[test]
fn open_document_never_leaks_to_catalog_and_dialect_change_invalidates() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("note.md"), "# Disk Heading\n").unwrap();

    let mut ws = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    let path = ws.resolve("note.md").unwrap();
    let id = ws.open_document(&path).unwrap();
    let rev = ws.document(id).unwrap().revision();
    let len = ws.document(id).unwrap().text().len();
    ws.document_mut(id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::replace(
                BufferOffset::ZERO..BufferOffset::new(len),
                "# Unsaved Memory Heading\n",
            )]),
            Some(rev),
            Timestamp::default(),
        )
        .unwrap();

    let idx = ws.workspace_index();
    assert_eq!(
        idx.document(&path).unwrap().outline()[0].title,
        "Unsaved Memory Heading"
    );
    // Open doc must not overwrite disk cache with unsaved text.
    if let Ok(raw) = fs::read_to_string(catalog_file(root.path())) {
        assert!(!raw.contains("Unsaved Memory Heading"));
    }

    // Close and verify disk entry is indexed, then dialect mismatch misses cleanly.
    ws.close_document(id).unwrap();
    let closed_idx = ws.workspace_index();
    assert_eq!(
        closed_idx.document(&path).unwrap().outline()[0].title,
        "Disk Heading"
    );
    let meta = fs::metadata(root.path().join("note.md")).unwrap();
    let stamp = FileStamp::from_metadata(&meta).unwrap();
    let catalog = WorkspaceCatalog::open(root.path());
    assert!(
        catalog
            .get_index("note.md", stamp, DialectFlags::pica())
            .is_some()
    );
    assert!(
        catalog
            .get_index("note.md", stamp, DialectFlags::commonmark())
            .is_none()
    );
}

#[test]
fn corrupt_or_wrong_version_catalog_recovers_gracefully() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("a.md"), "# Recovered\n").unwrap();
    let cache_dir = root.path().join(crate::WORKSPACE_CACHE_DIR);
    fs::create_dir_all(&cache_dir).unwrap();
    fs::write(catalog_file(root.path()), b"{not valid json").unwrap();

    let ws = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    let idx = ws.workspace_index();
    assert_eq!(idx.len(), 1);
    assert_eq!(
        idx.document(&ws.resolve("a.md").unwrap())
            .unwrap()
            .outline()[0]
            .title,
        "Recovered"
    );

    // Wrong version also recovers cleanly.
    WorkspaceCatalog::clear_memory_cache_for_tests(root.path());
    fs::write(
        catalog_file(root.path()),
        br#"{"version":999,"entries":{}}"#,
    )
    .unwrap();
    let idx2 = ws.workspace_index();
    assert_eq!(idx2.len(), 1);
}

#[test]
fn upsert_text_stats_preserves_matching_index_and_invalidates_on_stamp_change() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("doc.md"), "# Hello 你好\n").unwrap();
    let ws = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    let _ = ws.workspace_index();

    let meta = fs::metadata(root.path().join("doc.md")).unwrap();
    let stamp = FileStamp::from_metadata(&meta).unwrap();
    let catalog = WorkspaceCatalog::open(root.path());
    let stats = count_text_stats("# Hello 你好\n");
    catalog.upsert_text_stats(vec![("doc.md".to_owned(), stamp, stats)]);
    assert!(
        catalog
            .get_index("doc.md", stamp, DialectFlags::pica())
            .is_some()
    );
    assert_eq!(catalog.get_text_stats("doc.md", stamp), Some(stats));

    let changed = FileStamp {
        len: stamp.len + 1,
        ..stamp
    };
    catalog.upsert_text_stats(vec![("doc.md".to_owned(), changed, stats)]);
    assert!(
        catalog
            .get_index("doc.md", changed, DialectFlags::pica())
            .is_none()
    );
    assert_eq!(catalog.get_text_stats("doc.md", changed), Some(stats));
}

#[test]
fn text_stats_matches_between_str_and_rope() {
    for sample in [
        "",
        "你好世界 Pica 2026\n第二行 hello-world",
        "trailing newline\n",
        "mixed🙂汉字ABC\n\nlast",
    ] {
        let rope = Rope::from(sample);
        assert_eq!(count_rope_stats(&rope), count_text_stats(sample));
    }
}
