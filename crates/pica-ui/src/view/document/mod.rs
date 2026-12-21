//! Document canvas, inline review bar, projection toggle, and virtualized/memoized block stacks.

mod canvas;
mod chrome;
mod heights;
mod popovers;
mod rich_preview;
mod rich_preview_dock;
mod semantic;
mod virtualized;

#[allow(unused_imports)]
pub(crate) use self::rich_preview_dock::RichPreviewDockOverride;

#[allow(unused_imports)]
pub(super) use self::canvas::can_reuse_doc_meta;
#[allow(unused_imports)]
pub(crate) use self::canvas::{document_view, document_view_for_studio_preview};
#[allow(unused_imports)]
pub(crate) use self::chrome::projection_control;
#[allow(unused_imports)]
pub(super) use self::chrome::{
    available_frontmatter, build_frontmatter_card, build_inline_review_bar,
};
#[allow(unused_imports)]
pub(super) use self::popovers::{
    make_table_callbacks, open_definition_popover, toggle_definition_popover,
    trailing_caret_element,
};
#[allow(unused_imports)]
pub(super) use self::rich_preview::active_docked_preview_side_width;
#[allow(unused_imports)]
pub(super) use self::semantic::semantic_document;
#[allow(unused_imports)]
pub(super) use self::virtualized::virtualized_document;
