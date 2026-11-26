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
