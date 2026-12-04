//! Back/forward, reopening closed tabs and the file tree following the active
//! file, against a real workbench window.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use gpui::{
    Entity, Modifiers, MouseButton, MouseDownEvent, NavigationDirection, TestAppContext,
    VisualTestContext, point, px, size,
};
use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_ui::{Theme, WorkbenchView};
use pica_workspace::WorkspacePath;

const NESTED: &str = "项目 笔记/深 层/记录 🙂.md";

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn long_note() -> String {
    let mut text = String::from("# Top\n\n[jump](#target)\n\n");
    for line in 0..40 {
        text.push_str(&format!("line {line} 🙂 内容\n\n"));
    }
    text.push_str("# Target\n\nend\n");
    text
}

fn pdf_bytes() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R] /Count 3 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents 4 0 R >>".to_owned(),
        "<< /Length 0 >>\nstream\n\nendstream".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents 6 0 R >>".to_owned(),
        "<< /Length 0 >>\nstream\n\nendstream".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents 8 0 R >>".to_owned(),
        "<< /Length 0 >>\nstream\n\nendstream".to_owned(),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    bytes.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("项目 笔记/深 层")).expect("dirs");
    std::fs::write(dir.path().join("a.md"), long_note()).expect("a");
    std::fs::write(dir.path().join("b.md"), "# b\n").expect("b");
    std::fs::write(dir.path().join("c.md"), "# c\n").expect("c");
    std::fs::write(dir.path().join(NESTED), "# nested\n").expect("nested");
    std::fs::write(dir.path().join("deck.pdf"), pdf_bytes()).expect("pdf");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("pdf_reader", true);
            manager.save(settings, cx).expect("enable PDF reader");
        });
        pica_ui::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { dir, view }, visual)
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    fx.view
        .update_in(cx, |view, window, cx| view.open_named(name, window, cx))
        .expect("open");
    cx.run_until_parked();
}

fn back(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view
        .update_in(cx, |view, window, cx| view.go_back(window, cx));
    cx.run_until_parked();
}

fn forward(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view
        .update_in(cx, |view, window, cx| view.go_forward(window, cx));
    cx.run_until_parked();
}

/// The workspace path of the active tab, Markdown or PDF.
fn active_path(fx: &Fixture, cx: &mut VisualTestContext) -> Option<String> {
    fx.view.read_with(cx, |view, cx| {
        let model = view.model()?.read(cx);
        if let Some(doc) = view.active_document() {
            return model
                .session()
                .document_path(doc)
                .map(|path| path.as_str().to_owned());
        }
        view.active_pdf()
            .map(|pdf| pdf.read(cx).path().as_str().to_owned())
    })
}

fn caret(fx: &Fixture, cx: &mut VisualTestContext) -> BufferOffset {
    fx.view.read_with(cx, |view, cx| {
        view.active_editor()
            .expect("editor")
            .read(cx)
            .selections(cx)
            .primary()
            .head
    })
}

fn move_caret(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) {
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    let offset = BufferOffset::new(offset);
    editor.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::single(Selection::new(offset, offset)), cx);
    });
    cx.run_until_parked();
}

fn workspace_path(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> WorkspacePath {
    fx.view
        .read_with(cx, |view, cx| {
            view.model()
                .expect("model")
                .read(cx)
                .session()
                .resolve(name)
        })
        .expect("path")
}

#[gpui::test]
fn back_and_forward_walk_between_documents(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    open(&fx, cx, "c.md");
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    forward(&fx, cx);
    forward(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("c.md"));
    forward(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("c.md"));
}

#[gpui::test]
fn a_link_jump_inside_a_document_is_a_place_to_return_to(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    move_caret(&fx, cx, 8);
    fx.view.update_in(cx, |view, window, cx| {
        view.open_link("#target", window, cx);
    });
    cx.run_until_parked();
    let target = caret(&fx, cx);
    assert!(target > BufferOffset::new(400), "{target:?}");

    back(&fx, cx);
    assert_eq!(caret(&fx, cx), BufferOffset::new(8));
    forward(&fx, cx);
    assert_eq!(caret(&fx, cx), target);
}

#[gpui::test]
fn a_link_to_another_file_is_followed_back_to_the_caret(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    move_caret(&fx, cx, 6);
    fx.view.update_in(cx, |view, window, cx| {
        view.open_link("b.md", window, cx);
    });
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    assert_eq!(caret(&fx, cx), BufferOffset::new(6));
}

#[gpui::test]
fn a_large_caret_jump_is_a_place_but_a_small_move_is_not(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    move_caret(&fx, cx, 3);
    move_caret(&fx, cx, 20);
    move_caret(&fx, cx, 500);
    assert_eq!(caret(&fx, cx), BufferOffset::new(500));
    back(&fx, cx);
    assert_eq!(caret(&fx, cx), BufferOffset::new(20));
    forward(&fx, cx);
    assert_eq!(caret(&fx, cx), BufferOffset::new(500));
}

#[gpui::test]
fn going_back_skips_deleted_files_and_reopens_closed_ones(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    open(&fx, cx, "c.md");
    std::fs::remove_file(fx.dir.path().join("b.md")).expect("remove");
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));

    forward(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("c.md"));
}

