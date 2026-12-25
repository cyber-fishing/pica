//! Exact reference edits for file and directory renames.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession};

fn workspace(root: &Path) -> WorkspaceSession {
    WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap()
}

fn resolve(workspace: &WorkspaceSession, path: &str) -> WorkspacePath {
    workspace.resolve(path).unwrap()
}

#[test]
fn file_rename_updates_only_destinations_and_preserves_bytes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("docs")).unwrap();
    std::fs::create_dir_all(root.path().join("other")).unwrap();
    std::fs::write(
        root.path().join("docs/old name.md"),
        "[self](old%20name.md)\r\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("docs/source.md"),
        "\u{feff}before\r\n\r\n[x](<old%20name.md#部分>) [entity](old%20name.md&#35;frag?x=1) \"not-a-title\"\r\n`[code](old%20name.md)`\r\n\r\n[r]: old%20name.md \"old name.md title\"\r\n".as_bytes(),
    )
    .unwrap();
    std::fs::write(
        root.path().join("other/source.md"),
        "prefix [up](../docs/old%20name.md?mode=1#x) suffix\n",
    )
    .unwrap();

    let mut workspace = workspace(root.path());
    let target = resolve(&workspace, "docs/old name.md");
    let target_id = workspace.open_document(&target).unwrap();
    let other = resolve(&workspace, "other/source.md");
    let other_id = workspace.open_document(&other).unwrap();
    let old_revision = workspace.document(other_id).unwrap().revision();
    let to = resolve(&workspace, "docs/新 名🙂.md");
    let plan = workspace.plan_rename_references(&target, &to).unwrap();
    assert_eq!(plan.updates().len(), 3, "{:?}", plan.updates());
    assert_eq!(plan.updates()[0].edits.len(), 1);

    let mut changed = workspace.apply_rename_references(plan).unwrap();
    changed.sort();
    assert_eq!(changed.len(), 2);
    assert!(changed.contains(&other_id));
    assert!(changed.contains(&target_id));
    assert_eq!(
        workspace.document_path(target_id).unwrap().as_str(),
        "docs/新 名🙂.md"
    );
    assert_eq!(
        workspace.document(target_id).unwrap().text().to_string(),
        "[self](新%20名🙂.md)\r\n"
    );
    assert_eq!(
        workspace.document(other_id).unwrap().text().to_string(),
        "prefix [up](../docs/新%20名🙂.md?mode=1#x) suffix\n"
    );
    assert!(workspace.document(other_id).unwrap().revision() != old_revision);
    assert!(workspace.document(other_id).unwrap().is_dirty());

    assert_eq!(
        std::fs::read(root.path().join("docs/source.md")).unwrap(),
        "\u{feff}before\r\n\r\n[x](<新%20名🙂.md#部分>) [entity](新%20名🙂.md&#35;frag?x=1) \"not-a-title\"\r\n`[code](old%20name.md)`\r\n\r\n[r]: 新%20名🙂.md \"old name.md title\"\r\n".as_bytes()
    );
}

#[test]
fn image_rename_updates_cjk_destinations_and_deletion_leaves_a_diagnostic() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("docs/assets")).unwrap();
    std::fs::write(root.path().join("docs/assets/old image.png"), b"PNG").unwrap();
    std::fs::write(
        root.path().join("docs/note.md"),
        "before\r\n\r\n![图🙂](assets/old%20image.png)\r\n",
    )
    .unwrap();
    let mut workspace = workspace(root.path());
    let source = resolve(&workspace, "docs/note.md");
    let id = workspace.open_document(&source).unwrap();
    let from = resolve(&workspace, "docs/assets/old image.png");
    let to = resolve(&workspace, "docs/assets/新 图🙂.png");
    workspace.rename_with_references(&from, &to).unwrap();
    let updated = "before\r\n\r\n![图🙂](assets/新%20图🙂.png)\r\n";
    assert_eq!(workspace.document(id).unwrap().text().to_string(), updated);

    std::fs::remove_file(root.path().join("docs/assets/新 图🙂.png")).unwrap();
    let diagnostics = workspace.diagnostics_with_resources(id);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == pica_markdown::DiagnosticCode::Vmd203),
        "{diagnostics:?}"
    );
    assert_eq!(workspace.document(id).unwrap().text().to_string(), updated);
}

