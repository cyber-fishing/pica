//! Live tables stay as grids for direct cell editing; Raw Source remains text.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext, ClipboardItem, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement,
    Render, Styled, TestAppContext, VisualContext, VisualTestContext, Window, point, px, size,
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, Selection, SelectionSet, TextEdit, Timestamp, Transaction};
use pica_editor::{ProjectionPolicy, TableOp};
use pica_ui::{DirtyFlags, EditorView, Theme, WorkspaceModel, bind_keys};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

struct Root(Entity<EditorView>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.0.clone())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    model: Entity<WorkspaceModel>,
    doc: DocumentId,
    view: Entity<EditorView>,
}

fn fixture<'a>(cx: &'a mut TestAppContext, text: &str) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), text).expect("write sample");
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        bind_keys(cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    let view = view.expect("view was created");
    visual.focus(&view);
    (
        Fixture {
            _dir: dir,
            model,
            doc,
            view,
        },
        visual,
    )
}

fn block_height(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> f32 {
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.read_with(cx, |model, _| {
        let heights = model
            .document(fx.doc)
            .and_then(|d| d.pane(pane))
            .map(|pane| pane.heights().clone())
            .expect("pane");
        let index = heights
            .block_at_offset(BufferOffset::new(offset))
            .expect("block");
        heights.get(index).expect("height").height.get()
    })
}

fn caret_at(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) {
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(offset)), cx);
    });
    cx.run_until_parked();
}

/// The window position of the caret at `offset`: left edge and vertical middle.
fn spot(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> (f32, f32) {
    fx.view.read_with(cx, |view, _| {
        let bounds = view
            .caret_bounds(BufferOffset::new(offset))
            .expect("visible");
        (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.0,
        )
    })
}

fn head(fx: &Fixture, cx: &mut VisualTestContext) -> usize {
    fx.view
        .read_with(cx, |view, cx| view.selections(cx).primary().head)
        .get()
}

fn click(cx: &mut VisualTestContext, (x, y): (f32, f32)) {
    let at = point(px(x), px(y));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn replace(fx: &Fixture, cx: &mut VisualTestContext, at: usize, len: usize, with: &str) {
    let at = BufferOffset::new(at);
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| {
            let edit = TextEdit::replace(at..at + len, with);
            document.commit(
                None,
                &Transaction::new(vec![edit]),
                None,
                Timestamp::from_millis(1),
            )
        });
    });
    cx.run_until_parked();
}

const TABLE: &str = "| a | bb | ccc |\n|---|---|---|\n| d | e | fff |\n| g | h | iii |\n";
const DOC: &str =
    "intro\n\n| a | bb | ccc |\n|---|---|---|\n| d | e | fff |\n| g | h | iii |\n\nafter\n";
const START: usize = "intro\n\n".len();

fn at(needle: &str) -> usize {
    DOC.find(needle).expect("needle")
}

fn grid_height(rows: usize) -> f32 {
    let theme = Theme::light();
    rows as f32
        * (theme.base_font_size * theme.line_height_ratio + 2.0 * theme.table_cell_padding_y)
        + theme.block_spacing
}

#[gpui::test]
fn a_table_keeps_its_grid_when_the_caret_enters_and_leaves(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    cx.run_until_parked();
    caret_at(&fx, cx, 0);
    // Header and three body rows... the delimiter row is not drawn: 3 rows.
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);

    caret_at(&fx, cx, at("fff") + 1);
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);

    // Leaving the table shows the grid again.
    caret_at(&fx, cx, DOC.len());
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);
}

#[gpui::test]
fn the_start_of_the_next_line_does_not_reveal_the_table(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    cx.run_until_parked();
    caret_at(&fx, cx, START + TABLE.len());
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);
    caret_at(&fx, cx, START + TABLE.len() - 1);
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);
}

