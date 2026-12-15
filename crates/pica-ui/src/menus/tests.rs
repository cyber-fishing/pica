use super::*;

#[test]
fn single_spec_builds_all_five_menus_and_native_items() {
    let snapshot = MenuSnapshot {
        open_menu: None,
        open_submenu: None,
        plugins: PluginSettings::default(),
        target: ActionTarget::NoDocument,
        is_read_only: false,
        is_workspace: true,
        recents: Vec::new(),
        can_undo: false,
        can_redo: false,
        can_go_back: false,
        can_go_forward: false,
        has_active_tab: false,
        has_closed_tab: false,
        can_split: true,
        can_close_pane: false,
        sidebar_visible: true,
        comments_visible: false,
        agent_read_only: false,
    };
    let specs = build_menu_specs(&snapshot);
    let tops: Vec<&str> = specs.iter().map(|s| s.native_top).collect();
    assert_eq!(tops, ["File", "Edit", "View", "Go", "Window"]);

    let kb = KeybindingsHost::default();
    let native = native_menu_items(&snapshot, &kb);
    assert_eq!(native.iter().filter(|item| item.is_about()).count(), 1);
    assert!(native[0].is_about());
    assert_eq!(native[1].item_id(), "native-app-check-updates");
    assert_eq!(native[2].item_id(), "native-app-settings");
    assert_eq!(
        native
            .iter()
            .filter(|item| item.item_id() == "native-app-check-updates")
            .count(),
        1
    );
    assert!(native.len() >= 30);
}

#[test]
fn edit_menu_exposes_markdown_formatting_submenus_and_respects_read_only() {
    let (_temp, state, ids) = crate::test_support::TestWorkbench::new()
        .with_file("note.md", "hi")
        .open_markdown("note.md")
        .into_state_and_ids();
    let md_target = ActionTarget::OpenMarkdown {
        document: ids[0],
        revision: state.workspace.document(ids[0]).unwrap().revision(),
    };
    let editable = MenuSnapshot {
        open_menu: Some("menu-edit".to_owned()),
        open_submenu: Some("native-edit-heading".to_owned()),
        plugins: PluginSettings::default(),
        target: md_target.clone(),
        is_read_only: false,
        is_workspace: true,
        recents: Vec::new(),
        can_undo: true,
        can_redo: false,
        can_go_back: false,
        can_go_forward: false,
        has_active_tab: false,
        has_closed_tab: false,
        can_split: true,
        can_close_pane: false,
        sidebar_visible: true,
        comments_visible: false,
        agent_read_only: false,
    };
    let specs = build_menu_specs(&editable);
    let edit_spec = specs.iter().find(|s| s.native_top == "Edit").unwrap();
    let submenu_ids: Vec<&str> = edit_spec
        .entries
        .iter()
        .filter_map(|e| match e {
            MenuEntrySpec::Submenu { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        submenu_ids,
        [
            "native-edit-format",
            "native-edit-heading",
            "native-edit-lists",
            "native-edit-insert"
        ]
    );
    // All formatting/insert submenu items are enabled when Markdown is editable.
    for e in &edit_spec.entries {
        if let MenuEntrySpec::Submenu { entries, .. } = e {
            for sub in entries {
                if let MenuEntrySpec::Item(it) = sub {
                    assert!(
                        it.enabled,
                        "{} should be enabled in editable MD",
                        it.native_id
                    );
                }
            }
        }
    }

    // In Reading mode (`is_read_only: true`), all mutating Markdown submenu items disable.
    let readonly = MenuSnapshot {
        is_read_only: true,
        ..editable
    };
    let ro_specs = build_menu_specs(&readonly);
    let ro_edit = ro_specs.iter().find(|s| s.native_top == "Edit").unwrap();
    for id in [
        "native-edit-undo",
        "native-edit-redo",
        "native-edit-cut",
        "native-edit-paste",
    ] {
        assert!(ro_edit.entries.iter().any(
            |e| matches!(e, MenuEntrySpec::Item(item) if item.native_id == id && !item.enabled)
        ));
    }
    for e in &ro_edit.entries {
        if let MenuEntrySpec::Submenu { entries, .. } = e {
            for sub in entries {
                if let MenuEntrySpec::Item(it) = sub {
                    assert!(
                        !it.enabled,
                        "{} must be disabled in read-only mode",
                        it.native_id
                    );
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_full_recent_list_does_not_push_updates_below_the_file_menu() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;

    let _guard = crate::i18n::lock_global_locale_for_test();
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "hello")
        .open_markdown("note.md")
        .boot((1024.0, 720.0), false);
    rt.with_tx(|state, _| {
        state.with_window_mut(MAIN_WINDOW_KEY, |window| {
            window.menu_expanded = true;
            window.sub.open_menu = Some("menu-file".into());
            for index in 0..10 {
                window.sub.session_persistence.app_state.push_recent(
                    std::env::temp_dir().join(format!("recent-{index}.md")),
                    pica_settings::RecentKind::File,
                );
            }
        });
    });
    rt.settle_all();
    rt.frame(0.016);
    assert!(rt.has_text(&tr("menu.open_recent")));
    assert!(!rt.has_text("recent-9.md"));
    let label = tr("settings.about_check_updates");
    assert!(
        rt.elements().iter().any(|el| {
            let [_, top, _, height] = el.rect;
            !el.exiting
                && el.text.as_deref() == Some(label.as_str())
                && top > 0.
                && top + height <= 720.
        }),
        "the update action must be visible with a full history"
    );
    rt.with_tx(|state, _| {
        state.with_window_mut(MAIN_WINDOW_KEY, |w| {
            w.sub.open_submenu = Some("native-file-open-recent".into());
        });
    });
    rt.settle_all();
    rt.frame(0.016);
    assert!(rt.has_text("recent-9.md"));
    assert!(rt.has_text("recent-0.md"));
    assert!(rt.has_text(&tr("menu.clear_recents")));
}
