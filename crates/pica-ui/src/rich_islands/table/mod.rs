//! Interactive CST-backed 2D GFM table island renderer, anchored actions menu,
//! live geometric operation previews, and pure `pica-editor` table mutations.
//!
//! Every cell text, alignment, and source range comes exclusively from
//! [`pica_editor::TableView`] and projected `Run`s; this module never re-parses
//! Markdown and never stores editable table text outside `DocumentSession`.

mod body;
mod menu;
mod model;
mod ops;
mod view;
mod view_cell;
mod view_rows;

pub(crate) use self::model::table_element_key_with_stable;

/// Thickness in logical points of the geometric insertion preview bar.
pub(super) const INSERT_PREVIEW_BAR_PT: f32 = 3.0;

#[allow(unused_imports)]
pub(crate) use self::model::{
    CellImageSpan, CellMathSpan, CellRunSpan, CellSafeHtmlSpan, TableApplyError, TableMathContext,
    TableMediaContext, TableModel, TablePresentationContext,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::ops::apply_table_op;
#[allow(unused_imports)]
pub(crate) use self::ops::{
    TableActionItem, TableMenuState, apply_table_op_at, enter_table_cell, navigate_table,
    table_action_items, table_enter_row, table_tab_or_append_row,
};
#[allow(unused_imports)]
pub(crate) use self::view::{
    ActiveCellDisplay, TableCallbacks, mount_active_table_menu_overlay, table_island_view_with_edit,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::view::{table_island_view, table_island_view_configured};

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::menu::*,
    self::model::*,
    self::ops::*,
    self::view::*,
    self::view_cell::*,
    self::view_rows::*,
    crate::layout_engine::DocumentStyleSheet,
    crate::rich_islands::math::{MathStore, inline_math_box_sized},
    crate::rich_islands::media::MediaIslandStore,
    crate::theme::WorkbenchTheme,
    pica_buffer::{BufferOffset, Revision, Rope, SelectionSet, TextSource, UndoPolicy},
    pica_editor::{
        ColumnAlignment, DocumentSession, Leaf, LeafKind, PaneId, PaneState, ProjectionPolicy, Run,
        RunStyle, TableError, TableMove, TableNavigation, TableOp, TableView,
    },
    rune::{Align, El, Tx, col},
    std::ops::Range,
    std::rc::Rc,
};

#[cfg(test)]
#[path = "../table_tests.rs"]
mod tests;