#[gpui::test]
fn clicking_the_third_cell_of_the_second_row_puts_the_caret_in_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    cx.run_until_parked();
    caret_at(&fx, cx, 0);
    let cell = at("iii")..at("iii") + 3;
    let (x, y) = spot(&fx, cx, cell.start);
    click(cx, (x + 12.0, y));
    let landed = head(&fx, cx);
    assert!(
        cell.contains(&landed) || landed == cell.end,
        "{landed} not in {cell:?}"
    );
    assert!(
        (block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0,
        "the active table stays an editable grid"
    );
}

#[gpui::test]
fn every_position_in_every_cell_hit_tests_back_to_itself(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    cx.run_until_parked();
    for needle in ["a |", "bb", "ccc", "d |", "e |", "fff", "g |", "h |", "iii"] {
        let start = at(needle);
        let len = needle.trim_end_matches(" |").len();
        for offset in start..=start + len {
            caret_at(&fx, cx, 0);
            let position = spot(&fx, cx, offset);
            click(cx, position);
            assert_eq!(head(&fx, cx), offset, "cell {needle:?}");
        }
    }
}

#[gpui::test]
fn a_selection_covering_the_table_keeps_the_grid(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    cx.run_until_parked();
    fx.view.update(cx, |view, cx| {
        let covering = Selection::new(
            BufferOffset::new(0),
            BufferOffset::new(START + TABLE.len() + 2),
        );
        view.set_selections(SelectionSet::single(covering), cx);
    });
    cx.run_until_parked();
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);

    // One end inside reveals it.
    fx.view.update(cx, |view, cx| {
        let ending_inside = Selection::new(BufferOffset::new(0), BufferOffset::new(at("fff") + 1));
        view.set_selections(SelectionSet::single(ending_inside), cx);
    });
    cx.run_until_parked();
    assert!((block_height(&fx, cx, START) - grid_height(3)).abs() < 1.0);
}

#[gpui::test]
fn column_alignment_shows_in_the_cell_text_positions(cx: &mut TestAppContext) {
    let text =
        "| left header | middle header | right header |\n|:--|:-:|--:|\n| x | y | z |\n\nend\n";
    let (fx, cx) = fixture(cx, text);
    cx.run_until_parked();
    caret_at(&fx, cx, text.len());
    let x_of = |needle: &str, fx: &Fixture, cx: &mut VisualTestContext| {
        spot(fx, cx, text.find(needle).expect("needle")).0
    };
    let (hl, hm, hr) = (
        x_of("left header", &fx, cx),
        x_of("middle header", &fx, cx),
        x_of("right header", &fx, cx),
    );
    let (bx, by, bz) = (
        x_of("x |", &fx, cx),
        x_of("y |", &fx, cx),
        x_of("z |", &fx, cx),
    );
    assert!((bx - hl).abs() < 0.5, "left aligned: {bx} vs {hl}");
    assert!(by > hm + 20.0, "centred: {by} vs {hm}");
    assert!(bz > hr + 20.0, "right aligned: {bz} vs {hr}");
    // The same shift for a cell as wide as its column would be zero: centred
    // text sits halfway between the left and right cases.
    let theme = Theme::light();
    assert!(by - hm < bz - hr + theme.table_cell_padding_x);
}

#[gpui::test]
fn editing_a_cell_from_another_view_lays_out_only_that_block(cx: &mut TestAppContext) {
    let text = format!(
        "{}{DOC}{}",
        "filler paragraph\n\n".repeat(3),
        "tail paragraph\n\n".repeat(3)
    );
    let (fx, cx) = fixture(cx, &text);
    cx.run_until_parked();
    caret_at(&fx, cx, 0);
    let cell = text.find("fff").expect("cell");
    let before = fx.view.read_with(cx, |view, _| view.layout_cache_stats());
    replace(&fx, cx, cell, 3, "ffff");
    let after = fx.view.read_with(cx, |view, _| view.layout_cache_stats());
    // The reparse replaces the table and the blank-line nodes next to it, as
    // it does for a paragraph edit. Count layouts across all resulting frames.
    assert!(
        (1..=3).contains(&(after.misses - before.misses)),
        "{before:?} -> {after:?}"
    );
    assert!(after.hits - before.hits >= 10, "{before:?} -> {after:?}");
}

