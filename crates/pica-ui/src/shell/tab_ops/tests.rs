//! Moving and bulk-closing tabs against a real workbench window.

#![allow(
    clippy::expect_used,
    reason = "tests use explicit fixtures and failures"
)]

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::DocumentId;

use super::super::{PaneTab, WorkbenchView};
use crate::Theme;

const NAMES: [&str; 3] = ["a.md", "笔记 draft 🙂.md", "c.md"];

fn fixture(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<WorkbenchView>,
    &mut VisualTestContext,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    for name in NAMES {
        std::fs::write(dir.path().join(name), format!("# {name}\n")).expect("note");
    }
    cx.update(|cx| {
        Theme::light().install(cx);
        crate::components::init(cx);
        // These tests ask about unsaved tabs; autosave has its own tests.
        let manager = crate::settings::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("agent_review", true);
            settings.plugins.set_enabled("pdf_reader", true);
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            manager.save(settings, cx).expect("valid settings");
        });
        crate::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (dir, view, visual)
}

fn open_all(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> Vec<DocumentId> {
    NAMES
        .iter()
        .map(|name| {
            view.update_in(cx, |view, window, cx| {
                view.open_file_named(name, window, cx)
            })
            .expect("open")
        })
        .collect()
}

fn dirty(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, doc: DocumentId) {
    let pane = view.read_with(cx, |view, cx| {
        view.editor(doc).expect("editor").read(cx).pane_id()
    });
    let model = view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let edit = TextEdit::insert(BufferOffset::ZERO, "改");
            document
                .commit(
                    Some(pane),
                    &Transaction::new(vec![edit]),
                    None,
                    Timestamp::from_millis(1),
                )
                .expect("commit");
        });
    });
    cx.run_until_parked();
}

fn tabs(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, pane: usize) -> Vec<DocumentId> {
    view.read_with(cx, |view, _| view.pane_tabs(pane).expect("pane").to_vec())
}

fn doc_tab(doc: DocumentId) -> PaneTab {
    PaneTab::Document(doc)
}

#[gpui::test]
fn reopening_a_markdown_tab_restores_its_pane_projection_and_scroll_anchor(
    cx: &mut TestAppContext,
) {
    let (dir, view, cx) = fixture(cx);
    std::fs::write(
        dir.path().join(NAMES[1]),
        "# 笔记 🙂\r\n\r\n正文\r\n\r\n".repeat(90),
    )
    .expect("long note");
    let ids = open_all(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.split_right(window, cx);
        view.activate_in_pane(0, ids[1], window, cx);
    });
    cx.run_until_parked();
    let editor = view.read_with(cx, |view, _| view.active_editor().expect("editor").clone());
    let position = editor.update(cx, |editor, cx| {
        editor.set_projection(pica_editor::ProjectionPolicy::RawSource, cx);
        editor.restore_view_position(
            &crate::editor::ViewPosition {
                anchor: BufferOffset::new(400),
                head: BufferOffset::new(460),
                scroll_offset: BufferOffset::new(1000),
                scroll_y: -2.0,
            },
            cx,
        );
        editor.view_position(cx)
    });
    view.update_in(cx, |view, window, cx| {
        view.close_active_tab(window, cx);
        view.focus_next_pane(window, cx);
        view.reopen_closed_tab(window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.active_pane_index(), Some(0));
        let editor = view.active_editor().expect("reopened editor").read(cx);
        assert_eq!(
            editor.projection(cx),
            pica_editor::ProjectionPolicy::RawSource
        );
        let restored = editor.view_position(cx);
        assert_eq!(restored.anchor, position.anchor);
        assert_eq!(restored.head, position.head);
        assert_eq!(restored.scroll_offset, position.scroll_offset);
    });
}

#[gpui::test]
fn reordering_inside_a_pane_keeps_the_markdown_projection_in_step(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.move_tab(0, doc_tab(docs[2]), 0, Some(doc_tab(docs[0])), window, cx);
    });
    assert_eq!(tabs(&view, cx, 0), vec![docs[2], docs[0], docs[1]]);
    view.update_in(cx, |view, window, cx| {
        view.move_tab(0, doc_tab(docs[2]), 0, None, window, cx);
    });
    assert_eq!(tabs(&view, cx, 0), vec![docs[0], docs[1], docs[2]]);
}

#[gpui::test]
fn moving_a_dirty_tab_to_the_other_pane_keeps_the_buffer_without_asking(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    dirty(&view, cx, docs[0]);
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 1), vec![docs[2]]);
    view.update_in(cx, |view, window, cx| {
        view.move_tab(0, doc_tab(docs[0]), 1, Some(doc_tab(docs[2])), window, cx);
    });
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(tabs(&view, cx, 0), vec![docs[1], docs[2]]);
    assert_eq!(tabs(&view, cx, 1), vec![docs[0], docs[2]]);
    assert_eq!(
        view.read_with(cx, |view, _| view.active_pane_index()),
        Some(1)
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.active_document()),
        Some(docs[0])
    );
    let still_dirty = view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
        .read_with(cx, |model, _| {
            model.document(docs[0]).is_some_and(|doc| doc.is_dirty())
        });
    assert!(still_dirty);
}

