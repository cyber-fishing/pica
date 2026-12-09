use super::*;
use gpui::{AppContext as _, TestAppContext};

#[test]
fn folder_snippet_renders_markdown_from_a_bounded_prefix() {
    use pica_editor::{ListMarker, RunStyle};

    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(notes.join("a.md"), "![Cover](../map.png)\n").unwrap();
    std::fs::write(
        notes.join("b.md"),
        "# **River** map\n\n![River](../map.png)\n\nRead *field notes* with `pica` and [水](river.md).\n\n1. Inspect the map\n\n> Check the source\n\n# Beyond the preview",
    ).unwrap();
    std::fs::write(notes.join("c.md"), "水".repeat(9000)).unwrap();

    let session = WorkspaceSession::open(dir.path(), Default::default()).unwrap();
    let source = Source {
        // The session's canonical root, as production passes it: on macOS the
        // temporary directory is reached through the `/var` → `/private/var` link.
        root: session.root().into(),
        files: session.file_lister(),
        dialect: session.config().dialect,
        ignored: false,
    };
    let rules = source.files.folder_view_rules(source.ignored);
    let rows = source.items(None, &rules).unwrap();
    let folder = rows.iter().find(|r| r.entry.name == "notes").unwrap();
    let preview = source.preview(&folder.entry, &rules);
    assert_eq!(preview.count, Some(3));
    assert_eq!(preview.lines.len(), 4);
    assert!(preview.lines[0].heading);
    assert_eq!(preview.lines[0].text, "River map");
    assert_eq!(preview.lines[0].styles, [(0..5, RunStyle::STRONG)]);

    let paragraph = &preview.lines[1];
    assert_eq!(paragraph.text, "Read field notes with pica and 水.");
    for (expected, style) in [
        ("field notes", RunStyle::EMPHASIS),
        ("pica", RunStyle::CODE),
        ("水", RunStyle::LINK),
    ] {
        assert!(paragraph.styles.iter().any(|(range, run)| {
            run.contains(style) && &paragraph.text[range.clone()] == expected
        }));
    }
    assert_eq!(
        preview.lines[2].marker,
        Some(ListMarker::Ordered { number: 1 })
    );
    assert!(preview.lines[3].quoted);
    assert_eq!(preview.lines[3].text, "Check the source");
    let prefix = source
        .files
        .markdown_prefix(&session.resolve("notes/c.md").unwrap())
        .unwrap();
    assert!(prefix.len() <= 8192);
    assert!(prefix.chars().all(|c| c == '水'));
}

#[test]
fn gallery_omits_rule_files_from_both_the_entries_and_folder_counts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("notes")).unwrap();
    for (path, text) in [
        (".gitignore", "draft.md\n"),
        ("notes/.gitignore", ""),
        ("notes/draft.md", "# Draft"),
        ("notes/visible.md", "# Visible"),
    ] {
        std::fs::write(dir.path().join(path), text).unwrap();
    }
    let config = pica_workspace::WorkspaceConfig {
        show_hidden: true,
        ..Default::default()
    };
    let session = WorkspaceSession::open(dir.path(), config).unwrap();
    let mut source = Source {
        root: session.root().into(),
        files: session.file_lister(),
        dialect: session.config().dialect,
        ignored: false,
    };
    assert!(
        source
            .files
            .folder(None, false)
            .unwrap()
            .iter()
            .any(|entry| entry.name == ".gitignore")
    );
    let rules = source.files.folder_view_rules(source.ignored);
    let root = source.items(None, &rules).unwrap();
    assert_eq!(root.len(), 1);
    let folder = &root[0].entry;
    assert_eq!(source.preview(folder, &rules).count, Some(1));
    assert_eq!(
        source.items(Some(&folder.path), &rules).unwrap()[0]
            .entry
            .name,
        "visible.md"
    );

    source.ignored = true;
    let rules = source.files.folder_view_rules(source.ignored);
    assert_eq!(source.preview(folder, &rules).count, Some(2));
    let names = source
        .items(Some(&folder.path), &rules)
        .unwrap()
        .into_iter()
        .map(|item| item.entry.name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["draft.md", "visible.md"]);
}

