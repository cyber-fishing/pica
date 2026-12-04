//! Quick open and the tab number keys, driven through the workbench.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_ui::quick_open::QuickOpen;
use pica_ui::{Theme, WorkbenchView};

const PRIMARY: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    populate(dir.path());
    launch(dir, cx)
}

fn populate(root: &std::path::Path) {
    let dir = root;
    std::fs::create_dir_all(dir.join("读书 笔记")).expect("dir");
    std::fs::create_dir_all(dir.join("target")).expect("dir");
    std::fs::write(dir.join(".gitignore"), "target/\n").expect("gitignore");
    std::fs::write(dir.join("target/ignored.md"), "# no").expect("ignored");
    std::fs::write(dir.join("a.md"), "# Alpha\n").expect("a");
    std::fs::write(dir.join("b.md"), "# Beta\n").expect("b");
    std::fs::write(dir.join("c.md"), "# Gamma\n").expect("c");
    std::fs::write(dir.join("读书 笔记/第一章.md"), "# 第一章\n").expect("cjk");
    std::fs::write(dir.join("deck.pdf"), "%PDF-1.4").expect("pdf");
    std::fs::write(dir.join("secret.txt"), "no").expect("txt");
}

fn launch(dir: tempfile::TempDir, cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("workspace_tools", true);
            manager.save(settings, cx).expect("enable test plugins");
        });
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_app_actions(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    // Focus-out events are only delivered to an active window.
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    (Fixture { _dir: dir, view }, visual)
}

fn open_file(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(name, window, cx)
        })
        .expect("open");
    cx.run_until_parked();
}

fn active_name(fx: &Fixture, cx: &mut VisualTestContext) -> Option<String> {
    fx.view.read_with(cx, |view, cx| {
        let doc = view.active_document()?;
        let model = view.model()?;
        model
            .read(cx)
            .session()
            .document_path(doc)
            .map(|path| path.as_str().to_owned())
    })
}

fn palette(fx: &Fixture, cx: &mut VisualTestContext) -> Option<Entity<QuickOpen>> {
    fx.view.read_with(cx, |view, _| view.quick_open().cloned())
}

fn listed(fx: &Fixture, cx: &mut VisualTestContext) -> Vec<String> {
    let palette = palette(fx, cx).expect("palette is open");
    palette.read_with(cx, |palette, _| {
        palette
            .listed()
            .iter()
            .map(|path| path.as_str().to_owned())
            .collect()
    })
}

#[gpui::test]
fn the_palette_lists_what_the_tree_lists_and_opens_cjk_and_source_matches(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_some(), "the chord opens the palette");
    let all = listed(&fx, cx);
    assert!(all.contains(&"deck.pdf".to_owned()), "{all:?}");
    assert!(all.contains(&"读书 笔记/第一章.md".to_owned()), "{all:?}");
    assert!(!all.iter().any(|path| path.contains("ignored")), "{all:?}");
    assert!(all.contains(&"secret.txt".to_owned()), "{all:?}");
    assert!(!all.iter().any(|path| path == "读书 笔记"), "no folders");

    cx.simulate_input("第一章");
    cx.run_until_parked();
    assert_eq!(listed(&fx, cx), ["读书 笔记/第一章.md"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(palette(&fx, cx).is_none(), "Enter closes the palette");
    assert_eq!(active_name(&fx, cx).as_deref(), Some("读书 笔记/第一章.md"));

    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.simulate_input("secret");
    cx.run_until_parked();
    assert_eq!(listed(&fx, cx), ["secret.txt"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(active_name(&fx, cx).as_deref(), Some("secret.txt"));
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("source editor");
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.projection(cx)),
        pica_editor::ProjectionPolicy::RawSource
    );
}

#[gpui::test]
fn arrows_and_ctrl_chords_move_the_selection_and_escape_restores_focus(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_file(&fx, cx, "a.md");
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    let selected = |fx: &Fixture, cx: &mut VisualTestContext| {
        palette(fx, cx)
            .expect("palette")
            .read_with(cx, |palette, _| palette.selected())
    };
    assert_eq!(selected(&fx, cx), 0);
    cx.simulate_keystrokes("down down");
    assert_eq!(selected(&fx, cx), 2);
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&fx, cx), 1);
    cx.simulate_keystrokes("ctrl-n");
    assert_eq!(selected(&fx, cx), 2);
    cx.simulate_keystrokes("ctrl-p");
    assert_eq!(selected(&fx, cx), 1);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none(), "Escape closes the palette");
    assert_eq!(active_name(&fx, cx).as_deref(), Some("a.md"));
    let focused = cx.update(|window, cx| editor.read(cx).focus().is_focused(window));
    assert!(focused, "focus returns to the editor");
}

