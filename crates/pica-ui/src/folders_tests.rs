#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::{self, File};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use pica_workspace::WorkspaceConfig;
use rune::{Cx, Env, Mods, Runtime};

use super::*;

fn key(k: Key) -> KeyEvent {
    KeyEvent {
        key: k,
        mods: Mods::default(),
    }
}

fn drain_previews(state: &mut FolderBrowserState, done: impl Fn(&FolderBrowserState) -> bool) {
    for _ in 0..1000 {
        state.poll();
        if done(state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("folder preview batch did not finish in time");
}

#[test]
fn gallery_and_list_switching_and_keyboard_shortcuts() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.md"), "# Note").unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);

    assert_eq!(browser.mode, FolderViewMode::Gallery);
    assert_eq!(
        FolderViewMode::ALL,
        [FolderViewMode::Gallery, FolderViewMode::List]
    );
    assert_eq!(FolderViewMode::from_index(0), Some(FolderViewMode::Gallery));
    assert_eq!(FolderViewMode::from_index(1), Some(FolderViewMode::List));
    assert_eq!(FolderViewMode::from_index(2), None);

    assert_eq!(browser.handle_key(&key(Key::Text("2".into()))), None);
    assert_eq!(browser.mode, FolderViewMode::List);
    assert!(!browser.dispatch_key(&key(Key::Text("3".into()))).0);
    assert_eq!(browser.mode, FolderViewMode::List);
    assert_eq!(browser.handle_key(&key(Key::Text("1".into()))), None);
    assert_eq!(browser.mode, FolderViewMode::Gallery);

    let modified = KeyEvent {
        key: Key::Text("2".into()),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert!(!browser.dispatch_key(&modified).0);
    assert_eq!(browser.mode, FolderViewMode::Gallery);
}

#[test]
fn name_vs_recent_sorting_keeps_directories_first_and_preserves_selection() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("zeta")).unwrap();
    fs::create_dir(dir.path().join("alpha")).unwrap();
    let older = dir.path().join("a-old.md");
    let newer = dir.path().join("z-new.md");
    fs::write(&older, "# Old").unwrap();
    fs::write(&newer, "# New").unwrap();

    File::options()
        .write(true)
        .open(&older)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    File::options()
        .write(true)
        .open(&newer)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_710_000_000))
        .unwrap();

    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);
    let names: Vec<&str> = browser.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["alpha", "zeta", "a-old.md", "z-new.md"]);

    browser.selected = Some(3);
    assert!(browser.set_sort(FolderSort::Recent));
    let recent: Vec<&str> = browser.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(recent[..2].iter().all(|n| *n == "alpha" || *n == "zeta"));
    assert_eq!(&recent[2..], ["z-new.md", "a-old.md"]);
    assert_eq!(browser.selected_path(), Some("z-new.md"));
    assert_eq!(browser.selected, Some(2));
}

#[test]
fn picaignore_include_gitignore_and_disable_rules_apply_identically_across_views() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("资料")).unwrap();
    fs::create_dir(dir.path().join("笔记")).unwrap();
    for (path, body) in [
        (".gitignore", "*.pdf\n/资料/\n*.tmp\n"),
        (
            ".picaignore",
            "@include .gitignore\n@disable *.pdf\n@disable /资料/\n*.bak\n",
        ),
        ("资料/论文.pdf", ""),
        ("资料/导出.tmp", ""),
        ("资料/备份.bak", ""),
        ("笔记/说明.md", "# 说明"),
        ("报告.pdf", ""),
    ] {
        fs::write(dir.path().join(path), body).unwrap();
    }
    let config = WorkspaceConfig {
        show_hidden: true,
        ..WorkspaceConfig::default()
    };
    let session = WorkspaceSession::open(dir.path(), config).unwrap();
    let mut browser = FolderBrowserState::new(&session);
    assert_eq!(browser.rule_diagnostics, None);

    let root_names: Vec<&str> = browser.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(root_names, ["笔记", "资料", "报告.pdf"]);

    browser.open_folder(&session, "资料");
    assert_eq!(
        browser
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["论文.pdf"]
    );

    browser.set_mode(FolderViewMode::List);
    assert_eq!(
        browser
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["论文.pdf"]
    );

    browser.set_show_gitignored(&session, true);
    assert_eq!(
        browser
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["导出.tmp", "论文.pdf"]
    );

    fs::write(
        dir.path().join(".picaignore"),
        "@include .gitignore\n@disable nonexistent.pattern\n*.bak\n",
    )
    .unwrap();
    browser.refresh(&session);
    assert!(
        browser
            .rule_diagnostics
            .as_deref()
            .is_some_and(|w| w.contains("@disable matches no imported rule"))
    );
}

