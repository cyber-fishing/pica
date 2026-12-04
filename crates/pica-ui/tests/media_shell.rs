//! Players are released when their tab closes or the workspace changes
//! (ADR 0004 §2.5).

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::rc::Rc;

use gpui::{
    AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size,
};
use pica_buffer::{BufferOffset, SelectionSet};
use pica_media::fake::FakeBackend;
use pica_ui::{Theme, WorkbenchView};

fn wav() -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend(36_u32.to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend(0_u32.to_le_bytes());
    out
}

fn workbench<'a>(
    cx: &'a mut TestAppContext,
    root: &std::path::Path,
) -> (Entity<WorkbenchView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("media_preview", true);
            settings.plugins.set_enabled("note_media", true);
            manager.save(settings, cx).expect("enable media preview");
        });
        pica_ui::keymap::install(cx);
    });
    let slot: Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = root.to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (view, visual)
}

#[gpui::test]
fn splitting_preserves_the_source_player_and_gives_the_new_pane_its_own(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let markdown = "![x](a.wav)\n\ntail\n";
    std::fs::write(dir.path().join("a.md"), markdown).expect("note");
    std::fs::write(dir.path().join("a.wav"), wav()).expect("wav");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path());
    let files = view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    let index = files
        .read_with(cx, |f, _| {
            f.rows().iter().position(|r| r.entry.name == "a.md")
        })
        .expect("row");
    files.update(cx, |f, cx| f.click_row(index, cx));
    cx.run_until_parked();
    let editor = view
        .read_with(cx, |v, _| v.active_editor().cloned())
        .expect("source editor");
    editor.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(markdown.len())), cx);
    });
    cx.run_until_parked();
    let bounds = editor
        .read_with(cx, |editor, _| editor.first_player_bounds_for_test())
        .expect("source player");
    cx.simulate_click(
        point(
            bounds.origin.x + px(24.0),
            bounds.origin.y + bounds.size.height / 2.0,
        ),
        Modifiers::none(),
    );
    assert!(backend.is_playing(0));

    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 2);
    assert_eq!(backend.opened().len(), 2);
    assert!(backend.is_playing(0), "the source kept playing");
    assert!(!backend.is_playing(1), "the new pane did not inherit play");
}

#[gpui::test]
fn closing_the_tab_releases_the_players(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.md"), "![x](a.wav)\n\ntail\n").expect("note");
    std::fs::write(dir.path().join("a.wav"), wav()).expect("wav");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path());
    let files = view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    let index = files
        .read_with(cx, |f, _| {
            f.rows().iter().position(|r| r.entry.name == "a.md")
        })
        .expect("row");
    files.update(cx, |f, cx| f.click_row(index, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 1, "the embed opened a player");

    let doc = view
        .read_with(cx, |v, _| v.active_document())
        .expect("active document");
    view.update_in(cx, |v, window, cx| v.close_tab(doc, window, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 0, "closing the tab released it");
}
