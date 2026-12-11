use super::*;
use crate::session::WorkspaceConfig;

fn open(dir: &Path) -> WorkspaceSession {
    WorkspaceSession::open(dir, WorkspaceConfig::default()).expect("open")
}

fn list(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(SITE_CONFIG_FILE)).expect("list")
}

#[test]
fn a_missing_file_hides_nothing_and_toggling_creates_it_atomically() {
    let dir = tempfile::tempdir().expect("dir");
    let session = open(dir.path());
    assert!(session.site_visibility().expect("read").is_empty());
    let page = session.resolve("笔记/草稿 🙂.md").expect("path");
    let after = session.set_site_hidden(&page, false, true).expect("hide");
    assert!(after.is_hidden("笔记/草稿 🙂.md"));
    assert_eq!(list(dir.path()), "hidden = [\n  \"笔记/草稿 🙂.md\",\n]\n");
    let leftovers = std::fs::read_dir(dir.path())
        .expect("list")
        .filter(|entry| {
            let name = entry.as_ref().expect("entry").file_name();
            name.to_string_lossy().starts_with(".pica-save-")
        })
        .count();
    assert_eq!(leftovers, 0);
    let shown = session.set_site_hidden(&page, false, false).expect("show");
    assert!(shown.is_empty());
}

#[test]
fn toggling_keeps_the_users_comments() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(
        dir.path().join(SITE_CONFIG_FILE),
        "# what stays private\nhidden = [\n  \"a.md\", # draft\n]\n# footer\n",
    )
    .expect("seed");
    let session = open(dir.path());
    let page = session.resolve("笔记 🙂.md").expect("path");
    session.set_site_hidden(&page, false, true).expect("hide");
    let text = list(dir.path());
    for kept in [
        "# what stays private",
        "# draft",
        "# footer",
        "\"a.md\"",
        "\"笔记 🙂.md\"",
    ] {
        assert!(text.contains(kept), "{kept} in {text}");
    }
}

#[test]
fn an_edit_made_elsewhere_is_detected_and_never_overwritten() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"a.md\"]\n").expect("seed");
    let session = open(dir.path());
    let base = session.site_config().expect("read");
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"b.md\"]\n").expect("other");
    let mut mine = base.visibility.clone();
    mine.set_file_hidden("c.md", true);
    assert!(matches!(
        session.save_site_visibility(&base, &mine),
        Err(WorkspaceError::SiteConfigChanged { .. })
    ));
    assert_eq!(list(dir.path()), "hidden = [\"b.md\"]\n");
    let page = session.resolve("c.md").expect("path");
    let merged = session
        .set_site_hidden(&page, false, true)
        .expect("retry reads again");
    assert!(merged.is_hidden("b.md") && merged.is_hidden("c.md"));
}

#[test]
fn a_file_created_meanwhile_is_a_change_too() {
    let dir = tempfile::tempdir().expect("dir");
    let session = open(dir.path());
    let base = session.site_config().expect("read");
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"x.md\"]\n").expect("other");
    let mut mine = SiteVisibility::default();
    mine.set_file_hidden("c.md", true);
    assert!(session.save_site_visibility(&base, &mine).is_err());
}

#[test]
fn folders_are_written_with_a_trailing_slash() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir(dir.path().join("私人 文件夹")).expect("folder");
    let session = open(dir.path());
    let folder = session.resolve("私人 文件夹").expect("path");
    session.set_site_hidden(&folder, true, true).expect("hide");
    assert!(list(dir.path()).contains("\"私人 文件夹/\""));
}

#[test]
fn a_corrupt_file_is_an_error_and_is_never_overwritten() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join(SITE_CONFIG_FILE);
    std::fs::write(&file, "hidden = [").expect("seed");
    let session = open(dir.path());
    assert!(matches!(
        session.site_visibility(),
        Err(WorkspaceError::InvalidSiteConfig { .. })
    ));
    let page = session.resolve("a.md").expect("path");
    assert!(session.set_site_hidden(&page, false, true).is_err());
    assert_eq!(std::fs::read_to_string(&file).expect("read"), "hidden = [");
}

#[test]
fn an_unknown_shape_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "show = [\"a.md\"]\n").expect("seed");
    assert!(open(dir.path()).site_visibility().is_err());
}

