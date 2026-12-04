//! Finder files dropped on a pane with no Markdown editor to take them: they
//! open in drop order through the same checks as a link, and every file that
//! cannot open is reported in words that say why.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AppContext as _, Entity, ExternalPaths, FileDropEvent, TestAppContext, VisualTestContext,
    point, px, size,
};
use pica_media::fake::FakeBackend;
use pica_ui::{Theme, WorkbenchView};

const BASE: &str = "封面 🙂.png";
const AUDIO: &str = "声音 🙂.wav";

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
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0x20, 0x80, 0xC0, 0xFF]))
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

fn write(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(&path, bytes).expect("fixture");
    path
}

fn workbench(cx: &mut TestAppContext, root: &Path) -> (Entity<WorkbenchView>, VisualTestContext) {
    let backend = FakeBackend::new();
    cx.update(|cx| {
        pica_ui::media::install_backend(Rc::new(backend), cx);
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
        view.open_named(BASE, window, cx).expect("open base");
    });
    visual.run_until_parked();
    (view, visual)
}

fn tabs(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx))
}

fn notice(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> Option<String> {
    let status = view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    status.read_with(cx, |status, _| status.notice().map(str::to_owned))
}

fn drop_on_pane(cx: &mut VisualTestContext, paths: Vec<PathBuf>) {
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

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("dir");
    write(dir.path(), BASE, &png());
    dir
}

#[gpui::test]
fn dropped_files_open_in_drop_order_whatever_their_kind(cx: &mut TestAppContext) {
    let dir = fixture();
    let audio = write(dir.path(), AUDIO, &wav());
    let note = write(dir.path(), "笔记 draft.md", "# 标题 🙂\r\n".as_bytes());
    let image = write(dir.path(), "图 two.png", &png());
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;

    drop_on_pane(cx, vec![audio, note, image]);

    assert_eq!(
        tabs(&view, cx),
        [BASE, AUDIO, "笔记 draft.md", "图 two.png"],
        "one tab per file, in the order they were dropped"
    );
}

#[gpui::test]
fn a_finder_drop_opens_workspace_files_and_reports_outside_ones(cx: &mut TestAppContext) {
    let dir = fixture();
    let audio = write(dir.path(), AUDIO, &wav());
    let outside = tempfile::tempdir().expect("outside");
    let stray = write(outside.path(), "陌生 🙂.wav", &wav());
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;

    drop_on_pane(cx, vec![audio, stray]);

    assert_eq!(tabs(&view, cx), [BASE, AUDIO]);
    let message = notice(&view, cx).expect("the outside file is reported");
    assert!(message.contains("陌生 🙂.wav"), "{message}");
}

#[gpui::test]
fn hidden_git_and_pica_files_are_refused_like_a_link_to_them(cx: &mut TestAppContext) {
    let dir = fixture();
    let refused = [
        write(dir.path(), ".git/提交 🙂.md", b"# x\n"),
        write(dir.path(), ".pica-trash/笔记 a b.md", b"# x\n"),
        write(dir.path(), ".隐藏 dir/资料.pdf", b"%PDF-1.4\n"),
        write(dir.path(), ".私密 🙂.md", b"# x\n"),
    ];
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;

    for path in refused {
        drop_on_pane(cx, vec![path.clone()]);
        let name = path.file_name().expect("name").to_string_lossy();
        assert_eq!(tabs(&view, cx), [BASE], "{name} did not open");
        let message = notice(&view, cx).expect("the refusal is reported");
        assert!(message.contains(name.as_ref()), "{message}");
    }
}

#[gpui::test]
fn open_named_refuses_hidden_markdown_and_pdf(cx: &mut TestAppContext) {
    let dir = fixture();
    write(dir.path(), ".git/提交 🙂.md", b"# x\n");
    write(dir.path(), ".pica-cache/文档 a b.pdf", b"%PDF-1.4\n");
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;

    for name in [".git/提交 🙂.md", ".pica-cache/文档 a b.pdf"] {
        let error = view
            .update_in(cx, |view, window, cx| view.open_named(name, window, cx))
            .expect_err(name);
        assert!(
            matches!(error, pica_ui::ShellError::Hidden { .. }),
            "{name}: {error}"
        );
    }
    let missing = view
        .update_in(cx, |view, window, cx| {
            view.open_named("缺失 🙂.md", window, cx)
        })
        .expect_err("missing");
    assert!(
        matches!(missing, pica_ui::ShellError::Workspace(_)),
        "a missing note is a workspace error, not a hidden one: {missing}"
    );
    assert_eq!(tabs(&view, cx), [BASE]);
}

#[gpui::test]
fn a_dropped_workspace_folder_is_named_as_a_folder(cx: &mut TestAppContext) {
    let dir = fixture();
    let folder = dir.path().join("资料 🙂 dir");
    std::fs::create_dir(&folder).expect("folder");
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;

    drop_on_pane(cx, vec![folder]);

    let args = [("name".to_owned(), "资料 🙂 dir".to_owned())];
    let expected = pica_ui::i18n::text("editor_drop.folder", &args, "");
    let skipped = pica_ui::i18n::text("editor_drop.skipped", &args, "");
    assert!(!expected.is_empty(), "the folder message has its own key");
    assert_ne!(expected, skipped);
    assert_eq!(notice(&view, cx).as_deref(), Some(expected.as_ref()));
    assert_eq!(tabs(&view, cx), [BASE]);
}

#[gpui::test]
fn a_finder_drop_on_a_plain_text_pane_opens_the_file_instead_of_vanishing(cx: &mut TestAppContext) {
    let dir = fixture();
    let audio = write(dir.path(), AUDIO, &wav());
    write(dir.path(), "纯文本.txt", "文本 🙂\r\n".as_bytes());
    let (view, mut cx) = workbench(cx, dir.path());
    let cx = &mut cx;
    view.update_in(cx, |view, window, cx| {
        view.open_named("纯文本.txt", window, cx)
            .expect("open text")
    });
    cx.run_until_parked();

    drop_on_pane(cx, vec![audio]);

    assert_eq!(tabs(&view, cx), [BASE, "纯文本.txt", AUDIO]);
    assert!(view.read_with(cx, |view, _| view.active_resource().is_some()));
}