#[gpui::test]
fn number_chords_activate_tabs_by_position(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    for name in ["a.md", "b.md", "c.md"] {
        open_file(&fx, cx, name);
    }
    assert_eq!(active_name(&fx, cx).as_deref(), Some("c.md"));
    cx.simulate_keystrokes(&format!("{PRIMARY}-2"));
    assert_eq!(active_name(&fx, cx).as_deref(), Some("b.md"));
    cx.simulate_keystrokes(&format!("{PRIMARY}-1"));
    assert_eq!(active_name(&fx, cx).as_deref(), Some("a.md"));
    cx.simulate_keystrokes(&format!("{PRIMARY}-8"));
    assert_eq!(
        active_name(&fx, cx).as_deref(),
        Some("a.md"),
        "a position past the last tab does nothing"
    );
    cx.simulate_keystrokes(&format!("{PRIMARY}-9"));
    assert_eq!(active_name(&fx, cx).as_deref(), Some("c.md"));
}

/// Opens `name` through the palette, the path every file takes in the UI.
fn open_through_palette(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    cx.simulate_input(name);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(active_name(fx, cx).as_deref(), Some(name));
}

#[gpui::test]
fn files_opened_lately_are_listed_first(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_through_palette(&fx, cx, "c.md");
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    let all = listed(&fx, cx);
    assert_eq!(all.first().map(String::as_str), Some("c.md"), "{all:?}");
    assert_eq!(all.get(1).map(String::as_str), Some("a.md"), "{all:?}");
}

#[gpui::test]
fn a_newer_query_replaces_an_older_ranking(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    let field = palette(&fx, cx).expect("palette");
    cx.simulate_input("第");
    cx.simulate_input("一章");
    cx.run_until_parked();
    assert_eq!(listed(&fx, cx), ["读书 笔记/第一章.md"]);
    drop(field);
}

#[gpui::test]
fn the_palette_says_it_is_scanning_while_the_file_list_loads(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| view.show_quick_open(window, cx));
    let palette = palette(&fx, cx).expect("palette");
    assert!(palette.read_with(cx, |palette, _| palette.is_loading()));
    assert!(
        cx.debug_bounds("quick-open-status:quick_open.scanning")
            .is_some()
    );
    cx.simulate_input("第一章");
    cx.run_until_parked();
    assert!(!palette.read_with(cx, |palette, _| palette.is_loading()));
    assert!(
        cx.debug_bounds("quick-open-status:quick_open.scanning")
            .is_none()
    );
    assert_eq!(
        listed(&fx, cx),
        ["读书 笔记/第一章.md"],
        "what was typed while scanning ranks once the list arrives"
    );
}

#[gpui::test]
fn an_empty_workspace_says_so(cx: &mut TestAppContext) {
    let (fx, cx) = launch(tempfile::tempdir().expect("temp dir"), cx);
    fx.view
        .update_in(cx, |view, window, cx| view.show_quick_open(window, cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("quick-open-status:quick_open.empty_workspace")
            .is_some()
    );

    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| view.show_quick_open(window, cx));
    cx.run_until_parked();
    cx.simulate_input("zzzzqqqq");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("quick-open-status:quick_open.empty")
            .is_some()
    );
}

#[gpui::test]
fn the_palette_closes_when_focus_moves_elsewhere(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    for name in ["a.md", "b.md"] {
        open_file(&fx, cx, name);
    }
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_some());
    cx.simulate_keystrokes(&format!("{PRIMARY}-1"));
    cx.run_until_parked();
    assert!(
        palette(&fx, cx).is_none(),
        "a tab switch closes the palette"
    );
    assert_eq!(active_name(&fx, cx).as_deref(), Some("a.md"));
}

#[gpui::test]
fn opening_another_folder_closes_the_palette(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    let other = tempfile::tempdir().expect("temp dir");
    let root = other.path().to_path_buf();
    fx.view.update_in(cx, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
}

#[gpui::test]
fn zero_file_hits_can_search_for_the_same_text(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    cx.simulate_input("绝无同名的段落");
    cx.run_until_parked();
    assert!(listed(&fx, cx).is_empty());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
    let value = fx.view.read_with(cx, |v, cx| {
        v.search()
            .expect("search")
            .read(cx)
            .field()
            .read(cx)
            .value(cx)
    });
    assert_eq!(value.as_ref(), "绝无同名的段落");
}