#[test]
fn disabled_imports_reopen_directory_contents_in_the_browser_without_altering_the_tree() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("资料")).unwrap();
    for (path, text) in [
        (".gitignore", "*.pdf\n/资料/\n*.tmp\n"),
        (
            ".picaignore",
            "@include .gitignore\n@disable *.pdf\n@disable /资料/\n*.bak\n",
        ),
        ("资料/论文.pdf", ""),
        ("资料/导出.tmp", ""),
        ("资料/备份.bak", ""),
        ("报告.pdf", ""),
    ] {
        std::fs::write(dir.path().join(path), text).unwrap();
    }
    let config = pica_workspace::WorkspaceConfig {
        show_hidden: true,
        ..Default::default()
    };
    let session = WorkspaceSession::open(dir.path(), config).unwrap();
    let mut source = Source {
        root: session.root().into(),
        files: session.file_lister(),
        dialect: session.config().dialect,
        ignored: false,
    };

    let rules = source.files.folder_view_rules(source.ignored);
    let root = source.entries(None, &rules).unwrap();
    assert_eq!(
        root.iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["资料", "报告.pdf"]
    );
    let folder = &root[0];
    assert_eq!(source.preview(folder, &rules).count, Some(1));
    let children = source.entries(Some(&folder.path), &rules).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].name, "论文.pdf");

    source.ignored = true;
    let rules = source.files.folder_view_rules(source.ignored);
    assert_eq!(source.preview(folder, &rules).count, Some(2));
    let children = source.entries(Some(&folder.path), &rules).unwrap();
    assert!(children.iter().any(|entry| entry.name == "导出.tmp"));
    assert!(!children.iter().any(|entry| entry.name == "备份.bak"));

    let tree = session.list_dir_for_tree(None, false).unwrap();
    assert_eq!(tree.len(), 2);
    assert!(tree.iter().any(|entry| entry.name == ".gitignore"));
    assert!(tree.iter().any(|entry| entry.name == ".picaignore"));
    assert!(
        session
            .list_dir_for_tree(Some(&folder.path), false)
            .unwrap()
            .is_empty()
    );
}

#[gpui::test]
fn gallery_controls_switch_views_sort_and_open_paths_at_narrow_width(cx: &mut TestAppContext) {
    use crate::components::{TestQueryExt as _, TestWindowExt as _};
    use gpui::{Modifiers, px, size};

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("研究")).unwrap();
    std::fs::write(dir.path().join("研究/笔记.md"), "# 标题").unwrap();
    let session = WorkspaceSession::open(dir.path(), Default::default()).unwrap();
    cx.update(|cx| {
        crate::Theme::light().install(cx);
        crate::components::init(cx);
        crate::i18n::set_locale("en", cx);
    });
    let saved = std::rc::Rc::new(std::cell::RefCell::new(None));
    let out = saved.clone();
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| FolderBrowser::new(&session, cx));
        *out.borrow_mut() = Some(view.clone());
        crate::components::window_root(view, window, cx)
    });
    let view = saved.borrow_mut().take().unwrap();
    visual.simulate_resize(size(px(390.), px(500.)));
    view.update(visual, |view, cx| view.set_visible(true, cx));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click(crate::components::SegmentedControl::option_id(1), cx);
    });
    assert_eq!(
        view.read_with(visual, |view, _| view.place.view),
        View::List
    );

    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("folder-sort", cx);
        window.render_frame(cx);
    });
    let modified = visual.update(|window, _| window.find_by_label("Modified").bounds().center());
    visual.simulate_click(modified, Modifiers::none());
    assert!(view.read_with(visual, |view, _| view.place.recent));

    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click(crate::components::SegmentedControl::option_id(0), cx);
        window.render_frame(cx);
    });
    let folder = visual.update(|window, _| window.find_by_label("研究").bounds().center());
    visual.simulate_click(folder, Modifiers::none());
    visual.run_until_parked();
    assert_eq!(
        view.read_with(visual, |view, _| view
            .directory
            .as_ref()
            .map(ToString::to_string)),
        Some("研究".to_owned())
    );

    visual.simulate_resize(size(px(240.), px(500.)));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("folder-view-menu").visible());
        window.click("folder-parent", cx);
    });
    assert!(view.read_with(visual, |view, _| view.directory.is_none()));
}

