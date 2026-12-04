//! PDF resources in the workbench: file-tree opening, independent split views,
//! page links, undoable link insertion and disk replacement.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, TextSource};
use pica_ui::{EditorEvent, PdfView, Theme, WorkbenchView, WorkspaceModel};
use pica_workspace::{DocumentId, EntryKind, WorkspacePath};

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn pdf(page_count: usize) -> Vec<u8> {
    let kids = (0..page_count)
        .map(|index| format!("{} 0 R", 3 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>"),
    ];
    for index in 0..page_count {
        let content_id = 4 + index * 2;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents {content_id} 0 R >>"
        ));
        let content = format!("0.{} 0.2 0.8 rg 0 0 200 400 re f\n", (index % 9) + 1);
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        ));
    }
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
    std::fs::create_dir_all(dir.path().join("notes")).expect("notes");
    std::fs::create_dir_all(dir.path().join("slides")).expect("slides");
    std::fs::write(dir.path().join("deck.pdf"), pdf(3)).expect("root PDF");
    std::fs::write(dir.path().join("slides/课件 🙂.pdf"), pdf(3)).expect("named PDF");
    std::fs::write(dir.path().join("notes/笔记.md"), "# 笔记\n\n").expect("note");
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

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<WorkspaceModel> {
    fx.view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
}

fn path(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> WorkspacePath {
    model(fx, cx).read_with(cx, |model, _| {
        model.session().resolve(name).expect("workspace path")
    })
}

fn pdf_view(fx: &Fixture, cx: &mut VisualTestContext, pane: usize, name: &str) -> Entity<PdfView> {
    let path = path(fx, cx, name);
    fx.view
        .read_with(cx, |view, _| view.pdf_in_pane(pane, &path).cloned())
        .expect("PDF in pane")
}

fn open_note(fx: &Fixture, cx: &mut VisualTestContext) -> DocumentId {
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named("notes/笔记.md", window, cx)
        })
        .expect("open note");
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active note")
}

fn text(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> String {
    model(fx, cx).read_with(cx, |model, _| {
        let document = model.document(doc).expect("document");
        document
            .text()
            .slice(BufferOffset::ZERO..document.text().end())
            .into_owned()
    })
}

#[gpui::test]
fn disabling_pdf_reader_releases_views_and_guards_explicit_open(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    fx.view.update_in(cx, |view, window, cx| {
        view.open_named("deck.pdf", window, cx).expect("open PDF");
        view.split_right(window, cx);
    });
    cx.run_until_parked();
    let first = pdf_view(&fx, cx, 0, "deck.pdf").downgrade();
    let second = pdf_view(&fx, cx, 1, "deck.pdf").downgrade();

    cx.update(|_, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("pdf_reader", false);
            manager.save(settings, cx).expect("disable PDF reader");
        });
    });
    cx.run_until_parked();
    assert!(first.upgrade().is_none());
    assert!(second.upgrade().is_none());
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(doc)
    );
    let error = fx.view.update_in(cx, |view, window, cx| {
        view.open_named("deck.pdf", window, cx)
            .expect_err("PDF reader is disabled")
    });
    assert!(matches!(
        error,
        pica_ui::shell::ShellError::PluginDisabled(_)
    ));
}

#[gpui::test]
fn the_file_tree_opens_and_closes_a_pdf_without_a_dirty_prompt(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let row = files
        .read_with(cx, |files, _| {
            files
                .rows()
                .iter()
                .position(|row| row.entry.name == "deck.pdf")
        })
        .expect("PDF row");
    assert_eq!(
        files.read_with(cx, |files, _| files.rows()[row].entry.kind),
        EntryKind::Pdf
    );
    files.update(cx, |files, cx| files.click_row(row, cx));
    cx.run_until_parked();

    let pdf = fx
        .view
        .read_with(cx, |view, _| view.active_pdf().cloned())
        .expect("active PDF");
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.page_count()), Some(3));
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(1));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        None
    );
    assert!(
        cx.window_title()
            .is_some_and(|title| title.starts_with("deck.pdf — "))
    );

    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.active_pdf().is_none()));
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 1);
}