#[gpui::test]
fn closing_a_tab_and_then_all_the_others_leaves_the_target(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.close_pane_tabs(0, vec![doc_tab(docs[2])], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 0), vec![docs[0], docs[1]]);
    view.update_in(cx, |view, window, cx| {
        let others = view
            .open
            .as_ref()
            .map(|open| open.panes[0].all_tabs.others(doc_tab(docs[1])))
            .expect("open");
        view.close_pane_tabs(0, others, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 0), vec![docs[1]]);
}

#[gpui::test]
fn close_all_asks_for_each_dirty_tab_in_order_and_cancel_stops_the_batch(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    dirty(&view, cx, docs[0]);
    dirty(&view, cx, docs[2]);
    view.update_in(cx, |view, window, cx| {
        let all = view
            .open
            .as_ref()
            .map(|open| open.panes[0].all_tabs.tabs().to_vec())
            .expect("open");
        view.close_pane_tabs(0, all, window, cx);
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt(), "the first dirty tab asks");
    cx.simulate_prompt_answer(&crate::i18n::tr("documents.dont_save"));
    cx.run_until_parked();
    assert_eq!(
        tabs(&view, cx, 0),
        vec![docs[2]],
        "clean tab closed silently"
    );
    assert!(cx.has_pending_prompt(), "the second dirty tab asks");
    cx.simulate_prompt_answer(&crate::i18n::tr("documents.cancel"));
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 0), vec![docs[2]], "cancel keeps the rest");
    assert!(!cx.has_pending_prompt());
}

/// A valid PDF with `pages` pages, built with a real xref table.
pub(in crate::shell) fn pdf_bytes(pages: usize) -> Vec<u8> {
    let kids = (0..pages)
        .map(|index| format!("{} 0 R", 3 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
    ];
    for index in 0..pages {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents {} 0 R >>",
            4 + index * 2
        ));
        let content = "0.1 0.2 0.8 rg 0 0 200 400 re f\n";
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        ));
    }
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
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

#[gpui::test]
fn moving_a_pdf_tab_keeps_the_same_view_with_its_page_and_zoom(cx: &mut TestAppContext) {
    let (dir, view, cx) = fixture(cx);
    std::fs::write(dir.path().join("课件 🙂.pdf"), pdf_bytes(3)).expect("pdf");
    let docs = open_all(&view, cx);
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| {
        view.open_named("课件 🙂.pdf", window, cx)
    })
    .expect("open pdf");
    cx.run_until_parked();
    let pdf = view
        .read_with(cx, |view, _| view.active_pdf().cloned())
        .expect("active pdf");
    pdf.update(cx, |pdf, cx| pdf.show_page(3, cx));
    cx.simulate_keystrokes("secondary-=");
    cx.run_until_parked();
    let (page, zoom) = pdf.read_with(cx, |pdf, _| (pdf.current_page(), pdf.zoom_percent()));
    assert_eq!(page, Some(3));

    let id = view
        .read_with(cx, |view, _| {
            view.open.as_ref().and_then(|open| {
                open.panes[1]
                    .all_tabs
                    .tabs()
                    .iter()
                    .find_map(|tab| match tab {
                        PaneTab::Pdf(id) => Some(*id),
                        _ => None,
                    })
            })
        })
        .expect("pdf tab");
    view.update_in(cx, |view, window, cx| {
        view.move_tab(1, PaneTab::Pdf(id), 0, Some(doc_tab(docs[0])), window, cx);
    });
    cx.run_until_parked();

    let moved = view
        .read_with(cx, |view, _| {
            view.open
                .as_ref()
                .and_then(|open| open.panes[0].pdfs.get(&id).cloned())
        })
        .expect("pdf in the first pane");
    assert_eq!(moved, pdf, "the same view entity moved");
    assert_eq!(
        moved.read_with(cx, |pdf, _| (pdf.current_page(), pdf.zoom_percent())),
        (page, zoom)
    );
    assert!(view.read_with(cx, |view, _| {
        view.open
            .as_ref()
            .is_some_and(|open| !open.panes[1].pdfs.contains_key(&id))
    }));
}

