//! Standalone text, media and unsupported resources use the same workbench
//! router. FakeBackend verifies host state and commands, never real decoding.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, SelectionSet, TextSource};
use pica_editor::ProjectionPolicy;
use pica_media::fake::FakeBackend;
use pica_media::{Command, OpenError, PlaybackState};
use pica_settings::{
    PaneSession, ResourcePosition, SessionState, TabSession, TextPosition,
    ViewPosition as SavedPosition, session_path,
};
use pica_ui::{ResourceView, Theme, WorkbenchView};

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

fn workbench<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
    sessions: Option<&Path>,
) -> (Entity<WorkbenchView>, &'a mut VisualTestContext) {
    let (view, cx) = workbench_pending(cx, root, sessions);
    cx.run_until_parked();
    (view, cx)
}

/// Opens a workbench without completing background classification, for tests
/// that must cancel an in-flight restore or reopen deterministically.
fn workbench_pending<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
    sessions: Option<&Path>,
) -> (Entity<WorkbenchView>, &'a mut VisualTestContext) {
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
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = root.to_path_buf();
    let sessions = sessions.map(Path::to_path_buf);
    view.update_in(visual, |view, window, cx| {
        if let Some(sessions) = sessions {
            view.enable_session_restore(sessions);
        }
        view.open_folder(&root, window, cx).expect("open folder");
    });
    (view, visual)
}

fn schedule_open(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, name: &str) {
    view.update_in(cx, |view, window, cx| {
        view.open_named(name, window, cx).expect("open resource")
    });
}

fn open(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, name: &str) {
    schedule_open(view, cx, name);
    cx.run_until_parked();
}

fn active_resource(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
) -> Entity<ResourceView> {
    view.read_with(cx, |view, _| {
        view.active_resource().cloned().expect("active resource")
    })
}

fn command(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, command: Command) {
    active_resource(view, cx).update(cx, |resource, cx| {
        resource.command_for_test(command, cx);
        resource.poll_for_test(cx);
    });
}

fn poll(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) {
    active_resource(view, cx).update(cx, |resource, cx| resource.poll_for_test(cx));
}

fn assert_position(backend: &FakeBackend, index: usize, expected: Duration) {
    let actual = backend.position(index).expect("player position");
    assert!(
        actual.abs_diff(expected) < Duration::from_micros(10),
        "player {index} was at {actual:?}, expected {expected:?}"
    );
}

fn document_text(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        let doc = view.active_document().expect("active document");
        let document = view
            .model()
            .expect("model")
            .read(cx)
            .document(doc)
            .expect("document");
        document
            .text()
            .slice(BufferOffset::ZERO..document.text().end())
            .into_owned()
    })
}