#[test]
fn markdown_excerpt_extracts_bounded_8kib_cst_with_cjk_emoji_and_skips_images() {
    let dir = tempfile::tempdir().unwrap();
    let sample = "# **江河** 🙂 map\n\n![封面](../map.png)\n\nRead *field notes* with `pica` and [水](river.md).\n\n1. Inspect the map\n\n> Check the source\n\n# Beyond four blocks";
    fs::write(dir.path().join("note.md"), sample).unwrap();
    fs::write(dir.path().join("huge.md"), "水".repeat(9000)).unwrap();

    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let lister = session.file_lister();
    let prefix = lister
        .markdown_prefix(&session.resolve("note.md").unwrap())
        .unwrap();
    let excerpt = extract_markdown_excerpt(&prefix, session.config().dialect);

    assert_eq!(excerpt.blocks.len(), 4);
    assert_eq!(
        excerpt.blocks[0].kind,
        ExcerptBlockKind::Heading { level: 1 }
    );
    assert_eq!(excerpt.blocks[0].text, "江河 🙂 map");
    assert!(excerpt.blocks[0].spans.iter().any(|s| {
        s.style.contains(RunStyle::STRONG) && &excerpt.blocks[0].text[s.range.clone()] == "江河"
    }));

    let para = &excerpt.blocks[1];
    assert_eq!(para.kind, ExcerptBlockKind::Paragraph);
    assert_eq!(para.text, "Read field notes with pica and 水.");
    for (expected, style) in [
        ("field notes", RunStyle::EMPHASIS),
        ("pica", RunStyle::CODE),
        ("水", RunStyle::LINK),
    ] {
        assert!(
            para.spans
                .iter()
                .any(|s| s.style.contains(style) && &para.text[s.range.clone()] == expected)
        );
    }

    assert_eq!(
        excerpt.blocks[2].kind,
        ExcerptBlockKind::ListItem {
            marker: ListMarker::Ordered {
                number: 1,
                delimiter: '.',
            }
        }
    );
    assert_eq!(excerpt.blocks[3].kind, ExcerptBlockKind::Quote);
    assert!(excerpt.blocks[3].quoted);
    assert_eq!(excerpt.blocks[3].text, "Check the source");

    let huge_prefix = lister
        .markdown_prefix(&session.resolve("huge.md").unwrap())
        .unwrap();
    assert!(huge_prefix.len() <= 8192);
    assert!(huge_prefix.chars().all(|ch| ch == '水'));
    let huge_excerpt = extract_markdown_excerpt(&huge_prefix, session.config().dialect);
    assert_eq!(huge_excerpt.blocks.len(), 1);
    assert!(huge_excerpt.blocks[0].text.ends_with('…'));
    assert_eq!(
        huge_excerpt.blocks[0].text.chars().count(),
        PREVIEW_LINE_CHARS + 1
    );
}

#[test]
fn async_preview_batches_respect_lru_capacity_and_clear_when_hidden() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("notes")).unwrap();
    fs::write(dir.path().join("notes/a.md"), "![Only image](pic.png)\n").unwrap();
    fs::write(
        dir.path().join("notes/b.md"),
        "# First real note\n\nBody text.",
    )
    .unwrap();
    for idx in 0..6 {
        fs::write(
            dir.path().join(format!("file-{idx:02}.md")),
            format!("# Title {idx}"),
        )
        .unwrap();
    }

    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    browser.install_waker(Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::SeqCst);
    }));

    assert!(browser.previews.is_empty());
    browser.set_visible(true);
    drain_previews(&mut browser, |fb| fb.previews.len() >= 7);
    assert!(wakes.load(Ordering::SeqCst) >= 2);
    let folder_preview = browser.previews.get("notes").expect("directory preview");
    assert_eq!(folder_preview.child_count, Some(2));
    assert_eq!(folder_preview.blocks[0].text, "First real note");
    assert_eq!(
        browser
            .entries
            .iter()
            .find(|e| e.path == "notes")
            .unwrap()
            .child_count,
        Some(2)
    );

    for idx in 0..120 {
        browser.insert_preview(format!("synthetic-{idx:03}.md"), MarkdownExcerpt::default());
    }
    assert_eq!(browser.previews.len(), PREVIEW_CAPACITY);
    assert!(!browser.previews.contains_key("synthetic-000.md"));
    assert!(browser.previews.contains_key("synthetic-119.md"));

    browser.set_visible(false);
    assert!(browser.previews.is_empty());
    assert!(browser.preview_lru.is_empty());
}

