//! Document canvas, inline review bar, projection toggle, and virtualized/memoized block stacks.

mod canvas;
mod chrome;
mod doc_meta_reuse;
mod heights;
mod margin_rail;
mod popovers;
mod review_bar;
mod semantic;
mod virtualized;

#[allow(unused_imports)]
pub(crate) use self::canvas::{document_view, document_view_for_studio_preview};
#[allow(unused_imports)]
pub(crate) use self::chrome::projection_control;
#[allow(unused_imports)]
pub(super) use self::chrome::{available_frontmatter, build_frontmatter_card};
#[allow(unused_imports)]
pub(super) use self::doc_meta_reuse::try_reuse_doc_meta;
#[allow(unused_imports)]
pub(super) use self::margin_rail::{pad_for_margin_rail, wrap_block_with_margin_rail};
#[allow(unused_imports)]
pub(super) use self::popovers::{
    make_table_callbacks, open_definition_popover, toggle_definition_popover,
    trailing_caret_element,
};
#[allow(unused_imports)]
pub(super) use self::review_bar::build_inline_review_bar;
#[allow(unused_imports)]
pub(crate) use self::review_bar::{
    REVIEW_CHANGES_POPOVER_KEY, REVIEW_CHANGES_TRIGGER_KEY, build_review_changes_popover_parts,
    should_show_unified_review_bar,
};
#[allow(unused_imports)]
pub(super) use self::semantic::semantic_document;
#[allow(unused_imports)]
pub(super) use self::virtualized::virtualized_document;