fn router_counts(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> (usize, usize) {
    view.read_with(cx, |view, _| view.resource_router_counts_for_test())
}

fn rename(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, from: &str, to: &str) {
    let (files, path) = view.read_with(cx, |view, cx| {
        let model = view.model().expect("model");
        (
            view.files().cloned().expect("files"),
            model.read(cx).session().resolve(from).expect("source"),
        )
    });
    files.update_in(cx, |files, window, cx| files.start_rename(path, window, cx));
    let field = files.read_with(cx, |files, _| {
        files.name_field().expect("rename field").clone()
    });
    cx.update(|window, cx| {
        field.update(cx, |field, cx| field.set_text(to.to_owned(), window, cx));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn plain_text_uses_raw_source_and_never_dispatches_markdown_shortcuts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("笔记.txt"), "- item").expect("text");
    let (view, cx) = workbench(cx, dir.path(), None);
    let settings = view.read_with(cx, |view, _| view.settings_manager().clone());
    settings.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("formatter", true);
        manager.save(settings, cx).expect("enable the formatter");
    });
    open(&view, cx, "笔记.txt");
    assert!(cx.update(|window, _| window.try_find(("format-document", 0usize)).is_none()));
    let editor = view.read_with(cx, |view, _| view.active_editor().cloned().expect("editor"));
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    editor.update(cx, |editor, cx| {
        editor.set_projection(ProjectionPolicy::LiveWysiwyg, cx);
        editor.set_selections(SelectionSet::caret(BufferOffset::new(6)), cx);
    });
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    cx.simulate_keystrokes("ctrl-b");
    cx.simulate_keystrokes("shift-alt-f");
    assert_eq!(document_text(&view, cx), "- item");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        document_text(&view, cx),
        "- item\n",
        "plain text Enter adds no list marker"
    );
    view.update_in(cx, |view, window, cx| {
        view.show_find(window, cx);
        assert!(view.find_visible());
        view.save_active(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        std::fs::read(dir.path().join("笔记.txt")).expect("saved text"),
        "- item\n".as_bytes()
    );
    let doc = view.read_with(cx, |view, _| view.active_document().expect("document"));
    view.update(cx, |view, cx| {
        view.save_as_path(doc, &dir.path().join("副本.txt"), cx)
            .expect("save source text as");
    });
    assert_eq!(
        std::fs::read(dir.path().join("副本.txt")).expect("saved copy"),
        "- item\n".as_bytes()
    );
}

#[gpui::test]
fn images_and_binary_get_stable_readonly_pages_without_document_sessions(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("blob.dat"), [0x61, 0, 0xff]).expect("binary");
    std::fs::write(dir.path().join("image.mp4"), png()).expect("image");
    let mut preview = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(2, 2)
        .write_to(&mut preview, image::ImageFormat::Png)
        .expect("valid PNG");
    std::fs::write(dir.path().join("图像🙂.png"), preview.into_inner()).expect("preview");
    let (view, cx) = workbench(cx, dir.path(), None);
    for (name, status) in [
        ("blob.dat", Some("resource.binary_nul")),
        ("image.mp4", Some("resource.image_failed")),
        ("图像🙂.png", None),
    ] {
        open(&view, cx, name);
        let resource = active_resource(&view, cx);
        assert_eq!(
            resource.read_with(cx, |resource, _| resource.path().as_str().to_owned()),
            name
        );
        assert_eq!(
            resource
                .read_with(cx, |resource, _| resource.status_for_test())
                .as_deref(),
            status
        );
        view.read_with(cx, |view, cx| {
            assert!(view.active_document().is_none());
            let model = view.model().expect("model");
            let path = model.read(cx).session().resolve(name).expect("path");
            assert!(model.read(cx).session().find_open(&path).is_none());
        });
    }
}

#[gpui::test]
fn image_arrows_and_buttons_reuse_one_preview_in_a_narrow_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let mut preview = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(2, 2)
        .write_to(&mut preview, image::ImageFormat::Png)
        .expect("valid PNG");
    let note = "# 笔记\n\n![首张](a.PNG)\n";
    for (name, bytes) in [
        ("a.PNG", preview.get_ref().as_slice()),
        ("b.png", b"not an image".as_slice()),
        ("hidden.png", preview.get_ref().as_slice()),
        ("图像🙂.png", preview.get_ref().as_slice()),
        ("note.md", note.as_bytes()),
        (".gitignore", b"hidden.png\n".as_slice()),
    ] {
        std::fs::write(dir.path().join(name), bytes).expect("fixture");
    }
    std::fs::create_dir(dir.path().join("subdir")).expect("subdir");
    std::fs::write(dir.path().join("subdir/only.png"), preview.into_inner()).expect("image");
    let (view, cx) = workbench(cx, dir.path(), None);
    cx.simulate_resize(size(px(520.0), px(620.0)));
    open(&view, cx, "note.md");
    open(&view, cx, "a.PNG");
    cx.simulate_keystrokes("left");
    assert_image_path(&view, cx, "a.PNG");
    cx.update(|window, cx| window.render_frame(cx));
    let next = cx.update(|window, _| window.find_by_label("Next image").bounds().center());
    cx.simulate_click(next, Modifiers::default());
    cx.run_until_parked();
    assert_image_path(&view, cx, "图像🙂.png");
    cx.simulate_keystrokes("right");
    assert_image_path(&view, cx, "图像🙂.png");
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert_image_path(&view, cx, "a.PNG");
    assert_eq!(
        view.read_with(cx, |view, _| view.resource_router_counts_for_test()),
        (0, 0)
    );
    view.update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    assert_eq!(document_text(&view, cx), note);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("note.md")).expect("unchanged"),
        note
    );

    open(&view, cx, "subdir/only.png");
    cx.simulate_keystrokes("left right");
    cx.run_until_parked();
    assert_image_path(&view, cx, "subdir/only.png");
}

