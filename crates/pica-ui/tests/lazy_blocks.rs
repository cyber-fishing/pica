//! A huge top-level block is laid out by window (#130): only the leaves near
//! the view are shaped, the caret and the scroll position stay exact, and the
//! scroll anchor holds still while estimated heights turn into measured ones.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::print_stdout)]

use std::time::Instant;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, SelectionSet};
use pica_ui::{EditorView, Theme, WorkbenchView};

const ITEMS: usize = 6_000;
const VIEWPORT: f32 = 700.0;

fn document(eol: &str) -> String {
    (0..ITEMS)
        .map(|index| {
            format!("- 项目 {index} 🙂 e\u{301} **粗体** [链接](a b.md) 很长的一行文字{eol}")
        })
        .collect()
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    source: &str,
) -> (
    tempfile::TempDir,
    Entity<EditorView>,
    &'a mut VisualTestContext,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("big.md"), source).expect("source");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1000.0), px(VIEWPORT)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
        view.open_file_named("big.md", window, cx).expect("open");
    });
    visual.run_until_parked();
    let editor = view
        .read_with(visual, |view, _| view.active_editor().cloned())
        .expect("editor");
    (dir, editor, visual)
}

fn go_to(editor: &Entity<EditorView>, cx: &mut VisualTestContext, offset: usize) {
    editor.update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::new(offset)), cx);
        editor.reveal(BufferOffset::new(offset), cx);
    });
    cx.run_until_parked();
}

fn caret_y(editor: &Entity<EditorView>, cx: &mut VisualTestContext, offset: usize) -> f32 {
    editor.read_with(cx, |editor, _| {
        let bounds = editor
            .caret_bounds(BufferOffset::new(offset))
            .expect("the caret is laid out");
        f32::from(bounds.origin.y)
    })
}

#[gpui::test]
fn a_huge_list_shapes_only_the_leaves_near_the_view(cx: &mut TestAppContext) {
    for eol in ["\n", "\r\n"] {
        let source = document(eol);
        let started = Instant::now();
        let (_dir, editor, cx) = open(cx, &source);
        let first = editor.read_with(cx, |editor, _| editor.stats());
        println!(
            "lazy block {ITEMS} items open + first frame: {:?} (frame {:?}), {:?}",
            started.elapsed(),
            first.elapsed,
            first
        );
        assert_eq!(first.visible_blocks, 1);
        assert!(
            first.shaped_leaves > 0 && first.shaped_leaves <= 4 * 64,
            "shaped {} of {ITEMS} leaves",
            first.shaped_leaves
        );

        // A caret far down: its leaf is shaped and the view lands on it.
        let at = source.len() * 6 / 10;
        let at = (0..=at)
            .rev()
            .find(|n| source.is_char_boundary(*n))
            .unwrap();
        go_to(&editor, cx, at);
        let after = editor.read_with(cx, |editor, _| editor.stats());
        assert!(after.shaped_leaves <= 5 * 64, "{after:?}");
        let y = caret_y(&editor, cx, at);
        assert!(
            (-1.0..=VIEWPORT + 1.0).contains(&y),
            "the caret is in the viewport, y = {y}"
        );

        // Scrolling back up measures groups above the view; the caret must
        // stay where it is on screen.
        let up = at - 120 * source.lines().next().unwrap().len();
        let up = (0..=up)
            .rev()
            .find(|n| source.is_char_boundary(*n))
            .unwrap();
        go_to(&editor, cx, up);
        let y = caret_y(&editor, cx, up);
        assert!(
            (-1.0..=VIEWPORT + 1.0).contains(&y),
            "the caret is in the viewport after scrolling up, y = {y}"
        );
        let settled = editor.read_with(cx, |editor, _| editor.stats());
        assert!(settled.shaped_leaves <= 5 * 64, "{settled:?}");
        let y_again = {
            editor.update(cx, |editor, cx| {
                editor.invalidate(pica_ui::DirtyFlags::SCROLL, cx)
            });
            cx.run_until_parked();
            caret_y(&editor, cx, up)
        };
        assert!((y - y_again).abs() < 0.5, "settled: {y} then {y_again}");
    }
}

#[gpui::test]
fn vertical_motion_in_a_huge_list_shapes_only_the_caret_groups(cx: &mut TestAppContext) {
    let source = document("\n");
    let (_dir, editor, cx) = open(cx, &source);
    let line_start = |item: usize| -> usize {
        source
            .split_inclusive('\n')
            .take(item)
            .map(str::len)
            .sum::<usize>()
    };
    let from = 3_000;
    go_to(&editor, cx, line_start(from));
    for step in 1..=20 {
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        let stats = editor.read_with(cx, |editor, _| editor.stats());
        assert!(
            stats.shaped_leaves <= 5 * 64,
            "step {step} shaped {} of {ITEMS} leaves",
            stats.shaped_leaves
        );
    }
    let head = editor
        .read_with(cx, |editor, cx| editor.selections(cx))
        .primary()
        .head;
    let item = from + 20;
    assert!(
        (line_start(item)..line_start(item + 1)).contains(&head.get()),
        "the caret is in item {item}, at {}",
        head.get()
    );
}