// Regression test only: the rename code is kind-agnostic (it rewrites `Destination`
// nodes), so this passed before #102; it pins that audio and video embeds keep
// following renames.
#[test]
fn audio_and_video_embeds_follow_a_rename_and_a_missing_file_is_a_diagnostic() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("notes")).unwrap();
    std::fs::create_dir_all(root.path().join("媒体")).unwrap();
    let mut wav = b"RIFF".to_vec();
    wav.extend(36_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    wav.extend(b"data");
    wav.extend(0_u32.to_le_bytes());
    std::fs::write(root.path().join("媒体/讲座 一.wav"), &wav).unwrap();
    std::fs::write(
        root.path().join("notes/note.md"),
        "![讲座](../媒体/讲座%20一.wav)\n\n![clip](../媒体/clip.mp4)\n",
    )
    .unwrap();
    let mut workspace = workspace(root.path());
    let source = resolve(&workspace, "notes/note.md");
    let id = workspace.open_document(&source).unwrap();
    let from = resolve(&workspace, "媒体/讲座 一.wav");
    let to = resolve(&workspace, "媒体/第 2 讲 🙂.wav");
    workspace.rename_with_references(&from, &to).unwrap();
    assert_eq!(
        workspace.document(id).unwrap().text().to_string(),
        "![讲座](../媒体/第%202%20讲%20🙂.wav)\n\n![clip](../媒体/clip.mp4)\n"
    );
    let diagnostics = workspace.diagnostics_with_resources(id);
    let missing: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == pica_markdown::DiagnosticCode::Vmd203)
        .collect();
    assert_eq!(missing.len(), 1, "only the missing video: {diagnostics:?}");
}

#[test]
fn stale_open_revision_refuses_the_whole_rename_before_writes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("old.md"), "old\n").unwrap();
    std::fs::write(root.path().join("source.md"), "[old](old.md)\n").unwrap();
    std::fs::write(root.path().join("disk.md"), "[old](old.md)\n").unwrap();
    let mut workspace = workspace(root.path());
    let from = resolve(&workspace, "old.md");
    let to = resolve(&workspace, "new.md");
    let source = resolve(&workspace, "source.md");
    let id = workspace.open_document(&source).unwrap();
    let plan = workspace.plan_rename_references(&from, &to).unwrap();
    let revision = workspace.document(id).unwrap().revision();
    workspace
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "edit ")]),
            Some(revision),
            Timestamp::default(),
        )
        .unwrap();
    let error = workspace.apply_rename_references(plan).unwrap_err();
    assert!(matches!(error, WorkspaceError::RevisionConflict { .. }));
    assert!(root.path().join("old.md").exists());
    assert!(!root.path().join("new.md").exists());
    assert_eq!(
        std::fs::read_to_string(root.path().join("disk.md")).unwrap(),
        "[old](old.md)\n"
    );
}

#[test]
fn directory_rename_rebases_sources_targets_and_component_boundaries() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("notes/sub")).unwrap();
    std::fs::create_dir_all(root.path().join("notes-other")).unwrap();
    std::fs::write(root.path().join("outside.md"), "outside\n").unwrap();
    std::fs::write(root.path().join("notes/target.md"), "target\n").unwrap();
    std::fs::write(
        root.path().join("notes/sub/source.md"),
        "[target](../target.md)\n[out](../../outside.md)\n[root](../..)\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("notes-other/untouched.md"),
        "[t](../notes/target.md)\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("index.md"),
        "[in](notes/target.md)\n[boundary](notes-other/untouched.md)\n",
    )
    .unwrap();

    let mut workspace = workspace(root.path());
    let from = resolve(&workspace, "notes");
    let to = resolve(&workspace, "archive/deep");
    workspace.rename_with_references(&from, &to).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("archive/deep/sub/source.md")).unwrap(),
        "[target](../target.md)\n[out](../../../outside.md)\n[root](../../..)\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("index.md")).unwrap(),
        "[in](archive/deep/target.md)\n[boundary](notes-other/untouched.md)\n"
    );
    // This is a real incoming link even though its containing directory shares
    // only a string prefix with the old path.
    assert_eq!(
        std::fs::read_to_string(root.path().join("notes-other/untouched.md")).unwrap(),
        "[t](../archive/deep/target.md)\n"
    );
}