#[gpui::test]
fn image_pinch_and_trackpad_swipe_use_the_same_preview_tab(cx: &mut TestAppContext) {
    use gpui::{PinchEvent, ScrollDelta, ScrollEvent, TouchPhase, point};

    let dir = tempfile::tempdir().expect("dir");
    for file in ["a.png", "b.png", "c.png"] {
        image::RgbaImage::new(32, 32)
            .save(dir.path().join(file))
            .expect("image");
    }
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "a.png");
    cx.update(|window, cx| window.render_frame(cx));
    let position = cx.update(|window, _| window.find("resource-image-view").bounds().center());
    let scroll = |cx: &mut VisualTestContext, phase, x, y| {
        cx.simulate_event(ScrollEvent {
            position,
            touch_phase: phase,
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            ..ScrollEvent::default()
        });
    };
    scroll(cx, TouchPhase::Started, 0.0, 0.0);
    scroll(cx, TouchPhase::Moved, -80.0, 80.0);
    scroll(cx, TouchPhase::Ended, 0.0, 0.0);
    assert_image_path(&view, cx, "a.png");

    let pinch = |cx: &mut VisualTestContext, delta| {
        cx.simulate_event(PinchEvent {
            position,
            delta,
            phase: TouchPhase::Moved,
            ..PinchEvent::default()
        });
        cx.update(|window, cx| window.render_frame(cx));
    };
    pinch(cx, 1.0);
    scroll(cx, TouchPhase::Started, 0.0, 0.0);
    scroll(cx, TouchPhase::Moved, -120.0, 0.0);
    scroll(cx, TouchPhase::Ended, 0.0, 0.0);
    assert_image_path(&view, cx, "a.png");

    pinch(cx, -0.5);
    scroll(cx, TouchPhase::Started, 0.0, 0.0);
    scroll(cx, TouchPhase::Moved, -80.0, 2.0);
    cx.run_until_parked();
    assert_image_path(&view, cx, "b.png");
    scroll(cx, TouchPhase::Ended, 0.0, 0.0);
    scroll(cx, TouchPhase::Moved, -120.0, 0.0);
    cx.run_until_parked();
    assert_image_path(&view, cx, "b.png");
    assert_eq!(
        view.read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["b.png"],
    );
}

fn assert_image_path(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, expected: &str) {
    assert_eq!(
        active_resource(view, cx).read_with(cx, |resource, _| resource.path().to_string()),
        expected
    );
}

#[gpui::test]
fn file_tree_can_explicitly_play_a_media_file_and_repeat_the_action(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("声音 🙂.WAV"), wav()).expect("audio");
    std::fs::write(dir.path().join("note.md"), "note").expect("notes");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    for _ in 0..2 {
        cx.update(|window, cx| window.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        let play = cx.update(|window, _| window.find_by_label("Open and Play").bounds().center());
        cx.simulate_click(play, Modifiers::default());
        cx.run_until_parked();
        poll(&view, cx);
        assert!(backend.is_playing(0));
        assert_eq!(backend.live_players(), 1);
    }
    open(&view, cx, "note.md");
    assert!(!backend.is_playing(0));
    open(&view, cx, "声音 🙂.WAV");
    assert!(!backend.is_playing(0));
}

#[gpui::test]
fn standalone_media_pauses_when_hidden_and_split_players_are_independent(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("声音 🙂.bin"), wav()).expect("audio");
    std::fs::write(dir.path().join("note.txt"), "note").expect("text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "声音 🙂.bin");
    assert_eq!(backend.live_players(), 1);
    assert!(!backend.is_playing(0), "opening never auto-plays");
    command(&view, cx, Command::TogglePlay);
    backend.advance(Duration::from_secs(7));
    poll(&view, cx);
    assert_position(&backend, 0, Duration::from_secs(7));

    open(&view, cx, "note.txt");
    assert!(!backend.is_playing(0), "hiding the tab paused it");
    assert_eq!(
        backend.live_players(),
        1,
        "hiding does not churn the backend"
    );
    open(&view, cx, "声音 🙂.bin");
    assert!(!backend.is_playing(0), "returning does not resume");
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    command(&view, cx, Command::SeekBy(0));
    assert_eq!(backend.live_players(), 2);
    assert_position(&backend, 1, Duration::from_secs(7));
    assert!(
        !backend.is_playing(1),
        "the split starts paused at the old position"
    );
    command(&view, cx, Command::TogglePlay);
    assert!(backend.is_playing(1));
    assert!(!backend.is_playing(0), "the source pane stays independent");
}

