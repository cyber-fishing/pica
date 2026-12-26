//! Unit and headless Rune runtime tests for the Files panel.

use super::{view::*, *};
use pica_workspace::{SITE_CONFIG_FILE, WorkspaceConfig};
#[allow(unused_imports)]
use rune::Mods;
use rune::{Cx, Env, PathAction, Runtime};

fn seeded_workspace() -> (tempfile::TempDir, WorkspaceSession) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("notes/deep")).expect("dirs");
    std::fs::create_dir_all(dir.path().join("笔记 🙂")).expect("cjk dir");
    std::fs::write(dir.path().join("a.md"), "# A\nSee [b](notes/b.md)\n").expect("a.md");
    std::fs::write(dir.path().join("notes/b.md"), "# B\n").expect("b.md");
    std::fs::write(dir.path().join("notes/deep/c.md"), "# C\n").expect("c.md");
    std::fs::write(dir.path().join("笔记 🙂/周报.md"), "# 周报\n").expect("cjk file");
    let session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    (dir, session)
}

fn row_names(tree: &FilesTree) -> Vec<(String, usize)> {
    tree.rows()
        .iter()
        .map(|r| (r.entry.name.clone(), r.depth))
        .collect()
}

fn key_ev(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods::default(),
    }
}

#[test]
fn lazy_tree_expand_collapse_follow_watcher_and_gitignore_toggle() {
    let (dir, session) = seeded_workspace();
    std::fs::write(dir.path().join(".gitignore"), "build/\n*.log\n").expect("gitignore");
    std::fs::create_dir_all(dir.path().join("build/nested")).expect("ignored dir");
    std::fs::write(dir.path().join("build/隐藏 🙂.md"), "# hidden").expect("ignored note");
    std::fs::write(dir.path().join("debug.log"), "log").expect("ignored log");

    let mut panel = FilesPanel::new(&session, true);
    let initial = row_names(panel.tree());
    assert!(initial.contains(&("notes".into(), 0)));
    assert!(initial.contains(&("笔记 🙂".into(), 0)));
    assert!(initial.contains(&("a.md".into(), 0)));
    assert!(
        !initial
            .iter()
            .any(|(n, _)| n == "build" || n == "debug.log")
    );
    assert!(!initial.iter().any(|(n, _)| n == "b.md"));

    // Toggle gitignore visibility on -> build/ and debug.log appear lazily.
    assert_eq!(
        panel.toggle_gitignore_visibility(&session),
        Some(FilesAction::GitIgnoreVisibilityChanged(true))
    );
    assert!(panel.show_gitignored());
    assert!(row_names(panel.tree()).contains(&("build".into(), 0)));
    assert!(row_names(panel.tree()).contains(&("debug.log".into(), 0)));
    assert!(
        !row_names(panel.tree())
            .iter()
            .any(|(n, _)| n == "隐藏 🙂.md")
    );

    let build = session.resolve("build").expect("build");
    panel.toggle_directory(&build, &session);
    assert!(panel.is_expanded(&build));
    assert!(row_names(panel.tree()).contains(&("隐藏 🙂.md".into(), 1)));

    // Follow active deep file expands only its ancestors while keeping `build` open.
    let deep_c = session.resolve("notes/deep/c.md").expect("c.md");
    let idx = panel
        .follow_active(Some(&deep_c), &session)
        .expect("revealed row");
    assert_eq!(panel.rows()[idx].entry.name, "c.md");
    assert!(panel.is_expanded(&build));
    assert!(panel.is_expanded(&session.resolve("notes").expect("notes")));
    assert!(panel.is_expanded(&session.resolve("notes/deep").expect("deep")));

    // Incremental watcher update picks up a newly created sibling file.
    std::fs::write(dir.path().join("notes/fresh.md"), "# Fresh").expect("fresh");
    let fresh = session.resolve("notes/fresh.md").expect("fresh path");
    panel.refresh_changes(
        &FileChanges::Paths(std::collections::BTreeSet::from([fresh])),
        &session,
    );
    assert!(row_names(panel.tree()).contains(&("fresh.md".into(), 1)));

    // Toggle gitignore visibility back off.
    assert_eq!(
        panel.toggle_gitignore_visibility(&session),
        Some(FilesAction::GitIgnoreVisibilityChanged(false))
    );
    assert!(!row_names(panel.tree()).iter().any(|(n, _)| n == "build"));

    // Collapse all clears nested expansion state.
    panel.collapse_all(&session);
    assert!(!panel.is_expanded(&session.resolve("notes").expect("notes")));
    assert!(!panel.is_expanded(&session.resolve("notes/deep").expect("deep")));
}