#[test]
fn the_front_matter_of_a_page_on_disk_is_read_from_its_start() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(
        dir.path().join("草稿 🙂.md"),
        "---\npublish: false\n---\n正文\n",
    )
    .expect("a");
    std::fs::write(dir.path().join("正文.md"), "---\ntitle: 🙂\n---\n正文\n").expect("b");
    std::fs::write(dir.path().join("不清.md"), "---\npublish: maybe\n---\n").expect("c");
    let long = format!("---\ndraft: true\n---\n{}", "字".repeat(40_000));
    std::fs::write(dir.path().join("长.md"), long).expect("d");
    let session = open(dir.path());
    let visibility =
        |name: &str| session.front_matter_visibility(&session.resolve(name).expect("path"));
    assert_eq!(visibility("草稿 🙂.md"), PageVisibility::Hidden);
    assert_eq!(visibility("正文.md"), PageVisibility::Published);
    assert_eq!(visibility("不清.md"), PageVisibility::Unclear);
    assert_eq!(visibility("长.md"), PageVisibility::Hidden);
    assert_eq!(visibility("不存在.md"), PageVisibility::Published);
    assert!(session.front_matter_hides(&session.resolve("不清.md").expect("path")));
}

#[test]
fn moving_a_hidden_document_or_folder_keeps_it_hidden_and_cleans_up() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir_all(dir.path().join("私人 夹/深")).expect("dirs");
    std::fs::write(dir.path().join("草稿 🙂.md"), "x").expect("a");
    std::fs::write(dir.path().join("私人 夹/深/b.md"), "x").expect("b");
    std::fs::write(dir.path().join("私人 夹/c.md"), "x").expect("c");
    std::fs::write(
        dir.path().join(SITE_CONFIG_FILE),
        "# keep\nhidden = [\"草稿 🙂.md\", \"私人 夹/深/\"]\n",
    )
    .expect("seed");
    let mut session = open(dir.path());
    let from = session.resolve("草稿 🙂.md").expect("from");
    let to = session.resolve("档案/草稿 🙂 新.md").expect("to");
    session.rename(&from, &to).expect("move file");
    let folder = session.resolve("私人 夹").expect("folder");
    let renamed = session.resolve("归档 夹").expect("renamed");
    session.rename(&folder, &renamed).expect("move folder");
    let after = session.site_visibility().expect("list");
    assert_eq!(
        after.entries().collect::<Vec<_>>(),
        ["归档 夹/深/", "档案/草稿 🙂 新.md"]
    );
    assert!(list(dir.path()).contains("# keep"));
}

#[test]
fn moving_a_document_out_of_a_hidden_folder_keeps_it_hidden() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir_all(dir.path().join("私人")).expect("dirs");
    std::fs::write(dir.path().join("私人/秘密 🙂.md"), "x").expect("a");
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"私人/\"]\n").expect("seed");
    let mut session = open(dir.path());
    let from = session.resolve("私人/秘密 🙂.md").expect("from");
    let to = session.resolve("公开/秘密 🙂.md").expect("to");
    session.rename(&from, &to).expect("move");
    let after = session.site_visibility().expect("list");
    assert!(after.is_hidden("公开/秘密 🙂.md"));
    assert!(after.is_hidden("私人/other.md"));
}

#[test]
fn a_move_without_a_list_or_with_nothing_hidden_writes_no_list() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.md"), "x").expect("a");
    let mut session = open(dir.path());
    let (from, to) = (
        session.resolve("a.md").expect("f"),
        session.resolve("b.md").expect("t"),
    );
    session.rename(&from, &to).expect("move");
    assert!(!dir.path().join(SITE_CONFIG_FILE).exists());
}

#[test]
fn a_move_with_a_corrupt_list_still_works() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.md"), "x").expect("a");
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [").expect("seed");
    let mut session = open(dir.path());
    let (from, to) = (
        session.resolve("a.md").expect("f"),
        session.resolve("b.md").expect("t"),
    );
    session.rename(&from, &to).expect("move");
    assert_eq!(list(dir.path()), "hidden = [");
}

#[test]
fn a_move_is_refused_and_nothing_moves_when_the_list_cannot_be_written() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("草稿 🙂.md"), "x").expect("a");
    let config = dir.path().join(SITE_CONFIG_FILE);
    std::fs::write(&config, "hidden = [\"草稿 🙂.md\"]\n").expect("seed");
    let mut permissions = std::fs::metadata(&config).expect("meta").permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&config, permissions).expect("read-only");
    let mut session = open(dir.path());
    let (from, to) = (
        session.resolve("草稿 🙂.md").expect("f"),
        session.resolve("新.md").expect("t"),
    );
    assert!(matches!(
        session.rename(&from, &to),
        Err(WorkspaceError::ReadOnly { .. })
    ));
    assert!(dir.path().join("草稿 🙂.md").exists() && !dir.path().join("新.md").exists());
}

#[cfg(unix)]
#[test]
fn a_config_symlinked_outside_the_workspace_is_refused() {
    let outside = tempfile::tempdir().expect("outside");
    let target = outside.path().join("x.toml");
    std::fs::write(&target, "hidden = []\n").expect("seed");
    let dir = tempfile::tempdir().expect("dir");
    std::os::unix::fs::symlink(&target, dir.path().join(SITE_CONFIG_FILE)).expect("link");
    assert!(open(dir.path()).site_visibility().is_err());
}