#[gpui::test]
fn navigation_and_reopen_closed_restore_media_position_without_playing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.wav"), wav()).expect("audio");
    std::fs::write(dir.path().join("note.txt"), "note").expect("text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "a.wav");
    command(&view, cx, Command::SeekBy(10));
    open(&view, cx, "note.txt");
    view.update_in(cx, |view, window, cx| view.go_back(window, cx));
    cx.run_until_parked();
    assert_eq!(
        active_resource(&view, cx).read_with(cx, |resource, _| resource.path().as_str().to_owned()),
        "a.wav"
    );
    assert_position(&backend, 0, Duration::from_secs(10));
    assert!(!backend.is_playing(0));
    view.update_in(cx, |view, window, cx| view.go_forward(window, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.active_editor().is_some()));

    open(&view, cx, "a.wav");
    view.update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 0, "closing released the player");
    view.update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    command(&view, cx, Command::SeekBy(0));
    assert_eq!(backend.live_players(), 1);
    assert_position(&backend, 1, Duration::from_secs(10));
    assert!(!backend.is_playing(1));
}

#[gpui::test]
fn backend_failure_and_external_reclassification_never_fall_back_to_source(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("a.wav");
    std::fs::write(&path, wav()).expect("audio");
    let backend = FakeBackend::new();
    backend.fail_next_open(OpenError::Unsupported("test codec".into()));
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "a.wav");
    assert_eq!(
        active_resource(&view, cx)
            .read_with(cx, |resource, _| resource.status_for_test())
            .as_deref(),
        Some("media.unsupported")
    );
    assert!(view.read_with(cx, |view, _| view.active_document().is_none()));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 1, "explicit Retry opens once");
    assert!(!backend.is_playing(0));

    command(&view, cx, Command::TogglePlay);
    assert!(backend.is_playing(0));
    std::fs::write(&path, "now plain 中文 🙂\r\ntext\r\n").expect("replace with text");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    cx.run_until_parked();
    assert_eq!(
        backend.live_players(),
        0,
        "old frames and player were released first"
    );
    assert_eq!(document_text(&view, cx), "now plain 中文 🙂\r\ntext\r\n");
    let editor = view.read_with(cx, |view, _| {
        view.active_editor().cloned().expect("text editor")
    });
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
}

fn saved_text(path: &str) -> TabSession {
    TabSession {
        path: path.to_owned(),
        view: SavedPosition::Text(TextPosition {
            anchor: 0,
            head: 0,
            scroll_offset: 0,
            scroll_y: 0.0,
            markdown_view: None,
        }),
    }
}

fn saved_resource(path: &str) -> TabSession {
    TabSession {
        path: path.to_owned(),
        view: SavedPosition::Resource(ResourcePosition::new(Some(10_000))),
    }
}

#[gpui::test]
fn session_restore_reclassifies_media_and_restores_its_paused_position(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let sessions = tempfile::tempdir().expect("sessions");
    std::fs::write(dir.path().join("a.wav"), wav()).expect("audio");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), Some(sessions.path()));
    open(&view, cx, "a.wav");
    command(&view, cx, Command::SeekBy(10));
    view.update(cx, |view, cx| view.save_session(cx));
    cx.update(|window, _| window.remove_window());
    drop(view);

    let (view, cx) = workbench(cx, dir.path(), Some(sessions.path()));
    command(&view, cx, Command::SeekBy(0));
    let resource = active_resource(&view, cx);
    let position = resource
        .read_with(cx, |resource, _| resource.snapshot_for_test())
        .map(|snapshot| snapshot.position)
        .expect("restored position");
    assert!(
        position.abs_diff(Duration::from_secs(10)) < Duration::from_millis(2),
        "{position:?}"
    );
    assert_eq!(
        resource
            .read_with(cx, |resource, _| resource.snapshot_for_test())
            .map(|snapshot| snapshot.state),
        Some(PlaybackState::Paused)
    );
}