#[test]
fn remembered_folder_place_round_trips_and_path_rebase() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("notes")).unwrap();
    fs::create_dir(dir.path().join("notes-other")).unwrap();
    fs::write(dir.path().join("notes/n.md"), "# N").unwrap();
    fs::write(dir.path().join("notes-other/x.md"), "# X").unwrap();

    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);

    browser.set_mode(FolderViewMode::List);
    browser.set_sort(FolderSort::Recent);
    browser.scroll_live.snap(142.5);
    browser.open_folder(&session, "notes");
    browser.set_mode(FolderViewMode::Gallery);
    assert_eq!(browser.folder, "notes");
    assert_eq!(browser.selected_path(), Some("notes/n.md"));

    fs::rename(dir.path().join("notes"), dir.path().join("renamed")).unwrap();
    browser.rebase_path("notes", "renamed");
    assert_eq!(browser.folder, "renamed");
    assert_eq!(browser.selected_path(), Some("renamed/n.md"));
    assert_eq!(browser.mode, FolderViewMode::Gallery);
    assert_eq!(
        browser.places.get("").and_then(|p| p.selected.as_deref()),
        Some("renamed")
    );

    browser.refresh(&session);
    assert_eq!(browser.selected_path(), Some("renamed/n.md"));

    browser.open_folder(&session, "");
    assert_eq!(browser.mode, FolderViewMode::List);
    assert_eq!(browser.sort, FolderSort::Recent);
    assert_eq!(browser.selected_path(), Some("renamed"));
    assert_eq!(
        browser.take_pending_scroll_restore(),
        Some((FOLDER_LIST_SCROLL_KEY, 142.5))
    );
}

#[test]
fn keyboard_navigation_and_parent_backspace() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    for idx in 0..5 {
        fs::write(dir.path().join(format!("note-{idx}.md")), "# N").unwrap();
    }
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);
    browser.set_gallery_columns(3);

    assert_eq!(browser.selected, Some(0));
    assert_eq!(browser.handle_key(&key(Key::Down)), None);
    assert_eq!(browser.selected, Some(3));
    assert_eq!(browser.handle_key(&key(Key::Left)), None);
    assert_eq!(browser.selected, Some(2));
    assert_eq!(browser.handle_key(&key(Key::Right)), None);
    assert_eq!(browser.selected, Some(3));
    assert_eq!(browser.handle_key(&key(Key::End)), None);
    assert_eq!(browser.selected, Some(5));
    assert_eq!(browser.handle_key(&key(Key::Home)), None);
    assert_eq!(browser.selected, Some(0));

    assert_eq!(
        browser.handle_key(&key(Key::Enter)),
        Some(FolderAction::OpenFolder("sub".to_owned()))
    );
    assert_eq!(browser.handle_key(&key(Key::Backspace)), None);

    browser.open_folder(&session, "sub");
    fs::write(dir.path().join("sub/inside.md"), "# Inside").unwrap();
    browser.refresh(&session);
    browser.set_mode(FolderViewMode::List);
    assert_eq!(
        browser.handle_key(&key(Key::Enter)),
        Some(FolderAction::OpenFile {
            path: "sub/inside.md".to_owned(),
            preview: false
        })
    );
    assert_eq!(
        browser.handle_key(&key(Key::Backspace)),
        Some(FolderAction::OpenFolder(String::new()))
    );
}

