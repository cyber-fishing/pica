//! Horizontal editor panes: shared buffers, independent view state and
//! lifecycle operations that must account for every view of a document.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, SelectionSet, TextEdit, TextSource, Timestamp, Transaction};
use pica_editor::ProjectionPolicy;
use pica_ui::{EditorView, Theme, WorkbenchView, WorkspaceModel};
use pica_workspace::DocumentId;

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

const ALPHA: &str = "# Alpha\n\nHello 世界🙂\n\n## Beta\n";

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.md"), ALPHA).expect("a");
    std::fs::write(dir.path().join("c.md"), "charlie\n").expect("c");
    std::fs::write(dir.path().join("long.md"), long_note()).expect("long");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        // These tests ask about unsaved tabs; autosave has its own tests.
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            manager.save(settings, cx).expect("valid settings");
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

fn long_note() -> String {
    (0..300)
        .map(|line| format!("Paragraph {line} 中文🙂\n\n"))
        .collect()
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(name, window, cx)
        })
        .expect("open");
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<WorkspaceModel> {
    fx.view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
}

fn editor(
    fx: &Fixture,
    cx: &mut VisualTestContext,
    pane: usize,
    doc: DocumentId,
) -> Entity<EditorView> {
    fx.view
        .read_with(cx, |view, _| view.editor_in_pane(pane, doc).cloned())
        .expect("pane editor")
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

fn insert(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, at: usize, replacement: &str) {
    let pane = editor(fx, cx, 0, doc).read_with(cx, |editor, _| editor.pane_id());
    model(fx, cx).update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let transaction = Transaction::new(vec![TextEdit::replace(
                BufferOffset::new(at)..BufferOffset::new(at),
                replacement,
            )]);
            document
                .commit(Some(pane), &transaction, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
    cx.run_until_parked();
}

fn split(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(1)
    );
}

#[gpui::test]
fn two_views_share_text_but_not_selection_projection_or_scroll(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "long.md");
    split(&fx, cx);
    let left = editor(&fx, cx, 0, doc);
    let right = editor(&fx, cx, 1, doc);
    assert_ne!(left, right);
    assert_ne!(
        left.read_with(cx, |editor, _| editor.pane_id()),
        right.read_with(cx, |editor, _| editor.pane_id())
    );

    let source = long_note();
    let right_offset = source.len() - "中文🙂\n\n".len();
    right.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(right_offset)), cx);
        editor.set_projection(ProjectionPolicy::RawSource, cx);
        editor.reveal(BufferOffset::new(source.len()), cx);
    });
    left.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(2)), cx);
    });
    cx.run_until_parked();

    assert_eq!(
        left.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );
    assert_eq!(
        right.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        left.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(2)
    );
    assert_eq!(
        right.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(right_offset)
    );
    let left_scroll = left.read_with(cx, |editor, _| editor.stats().scroll_top);
    let right_scroll = right.read_with(cx, |editor, _| editor.stats().scroll_top);
    assert!(right_scroll > 500.0, "right did not reveal: {right_scroll}");
    assert_eq!(left_scroll, 0.0, "the left viewport followed the right");

    insert(&fx, cx, doc, 0, "🙂 ");
    assert!(text(&fx, cx, doc).starts_with("🙂 Paragraph 0"));
    assert_eq!(
        right.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(right_offset + "🙂 ".len()),
        "the other pane's selection follows the broadcast TextEdit"
    );
    assert_eq!(
        left.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(2 + "🙂 ".len()),
        "the originating pane's selection also follows its own TextEdit"
    );
}

#[gpui::test]
fn splitting_clones_then_separates_the_source_view_state(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    let source = editor(&fx, cx, 0, doc);
    source.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(5)), cx);
        editor.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    split(&fx, cx);
    let right = editor(&fx, cx, 1, doc);
    assert_eq!(
        right.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        right.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(5)
    );

    right.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(7)), cx);
        editor.set_projection(ProjectionPolicy::LiveWysiwyg, cx);
    });
    assert_eq!(
        source.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        source.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(5)
    );
}

