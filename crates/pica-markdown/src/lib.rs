//! The single Markdown front end of Pica.
//!
//! Every consumer in the product — live rendering, source mode, structural
//! commands, diagnostics, workspace indexes, export and the MCP server — reads
//! the same incremental lossless Green/Red concrete syntax tree built here.
//! See `docs/markdown-frontend.zh-CN.md`.
//!
//! This crate performs no file or network I/O and must never depend on `gpui`.

mod block;
mod block_ref;
mod block_ref_fast;
pub mod cst;
pub mod custom_syntax;
mod debug;
mod diagnostics;
mod dialect;
pub mod frontmatter;
pub mod glossary;
mod green;
mod html;
mod html_safety;
mod inline;
pub mod lang_compiler;
mod lexer;
mod lru;
mod outline;
mod red;
mod refs;
pub mod sniper;
pub mod spell_filter;
pub mod spell_ranges;
mod syntax_kind;
mod text;
mod tree;
pub mod typeset_ir;
mod uri;

pub use block_ref::{
    BlockIndex, BlockRef, BlockRefParseError, BlockRefResolution, FINGERPRINT_ALPHABET,
    FINGERPRINT_LEN, IndexedBlock, MAX_EXCERPT_CHARS, StaleBlockRef, StaleRefReason,
    block_kind_name, compute_block_fingerprint, format_path, summarize_excerpt,
};
pub use cst::TermRefParts;
pub use custom_syntax::{
    BlockAttributeOverrides, BlockExportStrategy, BorderLineStyle, COVERED_GRAMMAR_MANIFEST,
    CompiledSyntaxRules, ConfigPrecedenceLayer, ConflictKind, ConflictSeverity,
    CoveredGrammarEntry, CustomBlockKind, CustomBlockMatch, CustomBlockRule, CustomInlineRule,
    CustomSyntaxRuleSet, EditSemantics, ExportDegradeTarget, GrammarLayer, InlineExportStrategy,
    InlineRuleMatch, SyntaxCheckReport, SyntaxConflict, WORKSPACE_SYNTAX_FILE, check_syntax_rules,
    collect_protected_ranges, degrade_markdown_for_export, extract_manifest_delimiters,
    lookup_covered_grammar,
};
pub use debug::debug_tree;
pub use diagnostics::{
    CodeAction, CodeActionKind, DeclarativeDiagnosticRule, DeclarativeRuleSpec, Diagnostic,
    DiagnosticCacheStats, DiagnosticCode, DiagnosticRule, DiagnosticRuleDescriptor,
    DiagnosticRuleRegistry, DiagnosticSet, DiagnosticSeverity, DiagnosticTier, DynTextSource,
    LINT_CONFIG_VERSION, LintConfig, LintConfigError, LintFixError, LintLevel, LintOptions,
    LintRules, MAX_CONSECUTIVE_BLANK_LINES, MAX_DECLARATIVE_RULE_PATTERN_BYTES,
    MIN_CONSECUTIVE_BLANK_LINES, RuleContext, RuleRegistrationError, diagnostics,
    diagnostics_with_lints, diagnostics_with_lints_cancellable, diagnostics_with_registry,
    diagnostics_with_registry_cancellable, preferred_diagnostic_edits, preferred_lint_edits,
};
pub use dialect::DialectFlags;
pub use glossary::{
    FootnoteDef, GlossaryBlock, GlossaryEntry, GlossaryIndex, GlossarySource, ParsedGlossaryFile,
    TermMatch, TermRefOccurrence, collect_term_refs, parse_glossary_line, parse_glossary_term_file,
    parse_workspace_glossary,
};
pub use green::{GreenChild, GreenNode, GreenToken, NodeFlags};
pub use html::{HtmlOptions, RawHtml, UrlPolicy, render_html};
pub use html_safety::{
    HtmlImageTag, HtmlIssue, HtmlIssueKind, HtmlMediaAttr, is_safe_url, rewrite_html_images,
    sanitize_html, scan_html, scan_html_img_tags, scan_html_link_attrs, scan_html_media_attrs,
    scan_html_media_references,
};
pub use inline::{InlineCacheStats, decode_reference, parse_inline, unescape};
pub use lang_compiler::{
    CompiledLang, LangCompileDiagnostic, LangErrorKind, LangSpec, MAX_COMPILE_BUDGET_MS,
    MAX_DFA_STATES, SyncBoundaryKind, WORKSPACE_LANG_FILE, compile_lang_spec, compile_lang_toml,
};
pub use lexer::{Tokens, token_text_matches, tokenize};
pub use outline::{OutlineItem, block_preview_text, outline, slugify};
/// The change hull accepted by [`SyntaxTree::reparse`], re-exported from
/// `pica-buffer` so the buffer and the parser share one definition.
pub use pica_buffer::InputEdit;
pub use red::{RedElement, RedNode, RedToken};
pub use refs::{FootnoteEntry, LinkDefinition, ReferenceIndex, ReferenceSnapshot, normalize_label};
pub use sniper::{
    SniperConfig, SniperEditStep, SniperFailure, SniperReport, delta_shrink_sequence,
    run_syntax_sniper,
};
pub use spell_filter::{
    ENGLISH_ANCHOR_SILENCE_THRESHOLD, damerau_levenshtein_distance, english_anchor_ratio,
    has_non_latin_prose, is_at_handle, is_code_like_identifier, is_git_sha,
    is_hex_or_radix_literal, is_ignorable_token, is_local_file_path, is_semver_token,
    is_technical_compound, is_url_or_email, rank_suggestions, should_silence_non_english_prose,
};
pub use spell_ranges::{
    BlockSpellRanges, DocumentSpellRanges, SpellRangeOptions, extract_block_spell_ranges,
    extract_spell_ranges, merge_byte_ranges, range_overlaps_any,
};
pub use syntax_kind::{SyntaxKind, TokenKind};
pub use tree::{BlockChange, SyntaxId, SyntaxTree};
pub use typeset_ir::{
    AdornmentPlacement, CrossRefTarget, SynthesizedAdornment, TypesetBlock, TypesetBlockKind,
    TypesetDocument, TypesetInline, lower_to_typeset_ir,
};
pub use uri::{is_link_scheme_allowed, uri_scheme};