#[test]
fn breadcrumb_segments_classification_and_click_gestures() {
    assert_eq!(
        breadcrumb_segments("", "MyVault"),
        vec![(String::new(), "MyVault".to_owned())]
    );
    assert_eq!(
        breadcrumb_segments("/研究//子目录 🙂/草稿/", "Vault"),
        vec![
            (String::new(), "Vault".to_owned()),
            ("研究".to_owned(), "研究".to_owned()),
            ("研究/子目录 🙂".to_owned(), "子目录 🙂".to_owned()),
            ("研究/子目录 🙂/草稿".to_owned(), "草稿".to_owned()),
        ]
    );
    assert_eq!(format_size_bytes(512), "512 B");
    assert_eq!(format_size_bytes(2048), "2.0 KB");

    let dir = tempfile::tempdir().unwrap();
    for name in [
        "note.md", "doc.pdf", "pic.PNG", "icon.svg", "clip.mp4", "raw.txt",
    ] {
        fs::write(dir.path().join(name), "x").unwrap();
    }
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);
    let kind_of = |name: &str| {
        browser
            .entries
            .iter()
            .find(|e| e.name == name)
            .unwrap()
            .kind
    };
    assert_eq!(kind_of("note.md"), FolderEntryKind::Markdown);
    assert_eq!(kind_of("doc.pdf"), FolderEntryKind::Pdf);
    assert_eq!(kind_of("pic.PNG"), FolderEntryKind::Image);
    assert_eq!(kind_of("icon.svg"), FolderEntryKind::Image);
    assert_eq!(kind_of("clip.mp4"), FolderEntryKind::Media);
    assert_eq!(kind_of("raw.txt"), FolderEntryKind::Other);

    assert_eq!(
        browser.click_entry("note.md", false),
        Some(FolderAction::OpenFile {
            path: "note.md".to_owned(),
            preview: true
        })
    );
    assert_eq!(
        browser.click_entry("note.md", true),
        Some(FolderAction::OpenFile {
            path: "note.md".to_owned(),
            preview: false
        })
    );
    browser.set_open_gesture(FileOpenGesture::DoubleClick);
    assert_eq!(browser.click_entry("note.md", false), None);
    assert_eq!(
        browser.click_entry("note.md", true),
        Some(FolderAction::OpenFile {
            path: "note.md".to_owned(),
            preview: false
        })
    );
}

#[test]
fn headless_rune_runtime_renders_gallery_and_list_and_virtualizes_gallery() {
    struct Harness {
        browser: FolderBrowserState,
        actions: Vec<FolderAction>,
    }

    fn harness_view(s: &Harness, _: &mut Cx<Harness>) -> El {
        view(
            s,
            WorkbenchTheme::new(false),
            |h: &Harness| &h.browser,
            |h: &mut Harness| &mut h.browser,
            |h: &mut Harness, action, _tx| h.actions.push(action),
        )
    }

    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("notes")).unwrap();
    for idx in 0..120 {
        fs::write(
            dir.path().join(format!("note-{idx:03}.md")),
            format!("# Note {idx}\n\nExcerpt line {idx}."),
        )
        .unwrap();
    }
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut browser = FolderBrowserState::new(&session);
    browser.set_visible(true);

    let mut rt = Runtime::new(
        Harness {
            browser,
            actions: Vec::new(),
        },
        harness_view,
        (960.0, 620.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    assert!(rt.find("folder-mode-0").is_some());
    assert!(rt.find("folder-mode-1").is_some());
    assert!(rt.find("folder-mode-2").is_none());

    let mounted_cards = rt
        .elements()
        .into_iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("folder-entry-"))
        })
        .count();
    assert!(
        mounted_cards > 0 && mounted_cards < 60,
        "mounted={mounted_cards}"
    );
    assert!(rt.find(&entry_key("note-119.md")).is_none());

    drain_previews(&mut rt.state.browser, |fb| !fb.previews.is_empty());
    assert!(!rt.state.browser.previews.contains_key("note-119.md"));

    rt.click(FOLDER_NEW_NOTE_KEY);
    assert_eq!(
        rt.state.actions.last(),
        Some(&FolderAction::NewNoteInFolder(String::new()))
    );

    rt.update(|_, tx| tx.focus(FOLDER_BROWSER_KEY, false));
    rt.frame(1.0 / 60.0);
    rt.key(key(Key::Text("2".into())));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.browser.mode, FolderViewMode::List);
    assert!(rt.find("folder-list-header").is_some());

    rt.key(key(Key::Text("3".into())));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.browser.mode, FolderViewMode::List);

    rt.key(key(Key::Text("1".into())));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.browser.mode, FolderViewMode::Gallery);
}