#[gpui::test]
fn a_caret_blink_costs_no_layout_with_a_table_on_screen(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    cx.run_until_parked();
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::CARET, cx));
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.reused, "{stats:?}");
    assert_eq!(stats.layouts, 0);
}

#[gpui::test]
fn source_mode_never_draws_a_grid(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    let theme = Theme::light();
    let lines = 4.0 * theme.base_font_size * theme.line_height_ratio;
    assert!((block_height(&fx, cx, START) - lines).abs() < 1.0);
}

#[gpui::test]
fn a_table_in_a_quote_is_indented_like_other_leaves(cx: &mut TestAppContext) {
    let text = "> | a | b |\n> |---|---|\n> | c | d |\n\nend\n";
    let (fx, cx) = fixture(cx, text);
    cx.run_until_parked();
    caret_at(&fx, cx, text.len());
    let theme = Theme::light();
    let (x, _) = spot(&fx, cx, text.find("a |").expect("cell"));
    // The cell text starts after the quote's indent and the cell padding.
    assert!(
        x > theme.container_indent + theme.table_cell_padding_x,
        "indented by the quote: {x}"
    );
}

#[gpui::test]
fn a_two_hundred_row_table_lays_out_within_the_frame_budget(cx: &mut TestAppContext) {
    let mut text = String::from("| id | name | note |\n|---:|:--|---|\n");
    for row in 0..200 {
        text.push_str(&format!(
            "| {row} | name {row} | some **bold** and `code` text |\n"
        ));
    }
    text.push_str("\nend\n");
    let (fx, cx) = fixture(cx, &text);
    cx.run_until_parked();
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    println!("200-row table, first frame: {stats:?}");
    caret_at(&fx, cx, text.len());
    // Re-lay out from scratch by revealing and hiding.
    caret_at(&fx, cx, 40);
    caret_at(&fx, cx, text.len());
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    println!("200-row table, grid again: {stats:?}");
    assert!(stats.elapsed.as_millis() < 250, "{stats:?}");
}

#[gpui::test]
fn a_wide_table_wraps_its_cells_inside_the_window(cx: &mut TestAppContext) {
    let long = "words that will have to wrap inside their cell ".repeat(4);
    let text = format!("| id | note |\n|---|---|\n| 1 | {long}|\n| 2 | short |\n\nend\n");
    let (fx, cx) = fixture(cx, &text);
    cx.run_until_parked();
    caret_at(&fx, cx, text.len());
    assert!(
        block_height(&fx, cx, 0) > grid_height(3) + 2.0 * Theme::light().base_font_size,
        "the long cell wrapped"
    );
    let end_of_long = text.find("| 2 |").expect("row") - 2;
    let (x, _) = spot(&fx, cx, end_of_long);
    assert!(x < 800.0, "inside the window: {x}");
}

#[gpui::test]
fn table_keys_move_between_cells_without_changing_the_source(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("a |"));
    cx.simulate_keystrokes("tab");
    assert_eq!(head(&fx, cx), at("bb"));
    cx.simulate_keystrokes("tab");
    assert_eq!(head(&fx, cx), at("ccc"));
    cx.simulate_keystrokes("tab");
    assert_eq!(head(&fx, cx), at("d |"));
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(head(&fx, cx), at("ccc"));
    cx.simulate_keystrokes("down");
    assert_eq!(head(&fx, cx), at("fff"));
    cx.simulate_keystrokes("up");
    assert_eq!(head(&fx, cx), at("ccc"));
    let document = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .map(|document| document.text().to_string())
            .expect("document")
    });
    assert_eq!(document, DOC);
}

