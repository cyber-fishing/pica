//! Headless editor core for Pica.
//!
//! Owns the document-level shared truth (`DocumentSession`), per-pane view state
//! (`PaneState`), the lazy `ViewportProjection` and the pure structural commands.
//! See `docs/architecture.zh-CN.md` §3. This crate must never depend on `gpui`.

pub mod commands;
mod display_map;
mod find;
pub mod format;
mod frontmatter;
pub mod html_paste;
mod pane;
mod presentation;
mod projection;
mod session;
mod spell_plan;
mod sync;
mod syntax_query;
mod table;

pub use display_map::{Direction, Fold, FoldKind, FoldSource, ViewportProjection, caret_step};
pub use find::{
    FindError, FindHighlights, FindJob, FindOptions, FindState, LineMatch, ReplaceError,
    ReplaceScope,
};
pub use frontmatter::{
    FRONTMATTER_SUMMARY_LIMIT, FrontmatterDraft, FrontmatterError, FrontmatterField,
    FrontmatterPublication, FrontmatterSummary, frontmatter_draft, frontmatter_metadata,
    frontmatter_publication, frontmatter_rewrite, frontmatter_set_draft, frontmatter_summary,
    has_frontmatter,
};
pub use html_paste::{HtmlPasteError, html_to_markdown, normalize_plain_paste};
pub use pane::{PaneId, PaneState};
pub use presentation::{
    BlockPresentation, Container, Leaf, LeafKind, LinkTarget, ListMarker, Run, RunStyle,
    TokenClass, present_block,
};
pub use projection::ProjectionPolicy;
pub use session::{DocumentChange, DocumentSession, PreparedBulk, SessionError, TrackId};
pub use spell_plan::{
    BlockCheckPriority, DEFAULT_SPELL_MAX_BLOCKS, DEFAULT_SPELL_OVERSCAN_BLOCKS, PlannedSpellBlock,
    SpellCheckPlan, SpellCheckWindow,
};
pub use table::{
    ColumnAlignment, TableError, TableMove, TableNavPolicy, TableNavigation, TableOp, TableView,
    escape_cell_insert, escape_cell_text, table_rewrite,
};
