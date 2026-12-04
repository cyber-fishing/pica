//! Every route that can open an image, audio or video file reaches the same
//! standalone tab, reports the same failures, and releases its decoder when
//! the tab closes, however often or in however many windows it is opened.
//! Fixtures are tiny synthetic files generated here; FakeBackend counts live
//! players, a weak handle proves the whole resource view is gone.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use std::path::Path;
use std::rc::Rc;

use gpui::{
    AppContext as _, Entity, ExternalPaths, FileDropEvent, TestAppContext, VisualTestContext,
    WeakEntity, point, px, size,
};
use pica_media::fake::FakeBackend;
use pica_ui::{ResourceView, Theme, WorkbenchView};

const AUDIO: &str = "声音 🙂.wav";
const AUDIO_LINK: &str = "%E5%A3%B0%E9%9F%B3%20%F0%9F%99%82.wav";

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

/// A real 1x1 PNG, so the image tab decodes and holds pixels to release.
fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0x20, 0x80, 0xC0, 0xFF]))
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

fn fixture_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join(AUDIO), wav()).expect("audio");
    std::fs::write(dir.path().join("图 🙂.png"), png()).expect("image");
    std::fs::write(
        dir.path().join("note.md"),
        format!("[clip]({AUDIO_LINK})\n"),
    )
    .expect("note");
    dir
}

fn install(cx: &mut TestAppContext) -> FakeBackend {
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    backend
}

fn workbench(cx: &mut TestAppContext, root: &Path) -> (Entity<WorkbenchView>, VisualTestContext) {
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("media_preview", true);
            manager.save(settings, cx).expect("enable media preview");
        });
        pica_ui::keymap::install(cx);
    });
    let slot: Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = root.to_path_buf();
    view.update_in(&mut visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (view, visual)
}

fn open(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, name: &str) {
    view.update_in(cx, |view, window, cx| {
        view.open_named(name, window, cx).expect("open")
    });
    cx.run_until_parked();
}

fn close_active(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
}

fn weak_active(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
) -> WeakEntity<ResourceView> {
    view.read_with(cx, |view, _| {
        view.active_resource().expect("active resource").downgrade()
    })
}

fn notice(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> Option<String> {
    let status = view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    status.read_with(cx, |status, _| status.notice().map(str::to_owned))
}

fn tree_click(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, name: &str) {
    let files = view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let row = files
        .read_with(cx, |files, _| {
            files.rows().iter().position(|row| row.entry.name == name)
        })
        .expect("row");
    files.update(cx, |files, cx| files.click_row(row, cx));
    cx.run_until_parked();
}

fn drop_on_pane(cx: &mut VisualTestContext, paths: Vec<std::path::PathBuf>) {
    let body = cx.debug_bounds("pane-editor-0").expect("pane body");
    let position = point(
        body.origin.x + body.size.width * 0.5,
        body.origin.y + px(80.0),
    );
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths(paths.into_iter().collect()),
    });
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();
}

fn set_preview(cx: &mut VisualTestContext, enabled: bool) {
    cx.update(|_, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("media_preview", enabled);
            manager.save(settings, cx).expect("set media preview");
        });
    });
}

#[gpui::test]
fn disabling_preview_releases_the_player_and_blocks_late_opens(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    let backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    open(&view, cx, "note.md");
    open(&view, cx, AUDIO);
    let tab = weak_active(&view, cx);
    assert_eq!(backend.live_players(), 1);

    set_preview(cx, false);
    cx.run_until_parked();
    assert!(tab.upgrade().is_none());
    assert_eq!(backend.live_players(), 0);

    set_preview(cx, true);
    view.update_in(cx, |view, window, cx| {
        view.open_named(AUDIO, window, cx)
            .expect("start classification");
    });
    set_preview(cx, false);
    set_preview(cx, true);
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 0);
    assert_eq!(backend.opened().len(), 1);

    open(&view, cx, AUDIO);
    assert_eq!(backend.live_players(), 1);
}

