//! Opt-in M4 performance acceptance on gpui's deterministic test platform.
//!
//! Run with `--release -- --ignored --nocapture --test-threads=1`. The text
//! system is gpui's fixed-pitch test shaper, so these numbers are reproducible
//! engineering signals, not measurements of a production GPU/font stack.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "an explicit performance report needs fixtures, failures and stdout"
)]

use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_ui::{DirtyFlags, EditorView, Theme, WorkbenchView, WorkspaceModel};
use pica_workspace::DocumentId;

const FRAME_BUDGET: Duration = Duration::from_nanos(8_333_333);

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture<'a>(
    cx: &'a mut TestAppContext,
    source: &str,
) -> (
    Fixture,
    &'a mut VisualTestContext,
    Duration,
    pica_ui::FrameStats,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("100k.md"), source).expect("source");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    let open = view.update_in(visual, |view, window, cx| {
        let started = Instant::now();
        view.open_file_named("100k.md", window, cx).expect("open");
        started.elapsed()
    });
    let initial = view.read_with(visual, |view, cx| {
        view.active_editor()
            .map(|editor| editor.read(cx).stats())
            .expect("initial editor")
    });
    assert!(initial.visible_blocks > 0, "no initial frame: {initial:?}");
    visual.run_until_parked();
    (Fixture { _dir: dir, view }, visual, open, initial)
}

fn active_document(fx: &Fixture, cx: &mut VisualTestContext) -> DocumentId {
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("document")
}

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<WorkspaceModel> {
    fx.view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
}

