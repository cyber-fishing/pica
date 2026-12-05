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
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("table_operations", true);
            manager.save(settings, cx).expect("enable test plugin");
        });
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
    caret_at(&fx, cx, text.find("c |").expect("quoted body cell"));
    settle(cx);
    let trigger = cx.update(|window, _| window.find("table-actions").bounds());
    open_menu(cx);
    let outline = cx.update(|window, _| window.find("table-object-outline").bounds());
    assert_eq!(trigger.top(), outline.top());
    assert_eq!(outline.left(), px(x - theme.table_cell_padding_x));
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

fn table_text(fx: &Fixture, cx: &mut VisualTestContext) -> String {
    fx.model.read_with(cx, |model, _| {
        model.document(fx.doc).expect("document").text().to_string()
    })
}

fn menu_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| !window.find_all("preview-menu").is_empty())
}

fn open_menu(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.click("table-actions", cx));
    settle(cx);
    assert!(menu_open(cx));
}

fn action_spot(cx: &mut VisualTestContext, label: &str) -> gpui::Point<gpui::Pixels> {
    cx.update(|window, _| window.find_by_label(label).bounds().center())
}

fn choose(cx: &mut VisualTestContext, label: &str) {
    let at = action_spot(cx, label);
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

fn preview(cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    cx.update(|window, _| window.find("table-operation-preview").bounds())
}

#[gpui::test]
fn disabling_table_operations_closes_the_menu_and_preserves_text_editing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("| d") + 2);
    open_menu(cx);
    cx.update(|_, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("table_operations", false);
            manager
                .save(settings, cx)
                .expect("disable table operations");
        });
    });
    settle(cx);
    assert!(!menu_open(cx));
    assert!(cx.update(|window, _| window.try_find("table-actions").is_none()));
    let changed = fx.view.update(cx, |view, cx| {
        view.apply_table_op(pica_editor::TableOp::InsertRow { at: 1 }, cx)
            .expect("guarded operation")
    });
    assert!(!changed);
    assert_eq!(table_text(&fx, cx), DOC);

    cx.focus(&fx.view);
    cx.simulate_input("X");
    settle(cx);
    assert!(table_text(&fx, cx).contains("Xd"));
}

#[gpui::test]
fn the_menu_previews_the_exact_row_edges_before_enter_commits(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    let cell = at("| d") + 2;
    caret_at(&fx, cx, cell);
    let (cell_x, cell_y) = spot(&fx, cx, cell);
    cx.simulate_keystrokes("shift-f10");
    settle(cx);
    assert!(menu_open(cx));
    let outline = cx.update(|window, _| window.find("table-object-outline").bounds());
    assert_eq!(spot(&fx, cx, cell), (cell_x, cell_y));

    cx.simulate_keystrokes("down");
    settle(cx);
    let above = preview(cx);
    assert!(
        above.center().y < px(cell_y),
        "row starts at {above:?}, caret at {cell_y}, outline {outline:?}"
    );
    assert_eq!(above.size.width, outline.size.width);
    cx.simulate_keystrokes("down");
    settle(cx);
    let below = preview(cx);
    assert!(below.center().y > px(cell_y));
    assert!(below.size.height < px(5.0));
    assert_eq!(table_text(&fx, cx), DOC);

    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(!menu_open(cx));
    assert_eq!(table_info(&fx, cx).0, 3);
    assert!(table_text(&fx, cx).contains("| d | e | fff |\n| | | |\n| g |"));
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_text(&fx, cx), DOC);
}

#[gpui::test]
fn hovering_column_actions_marks_the_edges_and_the_whole_column(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    let cell = at("| e") + 2;
    caret_at(&fx, cx, cell);
    open_menu(cx);
    let (cell_x, _) = spot(&fx, cx, cell);

    for (label, left) in [
        ("Insert Column to the Left", true),
        ("Insert Column to the Right", false),
    ] {
        let at = action_spot(cx, label);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        settle(cx);
        let line = preview(cx);
        assert!(line.size.width < px(5.0));
        assert_eq!(line.center().x < px(cell_x), left);
    }
    let remove = action_spot(cx, "Delete Current Column");
    cx.simulate_mouse_move(remove, None, Modifiers::default());
    settle(cx);
    let column = preview(cx);
    assert!(column.size.width > px(30.0));
    assert!(column.origin.x < px(cell_x) && column.origin.x + column.size.width > px(cell_x));
    assert_eq!(
        table_text(&fx, cx),
        DOC,
        "hover never modifies the document"
    );

    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!menu_open(cx));
    assert!(cx.update(|window, _| window.find_all("table-operation-preview").is_empty()));
    assert_eq!(table_text(&fx, cx), DOC);

    open_menu(cx);
    choose(cx, "Insert Column to the Left");
    assert_eq!(table_info(&fx, cx).1, 4);
    assert!(table_text(&fx, cx).starts_with("intro\n\n| a | | bb | ccc |"));
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_text(&fx, cx), DOC);

    open_menu(cx);
    choose(cx, "Delete Current Column");
    assert_eq!(table_info(&fx, cx).1, 2);
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_text(&fx, cx), DOC);
}