#[gpui::test]
fn panes_have_independent_tabs_and_workbench_targets(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let a = open(&fx, cx, "a.md");
    split(&fx, cx);
    let c = open(&fx, cx, "c.md");
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.pane_tabs(0).map(<[DocumentId]>::to_vec)),
        Some(vec![a])
    );
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.pane_tabs(1).map(<[DocumentId]>::to_vec)),
        Some(vec![a, c])
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(c)
    );

    fx.view
        .update_in(cx, |view, window, cx| view.focus_next_pane(window, cx));
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(0)
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(a)
    );
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.editor_in_pane(1, c).cloned())
            .expect("right editor")
            .read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );

    fx.view
        .update_in(cx, |view, _, cx| view.toggle_projection(cx));
    assert_eq!(
        editor(&fx, cx, 0, a).read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        editor(&fx, cx, 1, c).read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg,
        "mode switching only changes the active pane"
    );
}

#[gpui::test]
fn closing_one_shared_view_keeps_the_document_and_other_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    split(&fx, cx);
    insert(&fx, cx, doc, 0, "未保存🙂 ");
    assert!(model(&fx, cx).read_with(cx, |model, _| {
        model
            .document(doc)
            .is_some_and(|document| document.is_dirty())
    }));

    // The right tab closes without a prompt: the exact same dirty buffer is
    // still visible on the left. Its pane had no other tab, so it closes too.
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 1);
    assert!(model(&fx, cx).read_with(cx, |model, _| model.document(doc).is_some()));
    assert!(text(&fx, cx, doc).starts_with("未保存🙂 "));

    assert!(editor(&fx, cx, 0, doc).read_with(cx, |editor, cx| {
        editor.projection(cx) == ProjectionPolicy::LiveWysiwyg
    }));
}

#[gpui::test]
fn closing_a_pane_guards_documents_not_open_elsewhere(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    let c = open(&fx, cx, "c.md");
    let right_pane = editor(&fx, cx, 1, c).read_with(cx, |editor, _| editor.pane_id());
    model(&fx, cx).update(cx, |model, cx| {
        model.update_document(c, cx, |document| {
            document
                .commit(
                    Some(right_pane),
                    &Transaction::new(vec![TextEdit::replace(
                        BufferOffset::ZERO..BufferOffset::ZERO,
                        "dirty ",
                    )]),
                    None,
                    Timestamp::from_millis(1),
                )
                .expect("commit");
        });
    });

    fx.view
        .update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert!(model(&fx, cx).read_with(cx, |model, _| model.document(c).is_some()));

    fx.view
        .update_in(cx, |view, window, cx| view.close_active_pane(window, cx));
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 1);
    assert!(model(&fx, cx).read_with(cx, |model, _| model.document(c).is_none()));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("disk"),
        "charlie\n"
    );
}

#[gpui::test]
fn a_clean_external_reload_updates_both_existing_views_of_the_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let old = open(&fx, cx, "a.md");
    split(&fx, cx);
    let left = editor(&fx, cx, 0, old);
    let right = editor(&fx, cx, 1, old);
    std::fs::write(fx.dir.path().join("a.md"), "# Changed 外部🙂\n").expect("external");
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    let new = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("reloaded document");
    assert_eq!(new, old);
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.pane_tabs(0).map(<[DocumentId]>::to_vec)),
        Some(vec![new])
    );
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.pane_tabs(1).map(<[DocumentId]>::to_vec)),
        Some(vec![new])
    );
    assert!(model(&fx, cx).read_with(cx, |model, _| model.document(old).is_some()));
    assert_eq!(text(&fx, cx, new), "# Changed 外部🙂\n");
    assert_eq!(editor(&fx, cx, 0, new), left);
    assert_eq!(editor(&fx, cx, 1, new), right);
    assert_ne!(
        editor(&fx, cx, 0, new).read_with(cx, |editor, _| editor.pane_id()),
        editor(&fx, cx, 1, new).read_with(cx, |editor, _| editor.pane_id())
    );

    cx.simulate_input("!");
    cx.run_until_parked();
    assert!(text(&fx, cx, new).starts_with("!# Changed"));
}