#[gpui::test]
fn every_open_route_reaches_the_same_tab_and_player(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    let backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    open(&view, cx, "note.md");
    view.update_in(cx, |view, window, cx| {
        view.open_link(AUDIO_LINK, window, cx)
    });
    cx.run_until_parked();
    let tab = weak_active(&view, cx);
    assert_eq!(backend.opened().len(), 1, "the link opened the player");

    open(&view, cx, AUDIO);
    tree_click(&view, cx, AUDIO);
    drop_on_pane(cx, vec![dir.path().join(AUDIO)]);

    assert_eq!(
        weak_active(&view, cx),
        tab,
        "every route found the same tab"
    );
    assert_eq!(backend.opened().len(), 1, "no route opened a second player");
    assert_eq!(backend.live_players(), 1);
}

#[gpui::test]
fn missing_and_unrecognised_files_give_the_same_feedback_on_every_route(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    std::fs::write(dir.path().join("fake.wav"), [0x61, 0x00, 0xFF]).expect("fake");
    let _backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    open(&view, cx, "note.md");

    view.update_in(cx, |view, window, cx| {
        view.open_link("gone.png", window, cx)
    });
    cx.run_until_parked();
    assert!(notice(&view, cx).is_some_and(|text| text.contains("gone.png")));

    view.update_in(cx, |view, window, cx| {
        view.open_named("gone.mp3", window, cx).expect("scheduled")
    });
    cx.run_until_parked();
    assert!(notice(&view, cx).is_some_and(|text| text.contains("gone.mp3")));

    open(&view, cx, "fake.wav");
    let resource = view.read_with(cx, |view, _| view.active_resource().cloned());
    let status = resource
        .expect("a stable page, never a source fallback")
        .read_with(cx, |resource, _| resource.status_for_test());
    assert_eq!(status.as_deref(), Some("resource.binary_nul"));
}

#[gpui::test]
fn closing_and_reopening_the_same_file_never_accumulates_players(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    let backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    let mut handles = Vec::new();
    for round in 1..=5 {
        open(&view, cx, AUDIO);
        assert_eq!(backend.live_players(), 1, "round {round}");
        handles.push(weak_active(&view, cx));
        close_active(&view, cx);
        assert_eq!(backend.live_players(), 0, "round {round} released it");
    }
    assert_eq!(backend.opened().len(), 5);
    assert!(handles.iter().all(|handle| handle.upgrade().is_none()));
}

#[gpui::test]
fn closing_an_image_tab_releases_its_decoded_pixels(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    let _backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    for round in 1..=3 {
        open(&view, cx, "图 🙂.png");
        let tab = weak_active(&view, cx);
        let pixels = tab
            .upgrade()
            .expect("open tab")
            .read_with(cx, |resource, _| resource.preview_image_for_test())
            .unwrap_or_else(|| panic!("round {round}: the image never decoded"));
        close_active(&view, cx);
        assert!(tab.upgrade().is_none(), "round {round}: the view is gone");
        assert!(
            pixels.upgrade().is_none(),
            "round {round}: the decoded image was released"
        );
    }
}

#[gpui::test]
fn each_window_owns_and_releases_its_own_player(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    let backend = install(cx);
    let (first, mut first_cx) = workbench(cx, dir.path());
    open(&first, &mut first_cx, AUDIO);
    assert_eq!(backend.live_players(), 1);
    let first_tab = weak_active(&first, &mut first_cx);

    let (second, mut second_cx) = workbench(cx, dir.path());
    open(&second, &mut second_cx, AUDIO);
    assert_eq!(backend.live_players(), 2, "windows never share a decoder");
    let second_tab = weak_active(&second, &mut second_cx);
    drop(second);

    second_cx.update(|window, _| window.remove_window());
    second_cx.run_until_parked();
    assert!(
        second_tab.upgrade().is_none(),
        "the closed window's tab is gone"
    );
    assert_eq!(
        backend.live_players(),
        1,
        "closing one window keeps the other's player"
    );
    assert!(first_tab.upgrade().is_some());

    close_active(&first, &mut first_cx);
    assert_eq!(backend.live_players(), 0);
    open(&first, &mut first_cx, AUDIO);
    drop(first);
    first_cx.update(|window, _| window.remove_window());
    first_cx.run_until_parked();
    assert_eq!(
        backend.live_players(),
        0,
        "closing the last window releases it"
    );
}
