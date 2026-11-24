//! Rendered tables (docs §8): the pure rules behind the grid the canvas draws
//! for a pipe table the selection is not in.
//!
//! Everything here is free of gpui and testable headlessly: `widths` decides
//! the column widths, `cells` hands each cell the runs inside its range, and
//! `reveal` decides when the grid gives way to the editable source. The
//! structure itself (rows, cells, alignments) always comes from
//! [`pica_editor::TableView`]; text is never scanned for pipes.

pub mod cells;
pub mod reveal;
pub mod widths;