#[gpui::test]
fn a_batch_close_follows_its_pane_when_an_earlier_pane_closes_meanwhile(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    dirty(&view, cx, docs[0]);
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| {
        view.move_tab(0, doc_tab(docs[0]), 1, None, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 1), vec![docs[2], docs[0]]);

    view.update_in(cx, |view, window, cx| {
        view.close_pane_tabs(1, vec![doc_tab(docs[0])], window, cx);
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    view.update_in(cx, |view, window, cx| view.close_pane(0, window, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 1);
    cx.simulate_prompt_answer(&crate::i18n::tr("documents.dont_save"));
    cx.run_until_parked();
    assert_eq!(
        tabs(&view, cx, 0),
        vec![docs[2]],
        "closed in the pane it was asked for"
    );
}

#[gpui::test]
fn splitting_a_pdf_tab_without_a_view_reports_and_leaves_no_empty_pane(cx: &mut TestAppContext) {
    let (dir, view, cx) = fixture(cx);
    std::fs::write(dir.path().join("课件 🙂.pdf"), pdf_bytes(1)).expect("pdf");
    open_all(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.open_named("课件 🙂.pdf", window, cx)
    })
    .expect("open pdf");
    cx.run_until_parked();
    view.update(cx, |view, _| {
        if let Some(open) = view.open.as_mut() {
            open.panes[0].pdfs.clear();
        }
    });
    view.update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 1);
}

#[gpui::test]
fn an_individual_close_follows_its_tab_when_an_earlier_pane_closes(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    dirty(&view, cx, docs[0]);
    view.update_in(cx, |view, window, cx| {
        view.split_right(window, cx);
        view.move_tab(0, doc_tab(docs[0]), 1, None, window, cx);
        view.close_tab_in_pane(1, docs[0], window, cx);
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    view.update_in(cx, |view, window, cx| view.close_pane(0, window, cx));
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 0), vec![docs[2], docs[0]]);

    cx.simulate_prompt_answer(&crate::i18n::tr("documents.dont_save"));
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 0), vec![docs[2]]);
}

#[gpui::test]
fn closing_a_pane_after_confirmation_tracks_the_pane_identity(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    dirty(&view, cx, docs[0]);
    view.update_in(cx, |view, window, cx| {
        view.split_right(window, cx);
        view.split_right(window, cx);
        view.move_tab(0, doc_tab(docs[0]), 2, None, window, cx);
        view.close_pane(2, window, cx);
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    view.update_in(cx, |view, window, cx| view.close_pane(0, window, cx));
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 1), vec![docs[2], docs[0]]);

    cx.simulate_prompt_answer(&crate::i18n::tr("documents.discard"));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.pane_count()), 1);
    assert_eq!(tabs(&view, cx, 0), vec![docs[2]]);
}

#[gpui::test]
fn a_tab_close_confirmation_does_not_apply_to_a_replacement_workspace(cx: &mut TestAppContext) {
    let (dir, view, cx) = fixture(cx);
    let first = open_all(&view, cx)[0];
    dirty(&view, cx, first);
    view.update_in(cx, |view, window, cx| {
        view.close_tab_in_pane(0, first, window, cx);
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());

    let replacement = view.update_in(cx, |view, window, cx| {
        view.open_folder(dir.path(), window, cx).expect("reopen");
        view.open_file_named(NAMES[0], window, cx).expect("open")
    });
    assert_eq!(replacement, first, "the new registry reuses document IDs");
    cx.simulate_prompt_answer(&crate::i18n::tr("documents.dont_save"));
    cx.run_until_parked();
    assert_eq!(tabs(&view, cx, 0), vec![replacement]);
}

#[gpui::test]
fn joining_dirty_panes_preserves_each_editor_and_the_kept_selection(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    dirty(&view, cx, docs[0]);
    dirty(&view, cx, docs[2]);
    view.update_in(cx, |workbench, window, cx| {
        workbench.split_right(window, cx)
    });
    cx.run_until_parked();
    let (moved, duplicate) = view.read_with(cx, |v, _| {
        (
            v.editor_in_pane(0, docs[0])
                .expect("open test fixture")
                .clone(),
            v.editor_in_pane(1, docs[2])
                .expect("open test fixture")
                .clone(),
        )
    });
    view.update_in(cx, |v, window, cx| v.join_panes(1, window, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert_eq!(v.open.as_ref().expect("open test fixture").panes.len(), 1);
        assert_eq!(v.editor_in_pane(0, docs[0]), Some(&moved));
        assert_eq!(v.editor_in_pane(0, docs[2]), Some(&duplicate));
        assert_eq!(v.active_document(), Some(docs[2]));
        let model = v.model().expect("open test fixture").read(cx);
        for id in [docs[0], docs[2]] {
            assert!(model.document(id).expect("open test fixture").is_dirty());
        }
    });
    assert!(!cx.has_pending_prompt());
}

#[gpui::test]
fn review_returns_to_the_tracked_writing_position_after_an_edit(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    let docs = open_all(&view, cx);
    let doc = docs[2];
    let editor = view.read_with(cx, |v, _| v.editor(doc).expect("editor").clone());
    let start = BufferOffset::new(3);
    editor.update(cx, |e, cx| {
        e.set_selections(pica_buffer::SelectionSet::caret(start), cx)
    });
    view.update_in(cx, |v, window, cx| v.open_review(window, cx));
    dirty(&view, cx, doc);
    view.update_in(cx, |v, window, cx| v.return_from_review(window, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.active_document()), Some(doc));
    assert_eq!(
        editor.read_with(cx, |e, cx| e.selections(cx).primary().head),
        start + "改".len()
    );
}
