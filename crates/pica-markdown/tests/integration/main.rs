//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod diagnostics_support;
mod inline_support;

mod block_ref;
mod block_structure;
mod cjk_friendly;
mod diagnostics_agent_rules;
mod diagnostics_cache;
mod diagnostics_cjk_emphasis;
mod diagnostics_inline;
mod diagnostics_props;
mod diagnostics_references;
mod diagnostics_table_html;
mod diagnostics_unclosed;
mod highlight;
mod html_render;
mod html_safety;
mod html_safety_oracle;
mod html_urls;
mod incremental;
mod inline_cache;
mod inline_extensions;
mod inline_lossless;
mod inline_structure;
mod issue_594_typeset_sniper;
mod link_target;
mod lint;
mod markdown_matrix;
mod markdown_syntax_matrix;
mod outline;
mod reuse;
mod rope_source;
mod snapshots;
mod spec_corpus;
mod spec_html;
mod spell_ranges;
mod tree_api;
