//! Semantic block rendering, rich islands, editorial inline diffs, and container wrappers.

mod callout_image;
mod containers;
mod cow_conflicts;
mod editorial_diff;
mod editorial_inline;
mod leaf_islands;
mod leaf_render;
mod math_wrappers;
mod media_callbacks;
pub(crate) mod object_toolbar;
mod presentation;
mod review_media;
mod semantic;
mod staged_proposals;
mod table_code;
mod visual_diff;
mod visual_diff_controls;
mod visual_diff_islands;

pub(crate) use self::callout_image::commit_image_width_resize;
#[allow(unused_imports)]
pub(super) use self::cow_conflicts::wrap_block_with_merge_conflicts;
#[allow(unused_imports)]
pub(super) use self::math_wrappers::{
    block_math_body_from_text_runs, extract_fenced_code_body_with_start,
    mount_live_math_edit_previews, resolve_block_offset, shift_highlights, shift_spans_and_strikes,
    wrap_containers,
};
#[allow(unused_imports)]
pub(super) use self::media_callbacks::make_media_callbacks;
pub(super) use self::presentation::{BlockControl, DisplayChange, write_presentation};
pub(crate) use self::review_media::range_anchor_block;
#[allow(unused_imports)]
pub(super) use self::review_media::{hunk_anchor_block, wrap_block_with_inline_review};
#[allow(unused_imports)]
pub(super) use self::semantic::render_semantic_block;
#[allow(unused_imports)]
pub(super) use self::staged_proposals::wrap_block_with_staged_proposals;
#[allow(unused_imports)]
pub(super) use self::table_code::{
    build_active_table_cell, callout_default_title, extract_code_body_text,
    extract_fenced_code_source, leaf_touches_reveal,
};
#[allow(unused_imports)]
pub(crate) use self::table_code::{footnote_ref_node_ranges, group_footnote_ref_runs};