fn active_editor(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<EditorView> {
    fx.view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor")
}

fn pane_editor(
    fx: &Fixture,
    cx: &mut VisualTestContext,
    pane: usize,
    doc: DocumentId,
) -> Entity<EditorView> {
    fx.view
        .read_with(cx, |view, _| view.editor_in_pane(pane, doc).cloned())
        .expect("pane editor")
}

fn revision(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> pica_buffer::Revision {
    model(fx, cx).read_with(cx, |model, _| {
        model.document(doc).expect("document").revision()
    })
}

fn budget(
    results: &mut Vec<(&'static str, bool)>,
    name: &'static str,
    actual: Duration,
    limit: Duration,
) {
    let passed = actual <= limit;
    println!(
        "M4 {name}: {:.3} ms / {:.3} ms — {}",
        actual.as_secs_f64() * 1000.0,
        limit.as_secs_f64() * 1000.0,
        if passed { "PASS" } else { "MISS" }
    );
    results.push((name, passed));
}

fn assert_virtualized(editor: &Entity<EditorView>, cx: &mut VisualTestContext) {
    let stats = editor.read_with(cx, |editor, _| editor.stats());
    assert!(stats.visible_blocks > 0, "{stats:?}");
    assert!(stats.visible_blocks < 64, "not virtualized: {stats:?}");
}

#[gpui::test]
#[ignore = "explicit release-mode M4 performance acceptance"]
fn hundred_thousand_line_workbench_performance(cx: &mut TestAppContext) {
    let source: String = (0..50_000)
        .map(|line| format!("Paragraph {line} 中文🙂\n\n"))
        .collect();
    assert_eq!(source.lines().count(), 100_000);
    let (fx, cx, open, initial) = fixture(cx, &source);
    let doc = active_document(&fx, cx);
    let editor = active_editor(&fx, cx);
    assert_virtualized(&editor, cx);
    let mut results = Vec::new();
    budget(
        &mut results,
        "100k-line open command (disk + parse)",
        open,
        Duration::from_millis(100),
    );
    budget(
        &mut results,
        "100k-line open + first interactive frame",
        open + initial.elapsed,
        Duration::from_millis(100),
    );

    let before = revision(&fx, cx, doc);
    let mode_command = editor.update(cx, |editor, cx| {
        let started = Instant::now();
        editor.set_projection(ProjectionPolicy::RawSource, cx);
        started.elapsed()
    });
    cx.run_until_parked();
    let mode_frame = editor.read_with(cx, |editor, _| editor.stats());
    println!("M4 mode frame details: {mode_frame:?}");
    assert_eq!(revision(&fx, cx, doc), before, "mode switching reparsed");
    assert_virtualized(&editor, cx);
    budget(
        &mut results,
        "Live → Source command (zero reparse)",
        mode_command,
        Duration::from_millis(5),
    );
    budget(
        &mut results,
        "Live → Source command + frame",
        mode_command + mode_frame.elapsed,
        Duration::from_millis(5),
    );

    let mode_back_command = editor.update(cx, |editor, cx| {
        let started = Instant::now();
        editor.set_projection(ProjectionPolicy::LiveWysiwyg, cx);
        started.elapsed()
    });
    cx.run_until_parked();
    let mode_back_frame = editor.read_with(cx, |editor, _| editor.stats());
    println!("M4 restored Live frame details: {mode_back_frame:?}");
    assert_eq!(revision(&fx, cx, doc), before, "mode restore reparsed");
    assert_virtualized(&editor, cx);
    budget(
        &mut results,
        "Source → Live cached command (zero reparse)",
        mode_back_command,
        Duration::from_millis(5),
    );
    budget(
        &mut results,
        "Source → Live cached command + frame",
        mode_back_command + mode_back_frame.elapsed,
        Duration::from_millis(5),
    );

    for (policy, names) in [
        (
            ProjectionPolicy::RawSource,
            [
                "100k-line Source scroll to end",
                "100k-line Source scroll back to top",
                "100k-line Source scroll to middle",
            ],
        ),
        (
            ProjectionPolicy::LiveWysiwyg,
            [
                "100k-line Live scroll to end",
                "100k-line Live scroll back to top",
                "100k-line Live scroll to middle",
            ],
        ),
    ] {
        editor.update(cx, |editor, cx| {
            editor.set_projection(policy, cx);
        });
        cx.run_until_parked();
        for (name, offset) in names.into_iter().zip([source.len(), 0, source.len() / 2]) {
            editor.update(cx, |editor, cx| {
                editor.reveal(BufferOffset::new(offset), cx);
            });
            cx.run_until_parked();
            let stats = editor.read_with(cx, |editor, _| editor.stats());
            assert_virtualized(&editor, cx);
            budget(&mut results, name, stats.elapsed, FRAME_BUDGET);
        }
    }

    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    let left = pane_editor(&fx, cx, 0, doc);
    let right = pane_editor(&fx, cx, 1, doc);
    assert_virtualized(&left, cx);
    assert_virtualized(&right, cx);
    let split_frame = left
        .read_with(cx, |editor, _| editor.stats().elapsed)
        .max(right.read_with(cx, |editor, _| editor.stats().elapsed));
    println!(
        "M4 split details: left={:?}, right={:?}",
        left.read_with(cx, |editor, _| editor.stats()),
        right.read_with(cx, |editor, _| editor.stats())
    );
    budget(
        &mut results,
        "split both Live visible frames",
        split_frame,
        FRAME_BUDGET,
    );

    right.update(cx, |editor, cx| {
        editor.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    assert_virtualized(&right, cx);
    let mixed_frame = right.read_with(cx, |editor, _| editor.stats().elapsed);
    budget(
        &mut results,
        "mixed-mode split projection frame",
        mixed_frame,
        FRAME_BUDGET,
    );

    left.update(cx, |editor, cx| {
        editor.reveal(BufferOffset::new(source.len()), cx);
    });
    cx.run_until_parked();
    assert_virtualized(&left, cx);
    assert_virtualized(&right, cx);
    assert!(
        left.read_with(cx, |editor, _| editor.stats().scroll_top) > 500.0,
        "left did not scroll"
    );
    assert!(
        right.read_with(cx, |editor, _| editor.stats().scroll_top)
            < left.read_with(cx, |editor, _| editor.stats().scroll_top),
        "split scroll positions are not independent"
    );

    cx.simulate_resize(size(px(840.0), px(640.0)));
    cx.run_until_parked();
    assert_virtualized(&left, cx);
    assert_virtualized(&right, cx);
    let resize_frame = left
        .read_with(cx, |editor, _| editor.stats().elapsed)
        .max(right.read_with(cx, |editor, _| editor.stats().elapsed));
    println!(
        "M4 resize details: left={:?}, right={:?}",
        left.read_with(cx, |editor, _| editor.stats()),
        right.read_with(cx, |editor, _| editor.stats())
    );
    budget(
        &mut results,
        "mixed-mode split window-resize frame",
        resize_frame,
        FRAME_BUDGET,
    );

    right.update(cx, |editor, cx| editor.invalidate(DirtyFlags::CARET, cx));
    cx.run_until_parked();
    let caret = right.read_with(cx, |editor, _| editor.stats());
    assert!(caret.reused, "caret rebuilt the frame: {caret:?}");
    assert_eq!(caret.layouts, 0, "caret shaped text: {caret:?}");
    budget(
        &mut results,
        "caret-only prepare (zero shaping)",
        caret.elapsed,
        Duration::from_micros(100),
    );

    let missed: Vec<_> = results
        .iter()
        .filter_map(|(name, passed)| (!passed).then_some(*name))
        .collect();
    assert!(
        missed.is_empty(),
        "M4 performance budgets missed: {missed:?}"
    );
}