#[gpui::test]
fn going_back_to_a_closed_document_reopens_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    let a = workspace_path(&fx, cx, "a.md");
    let a_doc = fx
        .view
        .read_with(cx, |view, cx| {
            view.model()
                .expect("model")
                .read(cx)
                .session()
                .find_open(&a)
        })
        .expect("a open");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab_now(a_doc, window, cx));
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
}

#[gpui::test]
fn a_position_past_the_end_of_a_shortened_file_is_clamped(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    move_caret(&fx, cx, 600);
    open(&fx, cx, "b.md");
    let doc = fx.view.read_with(cx, |view, _| view.active_document());
    assert!(doc.is_some());
    let a = workspace_path(&fx, cx, "a.md");
    let a_doc = fx
        .view
        .read_with(cx, |view, cx| {
            view.model()
                .expect("model")
                .read(cx)
                .session()
                .find_open(&a)
        })
        .expect("a open");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab_now(a_doc, window, cx));
    std::fs::write(fx.dir.path().join("a.md"), "# short\n").expect("shorten");
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    assert!(caret(&fx, cx) <= BufferOffset::new("# short\n".len()));
}

#[gpui::test]
fn back_and_forward_cover_pdf_pages(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "deck.pdf");
    let pdf = fx
        .view
        .read_with(cx, |view, _| view.active_pdf().cloned())
        .expect("pdf");
    pdf.update(cx, |pdf, cx| pdf.show_page(2, cx));
    cx.run_until_parked();
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    forward(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("deck.pdf"));
    let page = fx.view.read_with(cx, |view, cx| {
        view.active_pdf()
            .and_then(|pdf| pdf.read(cx).current_page())
    });
    assert_eq!(page, Some(2));
}

#[gpui::test]
fn the_chords_and_the_mouse_buttons_navigate(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    let (back_keys, forward_keys) = if cfg!(target_os = "macos") {
        ("cmd-[", "cmd-]")
    } else {
        ("alt-left", "alt-right")
    };
    cx.simulate_keystrokes(back_keys);
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    cx.simulate_keystrokes(forward_keys);
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));

    for (button, expected) in [
        (NavigationDirection::Back, "a.md"),
        (NavigationDirection::Forward, "b.md"),
    ] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Navigate(button),
            position: point(px(700.0), px(300.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert_eq!(active_path(&fx, cx).as_deref(), Some(expected));
    }
}

#[gpui::test]
fn reopening_a_closed_tab_returns_it_to_its_pane_at_its_position(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    open(&fx, cx, "b.md");
    move_caret(&fx, cx, 3);
    open(&fx, cx, "c.md");
    let pane = fx
        .view
        .read_with(cx, |view, _| view.active_pane_index())
        .expect("pane");
    assert_eq!(pane, 1);
    let b_path = workspace_path(&fx, cx, "b.md");
    let b = fx
        .view
        .read_with(cx, |view, cx| {
            view.model()
                .expect("model")
                .read(cx)
                .session()
                .find_open(&b_path)
        })
        .expect("b open");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab_now(b, window, cx));
    cx.run_until_parked();
    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(0, window, cx));
    cx.run_until_parked();

    fx.view
        .update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    let (active_pane, tabs) = fx.view.read_with(cx, |view, cx| {
        let model = view.model().expect("model").read(cx);
        let names: Vec<String> = view
            .pane_tabs(1)
            .expect("pane 1")
            .iter()
            .filter_map(|doc| model.session().document_path(*doc))
            .map(|path| path.as_str().to_owned())
            .collect();
        (view.active_pane_index(), names)
    });
    assert_eq!(active_pane, Some(1));
    assert!(tabs.contains(&"b.md".to_owned()), "{tabs:?}");
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
    assert_eq!(caret(&fx, cx), BufferOffset::new(3));
}