#[gpui::test]
fn cancelling_a_restored_resource_pane_finishes_restore_and_ignores_late_results(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("dir");
    let sessions = tempfile::tempdir().expect("sessions");
    let root = dir.path().canonicalize().expect("canonical root");
    std::fs::write(root.join("note.md"), "# Note\n").expect("note");
    std::fs::write(root.join("a.wav"), wav()).expect("audio");
    SessionState::new(
        vec![
            PaneSession {
                tabs: vec![saved_text("note.md")],
                active: Some(0),
            },
            PaneSession {
                tabs: vec![saved_resource("a.wav")],
                active: Some(0),
            },
        ],
        1,
    )
    .save(&session_path(sessions.path(), &root))
    .expect("save restore fixture");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));

    let (view, cx) = workbench_pending(cx, &root, Some(sessions.path()));
    assert!(view.read_with(cx, |view, _| view.session_restoring_for_test()));
    assert_eq!(router_counts(&view, cx), (1, 0));
    view.update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    assert!(!view.read_with(cx, |view, _| view.session_restoring_for_test()));
    assert_eq!(router_counts(&view, cx), (0, 0));
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 1);

    cx.executor().advance_clock(Duration::from_secs(31));
    cx.run_until_parked();
    assert_eq!(
        backend.live_players(),
        0,
        "the cancelled result never opens"
    );
    assert_eq!(router_counts(&view, cx), (0, 0));
}

#[gpui::test]
fn replacing_a_workspace_during_restore_does_not_block_the_new_sessions_saves(
    cx: &mut TestAppContext,
) {
    let old = tempfile::tempdir().expect("old workspace");
    let new = tempfile::tempdir().expect("new workspace");
    let sessions = tempfile::tempdir().expect("sessions");
    let old_root = old.path().canonicalize().expect("canonical old root");
    let new_root = new.path().canonicalize().expect("canonical new root");
    std::fs::write(old_root.join("a.wav"), wav()).expect("audio");
    std::fs::write(new_root.join("note.txt"), "new text").expect("text");
    SessionState::new(
        vec![PaneSession {
            tabs: vec![saved_resource("a.wav")],
            active: Some(0),
        }],
        0,
    )
    .save(&session_path(sessions.path(), &old_root))
    .expect("save restore fixture");

    let (view, cx) = workbench_pending(cx, &old_root, Some(sessions.path()));
    assert!(view.read_with(cx, |view, _| view.session_restoring_for_test()));
    view.update_in(cx, |view, window, cx| {
        view.open_folder(&new_root, window, cx)
            .expect("replace restoring workspace")
    });
    assert!(!view.read_with(cx, |view, _| view.session_restoring_for_test()));
    assert_eq!(router_counts(&view, cx), (0, 0));
    cx.executor().advance_clock(Duration::from_secs(31));
    cx.run_until_parked();
    open(&view, cx, "note.txt");
    assert_eq!(document_text(&view, cx), "new text");
}