#[gpui::test]
fn the_menu_preserves_table_header_and_last_column_rules(cx: &mut TestAppContext) {
    let sample = "说明\r\n\r\n| 表头🙂 |\r\n| --- |\r\n| 值 |\r\n";
    let (fx, cx) = fixture(cx, sample);
    caret_at(&fx, cx, sample.find('表').expect("header"));
    open_menu(cx);
    for label in [
        "Insert Row Above (the header must stay first)",
        "Delete Current Row (the header cannot be deleted)",
        "Delete Current Column (the table must keep one column)",
    ] {
        choose(cx, label);
        assert!(menu_open(cx));
        assert_eq!(table_text(&fx, cx), sample);
    }

    cx.simulate_keystrokes("down");
    settle(cx);
    assert!(
        preview(cx).size.height < px(5.0),
        "the keyboard skips the disabled insertion"
    );
    choose(cx, "Insert Row Below");
    assert!(table_text(&fx, cx).contains("| --- |\r\n| |\r\n| 值 |"));
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_text(&fx, cx), sample);
}

#[gpui::test]
fn right_click_selects_the_clicked_cell_for_table_operations(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, 0);
    let cell = at("| e") + 2;
    let (x, y) = spot(&fx, cx, cell);
    let position = point(px(x + 1.0), px(y));
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
    settle(cx);
    assert!(menu_open(cx));
    choose(cx, "Center");
    assert_eq!(
        table_info(&fx, cx).2,
        [
            pica_editor::ColumnAlignment::None,
            pica_editor::ColumnAlignment::Center,
            pica_editor::ColumnAlignment::None,
        ]
    );
    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(table_text(&fx, cx), DOC);
}

#[gpui::test]
fn the_trigger_follows_the_short_grid_and_the_menu_fits_a_narrow_pane(cx: &mut TestAppContext) {
    let sample = "说明\n\n| 第 3 小题 |\n| --- |\n| 1 |\n";
    let (fx, cx) = fixture(cx, sample);
    let header = sample.find('第').expect("header");
    settle(cx);
    let before = spot(&fx, cx, header);
    caret_at(&fx, cx, header);
    settle(cx);
    assert_eq!(spot(&fx, cx, header), before);

    for width in [800.0, 420.0, 800.0] {
        cx.simulate_resize(size(px(width), px(600.0)));
        settle(cx);
        let trigger = cx.update(|window, _| window.find("table-actions").bounds());
        open_menu(cx);
        let (outline, bounds) = cx.update(|window, _| {
            (
                window.find("table-object-outline").bounds(),
                window.find("preview-menu").bounds(),
            )
        });
        assert_eq!(trigger.top(), outline.top());
        assert!(
            (trigger.right() < outline.left() && bounds.right() < outline.left())
                || (trigger.left() > outline.right() && bounds.left() > outline.right()),
            "the trigger and its menu share the same side of a short table"
        );
        assert!(bounds.origin.x >= px(0.0));
        assert!(bounds.origin.x + bounds.size.width <= px(width));
        cx.simulate_keystrokes("escape");
        settle(cx);
    }

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    settle(cx);
    assert!(cx.update(|window, _| window.find_all("table-actions").is_empty()));
}