#[gpui::test]
fn reopening_uses_the_active_pane_when_the_old_one_is_gone(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    open(&fx, cx, "b.md");
    let b = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("b");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab_now(b, window, cx));
    cx.run_until_parked();
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 1);
    // Closing the pane remembered its remaining tab (a.md) after b.md.
    for _ in 0..2 {
        fx.view
            .update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
        cx.run_until_parked();
    }
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(0)
    );
}

#[gpui::test]
fn the_cmd_shift_t_chord_reopens_and_an_empty_stack_does_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    let keys = if cfg!(target_os = "macos") {
        "cmd-shift-t"
    } else {
        "ctrl-shift-t"
    };
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
    let b = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("b");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab_now(b, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
}

#[gpui::test]
fn the_tree_reveals_a_nested_file_when_its_tab_becomes_active(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let nested = workspace_path(&fx, cx, NESTED);
    let folder = workspace_path(&fx, cx, "项目 笔记/深 层");

    open(&fx, cx, NESTED);
    assert!(files.read_with(cx, |files, _| files.is_expanded(&folder)));
    assert_eq!(
        files.read_with(cx, |files, _| files.selected_path().cloned()),
        Some(nested.clone())
    );

    open(&fx, cx, "a.md");
    files.update(cx, |files, cx| files.collapse_all(cx));
    assert!(!files.read_with(cx, |files, _| files.is_expanded(&folder)));
    fx.view.update_in(cx, |view, window, cx| {
        view.activate_tab_at(Some(0), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some(NESTED));
    assert!(files.read_with(cx, |files, _| files.is_expanded(&folder)));
    assert_eq!(
        files.read_with(cx, |files, _| files.selected_path().cloned()),
        Some(nested)
    );
}

#[gpui::test]
fn the_tree_does_not_reopen_a_folder_the_user_collapsed(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let top = workspace_path(&fx, cx, "项目 笔记");
    open(&fx, cx, NESTED);
    assert!(files.read_with(cx, |files, _| files.is_expanded(&top)));
    files.update(cx, |files, cx| files.collapse_all(cx));
    // The same file stays active through a pane focus and a link to itself.
    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(0, window, cx));
    fx.view.update_in(cx, |view, window, cx| {
        view.open_link("#nothing", window, cx);
    });
    cx.run_until_parked();
    assert!(!files.read_with(cx, |files, _| files.is_expanded(&top)));
}

#[gpui::test]
fn a_new_workspace_starts_with_no_history_or_closed_tabs(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    let b = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("b");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab_now(b, window, cx));
    cx.run_until_parked();

    let other = tempfile::tempdir().expect("other workspace");
    std::fs::write(other.path().join("README.md"), "# readme\n").expect("readme");
    std::fs::write(other.path().join("a.md"), "# other a\n").expect("a");
    std::fs::write(other.path().join("b.md"), "# other b\n").expect("b");
    let root = other.path().to_path_buf();
    fx.view.update_in(cx, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    cx.run_until_parked();
    back(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx), None);
}

#[gpui::test]
fn an_outline_style_jump_right_after_a_tab_switch_keeps_the_arrival(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "b.md");
    open(&fx, cx, "a.md");
    let target = BufferOffset::new(long_note().find("# Target").expect("heading") + 2);
    fx.view.update_in(cx, |view, window, cx| {
        view.open_link("#target", window, cx);
    });
    cx.run_until_parked();
    assert_eq!(caret(&fx, cx), target);
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("a.md"));
    assert_eq!(caret(&fx, cx), BufferOffset::new(0));
    back(&fx, cx);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
}

#[gpui::test]
fn a_reopened_pdf_returns_to_its_page(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "deck.pdf");
    let pdf = fx
        .view
        .read_with(cx, |view, _| view.active_pdf().cloned())
        .expect("pdf");
    pdf.update(cx, |pdf, cx| pdf.show_page(2, cx));
    cx.run_until_parked();
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
    fx.view
        .update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    let page = fx.view.read_with(cx, |view, cx| {
        view.active_pdf()
            .and_then(|pdf| pdf.read(cx).current_page())
    });
    assert_eq!(page, Some(2));
}

#[gpui::test]
fn tabs_closed_with_their_pane_can_be_reopened(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    open(&fx, cx, "b.md");
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 1);
    fx.view
        .update_in(cx, |view, window, cx| view.reopen_closed_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(active_path(&fx, cx).as_deref(), Some("b.md"));
}