#[gpui::test]
fn cancelling_a_reopen_restores_its_closed_tab_before_late_results_arrive(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.wav"), wav()).expect("audio");
    std::fs::write(dir.path().join("note.txt"), "note").expect("text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "a.wav");
    view.update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    assert_eq!(router_counts(&view, cx), (0, 1));
    open(&view, cx, "note.txt");
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    view.update_in(cx, |view, window, cx| view.focus_pane(0, window, cx));

    view.update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    assert_eq!(router_counts(&view, cx), (1, 0));
    view.update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    assert_eq!(
        router_counts(&view, cx),
        (0, 2),
        "the pending media and the pane's text tab both remain reopenable"
    );
    cx.executor().advance_clock(Duration::from_secs(31));
    cx.run_until_parked();
    assert_eq!(
        backend.live_players(),
        0,
        "the cancelled result never opens"
    );

    view.update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(
        active_resource(&view, cx).read_with(cx, |resource, _| resource.path().as_str().to_owned()),
        "a.wav"
    );
    assert_eq!(router_counts(&view, cx), (0, 1));
}

#[gpui::test]
fn duplicate_requests_share_work_and_timeouts_preserve_closed_tabs(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.wav"), wav()).expect("audio");
    for index in 0..64 {
        std::fs::write(dir.path().join(format!("pending-{index}.txt")), "text").expect("text");
    }
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);

    schedule_open(&view, cx, "a.wav");
    schedule_open(&view, cx, "a.wav");
    assert_eq!(
        router_counts(&view, cx),
        (1, 0),
        "same-path work is deduplicated"
    );
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 1);
    view.update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(router_counts(&view, cx), (0, 1));

    for index in 0..64 {
        schedule_open(&view, cx, &format!("pending-{index}.txt"));
    }
    assert_eq!(router_counts(&view, cx), (64, 1));
    view.update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    assert_eq!(
        router_counts(&view, cx),
        (64, 1),
        "a full queue does not consume the closed-tab entry"
    );

    view.update(cx, |view, cx| view.expire_resource_opens_for_test(cx));
    cx.executor().advance_clock(Duration::from_secs(31));
    cx.run_until_parked();
    assert_eq!(
        router_counts(&view, cx),
        (0, 1),
        "expiry removes pending work and ignores its late result"
    );
    assert!(
        view.read_with(cx, |view, _| view.active_document().is_none()
            && view.active_resource().is_none())
    );

    view.update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(
        active_resource(&view, cx).read_with(cx, |resource, _| resource.path().as_str().to_owned()),
        "a.wav"
    );
    assert_eq!(router_counts(&view, cx), (0, 0));
}

#[gpui::test]
fn resource_rename_delete_and_recreate_release_obsolete_players(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let original = dir.path().join("原 文件.wav");
    std::fs::write(&original, wav()).expect("audio");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "原 文件.wav");
    command(&view, cx, Command::SeekBy(10));
    command(&view, cx, Command::TogglePlay);

    rename(&view, cx, "原 文件.wav", "新 🙂.wav");
    assert_eq!(
        active_resource(&view, cx).read_with(cx, |resource, _| resource.path().as_str().to_owned()),
        "新 🙂.wav"
    );
    assert_eq!(backend.live_players(), 1, "rename opens the new URL once");
    assert!(!backend.is_playing(1));
    poll(&view, cx);
    assert_position(&backend, 1, Duration::from_secs(10));

    std::fs::remove_file(dir.path().join("新 🙂.wav")).expect("delete");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 0);
    assert_eq!(
        active_resource(&view, cx)
            .read_with(cx, |resource, _| resource.status_for_test())
            .as_deref(),
        Some("media.missing")
    );

    std::fs::write(dir.path().join("新 🙂.wav"), png()).expect("recreate as image");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    // A second notification must supersede, rather than publish, the first
    // generation. Both classifications observe the same recreated path.
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 0);
    assert_eq!(
        active_resource(&view, cx)
            .read_with(cx, |resource, _| resource.status_for_test())
            .as_deref(),
        Some("resource.image_failed")
    );

    std::fs::write(dir.path().join("新 🙂.wav"), "文本 🙂\r\n").expect("recreate as text");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    cx.run_until_parked();
    assert_eq!(document_text(&view, cx), "文本 🙂\r\n");
    assert_eq!(backend.live_players(), 0);
}

#[gpui::test]
fn stale_workspace_and_pane_results_never_publish_elsewhere(cx: &mut TestAppContext) {
    let old = tempfile::tempdir().expect("old workspace");
    let new = tempfile::tempdir().expect("new workspace");
    std::fs::write(old.path().join("a.wav"), wav()).expect("old audio");
    std::fs::write(new.path().join("note.txt"), "new").expect("new text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, old.path(), None);
    schedule_open(&view, cx, "a.wav");
    let new_root = new.path().to_path_buf();
    view.update_in(cx, |view, window, cx| {
        view.open_folder(&new_root, window, cx)
            .expect("replace workspace")
    });
    cx.run_until_parked();
    assert_eq!(router_counts(&view, cx), (0, 0));
    assert_eq!(backend.live_players(), 0);
    assert!(view.read_with(cx, |view, _| view.active_resource().is_none()));

    open(&view, cx, "note.txt");
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    std::fs::write(new.path().join("a.wav"), wav()).expect("new audio");
    schedule_open(&view, cx, "a.wav");
    assert_eq!(router_counts(&view, cx).0, 1);
    view.update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 1);
    assert_eq!(
        router_counts(&view, cx),
        (0, 1),
        "closing the pane remembers its text tab"
    );
    assert_eq!(backend.live_players(), 0);
    assert_eq!(document_text(&view, cx), "new");
}

