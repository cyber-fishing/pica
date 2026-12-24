//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod commands_support;
mod display_map_common;
mod format_support;
mod presentation_common;

mod bulk_find;
mod commands_block;
mod commands_edit;
mod commands_enter;
mod commands_ime;
mod commands_inline;
mod commands_link;
mod commands_list;
mod commands_proptest;
mod commands_review;
mod display_map_incremental;
mod display_map_props;
mod display_map_reveal;
mod display_map_rules;
mod editing_matrix;
mod find;
mod format;
mod format_issue_595;
mod format_props;
mod frontmatter;
mod markdown_editing_matrix;
mod presentation_blocks;
mod presentation_empty_lines;
mod presentation_inline;
mod presentation_props;
mod presentation_reveal;
mod session;
mod session_sync;
mod source_tokens;
mod spell_replace;
mod table_escaped_pipe;
mod table_rewrite;
mod table_short_rows;
mod tracked_selections;
