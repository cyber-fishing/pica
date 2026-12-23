//! User-defined Markdown custom syntax rules (inline + block), CST scope
//! protection, syntax conflict & performance safety checker, and readable
//! export degradation.
//!
//! This module is pure and free of file/network I/O: workspace `.pica-syntax.toml`
//! files and global `settings.toml` rules both deserialize into
//! [`CustomSyntaxRuleSet`], merge cleanly (workspace overrides global by rule
//! ID), validate through [`check_syntax_rules`], and execute in strictly linear
//! time over `pica-markdown`'s lossless CST without ever modifying `Rope`.

mod builtin;
mod check;
mod compile;
mod export_degrade;
mod schema;
#[cfg(test)]
mod tests;

pub use check::{
    ConflictKind, ConflictSeverity, SyntaxCheckReport, SyntaxConflict, check_syntax_rules,
};
pub use compile::CompiledSyntaxRules;
pub use export_degrade::{block_plain_text, collect_protected_ranges, degrade_markdown_for_export};
pub use schema::{
    BlockAttributeOverrides, BlockExportStrategy, CUSTOM_BLOCK_MARGIN_Y_MAX,
    CUSTOM_BLOCK_MAX_WIDTH_MAX, CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_PADDING_X_MAX,
    CUSTOM_BLOCK_PADDING_Y_MAX, CUSTOM_BLOCK_RADIUS_MAX, CUSTOM_INLINE_FONT_SCALE_MAX,
    CUSTOM_INLINE_FONT_SCALE_MIN, CUSTOM_INLINE_RADIUS_MAX, CUSTOM_RULE_ICON_MAX_BYTES,
    CUSTOM_RULE_ID_MAX_BYTES, CUSTOM_RULE_NAME_MAX_BYTES, CUSTOM_RULE_PATTERN_MAX_BYTES,
    CustomBlockKind, CustomBlockMatch, CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet,
    ExportDegradeTarget, InlineExportStrategy, InlineRuleMatch, SEMANTIC_COLOR_TOKENS,
    WORKSPACE_SYNTAX_FILE, is_valid_color_token,
};