#[test]
fn keyboard_navigation_covers_arrows_home_end_enter_f2_delete_mod_backspace_escape() {
    let (_dir, session) = seeded_workspace();
    let mut panel = FilesPanel::new(&session, false);
    let gesture = FileOpenGesture::Preview;

    let (consumed, _, scroll) = panel.handle_key(&key_ev(Key::Down), gesture, &session);
    assert!(consumed);
    assert!(scroll.is_some());
    let first_path = panel.selected_path().expect("selected").clone();
    assert_eq!(first_path, panel.rows()[0].entry.path);

    // End jumps to last row (`a.md`), emitting PreviewFile in Preview gesture.
    let (consumed, actions, _) = panel.handle_key(&key_ev(Key::End), gesture, &session);
    assert!(consumed);
    assert_eq!(
        panel.selected_path().map(WorkspacePath::as_str),
        Some("a.md")
    );
    assert_eq!(actions, vec![FilesAction::PreviewFile("a.md".into())]);

    // Home jumps back to row 0.
    let (consumed, _, _) = panel.handle_key(&key_ev(Key::Home), gesture, &session);
    assert!(consumed);
    assert_eq!(panel.selected_path(), Some(&first_path));

    // Right expands folder -> Right enters first child -> Left returns -> Left collapses.
    assert!(panel.handle_key(&key_ev(Key::Right), gesture, &session).0);
    assert!(panel.is_expanded(&first_path));
    assert!(panel.handle_key(&key_ev(Key::Right), gesture, &session).0);
    assert_ne!(panel.selected_path(), Some(&first_path));
    assert!(panel.handle_key(&key_ev(Key::Left), gesture, &session).0);
    assert_eq!(panel.selected_path(), Some(&first_path));
    assert!(panel.handle_key(&key_ev(Key::Left), gesture, &session).0);
    assert!(!panel.is_expanded(&first_path));

    // Enter on `a.md` emits OpenFile.
    panel.handle_key(&key_ev(Key::End), gesture, &session);
    let (consumed, actions, _) = panel.handle_key(&key_ev(Key::Enter), gesture, &session);
    assert!(consumed);
    assert_eq!(actions, vec![FilesAction::OpenFile("a.md".into())]);

    // F2 opens Rename dialog with Markdown stem selected.
    assert!(
        panel
            .handle_key(&key_ev(Key::Function(2)), gesture, &session)
            .0
    );
    assert!(matches!(panel.dialog(), Some(FilesDialog::Rename(_))));
    assert_eq!(panel.dialog_input_text(), "a.md");
    assert_eq!(panel.dialog_input.anchor, 0);
    assert_eq!(panel.dialog_input.focus, 1);
    panel.close_dialog();

    // Delete and Mod+Backspace both open Move-to-Trash dialog.
    assert!(panel.handle_key(&key_ev(Key::Delete), gesture, &session).0);
    assert!(matches!(panel.dialog(), Some(FilesDialog::Delete(_))));
    panel.close_dialog();

    let mod_bs = KeyEvent {
        key: Key::Backspace,
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert!(panel.handle_key(&mod_bs, gesture, &session).0);
    assert!(matches!(panel.dialog(), Some(FilesDialog::Delete(_))));
    panel.close_dialog();
}

#[test]
fn create_file_validates_cjk_emoji_and_auto_appends_md() {
    let (dir, mut session) = seeded_workspace();
    let mut panel = FilesPanel::new(&session, false);

    panel.start_create(CreateKind::MarkdownFile, None);
    panel.dialog_input = TextEdit::new(" .md ");
    assert!(panel.confirm_create(&mut session).is_empty());
    assert!(matches!(
        panel.dialog(),
        Some(FilesDialog::Create(CreateDialogState {
            error: Some(_),
            ..
        }))
    ));

    panel.dialog_input = TextEdit::new("bad/name");
    assert!(panel.confirm_create(&mut session).is_empty());
    assert!(matches!(
        panel.dialog(),
        Some(FilesDialog::Create(CreateDialogState {
            error: Some(_),
            ..
        }))
    ));

    panel.dialog_input = TextEdit::new("  新笔记 🙂  ");
    let actions = panel.confirm_create(&mut session);
    assert!(panel.dialog().is_none());
    assert!(dir.path().join("新笔记 🙂.md").is_file());
    assert_eq!(
        actions,
        vec![
            FilesAction::FilesMutated,
            FilesAction::OpenFile("新笔记 🙂.md".into())
        ]
    );
}

#[test]
fn rename_two_step_extension_warning_rewrites_links_and_handles_incomplete_scan() {
    let (dir, mut session) = seeded_workspace();
    let mut panel = FilesPanel::new(&session, false);
    let b = session.resolve("notes/b.md").expect("b.md");

    // Extension-case-only change does NOT warn.
    assert!(markdown_extension_warning(&b, "b.MD").is_none());
    assert!(markdown_extension_warning(&b, "b.txt").is_some());
    assert!(markdown_extension_warning(&b, "plain").is_some());

    // CJK + emoji stem selection selects only stem before `.md`.
    let cjk = session.resolve("笔记 🙂/周报.md").expect("cjk");
    assert_eq!(rename_selection(&cjk), 0.."周报".len());

    // Two-step confirmation for extension change.
    panel.start_rename(b);
    panel.dialog_input = TextEdit::new("renamed 🙂.txt");
    assert!(panel.rename_warning().is_some());

    assert!(panel.confirm_rename(&mut session).is_empty());
    assert!(dir.path().join("notes/b.md").is_file());
    assert!(matches!(
        panel.dialog(),
        Some(FilesDialog::Rename(RenameDialogState {
            extension_approved: Some(approved),
            ..
        })) if approved == "renamed 🙂.txt"
    ));

    let second = panel.confirm_rename(&mut session);
    assert!(panel.dialog().is_none());
    assert!(!dir.path().join("notes/b.md").exists());
    assert!(dir.path().join("notes/renamed 🙂.txt").is_file());
    let a_text = std::fs::read_to_string(dir.path().join("a.md")).expect("a.md");
    assert!(a_text.contains("renamed%20🙂.txt"), "{a_text}");
    assert!(
        second
            .iter()
            .any(|a| matches!(a, FilesAction::Renamed { .. }))
    );

    // Corrupt UTF-8 Markdown file triggers Incomplete Scan Confirmation Dialog.
    std::fs::write(dir.path().join("corrupt.md"), [0xFF, 0xFE, 0xFD]).expect("bad utf8");
    let renamed = session.resolve("notes/renamed 🙂.txt").expect("renamed");
    panel.start_rename(renamed);
    panel.dialog_input = TextEdit::new("final.md");
    assert!(panel.confirm_rename(&mut session).is_empty());
    assert!(dir.path().join("notes/renamed 🙂.txt").is_file());
    assert!(matches!(
        panel.dialog(),
        Some(FilesDialog::IncompleteRename(IncompleteRenameState { skipped, .. }))
            if skipped.iter().any(|p| p.ends_with("corrupt.md"))
    ));

    let confirmed = panel.confirm_incomplete_rename(&mut session);
    assert!(panel.dialog().is_none());
    assert!(dir.path().join("notes/final.md").is_file());
    assert!(
        confirmed
            .iter()
            .any(|a| matches!(a, FilesAction::Renamed { .. }))
    );
}

#[test]
fn dnd_move_plan_rejects_cycles_self_and_same_parent_and_allows_sibling_prefix() {
    let (dir, mut session) = seeded_workspace();
    std::fs::create_dir_all(dir.path().join("notes-old")).expect("sibling prefix");
    let notes = session.resolve("notes").expect("notes");
    let deep = session.resolve("notes/deep").expect("deep");
    let b = session.resolve("notes/b.md").expect("b");
    let top = session.resolve("a.md").expect("a");
    let sibling = session.resolve("notes-old").expect("notes-old");

    assert_eq!(move_plan(&notes, Some(&notes)), Err(MoveRefusal::Itself));
    assert_eq!(move_plan(&notes, Some(&deep)), Err(MoveRefusal::Descendant));
    assert_eq!(move_plan(&b, Some(&notes)), Err(MoveRefusal::SameParent));
    assert_eq!(move_plan(&top, None), Err(MoveRefusal::SameParent));
    assert_eq!(move_plan(&b, None).as_deref(), Ok("b.md"));
    assert_eq!(
        move_plan(&notes, Some(&sibling)).as_deref(),
        Ok("notes-old/notes")
    );

    let mut panel = FilesPanel::new(&session, false);
    panel.start_move_dialog(b, &session);
    panel.dialog_input = TextEdit::new("notes-old");
    panel.update_move_filter();
    let actions = panel.confirm_move_dialog(&mut session);
    assert!(dir.path().join("notes-old/b.md").is_file());
    let a_text = std::fs::read_to_string(dir.path().join("a.md")).expect("a.md");
    assert!(a_text.contains("notes-old/b.md"), "{a_text}");
    assert!(actions.contains(&FilesAction::FilesMutated));
}

#[test]
fn external_file_drop_imports_without_overwriting_and_site_config_error_shows_banner() {
    let (dir, session) = seeded_workspace();
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [").expect("corrupt toml");
    let mut panel = FilesPanel::new(&session, true);
    assert!(panel.site_config_error().is_some());

    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = []\n").expect("valid toml");
    panel.refresh(&session);
    assert!(panel.site_config_error().is_none());
    let cjk = session.resolve("笔记 🙂/周报.md").expect("cjk");
    panel.follow_active(Some(&cjk), &session);
    let actions = panel.toggle_site_visibility(&session, &cjk, EntryKind::Markdown);
    assert!(actions.contains(&FilesAction::ToggleSiteVisibility("笔记 🙂/周报.md".into())));
    assert_eq!(panel.site_reason(&cjk), Some(&SiteReason::Listed));

    let outside = tempfile::tempdir().expect("outside");
    let dropped = outside.path().join("a.md");
    std::fs::write(&dropped, "# Dropped copy").expect("dropped");
    let import_actions = panel.import_external(&session, &[dropped], None);
    assert!(import_actions.contains(&FilesAction::FilesMutated));
    assert!(dir.path().join("a 2.md").is_file());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a 2.md")).expect("read"),
        "# Dropped copy"
    );
}

#[test]
fn delete_refuses_open_document_and_reports_notice() {
    let (dir, mut session) = seeded_workspace();
    let a = session.resolve("a.md").expect("a.md");
    session.open_document(&a).expect("open");

    let mut panel = FilesPanel::new(&session, false);
    panel.start_delete(a);
    let actions = panel.confirm_delete(&mut session);
    assert!(dir.path().join("a.md").is_file());
    let err_msg = actions
        .iter()
        .find_map(|act| match act {
            FilesAction::ShowError(msg) => Some(msg.as_str()),
            _ => None,
        })
        .expect("expected ShowError action");
    assert!(
        !err_msg.contains("a document is open for"),
        "expected localized reason, got: {err_msg}"
    );
    assert!(
        err_msg.contains("close its tab first") || err_msg.contains("先关闭对应标签页"),
        "expected actionable copy, got: {err_msg}"
    );
    let mut rt = Runtime::new(
        Harness {
            session,
            panel,
            plugins: PluginSettings::default(),
            actions: Vec::new(),
        },
        harness_view,
        (320.0, 600.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    assert!(
        !crate::test_support::has_live_key(&rt, "files-error-banner"),
        "transient delete error must route to global Toast, not inline sidebar banner"
    );
}

struct Harness {
    session: WorkspaceSession,
    panel: FilesPanel,
    plugins: PluginSettings,
    actions: Vec<FilesAction>,
}

fn harness_view(state: &Harness, _cx: &mut Cx<Harness>) -> El {
    let mut overlays = Vec::new();
    let base = el().w_full().h_full().child(view(
        &state.panel,
        FilesViewConfig {
            theme: WorkbenchTheme::new(true),
            plugins: state.plugins.clone(),
            open_gesture: FileOpenGesture::Preview,
            pinned_notes: Vec::new(),
            recent_notes: Vec::new(),
            gallery_active_folder: None,
        },
        &mut overlays,
        |s: &Harness| Some(&s.panel),
        |s: &mut Harness| (&mut s.panel, &mut s.session),
        |s: &mut Harness, action, _tx| s.actions.push(action),
    ));
    rune_kit::root(base, overlays)
}

#[test]
fn headless_runtime_renders_virtual_tree_context_menu_drop_files_and_reveal_path() {
    let (dir, session) = seeded_workspace();
    let plugins = pica_workbench::plugins::all_plugins_enabled();
    let panel = FilesPanel::new(&session, true);
    let a_path = session.resolve("a.md").expect("a.md");
    let a_row_key = row_key(&a_path);

    let mut rt = Runtime::new(
        Harness {
            session,
            panel,
            plugins,
            actions: Vec::new(),
        },
        harness_view,
        (320.0, 520.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);

    // Workspace Root toolbar button emits OpenFolderBrowser(None).
    let (rx, ry) = rt
        .find(FILES_WORKSPACE_ROOT_KEY)
        .expect("workspace root btn");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    assert!(
        rt.state
            .actions
            .contains(&FilesAction::OpenFolderBrowser(None))
    );

    // Right-click `a.md` virtual row opens context menu with plugin-gated items.
    let (ax, ay) = rt.find(&a_row_key).expect("a.md virtual row");
    rt.secondary_down(ax, ay);
    rt.secondary_up(ax, ay);
    rt.frame(0.0);
    assert_eq!(
        rt.state
            .panel
            .context_menu()
            .and_then(|menu| menu.entry.as_ref()),
        Some(&a_path)
    );

    // Dismiss context menu and settle exit transitions so external OS file drop reaches the tree viewport.
    rt.state.panel.close_menus();
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let outside = tempfile::tempdir().expect("outside");
    let ext = outside.path().join("dropped 🙂.md");
    std::fs::write(&ext, "# Hello").expect("ext");
    let (sx, sy) = rt.find(FILES_TREE_SCROLL_KEY).expect("scroll viewport");
    rt.drop_files(vec![ext], Some((sx, sy)));
    rt.frame(0.0);
    assert!(dir.path().join("dropped 🙂.md").is_file());

    // Reveal path request captured cleanly by headless Rune runtime.
    let real_a = rt.state.session.sandboxed_real_path(&a_path).expect("real");
    rt.update(|_, tx| {
        tx.reveal_path(&real_a).expect("reveal");
    });
    rt.frame(0.0);
    let reqs = rt.take_path_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].action, PathAction::Reveal);
    assert_eq!(reqs[0].path, real_a);
}

#[test]
fn refresh_changes_preserves_untouched_site_front_matter_and_reloads_config_only_when_touched() {
    let (dir, session) = seeded_workspace();
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = []\n").expect("site config");
    std::fs::write(
        dir.path().join("notes/hidden-note.md"),
        "---\npublish: false\n---\n\n# Hidden\n",
    )
    .expect("hidden note");
    std::fs::write(dir.path().join("notes/other.md"), "# Other\n").expect("other note");
    let mut panel = FilesPanel::new(&session, true);
    let hidden_path = session
        .resolve("notes/hidden-note.md")
        .expect("hidden path");
    let other_path = session.resolve("notes/other.md").expect("other path");
    let a_path = session.resolve("a.md").expect("a path");
    assert_eq!(
        panel.compute_site_reason(&session, &hidden_path, EntryKind::Markdown),
        Some(SiteReason::FrontMatter)
    );
    assert_eq!(
        panel.compute_site_reason(&session, &other_path, EntryKind::Markdown),
        None
    );
    assert_eq!(panel.site.front_matter.get(&hidden_path), Some(&true));
    assert_eq!(panel.site.front_matter.get(&other_path), Some(&false));

    // Unrelated file save evicts only `a.md`, preserving `hidden_path` and `other_path`.
    let unrelated = pica_workspace::FileChanges::Paths(std::iter::once(a_path.clone()).collect());
    panel.refresh_changes(&unrelated, &session);
    assert_eq!(panel.site.front_matter.get(&hidden_path), Some(&true));
    assert_eq!(panel.site.front_matter.get(&other_path), Some(&false));

    // Touching `notes/other.md` evicts only `notes/other.md` while keeping `hidden_path`.
    let touch_other =
        pica_workspace::FileChanges::Paths(std::iter::once(other_path.clone()).collect());
    panel.refresh_changes(&touch_other, &session);
    assert_eq!(panel.site.front_matter.get(&hidden_path), Some(&true));
    // Note: `rebuild_row_hidden` only caches expanded rows; verify eviction directly via helper.
    panel.site.front_matter.insert(other_path.clone(), true);
    panel.refresh_site_marks_for_changes(&touch_other, &session);
    assert_eq!(panel.site.front_matter.get(&hidden_path), Some(&true));
    assert!(!panel.site.front_matter.contains_key(&other_path));

    // Touching `.pica-site.toml` reloads config while keeping cached front_matter.
    std::fs::write(dir.path().join(SITE_CONFIG_FILE), "hidden = [\"a.md\"]\n")
        .expect("updated config");
    let cfg_path = session.resolve(SITE_CONFIG_FILE).expect("cfg path");
    let touch_cfg = pica_workspace::FileChanges::Paths(std::iter::once(cfg_path).collect());
    panel.refresh_changes(&touch_cfg, &session);
    assert_eq!(panel.site.front_matter.get(&hidden_path), Some(&true));
    assert!(panel.site.list.is_hidden("a.md"));

    // Directory change evicts descendants; Rescan clears everything.
    let notes_dir = session.resolve("notes").expect("notes dir");
    panel.refresh_site_marks_for_changes(
        &pica_workspace::FileChanges::Paths(std::iter::once(notes_dir).collect()),
        &session,
    );
    assert!(!panel.site.front_matter.contains_key(&hidden_path));
    panel.site.front_matter.insert(a_path.clone(), true);
    panel.refresh_site_marks_for_changes(&pica_workspace::FileChanges::Rescan, &session);
    assert!(panel.site.front_matter.is_empty());
}
