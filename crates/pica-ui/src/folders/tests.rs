use super::*;
use gpui::{AppContext as _, TestAppContext};

#[test]
fn folder_cover_uses_a_real_illustration_and_a_bounded_markdown_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(notes.join("a.md"), "# First note\n").unwrap();
    std::fs::write(notes.join("b.md"), "# River map\n\n![River](../map.png)\n").unwrap();
    std::fs::write(notes.join("c.md"), "水".repeat(9000)).unwrap();
    image::RgbaImage::new(24, 12)
        .save(dir.path().join("map.png"))
        .unwrap();

    let session = WorkspaceSession::open(dir.path(), Default::default()).unwrap();
    let source = Source {
        // The session's canonical root, as production passes it: on macOS the
        // temporary directory is reached through the `/var` → `/private/var` link.
        root: session.root().into(),
        files: session.file_lister(),
        dialect: session.config().dialect,
        ignored: false,
    };
    let rows = source.items(None).unwrap();
    let folder = rows.iter().find(|r| r.entry.name == "notes").unwrap();
    let preview = source.preview(&folder.entry);
    assert_eq!(preview.count, Some(3));
    assert_eq!(preview.title, "River map");
    assert!(preview.image.is_some());
    let prefix = source
        .files
        .markdown_prefix(&session.resolve("notes/c.md").unwrap())
        .unwrap();
    assert!(prefix.len() <= 8192);
    assert!(prefix.chars().all(|c| c == '水'));
}

#[gpui::test]
fn each_directory_restores_its_view_selection_and_sort_after_a_rename(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("notes")).unwrap();
    std::fs::write(dir.path().join("notes/n.md"), "# N").unwrap();
    let session = WorkspaceSession::open(dir.path(), Default::default()).unwrap();
    let notes = session.resolve("notes").unwrap();
    let renamed = session.resolve("renamed").unwrap();
    let view = cx.new(|cx| FolderBrowser::new(&session, cx));
    view.update(cx, |view, cx| view.set_visible(true, cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.change_view(View::List, cx);
        view.place.recent = true;
        view.enter(Some(notes.clone()), cx);
        view.change_view(View::Columns, cx);
    });
    cx.run_until_parked();
    std::fs::rename(dir.path().join("notes"), dir.path().join("renamed")).unwrap();
    view.update(cx, |view, cx| view.renamed(&notes, &renamed, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.directory.as_ref(), Some(&renamed));
        assert_eq!(v.place.selected.as_ref().unwrap().as_str(), "renamed/n.md");
        assert_eq!(v.place.view, View::Columns);
    });
    view.update(cx, |view, cx| view.enter(None, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.place.view, View::List);
        assert!(v.place.recent);
        assert_eq!(v.place.selected.as_ref(), Some(&renamed));
    });
}

#[gpui::test]
fn a_thousand_file_gallery_only_previews_visible_rows_and_releases_them_on_hide(
    cx: &mut TestAppContext,
) {
    use gpui::{px, size};
    let dir = tempfile::tempdir().unwrap();
    for index in 0..1000 {
        std::fs::write(dir.path().join(format!("note-{index:04}.md")), "# A note").unwrap();
    }
    let session = WorkspaceSession::open(dir.path(), Default::default()).unwrap();
    cx.update(|cx| {
        crate::Theme::light().install(cx);
        crate::components::init(cx);
    });
    let (view, visual) = cx.add_window_view(move |_, cx| FolderBrowser::new(&session, cx));
    visual.simulate_resize(size(px(880.), px(550.)));
    view.update(visual, |view, cx| view.set_visible(true, cx));
    visual.run_until_parked();
    view.read_with(visual, |view, _| {
        assert_eq!(view.rows.len(), 1000);
        assert!(!view.previews.is_empty());
        assert!(view.previews.len() < PREVIEW_CAPACITY);
        assert!(
            !view
                .previews
                .iter()
                .any(|(path, _)| path.as_str() == "note-0999.md")
        );
    });
    view.update(visual, |view, cx| {
        view.set_visible(false, cx);
        assert!(view.previews.is_empty());
        view.change_view(View::List, cx);
        view.set_visible(true, cx);
    });
    visual.run_until_parked();
    view.read_with(visual, |view, _| assert!(view.previews.is_empty()));
}