#[gpui::test]
fn note_links_split_reuse_jump_and_insert_the_current_page(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let note = open_note(&fx, cx);
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    editor.update(cx, |_, cx| {
        cx.emit(EditorEvent::LinkActivated {
            destination: "../slides/%E8%AF%BE%E4%BB%B6%20%F0%9F%99%82.pdf#zoom=fit&page=2"
                .to_owned(),
        });
    });
    cx.run_until_parked();

    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(0)
    );
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.pane_tabs(1).map(<[DocumentId]>::to_vec)),
        Some(vec![note]),
        "the source note moves to the right pane without being replaced"
    );
    let first = pdf_view(&fx, cx, 0, "slides/课件 🙂.pdf");
    assert_eq!(first.read_with(cx, |pdf, _| pdf.page_count()), Some(3));
    assert_eq!(first.read_with(cx, |pdf, _| pdf.current_page()), Some(2));
    let expected_top = first
        .read_with(cx, |pdf, _| pdf.layout().page_top(1))
        .expect("second page layout");
    assert_eq!(first.read_with(cx, |pdf, _| pdf.scroll_top()), expected_top);

    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(1, window, cx));
    fx.view.update_in(cx, |view, window, cx| {
        view.open_link("../slides/课件 🙂.pdf#page=99", window, cx);
    });
    cx.run_until_parked();
    let reused = pdf_view(&fx, cx, 0, "slides/课件 🙂.pdf");
    assert_eq!(first, reused, "the other pane's existing PDF is reused");
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert_eq!(reused.read_with(cx, |pdf, _| pdf.current_page()), Some(3));

    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(1, window, cx));
    cx.simulate_keystrokes("secondary-alt-l");
    cx.run_until_parked();
    assert!(text(&fx, cx, note).contains("../slides/%E8%AF%BE%E4%BB%B6%20%F0%9F%99%82.pdf#page=3"));
    cx.simulate_keystrokes("secondary-z");
    cx.run_until_parked();
    assert_eq!(text(&fx, cx, note), "# 笔记\n\n");
}

#[gpui::test]
fn split_pdf_views_have_independent_page_state(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_named("deck.pdf", window, cx)
        })
        .expect("open PDF");
    cx.run_until_parked();
    let left = pdf_view(&fx, cx, 0, "deck.pdf");
    let left_scroll = left.read_with(cx, |pdf, _| pdf.scroll_top());
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    let right = pdf_view(&fx, cx, 1, "deck.pdf");
    assert_ne!(left, right);
    right.update(cx, |pdf, cx| pdf.show_page(3, cx));
    cx.run_until_parked();
    assert_eq!(left.read_with(cx, |pdf, _| pdf.current_page()), Some(1));
    assert_eq!(right.read_with(cx, |pdf, _| pdf.current_page()), Some(3));
    assert_eq!(left.read_with(cx, |pdf, _| pdf.scroll_top()), left_scroll);
    assert!(right.read_with(cx, |pdf, _| pdf.scroll_top()) > 0.0);
}

#[gpui::test]
fn page_and_document_keys_scroll_the_focused_pdf(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_named("deck.pdf", window, cx)
        })
        .expect("open PDF");
    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(0, window, cx));
    cx.run_until_parked();
    let pdf = pdf_view(&fx, cx, 0, "deck.pdf");
    let initial = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    cx.simulate_keystrokes("pagedown");
    cx.run_until_parked();
    assert!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()) > initial);
    cx.simulate_keystrokes("pageup");
    cx.run_until_parked();
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()), initial);
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()) > initial);
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(3));
    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()), 0.0);
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(1));
}

#[gpui::test]
fn resizing_restores_the_same_page_anchor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_named("deck.pdf", window, cx)
        })
        .expect("open PDF");
    cx.run_until_parked();
    let pdf = pdf_view(&fx, cx, 0, "deck.pdf");
    pdf.update(cx, |pdf, cx| pdf.show_page(2, cx));
    cx.run_until_parked();
    let (old_layout, old_scroll) =
        pdf.read_with(cx, |pdf, _| (pdf.layout().clone(), pdf.scroll_top()));
    let anchor = old_layout.anchor(old_scroll);
    cx.simulate_resize(size(px(900.0), px(700.0)));
    cx.run_until_parked();
    let expected = pdf.read_with(cx, |pdf, _| pdf.layout().restore(anchor));
    let actual = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    assert!(
        (actual - expected).abs() < 0.01,
        "actual={actual}, expected={expected}"
    );
}

#[gpui::test]
fn a_replaced_pdf_reloads_when_the_window_is_activated(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_named("deck.pdf", window, cx)
        })
        .expect("open PDF");
    cx.run_until_parked();
    let view = pdf_view(&fx, cx, 0, "deck.pdf");
    view.update(cx, |pdf, cx| pdf.show_page(3, cx));
    std::fs::write(fx.dir.path().join("deck.pdf"), pdf(1)).expect("replace PDF");
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |pdf, _| pdf.page_count()), Some(1));
    assert_eq!(view.read_with(cx, |pdf, _| pdf.current_page()), Some(1));
    let top = view
        .read_with(cx, |pdf, _| pdf.layout().page_top(0))
        .expect("remaining page");
    assert_eq!(view.read_with(cx, |pdf, _| pdf.scroll_top()), top);
}
