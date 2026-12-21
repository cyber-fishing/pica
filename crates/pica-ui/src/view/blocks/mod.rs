//! Semantic block rendering, rich islands, editorial inline diffs, and container wrappers.

mod containers;
mod cow_conflicts;
mod leaf_islands;
mod leaf_render;
mod math_wrappers;
mod presentation;
mod review_media;
mod semantic;
mod table_code;

#[allow(unused_imports)]
pub(super) use self::cow_conflicts::{
    append_unified_cow_and_proposal_actions, wrap_block_with_merge_conflicts,
};
#[allow(unused_imports)]
pub(super) use self::math_wrappers::{
    block_math_body_from_text_runs, extract_fenced_code_body_with_start,
    mount_live_math_edit_previews, resolve_block_offset, shift_highlights, shift_spans_and_strikes,
    wrap_containers,
};
pub(super) use self::presentation::{BlockControl, DisplayChange, write_presentation};
pub(crate) use self::review_media::commit_image_width_resize;
#[allow(unused_imports)]
pub(super) use self::review_media::{
    build_editorial_split_diff, build_editorial_unified_diff, clamp_diff_preview,
    hunk_anchor_block, make_media_callbacks, range_anchor_block, wrap_block_with_inline_review,
};
#[allow(unused_imports)]
pub(super) use self::semantic::render_semantic_block;
#[allow(unused_imports)]
pub(super) use self::table_code::{
    build_active_table_cell, callout_default_title, extract_code_body_text,
    extract_fenced_code_source, leaf_touches_reveal,
};
#[allow(unused_imports)]
pub(crate) use self::table_code::{footnote_ref_node_ranges, group_footnote_ref_runs};