#[gpui::test]
fn gallery_previews_stay_in_their_rows_and_clicks_open_only_the_hit_card(cx: &mut TestAppContext) {
    use crate::components::{TestQueryExt as _, TestWindowExt as _};
    use gpui::{
        Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent, TouchPhase,
        point, px, size,
    };
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join(".assets");
    std::fs::create_dir(&assets).unwrap();
    for (file, width, height) in [("portrait", 90, 360), ("landscape", 360, 90)] {
        image::RgbaImage::new(width, height)
            .save(assets.join(format!("{file}.png")))
            .unwrap();
    }
    for (file, text) in [
        (
            "a.md",
            "![Tall diagram](.assets/portrait.png)\n\n# **Portrait**\n\nA long paragraph with *words* and `code`.",
        ),
        ("b.md", "![Wide diagram](.assets/landscape.png)"),
        (
            "c.md",
            "# Text-only note\n\nAn excerpt long enough to wrap at a narrow width.",
        ),
        ("d.md", "Another text-only note."),
    ] {
        std::fs::write(dir.path().join(file), text).unwrap();
    }

    let session = WorkspaceSession::open(dir.path(), Default::default()).unwrap();
    cx.update(|cx| {
        crate::Theme::dark().install(cx);
        crate::components::init(cx);
    });
    let (view, visual) = cx.add_window_view(move |_, cx| FolderBrowser::new(&session, cx));
    visual.simulate_resize(size(px(640.), px(460.)));
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let captured = events.clone();
    let _subscription = visual.update(|window, cx| {
        window.subscribe(&view, cx, move |_, event, _, _| {
            let (opened, path) = match event {
                OpenEntry::Preview(path) => (false, path),
                OpenEntry::Open(path) => (true, path),
            };
            captured.borrow_mut().push((opened, path.to_string()));
        })
    });
    view.update(visual, |view, cx| view.set_visible(true, cx));
    visual.run_until_parked();
    view.read_with(visual, |view, _| {
        assert_eq!(view.rows.len(), 4);
        let (a, b) = (
            view.rows[0].entry.path.clone(),
            view.rows[1].entry.path.clone(),
        );
        let preview = |path| {
            &view
                .previews
                .iter()
                .find(|(p, _)| p == path)
                .unwrap()
                .1
                .lines
        };
        assert_eq!(preview(&a)[0].text, "Portrait");
        assert!(
            preview(&b).is_empty(),
            "a media-only note keeps its file header"
        );
    });

    for (width, below) in [(640., "c.md"), (400., "b.md")] {
        visual.simulate_resize(size(px(width), px(460.)));
        visual.run_until_parked();
        let (above, below_bounds) = visual.update(|window, cx| {
            window.render_frame(cx);
            (
                window.find_by_label("a.md").bounds(),
                window.find_by_label(below).bounds(),
            )
        });
        assert!(
            above.bottom() < below_bounds.top(),
            "{width}px: first card {above:?} overlaps the next row {below_bounds:?}"
        );
        assert_eq!(above.size.height, below_bounds.size.height);
        let x = below_bounds.center().x;
        let gap = point(x, (above.bottom() + below_bounds.top()) / 2.);
        events.borrow_mut().clear();
        visual.simulate_click(gap, Modifiers::none());
        assert!(events.borrow().is_empty(), "row gutter opened a file");

        let header = point(x, below_bounds.top() + px(16.));
        visual.simulate_mouse_move(header, None, Modifiers::none());
        visual.simulate_click(header, Modifiers::none());
        assert_eq!(*events.borrow(), [(false, below.to_owned())]);
        visual.simulate_event(MouseDownEvent {
            position: header,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        visual.simulate_event(MouseUpEvent {
            position: header,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        assert_eq!(
            *events.borrow(),
            [(false, below.to_owned()), (true, below.to_owned())]
        );
    }

    let over_preview = visual.update(|window, cx| {
        window.render_frame(cx);
        let card = window.find_by_label("a.md").bounds();
        point(card.center().x, card.bottom() - px(20.))
    });
    visual.simulate_event(ScrollEvent {
        position: over_preview,
        delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    });
    let last = visual.update(|window, cx| {
        window.render_frame(cx);
        let card = window.find_by_label("d.md");
        assert!(
            card.visible(),
            "scroll over a card should reach the last row"
        );
        card.bounds().center()
    });
    events.borrow_mut().clear();
    visual.simulate_click(last, Modifiers::none());
    assert_eq!(*events.borrow(), [(false, "d.md".to_owned())]);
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