#[gpui::test]
fn table_controls_stay_at_the_table_corner_across_selection_and_scroll(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase};

    let mut sample = "intro\n\n".repeat(4);
    sample.push_str("| Question | Answer |\n| --- | --- |\n| selected | A |\n");
    sample.push_str(&"| next | B |\n".repeat(40));
    let (fx, cx) = fixture(cx, &sample);
    cx.simulate_resize(size(px(1600.), px(720.)));
    let cell = sample.find("selected").expect("first body cell");
    caret_at(&fx, cx, cell);
    settle(cx);
    let trigger = |cx: &mut VisualTestContext| {
        cx.update(|window, _| {
            window
                .try_find("table-actions")
                .map(|button| button.bounds())
        })
    };
    let scroll = |cx: &mut VisualTestContext, dy: f32| {
        cx.simulate_event(ScrollEvent {
            position: point(px(1120.), px(250.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        // Verify after one render, without waiting for an unrelated redraw or caret blink.
        cx.update(|window, cx| window.render_frame(cx));
    };
    let before = trigger(cx).expect("selected table has an action");
    let other = sample.find("next | B").expect("second body row") + "next | ".len();
    caret_at(&fx, cx, other);
    settle(cx);
    assert_eq!(
        trigger(cx),
        Some(before),
        "changing row and column keeps the corner"
    );
    scroll(cx, -38.0);
    let after = trigger(cx).expect("corner remains visible");
    assert_eq!(after.origin.x, before.origin.x);
    assert!((before.origin.y - after.origin.y - px(38.0)).abs() <= px(1.0));

    open_menu(cx);
    let menu =
        |cx: &mut VisualTestContext| cx.update(|window, _| window.find("preview-menu").bounds());
    let initial_menu = menu(cx);
    let reference = cx.update(|window, _| window.find("table-reference-cell").bounds());
    let (x, y) = spot(&fx, cx, other);
    assert!(reference.contains(&point(px(x), px(y))));
    scroll(cx, -20.0);
    let moved_menu = menu(cx);
    assert!((initial_menu.origin.y - moved_menu.origin.y - px(20.0)).abs() <= px(1.0));
    let total = f32::from(before.top()) + 15.0;
    scroll(cx, 58.0 - total);
    assert!(
        !menu_open(cx),
        "the menu closes when its table corner leaves, even with the cell still visible"
    );
    assert!(
        trigger(cx).is_none(),
        "no trigger stays at the top of the table"
    );
    cx.simulate_keystrokes("shift-f10");
    settle(cx);
    assert!(
        menu_open(cx),
        "the visible cell provides an explicit keyboard fallback"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    scroll(cx, total);
    assert_eq!(trigger(cx), Some(before));
}

#[gpui::test]
fn selecting_another_table_moves_the_action_to_the_new_table(cx: &mut TestAppContext) {
    let sample = format!("{DOC}\n| Other | Table |\n| --- | --- |\n| second | cell |\n");
    let (fx, cx) = fixture(cx, &sample);
    cx.simulate_resize(size(px(1600.), px(720.)));
    caret_at(&fx, cx, at("| d") + 2);
    settle(cx);
    open_menu(cx);
    let other = sample.find("second").expect("second table body");
    let (x, y) = spot(&fx, cx, other);
    click(cx, (x + 1.0, y));
    settle(cx);
    assert!(!menu_open(cx));
    let trigger = cx.update(|window, _| window.find("table-actions").bounds());
    open_menu(cx);
    let (outline, cell) = cx.update(|window, _| {
        (
            window.find("table-object-outline").bounds(),
            window.find("table-reference-cell").bounds(),
        )
    });
    assert_eq!(trigger.top(), outline.top());
    assert!((cell.center().y - px(y)).abs() <= px(2.0));
}

#[gpui::test]
fn an_outside_click_and_a_document_edit_dismiss_the_preview(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, DOC);
    caret_at(&fx, cx, at("| d") + 2);
    open_menu(cx);
    let outside = spot(&fx, cx, 0);
    click(cx, outside);
    settle(cx);
    assert!(!menu_open(cx));
    assert_eq!(head(&fx, cx), 0);

    caret_at(&fx, cx, at("| d") + 2);
    open_menu(cx);
    replace(&fx, cx, 0, "intro".len(), "external");
    settle(cx);
    assert!(!menu_open(cx));
    assert!(table_text(&fx, cx).starts_with("external\n"));
}

#[gpui::test]
fn the_menu_leaves_the_reference_row_clear_in_a_small_pane(cx: &mut TestAppContext) {
    let mut sample = String::from(
        "| This is a wide column title | This is another wide column title |\n| --- | --- |\n",
    );
    for _ in 0..22 {
        sample.push_str("| Left cell | Right cell |\n");
    }
    let (fx, cx) = fixture(cx, &sample);
    cx.simulate_resize(size(px(330.0), px(320.0)));
    let cell = sample.find("Right cell").expect("body cell");
    caret_at(&fx, cx, cell);
    settle(cx);
    open_menu(cx);
    let (reference, menu) = cx.update(|window, _| {
        (
            window.find("table-reference-cell").bounds(),
            window.find("preview-menu").bounds(),
        )
    });
    assert!(
        reference.origin.y + reference.size.height <= menu.origin.y
            || menu.origin.y + menu.size.height <= reference.origin.y,
        "the current row is visible alongside the menu: {reference:?}, {menu:?}",
    );

    cx.simulate_keystrokes("end");
    settle(cx);
    let alignment = preview(cx);
    assert_eq!(alignment.origin.x, reference.origin.x);
    assert_eq!(alignment.size.width, reference.size.width);
    assert_eq!(table_text(&fx, cx), sample);
}