#[test]
fn disk_change_after_planning_is_refused_before_rename() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("old.md"), "old\n").unwrap();
    std::fs::write(root.path().join("source.md"), "[old](old.md)\n").unwrap();
    let mut workspace = workspace(root.path());
    let from = resolve(&workspace, "old.md");
    let to = resolve(&workspace, "new.md");
    let plan = workspace.plan_rename_references(&from, &to).unwrap();
    std::fs::write(root.path().join("source.md"), "external\n").unwrap();
    let error = workspace.apply_rename_references(plan).unwrap_err();
    assert!(matches!(error, WorkspaceError::DiskChanged { .. }));
    assert!(root.path().join("old.md").exists());
    assert!(!root.path().join("new.md").exists());
}

#[test]
fn html_img_video_and_anchor_paths_follow_file_and_folder_renames_issue_623() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("assets")).unwrap();
    std::fs::create_dir_all(root.path().join("notes")).unwrap();
    std::fs::write(root.path().join("assets/pic.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    std::fs::write(root.path().join("assets/cover.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    std::fs::write(root.path().join("assets/clip.mp4"), b"MP4").unwrap();
    std::fs::write(root.path().join("other.md"), "other\n").unwrap();
    std::fs::write(
        root.path().join("index.md"),
        concat!(
            "inline <img src=\"assets/pic.png\" alt=\"a\"> and ",
            "<img src='./assets/pic.png?w=200#hero'> and ",
            "<a href=\"other.md#sec\">go</a>\n\n",
            "<div>\n",
            "  <img src=\"assets/pic.png\">\n",
            "  <video src=\"assets/clip.mp4\" poster=\"assets/cover.png\"></video>\n",
            "</div>\n\n",
            "<!-- <img src=\"assets/pic.png\"><a href=\"other.md\">x</a> -->\n\n",
            "`<img src=\"assets/pic.png\">`\n\n",
            "```html\n<img src=\"assets/pic.png\">\n<a href=\"other.md\">x</a>\n```\n",
        ),
    )
    .unwrap();
    std::fs::write(
        root.path().join("mover.md"),
        "<img src=\"assets/pic.png\">\n<a href=\"other.md?view=1#top\">other</a>\n",
    )
    .unwrap();

    let mut ws = workspace(root.path());
    let old_pic = resolve(&ws, "assets/pic.png");
    let new_pic = resolve(&ws, "assets/renamed pic.png");
    ws.rename_with_references(&old_pic, &new_pic).unwrap();

    let old_other = resolve(&ws, "other.md");
    let new_other = resolve(&ws, "renamed.md");
    ws.rename_with_references(&old_other, &new_other).unwrap();

    let index_after = std::fs::read_to_string(root.path().join("index.md")).unwrap();
    assert_eq!(
        index_after,
        concat!(
            "inline <img src=\"assets/renamed%20pic.png\" alt=\"a\"> and ",
            "<img src='assets/renamed%20pic.png?w=200#hero'> and ",
            "<a href=\"renamed.md#sec\">go</a>\n\n",
            "<div>\n",
            "  <img src=\"assets/renamed%20pic.png\">\n",
            "  <video src=\"assets/clip.mp4\" poster=\"assets/cover.png\"></video>\n",
            "</div>\n\n",
            "<!-- <img src=\"assets/pic.png\"><a href=\"other.md\">x</a> -->\n\n",
            "`<img src=\"assets/pic.png\">`\n\n",
            "```html\n<img src=\"assets/pic.png\">\n<a href=\"other.md\">x</a>\n```\n",
        )
    );

    let old_mover = resolve(&ws, "mover.md");
    let new_mover = resolve(&ws, "notes/mover.md");
    ws.rename_with_references(&old_mover, &new_mover).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("notes/mover.md")).unwrap(),
        "<img src=\"../assets/renamed%20pic.png\">\n<a href=\"../renamed.md?view=1#top\">other</a>\n"
    );

    let old_dir = resolve(&ws, "assets");
    let new_dir = resolve(&ws, "media/images");
    ws.rename_with_references(&old_dir, &new_dir).unwrap();
    let index_final = std::fs::read_to_string(root.path().join("index.md")).unwrap();
    assert!(index_final.contains("src=\"media/images/renamed%20pic.png\""));
    assert!(index_final.contains("src=\"media/images/clip.mp4\""));
    assert!(index_final.contains("poster=\"media/images/cover.png\""));
    assert_eq!(
        std::fs::read_to_string(root.path().join("notes/mover.md")).unwrap(),
        "<img src=\"../media/images/renamed%20pic.png\">\n<a href=\"../renamed.md?view=1#top\">other</a>\n"
    );
}
