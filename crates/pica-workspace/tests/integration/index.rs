//! Whole-workspace metadata and link indexing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_editor::FindOptions;
use pica_workspace::{LinkStatus, SearchQuery, WorkspaceConfig, WorkspacePath, WorkspaceSession};

fn workspace(root: &Path) -> WorkspaceSession {
    WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap()
}

fn resolve(workspace: &WorkspaceSession, path: &str) -> WorkspacePath {
    workspace.resolve(path).unwrap()
}

#[test]
fn indexes_outlines_metadata_backlinks_and_broken_links() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("docs")).unwrap();
    std::fs::write(
        root.path().join("docs/source.md"),
        concat!(
            "---\n",
            "title: 示例\n",
            "tags: [rust, 编辑器]\n",
            "aliases: [首页]\n",
            "custom: { pinned: true }\n",
            "---\n",
            "# 标题 🙂\n",
            "[target 🚀](<目标 文档.md?mode=full#章节>)\n",
            "![missing](missing.png)\n",
            "[outside](../../outside.md)\n",
            "[external](https://example.com) [anchor](#标题)\n",
            "[ref][home]\n\n[home]: ../index.md \"title\"\n",
        ),
    )
    .unwrap();
    std::fs::write(root.path().join("docs/目标 文档.md"), "# Disk\n").unwrap();
    std::fs::write(root.path().join("index.md"), "# Home\n").unwrap();

    let mut workspace = workspace(root.path());
    let target = resolve(&workspace, "docs/目标 文档.md");
    let id = workspace.open_document(&target).unwrap();
    let document = workspace.document(id).unwrap();
    let edit = TextEdit::replace(
        BufferOffset::ZERO..BufferOffset::new(document.text().len()),
        "# 内存 🙂\n",
    );
    let revision = document.revision();
    workspace
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![edit]),
            Some(revision),
            Timestamp::default(),
        )
        .unwrap();

    let index = workspace.snapshot().index();
    assert_eq!(index.len(), 3);
    assert!(index.skipped.is_empty());
    let source = index
        .document(&resolve(&workspace, "docs/source.md"))
        .unwrap();
    assert_eq!(source.outline()[0].title, "标题 🙂");
    let metadata = source.frontmatter().unwrap();
    assert_eq!(metadata["title"], "示例");
    assert_eq!(metadata["tags"][1], "编辑器");
    assert_eq!(metadata["aliases"][0], "首页");
    assert_eq!(metadata["custom"]["pinned"], true);
    assert_eq!(source.revision(), None);

    let memory = index.document(&target).unwrap();
    assert_eq!(memory.outline()[0].title, "内存 🙂");
    assert_eq!(
        memory.revision(),
        workspace.document(id).map(|d| d.revision())
    );

    let backlinks = index.backlinks(&target);
    assert_eq!(backlinks.len(), 1);
    assert_eq!(backlinks[0].source.as_str(), "docs/source.md");
    assert_eq!(backlinks[0].status, LinkStatus::Valid);
    assert_eq!(backlinks[0].suffix, "?mode=full#章节");
    assert_eq!(backlinks[0].raw, "目标 文档.md?mode=full#章节");
    assert_eq!(index.backlinks(&resolve(&workspace, "index.md")).len(), 1);

    let broken: Vec<_> = index.broken_links().collect();
    assert_eq!(broken.len(), 2, "{broken:?}");
    assert!(broken.iter().any(|link| link.status == LinkStatus::Missing));
    assert!(broken.iter().any(|link| link.status == LinkStatus::Invalid));
    assert_eq!(source.links().len(), 4);
}

#[test]
fn indexes_toml_and_rejects_open_or_malformed_frontmatter() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("toml.md"),
        "+++\ntitle = \"TOML\"\ntags = [\"a\", \"b\"]\n+++\n# Body\n",
    )
    .unwrap();
    std::fs::write(root.path().join("open.md"), "---\ntitle: no\n# Body\n").unwrap();
    std::fs::write(root.path().join("bad.md"), "---\n- not-a-map\n---\n").unwrap();
    let workspace = workspace(root.path());
    let index = workspace.workspace_index();
    let metadata = index
        .document(&resolve(&workspace, "toml.md"))
        .unwrap()
        .frontmatter()
        .unwrap();
    assert_eq!(metadata["title"], "TOML");
    assert_eq!(metadata["tags"][0], "a");
    assert!(
        index
            .document(&resolve(&workspace, "open.md"))
            .unwrap()
            .frontmatter()
            .is_none()
    );
    assert!(
        index
            .document(&resolve(&workspace, "bad.md"))
            .unwrap()
            .frontmatter()
            .is_none()
    );
}