#[gpui::test]
fn active_cells_escape_pipes_enter_and_pasted_newlines(cx: &mut TestAppContext) {
    let original = "| 甲 | b |\r\n|---|---|\r\n| 🙂 | d |\r\n";
    let (fx, cx) = fixture(cx, original);
    caret_at(
        &fx,
        cx,
        original.find('甲').expect("CJK cell") + '甲'.len_utf8(),
    );
    cx.simulate_input("|");
    cx.simulate_keystrokes("enter");
    cx.write_to_clipboard(ClipboardItem::new_string("中|文\r\n下一行🙂".to_owned()));
    cx.simulate_keystrokes("secondary-v");
    let edited = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .map(|document| document.text().to_string())
            .expect("document")
    });
    assert_eq!(
        edited,
        "| 甲\\|<br>中\\|文<br>下一行🙂 | b |\r\n|---|---|\r\n| 🙂 | d |\r\n"
    );
    assert_eq!(edited.bytes().filter(|&byte| byte == b'\r').count(), 3);
    assert!((block_height(&fx, cx, 0) - grid_height(2)).abs() < 1.0);
    cx.simulate_keystrokes("secondary-z");
    let undone = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .map(|document| document.text().to_string())
            .expect("document")
    });
    assert_eq!(undone, "| 甲\\|<br> | b |\r\n|---|---|\r\n| 🙂 | d |\r\n");
}

#[gpui::test]
fn table_row_operations_commit_once_and_undo_exactly(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("e |"));
    fx.view
        .update(cx, |view, cx| {
            view.apply_table_op(TableOp::InsertRow { at: 2 }, cx)
        })
        .expect("valid row operation");
    let inserted = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .map(|document| document.text().to_string())
            .expect("document")
    });
    assert!(inserted.contains("| | | |\n"));
    cx.simulate_keystrokes("secondary-z");
    let undone = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .map(|document| document.text().to_string())
            .expect("document")
    });
    assert_eq!(undone, DOC);
}

/// Clicking in front of a visible pipe of a cell and pressing Delete (or
/// Backspace behind it) removes the escaped pipe whole: the hidden
/// backslash never goes alone, so the header row stays a table and a body
/// row gains no column (#55).
#[gpui::test]
fn deleting_a_visible_escaped_pipe_keeps_the_table(cx: &mut TestAppContext) {
    let original = "| 甲\\|🙂 | c |\r\n|------|---|\r\n| 乙\\|😀 | d |\r\n";
    let text = |fx: &Fixture, cx: &mut VisualTestContext| {
        fx.model.read_with(cx, |model, _| {
            model
                .document(fx.doc)
                .map(|document| document.text().to_string())
                .expect("document")
        })
    };
    for (cjk, key) in [("甲", "delete"), ("乙", "delete"), ("甲", "backspace")] {
        let (fx, cx) = fixture(cx, original);
        cx.run_until_parked();
        let slash = original.find(cjk).expect("cell") + cjk.len();
        caret_at(&fx, cx, 0);
        // Before the pipe for Delete, after it for Backspace.
        let target = if key == "delete" { slash } else { slash + 2 };
        let position = spot(&fx, cx, target);
        click(cx, position);
        assert_eq!(
            head(&fx, cx),
            target,
            "{cjk} {key}: the click lands outside the escape"
        );
        cx.simulate_keystrokes(key);
        let mut expected = original.to_owned();
        expected.replace_range(slash..slash + 2, "");
        assert_eq!(
            text(&fx, cx),
            expected,
            "{cjk} {key}: the escaped pipe went whole"
        );
        assert!(
            (block_height(&fx, cx, 0) - grid_height(2)).abs() < 1.0,
            "{cjk} {key}: still a two-row grid"
        );
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(&fx, cx), original, "{cjk} {key}: one undo");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}

