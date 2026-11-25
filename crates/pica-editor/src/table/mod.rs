//! 2D pipe-table operations (`docs/architecture.zh-CN.md` §7.3).
//!
//! A table is never copied into a separate data model. [`TableView`] reads the
//! exact byte ranges of rows, cells and pipes from the CST, and
//! [`table_rewrite`] turns a [`TableOp`] into the minimal [`TextEdit`]s against
//! those ranges, so every untouched cell keeps its bytes (spacing, escapes,
//! inline markup).
//!
//! [`TextEdit`]: pica_buffer::TextEdit

mod cells;
mod escape;
mod nav;
mod ops;
mod view;

pub(crate) use escape::escaped_pipe_around;
pub use escape::{escape_cell_insert, escape_cell_text};
pub use nav::{TableMove, TableNavPolicy, TableNavigation};
pub use ops::{TableError, TableOp, table_rewrite};
pub use view::{ColumnAlignment, TableView};
