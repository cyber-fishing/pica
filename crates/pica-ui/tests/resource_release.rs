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

fn png() -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    out.extend([0_u8; 24]);
    out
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
fn a_finder_drop_on_a_resource_pane_opens_workspace_files_and_reports_the_rest(
    cx: &mut TestAppContext,
) {
    let dir = fixture_dir();
    let outside = tempfile::tempdir().expect("outside");
    let stray = outside.path().join("陌生 🙂.wav");
    std::fs::write(&stray, wav()).expect("stray");
    let backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    open(&view, cx, "图 🙂.png");

    drop_on_pane(cx, vec![dir.path().join(AUDIO), stray]);

    assert_eq!(backend.live_players(), 1, "the workspace audio opened");
    let message = notice(&view, cx).expect("the outside file is reported");
    assert!(message.contains("陌生 🙂.wav"), "{message}");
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
fn closing_an_image_tab_drops_its_view(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    let _backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    let mut handles = Vec::new();
    for _ in 0..3 {
        open(&view, cx, "图 🙂.png");
        handles.push(weak_active(&view, cx));
        close_active(&view, cx);
    }
    assert!(handles.iter().all(|handle| handle.upgrade().is_none()));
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

    close_active(&second, &mut second_cx);
    assert_eq!(
        backend.live_players(),
        1,
        "closing one window's tab keeps the other"
    );
    assert!(first_tab.upgrade().is_some());

    close_active(&first, &mut first_cx);
    assert_eq!(backend.live_players(), 0);
}

#[gpui::test]
fn a_finder_drop_on_a_plain_text_pane_opens_the_file_instead_of_vanishing(cx: &mut TestAppContext) {
    let dir = fixture_dir();
    std::fs::write(dir.path().join("纯文本.txt"), "文本 🙂\r\n").expect("text");
    let backend = install(cx);
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    open(&view, cx, "纯文本.txt");

    drop_on_pane(cx, vec![dir.path().join(AUDIO)]);

    assert_eq!(backend.live_players(), 1);
    assert!(view.read_with(cx, |view, _| view.active_resource().is_some()));
}