#[gpui::test]
fn clean_source_becoming_media_replaces_every_pane_without_a_document_session(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "clean text").expect("text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "note.txt");
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 2);

    std::fs::write(&path, wav()).expect("replace with audio");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    cx.run_until_parked();
    assert_eq!(backend.live_players(), 2, "each visible pane owns a player");
    assert!(!backend.is_playing(0) && !backend.is_playing(1));
    for pane in [1, 0] {
        view.update_in(cx, |view, window, cx| view.focus_pane(pane, window, cx));
        assert_eq!(
            active_resource(&view, cx)
                .read_with(cx, |resource, _| resource.path().as_str().to_owned()),
            "note.txt"
        );
    }
    view.read_with(cx, |view, cx| {
        let session = view.model().expect("model").read(cx);
        let path = session.session().resolve("note.txt").expect("path");
        assert!(session.session().find_open(&path).is_none());
        assert!(view.active_document().is_none());
    });
}

#[gpui::test]
fn closing_the_scheduling_pane_keeps_a_shared_external_reclassification_alive(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "clean text").expect("text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "note.txt");
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));

    std::fs::write(&path, wav()).expect("replace with audio");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    assert_eq!(router_counts(&view, cx).0, 1, "classification is pending");
    view.update_in(cx, |view, window, cx| {
        view.focus_pane(0, window, cx);
        view.close_active_pane(window, cx);
    });
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 1);
    assert_eq!(
        router_counts(&view, cx).0,
        1,
        "the surviving shared editor retains the document-level operation"
    );
    cx.run_until_parked();

    assert_eq!(backend.live_players(), 1);
    assert_eq!(
        active_resource(&view, cx).read_with(cx, |resource, _| resource.path().as_str().to_owned()),
        "note.txt"
    );
    view.read_with(cx, |view, cx| {
        let session = view.model().expect("model").read(cx);
        let path = session.session().resolve("note.txt").expect("path");
        assert!(session.session().find_open(&path).is_none());
        assert!(view.active_document().is_none());
    });
}

#[gpui::test]
fn an_edit_during_source_reclassification_preserves_the_dirty_document(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "clean text").expect("text");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, cx) = workbench(cx, dir.path(), None);
    open(&view, cx, "note.txt");
    let editor = view.read_with(cx, |view, _| view.active_editor().cloned().expect("editor"));
    let doc = view.read_with(cx, |view, _| view.active_document().expect("document"));
    editor.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(10)), cx);
    });

    std::fs::write(&path, wav()).expect("replace with audio");
    view.update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    assert_eq!(router_counts(&view, cx).0, 1, "classification is pending");
    cx.simulate_keystrokes("x");
    cx.run_until_parked();

    assert_eq!(document_text(&view, cx), "clean textx");
    assert!(view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
    assert!(view.read_with(cx, |view, _| view.active_resource().is_none()));
    assert_eq!(backend.live_players(), 0);
}

#[gpui::test]
fn an_explicit_gitignored_media_open_reappears_paused_after_session_restore(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("dir");
    let sessions = tempfile::tempdir().expect("sessions");
    let media = "声音 🙂.wav";
    std::fs::write(dir.path().join(".gitignore"), "*.wav\n").expect("ignore");
    std::fs::write(dir.path().join(media), wav()).expect("media");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| pica_ui::media::install_backend(Rc::new(installed), cx));
    let (view, visual) = workbench(cx, dir.path(), Some(sessions.path()));
    view.read_with(visual, |view, cx| {
        assert!(view.files().expect("file tree").read(cx).rows().is_empty());
    });
    open(&view, visual, media);
    assert_eq!(backend.live_players(), 1);
    view.update(visual, |view, cx| view.save_session(cx));
    visual.update(|window, _| window.remove_window());
    let (restored, visual) = workbench(cx, dir.path(), Some(sessions.path()));
    assert_eq!(
        active_resource(&restored, visual)
            .read_with(visual, |resource, _| resource.path().to_string()),
        media
    );
    assert!(!backend.is_playing(1));
}