/// Each missing cell of a short row is its own click target: clicking it
/// adds the cells up to it in one undo step and puts the caret in it, never
/// at the end of the last real cell (#54).
#[gpui::test]
fn clicking_missing_cells_of_a_short_row_enters_each_of_them(cx: &mut TestAppContext) {
    let original = "| 甲 | b | 🙂 |\r\n|---|---|---|\r\n| 1 |\r\n| x | y | z |\r\n";
    let text = |fx: &Fixture, cx: &mut VisualTestContext| {
        fx.model.read_with(cx, |model, _| {
            model
                .document(fx.doc)
                .map(|document| document.text().to_string())
                .expect("document")
        })
    };
    for (column, header) in [(1, "b"), (2, "🙂")] {
        let (fx, cx) = fixture(cx, original);
        cx.run_until_parked();
        caret_at(&fx, cx, 0);
        let (x, _) = spot(&fx, cx, original.find(header).expect("header"));
        let (_, y) = spot(&fx, cx, original.find('1').expect("short row"));
        click(cx, (x + 4.0, y));
        let edited = text(&fx, cx);
        let caret = head(&fx, cx);
        let cell = fx.model.read_with(cx, |model, _| {
            let document = model.document(fx.doc).expect("document");
            pica_editor::TableView::at(document.syntax(), BufferOffset::new(caret))
                .and_then(|table| table.cell_at(BufferOffset::new(caret)))
        });
        assert_eq!(cell, Some((1, column)), "column {column}: {edited:?}");
        assert!(edited.contains("| 1 |"), "`1` is untouched: {edited:?}");
        assert_eq!(edited.matches("\r\n").count(), 4, "CRLF kept");
        cx.simulate_input("中");
        let typed = text(&fx, cx);
        assert!(
            typed.contains("| 1 |"),
            "typing went into the new cell: {typed:?}"
        );
        cx.simulate_keystrokes("secondary-z");
        cx.simulate_keystrokes("secondary-z");
        assert_eq!(text(&fx, cx), original, "column {column}: undone");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn table_info(
    fx: &Fixture,
    cx: &mut VisualTestContext,
) -> (usize, usize, Vec<pica_editor::ColumnAlignment>) {
    fx.model.read_with(cx, |model, _| {
        let document = model.document(fx.doc).expect("document");
        let table =
            pica_editor::TableView::at(document.syntax(), BufferOffset::new(START)).expect("table");
        (
            table.body_row_count(),
            table.column_count(),
            table.alignments().to_vec(),
        )
    })
}

fn island_present(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| !window.find_all("table-insert-row").is_empty())
}

#[gpui::test]
fn the_island_commits_one_row_or_column_operation_per_click(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("| d") + 3);
    settle(cx);
    assert!(island_present(cx), "caret in a cell mounts the island");
    assert_eq!(table_info(&fx, cx).0, 2);

    cx.update(|window, cx| window.click("table-insert-row", cx));
    settle(cx);
    assert_eq!(table_info(&fx, cx).0, 3, "insert row below");
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_info(&fx, cx).0, 2, "one undo removes the row");

    cx.update(|window, cx| window.click("table-insert-column", cx));
    settle(cx);
    assert_eq!(table_info(&fx, cx).1, 4, "insert column right");
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_info(&fx, cx).1, 3);

    caret_at(&fx, cx, at("| d") + 3);
    settle(cx);
    cx.update(|window, cx| window.click("table-delete-column", cx));
    settle(cx);
    assert_eq!(table_info(&fx, cx).1, 2, "delete the caret's column");
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_info(&fx, cx).1, 3);

    cx.update(|window, cx| window.click("table-delete-row", cx));
    settle(cx);
    assert_eq!(table_info(&fx, cx).0, 1, "delete the caret's row");
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_info(&fx, cx).0, 2);
}

#[gpui::test]
fn the_header_row_cannot_be_deleted_and_the_island_follows_the_caret(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("| a") + 3);
    settle(cx);
    assert!(island_present(cx));
    cx.update(|window, cx| window.click("table-delete-row", cx));
    settle(cx);
    assert_eq!(
        table_info(&fx, cx).0,
        2,
        "the header delete button is disabled"
    );

    caret_at(&fx, cx, at("after"));
    settle(cx);
    assert!(!island_present(cx), "leaving the table unmounts the island");
}

#[gpui::test]
fn the_alignment_menu_rewrites_the_delimiter_row(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("| d") + 3);
    settle(cx);
    assert_eq!(table_info(&fx, cx).2[0], pica_editor::ColumnAlignment::None);

    cx.update(|window, cx| window.click("table-align", cx));
    settle(cx);
    let center = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .into_iter()
            .find(|item| item.label() == Some("Center"))
            .expect("Center menu item")
            .bounds()
            .center()
    });
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
    assert_eq!(
        table_info(&fx, cx).2[0],
        pica_editor::ColumnAlignment::Center
    );
    // Only the first column changed; the operation is one undo step.
    assert_eq!(table_info(&fx, cx).2[1], pica_editor::ColumnAlignment::None);
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_info(&fx, cx).2[0], pica_editor::ColumnAlignment::None);
}

