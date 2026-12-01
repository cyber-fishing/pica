//! Headless editor core for Pica.
//!
//! Owns the document-level shared truth (`DocumentSession`), per-pane view state
//! (`PaneState`), the `DisplayMap` projection and the pure structural commands.
//! See `docs/architecture.zh-CN.md` §3, §6, §7 and §8.3. This crate must never
//! depend on `gpui`.

pub mod commands;
mod display_map;
mod find;
pub mod format;
mod frontmatter;
mod height;
pub mod html_paste;
mod pane;
mod pixels;
mod presentation;
mod projection;
mod scroll;
mod session;
mod sync;
mod syntax_query;
mod table;

pub use display_map::{
    Direction, DisplayMap, DisplayMapError, DisplayOffset, DisplayPoint, Fold, FoldKind,
    FoldSource, ViewportProjection, caret_step,
};
pub use find::{FindError, FindJob, FindOptions, FindState};
pub use frontmatter::{
    FRONTMATTER_SUMMARY_LIMIT, FrontmatterDraft, FrontmatterError, FrontmatterField,
    FrontmatterPublication, FrontmatterSummary, frontmatter_draft, frontmatter_metadata,
    frontmatter_publication, frontmatter_rewrite, frontmatter_set_draft, frontmatter_summary,
    has_frontmatter,
};
pub use height::{
    BlockHeight, HEIGHT_RESOLUTION, HeightError, HeightEstimator, HeightState, HeightSumTree,
    MAX_TOTAL_HEIGHT,
};
pub use pane::{PaneId, PaneState};
pub use pixels::Pixels;
pub use presentation::{
    BlockPresentation, Container, Leaf, LeafKind, LinkTarget, ListMarker, Run, RunStyle,
    TokenClass, present_block, present_block_selected,
};
pub use projection::ProjectionPolicy;
pub use scroll::{ScrollAnchor, ScrollbarMetrics, scrollbar_metrics};
pub use session::{DocumentChange, DocumentSession, SessionError, TrackId};
pub use table::{
    ColumnAlignment, TableError, TableMove, TableNavPolicy, TableNavigation, TableOp, TableView,
    escape_cell_insert, escape_cell_text, table_rewrite,
};
