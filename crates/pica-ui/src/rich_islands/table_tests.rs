#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferMetadata;
use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
use pica_markdown::DialectFlags;
use rune::{Cx, Env, Runtime};

use super::*;

fn session(source: &str) -> (DocumentSession, PaneId) {
    let mut doc = DocumentSession::new(
        Rope::from(source),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let pane = doc.attach_pane();
    (doc, pane)
}

fn first_table_model(doc: &DocumentSession) -> TableModel {
    let map = ViewportProjection::new(
        doc.text(),
        doc.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let block = present_block(doc.text(), doc.syntax(), &map, 0).expect("table block");
    TableModel::from_leaf(doc.text(), doc.syntax(), &block.leaves[0], doc.revision())
        .expect("table model")
}

#[test]
fn table_action_guards_protect_header_row_and_last_column() {
    let header_single = table_action_items(0, 0, 1, ColumnAlignment::None);
    assert_eq!(header_single.len(), 10);
    // Insert Row Above & Delete Row disabled on header row.
    assert!(!header_single[0].enabled);
    assert!(header_single[1].enabled);
    assert!(!header_single[2].enabled);
    // Delete Column disabled when only 1 column remains.
    assert!(header_single[3].enabled);
    assert!(header_single[4].enabled);
    assert!(!header_single[5].enabled);
    assert!(header_single[6].checked);

    let body_multi = table_action_items(1, 1, 3, ColumnAlignment::Right);
    assert!(body_multi[0].enabled);
    assert!(body_multi[1].enabled);
    assert!(body_multi[2].enabled);
    assert!(body_multi[5].enabled);
    assert!(body_multi[9].checked);
    assert!(!body_multi[6].checked);

    // Ragged extra column past header column_count disables column/alignment ops.
    let ragged = table_action_items(1, 2, 2, ColumnAlignment::None);
    assert!(!ragged[3].enabled);
    assert!(!ragged[4].enabled);
    assert!(!ragged[5].enabled);
    assert!(!ragged[6].enabled);
}

#[test]
fn apply_table_op_and_navigation_mutate_session_with_cjk_and_undo() {
    let source = "| 名称 | 价格 |\n| :--- | ---: |\n| 苹果 | 3 |\n";
    let (mut doc, pane) = session(source);
    let start = BufferOffset::new(source.find("苹果").unwrap());
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(start));

    // Insert row below body row 1.
    apply_table_op(&mut doc, pane, &TableOp::InsertRow { at: 2 }).expect("insert row");
    assert_eq!(
        TableView::at(doc.syntax(), BufferOffset::ZERO)
            .unwrap()
            .body_row_count(),
        2
    );

    // Set alignment on column 0 to Center.
    apply_table_op_at(
        &mut doc,
        pane,
        BufferOffset::ZERO,
        &TableOp::SetAlignment {
            column: 0,
            alignment: ColumnAlignment::Center,
        },
    )
    .expect("set alignment");
    assert_eq!(
        TableView::at(doc.syntax(), BufferOffset::ZERO)
            .unwrap()
            .alignments()[0],
        ColumnAlignment::Center
    );

    // Guarded header delete fails cleanly without corrupting buffer.
    let err = apply_table_op_at(
        &mut doc,
        pane,
        BufferOffset::ZERO,
        &TableOp::DeleteRow { row: 0 },
    )
    .unwrap_err();
    assert_eq!(err, TableApplyError::Table(TableError::HeaderRow));

    // Cell navigation via TableNavPolicy enters cell (0, 1).
    assert!(enter_table_cell(&mut doc, pane, BufferOffset::ZERO, 0, 1).unwrap());
    let caret = doc.pane(pane).unwrap().selections().primary().head;
    let table = TableView::at(doc.syntax(), BufferOffset::ZERO).unwrap();
    assert_eq!(table.cell_at(caret), Some((0, 1)));
    assert!(navigate_table(&mut doc, pane, TableNavigation::Next).unwrap());
}

#[test]
fn table_island_view_renders_accessible_grid_anchored_menu_and_preview_bars() {
    let source = "| 名称 | 价格 |\n| :---: | ---: |\n| 苹果 | 3 |\n| 香蕉 | 5 |\n";
    let (doc, _pane) = session(source);
    let model = first_table_model(&doc);
    let mut menu_state = TableMenuState::new();
    menu_state.open_for(model.range.clone(), (1, 0));
    menu_state.set_hovered(Some(TableOp::InsertRow { at: 1 }));

    struct App {
        model: TableModel,
        menu: TableMenuState,
        applied: Vec<TableOp>,
    }

    fn view(s: &App, _cx: &mut Cx<App>) -> El {
        let mut overlay = Vec::new();
        let callbacks = TableCallbacks::<App> {
            on_cell_click: Rc::new(|app, range, r, c, _| {
                app.menu.set_active_cell(range, (r, c));
            }),
            on_toggle_menu: Rc::new(|app, range, cell, _| {
                app.menu.toggle_for(range, cell);
            }),
            on_close_menu: Rc::new(|app, _| {
                app.menu.close();
            }),
            on_hover_op: Rc::new(|app, op, _| {
                app.menu.set_hovered(op);
            }),
            on_apply_op: Rc::new(|app, _range, op, _| {
                app.applied.push(op);
            }),
            on_open_definition: None,
        };
        let table = table_island_view(
            &s.model,
            &s.menu,
            WorkbenchTheme::new(false),
            callbacks,
            &mut overlay,
        );
        col().w_full().h_full().child(table).children(overlay)
    }

    let mut rt = Runtime::new(
        App {
            model,
            menu: menu_state,
            applied: Vec::new(),
        },
        view,
        (900.0, 640.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let elements = rt.elements();

    assert!(
        elements
            .iter()
            .any(|e| e.role == "table" && e.label.as_deref() == Some("Table: 3 rows, 2 columns"))
    );
    assert_eq!(elements.iter().filter(|e| e.role == "row").count(), 3);
    assert_eq!(
        elements.iter().filter(|e| e.role == "columnheader").count(),
        2
    );
    assert_eq!(elements.iter().filter(|e| e.role == "cell").count(), 4);
    assert!(elements.iter().any(|e| e.role == "menu"));
    let menu_items = elements
        .iter()
        .filter(|e| e.role == "menuitem" || e.role == "menuitemradio")
        .count();
    assert_eq!(menu_items, 10, "all 10 TableOp menu items must be exposed");
}

#[test]
fn table_cells_render_inline_math_in_headers_and_body_cells() {
    let md =
        "| 函数 $f(x)$ | 导数 $f'(x)$ |\n| --- | --- |\n| **幂函数** $x^2$ 与 `pow` | $2x$ |\n";
    let (doc, _) = session(md);
    let model = first_table_model(&doc);
    assert_eq!(model.header_math[0].len(), 1);
    assert_eq!(model.header_math[0][0].source, "f(x)");
    assert_eq!(model.header_math[1][0].source, "f'(x)");
    assert_eq!(model.body_math[0][0][0].source, "x^2");
    assert_eq!(model.body_math[0][1][0].source, "2x");

    use crate::rich_islands::math::{TABLE_BODY_FONT_SIZE, TABLE_HEADER_FONT_SIZE};
    let math = MathStore::new();
    let theme = WorkbenchTheme::new(true);
    // Prime & settle all 4 table formulas.
    for (src, sz) in [
        ("f(x)", TABLE_HEADER_FONT_SIZE),
        ("f'(x)", TABLE_HEADER_FONT_SIZE),
        ("x^2", TABLE_BODY_FONT_SIZE),
        ("2x", TABLE_BODY_FONT_SIZE),
    ] {
        let _ = inline_math_box_sized(&math, src, sz, theme.ink, 2.0);
    }
    let start = std::time::Instant::now();
    while !math.is_settled() {
        math.poll();
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    math.poll();

    struct App {
        model: TableModel,
        menu: TableMenuState,
        math: MathStore,
    }
    fn view(s: &App, _cx: &mut Cx<App>) -> El {
        let callbacks = TableCallbacks::<App> {
            on_cell_click: Rc::new(|_, _, _, _, _| {}),
            on_toggle_menu: Rc::new(|_, _, _, _| {}),
            on_close_menu: Rc::new(|_, _| {}),
            on_hover_op: Rc::new(|_, _, _| {}),
            on_apply_op: Rc::new(|_, _, _, _| {}),
            on_open_definition: None,
        };
        table_island_view_with_edit(
            &s.model,
            &s.menu,
            WorkbenchTheme::new(true),
            callbacks,
            None,
            false,
            None,
            Some(TableMathContext {
                store: &s.math,
                scale: 2.0,
            }),
            None,
            None,
        )
    }
    let mut rt = Runtime::new(
        App {
            model,
            menu: TableMenuState::new(),
            math,
        },
        view,
        (800.0, 400.0),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    let imgs: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| e.role == "img")
        .filter_map(|e| e.label)
        .collect();
    for expected in ["f(x)", "f'(x)", "x^2", "2x"] {
        assert!(
            imgs.iter().any(|l| l == expected),
            "table cell formula `{expected}` must render as inline img widget; got {imgs:?}"
        );
    }
}

#[test]
fn table_tab_appends_row_and_enter_navigates_appends_or_exits() {
    let md = "| A | B |\n| --- | --- |\n| 1 | 2 |\n";
    let mut doc = DocumentSession::new(
        Rope::from(md),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let pane = doc.attach_pane();
    let table_start = BufferOffset::ZERO;

    // Place caret in bottom-right cell (row 1, col 1) -> Tab appends row 2 & enters (2, 0).
    assert!(enter_table_cell(&mut doc, pane, table_start, 1, 1).unwrap());
    assert!(table_tab_or_append_row(&mut doc, pane, false).unwrap());
    let table = TableView::at(doc.syntax(), table_start).expect("table");
    assert_eq!(table.body_row_count(), 2);
    let head = doc.pane(pane).unwrap().selections().primary().head;
    assert_eq!(table.cell_at(head), Some((2, 0)));

    // Row 2 is blank -> Enter exits cleanly past the table!
    assert!(table_enter_row(&mut doc, pane).unwrap());
    let after_exit = doc.pane(pane).unwrap().selections().primary().head;
    assert_eq!(after_exit, table.range().end);

    // From header (0, 1) -> Enter moves down to (1, 1).
    assert!(enter_table_cell(&mut doc, pane, table_start, 0, 1).unwrap());
    assert!(table_enter_row(&mut doc, pane).unwrap());
    let table2 = TableView::at(doc.syntax(), table_start).expect("table");
    let head2 = doc.pane(pane).unwrap().selections().primary().head;
    assert_eq!(table2.cell_at(head2), Some((1, 1)));
}

#[test]
fn navigate_table_vertical_blocked_in_raw_source_and_reading_while_live_fill_and_undo_work() {
    let ragged = "| A | B | C |\n| --- | --- | --- |\n| 1 |\n";
    let mut doc = DocumentSession::new(
        Rope::from(ragged),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let pane = doc.attach_pane();
    let col_c = BufferOffset::new(ragged.find('C').unwrap());

    // RawSource: vertical table navigation is rejected defensively without
    // mutating text, revision, undo history, or caret offset.
    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::RawSource);
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(col_c));
    let rev_before = doc.revision();
    assert!(!navigate_table(&mut doc, pane, TableNavigation::Below).unwrap());
    assert_eq!(doc.text().to_string(), ragged);
    assert_eq!(doc.revision(), rev_before);
    assert!(!doc.can_undo());
    assert_eq!(doc.pane(pane).unwrap().selections().primary().head, col_c);

    // Also rejected for Above in RawSource.
    let body_one = BufferOffset::new(ragged.find('1').unwrap());
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(body_one));
    assert!(!navigate_table(&mut doc, pane, TableNavigation::Above).unwrap());
    assert_eq!(doc.text().to_string(), ragged);
    assert_eq!(doc.revision(), rev_before);
    assert!(!doc.can_undo());
    assert_eq!(
        doc.pane(pane).unwrap().selections().primary().head,
        body_one
    );

    // Reading: every table navigation direction is blocked.
    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::Reading);
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(col_c));
    for dir in [
        TableNavigation::Below,
        TableNavigation::Above,
        TableNavigation::Next,
        TableNavigation::Previous,
    ] {
        assert!(!navigate_table(&mut doc, pane, dir).unwrap());
    }
    assert_eq!(doc.text().to_string(), ragged);
    assert_eq!(doc.revision(), rev_before);
    assert!(!doc.can_undo());

    // LiveWysiwyg: Down from header column 2 fills missing cells in the
    // ragged body row, and a single undo restores the exact original text.
    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::LiveWysiwyg);
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(col_c));
    assert!(navigate_table(&mut doc, pane, TableNavigation::Below).unwrap());
    assert_ne!(doc.text().to_string(), ragged);
    assert_ne!(doc.revision(), rev_before);
    assert!(doc.can_undo());
    let table = TableView::at(doc.syntax(), BufferOffset::ZERO).expect("table");
    let landed = doc.pane(pane).unwrap().selections().primary().head;
    assert_eq!(table.cell_at(landed), Some((1, 2)));

    doc.undo(Some(pane)).unwrap().unwrap();
    assert_eq!(doc.text().to_string(), ragged);
    assert_eq!(doc.revision(), rev_before);
}
