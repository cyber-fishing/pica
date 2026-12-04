//! Verify the desktop editor through its ordinary entry points with every plugin off.

#![allow(clippy::expect_used, reason = "test fixtures must open and save")]

use gpui::TestAppContext;
use pica_ui::sidebar::SidebarPanel;
use pica_ui::{SettingsManager, Theme, WorkbenchView};

#[gpui::test]
fn fresh_install_opens_edits_finds_undoes_and_saves_markdown(cx: &mut TestAppContext) {
    let workspace = tempfile::tempdir().expect("workspace");
    let path = workspace.path().join("note.md");
    let original = "# Note\n\ncore search phrase\n";
    std::fs::write(&path, original).expect("sample note");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        let settings = pica_settings::Settings {
            files: pica_settings::FilesSettings {
                auto_save: pica_settings::AutoSaveMode::Off,
                ..Default::default()
            },
            ..Default::default()
        };
        SettingsManager::ensure(cx).update(cx, |manager, cx| {
            manager.save(settings, cx).expect("fresh settings");
        });
        pica_ui::keymap::install(cx);
    });
    let (view, cx) = cx.add_window_view(WorkbenchView::new);
    view.update_in(cx, |view, window, cx| {
        view.open_folder(workspace.path(), window, cx)
            .expect("open folder");
        for panel in [
            SidebarPanel::Git,
            SidebarPanel::Search,
            SidebarPanel::Outline,
            SidebarPanel::Review,
        ] {
            view.show_panel(panel, window, cx);
            assert_eq!(view.panel(), Some(SidebarPanel::Files));
        }
        view.open_file_named("note.md", window, cx)
            .expect("open note");
    });
    cx.run_until_parked();
    let editor = view.read_with(cx, |view, _| view.active_editor().cloned().expect("editor"));
    editor.update(cx, |editor, cx| {
        assert!(editor.insert_text("draft ", cx));
    });
    view.update_in(cx, |view, window, cx| view.show_find(window, cx));
    cx.simulate_input("search phrase");
    cx.executor().advance_clock(pica_ui::findbar::DEBOUNCE);
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| {
        assert_eq!(view.find_bar().expect("find bar").read(cx).counts(cx).0, 1);
        view.hide_find(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| view.save_active(window, cx));
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&path).expect("read saved"),
        original
    );
    editor.update(cx, |editor, cx| {
        assert!(editor.insert_text("saved ", cx));
    });
    view.update_in(cx, |view, window, cx| view.save_active(window, cx));
    cx.run_until_parked();
    let saved = std::fs::read_to_string(&path).expect("read saved");
    assert!(saved.contains("saved "));
    assert!(!saved.contains("draft "));
}