#[gpui::test]
fn the_toolbar_names_its_row_column_and_alignment_scopes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("| a") + 3);
    settle(cx);

    let labels = cx.update(|window, _| {
        [
            window.find("table-row-label").label().map(str::to_owned),
            window.find("table-column-label").label().map(str::to_owned),
            window
                .find("table-alignment-label")
                .label()
                .map(str::to_owned),
            window.find("table-insert-row").label().map(str::to_owned),
            window.find("table-delete-row").label().map(str::to_owned),
            window
                .find("table-insert-column")
                .label()
                .map(str::to_owned),
            window
                .find("table-delete-column")
                .label()
                .map(str::to_owned),
            window.find("table-align").label().map(str::to_owned),
        ]
    });
    assert_eq!(
        labels,
        [
            Some("Rows".to_owned()),
            Some("Columns".to_owned()),
            Some("Column Alignment".to_owned()),
            Some("Insert Row Below".to_owned()),
            Some("Delete Current Row (the header cannot be deleted)".to_owned()),
            Some("Insert Column Right".to_owned()),
            Some("Delete Current Column".to_owned()),
            Some("Current column alignment: Default".to_owned()),
        ]
    );
}

#[gpui::test]
fn deleting_the_only_column_explains_why_it_is_disabled(cx: &mut TestAppContext) {
    let sample = "| 表头🙂 |\r\n| --- |\r\n| 值 |\r\n";
    let (fx, cx) = fixture(cx, sample);
    let caret = sample.find("值").expect("cell") + "值".len();
    caret_at(&fx, cx, caret);
    settle(cx);

    let label = cx.update(|window, _| {
        window
            .find("table-delete-column")
            .label()
            .map(str::to_owned)
    });
    assert_eq!(
        label,
        Some("Delete Current Column (the table must keep one column)".to_owned())
    );
}

#[gpui::test]
fn a_narrow_table_uses_full_menu_actions_and_preserves_crlf_on_undo(cx: &mut TestAppContext) {
    let sample = "| 表头🙂 | 第二列 |\r\n| --- | --- |\r\n| 值 | 尾 |\r\n";
    let (fx, cx) = fixture(cx, sample);
    let caret = sample.find("值").expect("cell") + "值".len();
    caret_at(&fx, cx, caret);
    cx.simulate_resize(size(px(420.0), px(600.0)));
    settle(cx);

    let (compact, direct_buttons) = cx.update(|window, _| {
        (
            window.find("table-actions").label().map(str::to_owned),
            window.find_all("table-insert-row").len(),
        )
    });
    assert_eq!(compact, Some("Table Actions".to_owned()));
    assert_eq!(direct_buttons, 0, "the narrow toolbar does not clip icons");

    cx.update(|window, cx| window.click("table-actions", cx));
    settle(cx);
    let insert = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .into_iter()
            .find(|item| item.label() == Some("Insert Row Below"))
            .expect("full insert-row action")
            .bounds()
            .center()
    });
    cx.simulate_click(insert, Modifiers::default());
    settle(cx);
    assert_eq!(table_info(&fx, cx).0, 2);

    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_info(&fx, cx).0, 1);
    let restored = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .map(|document| document.text().to_string())
            .expect("document")
    });
    assert_eq!(restored, sample, "Undo restores every CRLF and CJK byte");

    cx.update(|window, cx| window.click("table-actions", cx));
    settle(cx);
    let center = cx.update(|window, _| window.find_by_label("Center").bounds().center());
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
    assert_eq!(
        table_info(&fx, cx).2,
        [
            pica_editor::ColumnAlignment::Center,
            pica_editor::ColumnAlignment::None
        ]
    );
}