#[test]
fn background_snapshot_search_uses_the_same_memory_and_matcher() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.md"), "disk 词\n").unwrap();
    std::fs::write(root.path().join("b.md"), "磁盘 词\nsecond 词\n").unwrap();
    let mut workspace = workspace(root.path());
    let id = workspace
        .open_document(&resolve(&workspace, "a.md"))
        .unwrap();
    let revision = workspace.document(id).unwrap().revision();
    workspace
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::replace(
                BufferOffset::ZERO..BufferOffset::new(4),
                "内存",
            )]),
            Some(revision),
            Timestamp::default(),
        )
        .unwrap();
    let snapshot = workspace.snapshot();
    let results = snapshot
        .search(&SearchQuery {
            pattern: "词".into(),
            options: FindOptions::default(),
            limit: 10,
        })
        .unwrap();
    assert_eq!(results.hits.len(), 3);
    assert_eq!(
        results.open_revisions.get(&id).copied(),
        workspace.document(id).map(|document| document.revision())
    );
    assert_eq!(results.hits[0].preview, "内存 词");
    assert!(!results.truncated);
    assert!(results.skipped.is_empty());
}

fn summary(index: &pica_workspace::WorkspaceIndex) -> String {
    let documents: Vec<_> = index.documents().collect();
    format!("{documents:?} {:?}", index.skipped)
}

fn changes(workspace: &WorkspaceSession, paths: &[&str]) -> pica_workspace::FileChanges {
    pica_workspace::FileChanges::Paths(paths.iter().map(|path| resolve(workspace, path)).collect())
}

#[test]
fn per_path_updates_equal_a_fresh_build_across_create_edit_delete_and_link_targets() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("笔记 🙂")).unwrap();
    std::fs::write(root.path().join("a.md"), "# A\n[b](笔记%20🙂/b.md)\n").unwrap();
    std::fs::write(root.path().join("笔记 🙂/b.md"), "# B\n").unwrap();
    let workspace = workspace(root.path());
    let mut index = workspace.workspace_index();
    let b = resolve(&workspace, "笔记 🙂/b.md");
    assert!(index.broken_links().next().is_none());

    // Delete the link target: only that path is reported, the link breaks.
    std::fs::remove_file(root.path().join("笔记 🙂/b.md")).unwrap();
    index.apply_changes(
        &workspace.snapshot(),
        &changes(&workspace, &["笔记 🙂/b.md"]),
    );
    assert!(index.document(&b).is_none());
    assert_eq!(index.broken_links().count(), 1);
    assert_eq!(summary(&index), summary(&workspace.workspace_index()));

    // Recreate it with new content and edit another file in one batch.
    std::fs::write(root.path().join("笔记 🙂/b.md"), "# B2\r\n## 二\r\n").unwrap();
    std::fs::write(root.path().join("c.md"), "---\ntitle: C\n---\n# C\n").unwrap();
    index.apply_changes(
        &workspace.snapshot(),
        &changes(&workspace, &["笔记 🙂/b.md", "c.md"]),
    );
    assert_eq!(index.document(&b).unwrap().outline().len(), 2);
    assert!(index.broken_links().next().is_none());
    assert_eq!(summary(&index), summary(&workspace.workspace_index()));

    // A non-Markdown or unreadable file never enters the index.
    std::fs::write(root.path().join("notes.txt"), "x").unwrap();
    std::fs::write(root.path().join("bad.md"), [0xff, 0xfe, 0x00]).unwrap();
    index.apply_changes(
        &workspace.snapshot(),
        &changes(&workspace, &["notes.txt", "bad.md"]),
    );
    assert_eq!(summary(&index), summary(&workspace.workspace_index()));
}

#[test]
fn a_vanished_or_moved_in_directory_and_a_rescan_match_a_fresh_build() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("dir")).unwrap();
    std::fs::write(root.path().join("dir/x.md"), "# X\n").unwrap();
    std::fs::write(root.path().join("a.md"), "[x](dir/x.md)\n").unwrap();
    let workspace = workspace(root.path());
    let mut index = workspace.workspace_index();

    std::fs::remove_dir_all(root.path().join("dir")).unwrap();
    index.apply_changes(&workspace.snapshot(), &changes(&workspace, &["dir"]));
    assert_eq!(index.len(), 1);
    assert_eq!(index.broken_links().count(), 1);
    assert_eq!(summary(&index), summary(&workspace.workspace_index()));

    std::fs::create_dir_all(root.path().join("moved")).unwrap();
    std::fs::write(root.path().join("moved/y.md"), "# Y\n").unwrap();
    index.apply_changes(&workspace.snapshot(), &changes(&workspace, &["moved"]));
    assert_eq!(index.len(), 2);

    std::fs::write(root.path().join("z.md"), "# Z\n").unwrap();
    index.apply_changes(&workspace.snapshot(), &pica_workspace::FileChanges::Rescan);
    assert_eq!(index.len(), 3);
    assert_eq!(summary(&index), summary(&workspace.workspace_index()));
}
