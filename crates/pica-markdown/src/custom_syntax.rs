//! User-defined Markdown custom syntax rules (inline + block), CST scope
//! protection, syntax conflict & performance safety checker, and readable
//! export degradation.
//!
//! This module is pure and free of file/network I/O: workspace `.pica-syntax.toml`
//! files and global `settings.toml` rules both deserialize into
//! [`CustomSyntaxRuleSet`], merge cleanly (workspace overrides global by rule
//! ID), validate through [`check_syntax_rules`], and execute in strictly linear
//! time over `pica-markdown`'s lossless CST without ever modifying `Rope`.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::time::Instant;

use pica_buffer::TextSource;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::cst::{child_of_kind, text_without_prefixes};
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Standard workspace-root filename for project-local custom syntax rules.
pub const WORKSPACE_SYNTAX_FILE: &str = ".pica-syntax.toml";

/// Maximum byte length allowed for a single inline match during greedy safety checks.
const MAX_SAFE_INLINE_MATCH_BYTES: usize = 512;

/// Maximum safe estimated matching time (ms) per 100,000 characters.
const MAX_SAFE_MS_PER_100K: f64 = 250.0;

/// Supported export degradation strategy for a custom inline rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InlineExportStrategy {
    /// Strip custom delimiters and emit readable plain text (with optional icon prefix).
    #[default]
    PlainText,
    /// Convert custom inline span into standard Markdown strong emphasis (`**...**`).
    Bold,
    /// Convert custom inline span into standard Markdown emphasis (`*...*`).
    Italic,
    /// Convert custom inline span into standard Markdown inline code (`` `...` ``).
    Code,
    /// Wrap the inner text in square brackets (`[...]`).
    Brackets,
}

impl InlineExportStrategy {
    /// All inline export strategies in UI display order.
    pub const ALL: [Self; 5] = [
        Self::PlainText,
        Self::Bold,
        Self::Italic,
        Self::Code,
        Self::Brackets,
    ];

    /// Stable snake_case slug.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::PlainText => "plain_text",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Code => "code",
            Self::Brackets => "brackets",
        }
    }
}

/// Supported export degradation strategy for a custom block rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockExportStrategy {
    /// Render as a standard Markdown blockquote (`> **Title**\n> ...`).
    Blockquote,
    /// Render as a titled section (`#### Title\n\n...`).
    #[default]
    TitledSection,
    /// Strip fence markers and emit the inner body directly.
    PlainBody,
    /// Emit `<details><summary>...</summary>` for HTML and blockquote/section for Markdown/PDF.
    HtmlDetails,
}

impl BlockExportStrategy {
    /// All block export strategies in UI display order.
    pub const ALL: [Self; 4] = [
        Self::Blockquote,
        Self::TitledSection,
        Self::PlainBody,
        Self::HtmlDetails,
    ];

    /// Stable snake_case slug.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Blockquote => "blockquote",
            Self::TitledSection => "titled_section",
            Self::PlainBody => "plain_body",
            Self::HtmlDetails => "html_details",
        }
    }
}

/// Target format category for export degradation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportDegradeTarget {
    /// Standard portable Markdown output.
    Markdown,
    /// Semantic HTML output (supports `<details><summary>` for `HtmlDetails`).
    Html,
    /// Paginated PDF / Typst / print-oriented output (avoids raw HTML tags).
    Pdf,
}

/// Structural syntax form of a custom block rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomBlockKind {
    /// Fenced container: `:::type title ... :::`.
    #[default]
    Fenced,
    /// Single-line directive: `:::type title`.
    Directive,
}

impl CustomBlockKind {
    /// Stable snake_case slug.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Fenced => "fenced",
            Self::Directive => "directive",
        }
    }
}

const fn default_true() -> bool {
    true
}

/// One user-defined inline custom syntax rule.
///
/// Supports either delimiter matching (`start` + `end`, e.g. `@@...@@` or `#tag#`)
/// or a restricted linear-time Rust `regex` (`pattern`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomInlineRule {
    /// Unique stable identifier (used when workspace rules override global rules).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this rule is active.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Opening literal delimiter (paired with `end`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// Closing literal delimiter (paired with `start`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    /// Linear-time Rust regex pattern (mutually exclusive with `start`/`end`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Foreground color (`#RGB`, `#RRGGBB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Background pill color (`#RGB`, `#RRGGBB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Pill corner radius in logical pixels (`0.0..=12.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<f32>,
    /// Font size multiplier relative to enclosing line (`0.75..=1.35`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_scale: Option<f32>,
    /// Optional short icon/badge prefix displayed before the inner text in Live mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_prefix: Option<String>,
    /// Optional bold override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    /// Optional italic override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Strategy used when exporting to Markdown/HTML/PDF.
    #[serde(default)]
    pub export: InlineExportStrategy,
}

impl Default for CustomInlineRule {
    fn default() -> Self {
        Self {
            id: "focus-tag".to_owned(),
            name: "重点标记".to_owned(),
            enabled: true,
            start: Some("@@".to_owned()),
            end: Some("@@".to_owned()),
            pattern: None,
            color: Some("#B45309".to_owned()),
            background: Some("#FEF3C7".to_owned()),
            border_radius: Some(4.0),
            font_scale: Some(1.04),
            icon_prefix: Some("★ ".to_owned()),
            bold: Some(true),
            italic: None,
            export: InlineExportStrategy::Bold,
        }
    }
}

impl CustomInlineRule {
    /// Returns a human-readable syntax label such as `@@...@@` or `/pattern/`.
    #[must_use]
    pub fn syntax_label(&self) -> String {
        if let (Some(s), Some(e)) = (self.start.as_deref(), self.end.as_deref())
            && !s.is_empty()
            && !e.is_empty()
        {
            return format!("{s}...{e}");
        }
        if let Some(pat) = self.pattern.as_deref()
            && !pat.is_empty()
        {
            return format!("/{pat}/");
        }
        self.id.clone()
    }
}

/// One user-defined block custom syntax rule (`:::type title ... :::` or single-line directive).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomBlockRule {
    /// Unique stable identifier (used when workspace rules override global rules).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this rule is active.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Fenced container (`:::type ... :::`) or single-line directive (`:::type ...`).
    #[serde(default)]
    pub kind: CustomBlockKind,
    /// Case-insensitive fence keyword following `:::` (e.g. `card`, `fold`, `columns`).
    pub fence_type: String,
    /// Card surface fill color (`#RGB`, `#RRGGBB`, or semantic token).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// Card border color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    /// Corner radius in logical pixels (`0.0..=20.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<f32>,
    /// Left accent bar color (when set, renders a crisp vertical accent bar).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_bar_color: Option<String>,
    /// Whether to render a colored top accent bar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_bar: Option<bool>,
    /// Vertical outer margin above and below the block (`0.0..=48.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_y: Option<f32>,
    /// Horizontal inner padding (`0.0..=40.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_x: Option<f32>,
    /// Vertical inner padding (`0.0..=32.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_y: Option<f32>,
    /// Whether this block exposes a clickable collapse/expand header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsible: Option<bool>,
    /// Whether a collapsible block starts collapsed before the user toggles it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_collapsed: Option<bool>,
    /// Optional maximum card width in logical pixels (`220.0..=1600.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    /// Optional multi-column count (`1..=4`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<u8>,
    /// Strategy used when exporting to Markdown/HTML/PDF.
    #[serde(default)]
    pub export: BlockExportStrategy,
}

impl Default for CustomBlockRule {
    fn default() -> Self {
        Self::preset_card()
    }
}

impl CustomBlockRule {
    /// Built-in preset for `:::card 标题 ... :::`.
    #[must_use]
    pub fn preset_card() -> Self {
        Self {
            id: "card-block".to_owned(),
            name: "信息卡片".to_owned(),
            enabled: true,
            kind: CustomBlockKind::Fenced,
            fence_type: "card".to_owned(),
            background: Some("indigo".to_owned()),
            border_color: Some("indigo".to_owned()),
            border_radius: Some(8.0),
            accent_bar_color: Some("indigo".to_owned()),
            top_bar: Some(false),
            margin_y: Some(10.0),
            padding_x: Some(16.0),
            padding_y: Some(12.0),
            collapsible: Some(false),
            default_collapsed: Some(false),
            max_width: None,
            columns: Some(1),
            export: BlockExportStrategy::TitledSection,
        }
    }

    /// Built-in preset for `:::fold 展开详情 ... :::`.
    #[must_use]
    pub fn preset_fold() -> Self {
        Self {
            id: "fold-block".to_owned(),
            name: "折叠详情".to_owned(),
            enabled: true,
            kind: CustomBlockKind::Fenced,
            fence_type: "fold".to_owned(),
            background: Some("amber".to_owned()),
            border_color: Some("amber".to_owned()),
            border_radius: Some(8.0),
            accent_bar_color: Some("amber".to_owned()),
            top_bar: Some(false),
            margin_y: Some(10.0),
            padding_x: Some(16.0),
            padding_y: Some(10.0),
            collapsible: Some(true),
            default_collapsed: Some(true),
            max_width: None,
            columns: Some(1),
            export: BlockExportStrategy::HtmlDetails,
        }
    }

    /// Built-in preset for `:::columns ... :::`.
    #[must_use]
    pub fn preset_columns() -> Self {
        Self {
            id: "columns-block".to_owned(),
            name: "多栏排版".to_owned(),
            enabled: true,
            kind: CustomBlockKind::Fenced,
            fence_type: "columns".to_owned(),
            background: Some("cyan".to_owned()),
            border_color: Some("cyan".to_owned()),
            border_radius: Some(8.0),
            accent_bar_color: None,
            top_bar: Some(true),
            margin_y: Some(12.0),
            padding_x: Some(14.0),
            padding_y: Some(12.0),
            collapsible: Some(false),
            default_collapsed: Some(false),
            max_width: None,
            columns: Some(2),
            export: BlockExportStrategy::PlainBody,
        }
    }

    /// Built-in preset for single-line directive `:::banner 提示`.
    #[must_use]
    pub fn preset_directive() -> Self {
        Self {
            id: "banner-directive".to_owned(),
            name: "单行横幅".to_owned(),
            enabled: true,
            kind: CustomBlockKind::Directive,
            fence_type: "banner".to_owned(),
            background: Some("violet".to_owned()),
            border_color: Some("violet".to_owned()),
            border_radius: Some(6.0),
            accent_bar_color: Some("violet".to_owned()),
            top_bar: Some(false),
            margin_y: Some(8.0),
            padding_x: Some(14.0),
            padding_y: Some(8.0),
            collapsible: Some(false),
            default_collapsed: Some(false),
            max_width: None,
            columns: Some(1),
            export: BlockExportStrategy::Blockquote,
        }
    }
}

/// Complete set of custom inline and block syntax rules, loadable from
/// workspace `.pica-syntax.toml` or global `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomSyntaxRuleSet {
    /// Custom inline syntax rules (`[[inline]]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline: Vec<CustomInlineRule>,
    /// Custom block syntax rules (`[[block]]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block: Vec<CustomBlockRule>,
}

impl CustomSyntaxRuleSet {
    /// Parses a `.pica-syntax.toml` document.
    ///
    /// # Errors
    ///
    /// Returns a TOML deserialization error if the input is malformed or
    /// contains unknown fields.
    pub fn from_toml(input: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(input)
    }

    /// Serializes this rule set as pretty TOML.
    ///
    /// # Errors
    ///
    /// Returns a TOML serialization error if encoding fails.
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    /// Returns `true` when there are neither inline nor block rules.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inline.is_empty() && self.block.is_empty()
    }

    /// Returns `true` when at least one inline or block rule is enabled.
    #[must_use]
    pub fn has_enabled_rules(&self) -> bool {
        self.inline.iter().any(|r| r.enabled) || self.block.iter().any(|r| r.enabled)
    }

    /// Merges a global rule set with a workspace `.pica-syntax.toml` rule set.
    ///
    /// Workspace rules with the same case-insensitive `id` override the
    /// corresponding global rule in place; new workspace rules are appended
    /// in declaration order.
    #[must_use]
    pub fn merge(global: &Self, workspace: &Self) -> Self {
        let mut inline = global.inline.clone();
        for ws_rule in &workspace.inline {
            if let Some(existing) = inline
                .iter_mut()
                .find(|r| r.id.eq_ignore_ascii_case(&ws_rule.id))
            {
                *existing = ws_rule.clone();
            } else {
                inline.push(ws_rule.clone());
            }
        }
        let mut block = global.block.clone();
        for ws_rule in &workspace.block {
            if let Some(existing) = block
                .iter_mut()
                .find(|r| r.id.eq_ignore_ascii_case(&ws_rule.id))
            {
                *existing = ws_rule.clone();
            } else {
                block.push(ws_rule.clone());
            }
        }
        Self { inline, block }
    }

    /// Returns a filtered copy containing only rules that have no blocking errors
    /// according to [`check_syntax_rules`].
    #[must_use]
    pub fn active_safe_subset(&self) -> Self {
        let report = check_syntax_rules(self);
        if report.is_safe() {
            return Self {
                inline: self.inline.iter().filter(|r| r.enabled).cloned().collect(),
                block: self.block.iter().filter(|r| r.enabled).cloned().collect(),
            };
        }
        let blocked: HashSet<String> = report
            .errors()
            .map(|c| c.rule_id.to_ascii_lowercase())
            .collect();
        Self {
            inline: self
                .inline
                .iter()
                .filter(|r| r.enabled && !blocked.contains(&r.id.to_ascii_lowercase()))
                .cloned()
                .collect(),
            block: self
                .block
                .iter()
                .filter(|r| r.enabled && !blocked.contains(&r.id.to_ascii_lowercase()))
                .cloned()
                .collect(),
        }
    }

    /// Computes a deterministic 64-bit FNV-1a fingerprint for memoization caches.
    #[must_use]
    pub fn signature(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        if let Ok(encoded) = toml::to_string(self) {
            mix(&mut hash, encoded.as_bytes());
        } else {
            mix(&mut hash, &(self.inline.len() as u64).to_le_bytes());
            mix(&mut hash, &(self.block.len() as u64).to_le_bytes());
        }
        hash
    }
}

/// Optional per-instance block attribute overrides parsed from `{key=value ...}`
/// on a custom block's opening fence line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockAttributeOverrides {
    /// Overridden background color.
    pub background: Option<String>,
    /// Overridden border color.
    pub border_color: Option<String>,
    /// Overridden border radius.
    pub border_radius: Option<f32>,
    /// Overridden left accent bar color.
    pub accent_bar_color: Option<String>,
    /// Overridden top bar flag.
    pub top_bar: Option<bool>,
    /// Overridden vertical margin.
    pub margin_y: Option<f32>,
    /// Overridden horizontal padding.
    pub padding_x: Option<f32>,
    /// Overridden vertical padding.
    pub padding_y: Option<f32>,
    /// Overridden collapsible flag.
    pub collapsible: Option<bool>,
    /// Overridden default collapsed flag.
    pub default_collapsed: Option<bool>,
    /// Overridden max width.
    pub max_width: Option<f32>,
    /// Overridden columns count.
    pub columns: Option<u8>,
}

impl BlockAttributeOverrides {
    /// Applies these per-block overrides on top of a [`CustomBlockRule`], returning
    /// the effective rule attributes for this block instance.
    #[must_use]
    pub fn apply_to(&self, rule: &CustomBlockRule) -> CustomBlockRule {
        let mut out = rule.clone();
        if self.background.is_some() {
            out.background.clone_from(&self.background);
        }
        if self.border_color.is_some() {
            out.border_color.clone_from(&self.border_color);
        }
        if self.border_radius.is_some() {
            out.border_radius = self.border_radius;
        }
        if self.accent_bar_color.is_some() {
            out.accent_bar_color.clone_from(&self.accent_bar_color);
        }
        if self.top_bar.is_some() {
            out.top_bar = self.top_bar;
        }
        if self.margin_y.is_some() {
            out.margin_y = self.margin_y;
        }
        if self.padding_x.is_some() {
            out.padding_x = self.padding_x;
        }
        if self.padding_y.is_some() {
            out.padding_y = self.padding_y;
        }
        if self.collapsible.is_some() {
            out.collapsible = self.collapsible;
        }
        if self.default_collapsed.is_some() {
            out.default_collapsed = self.default_collapsed;
        }
        if self.max_width.is_some() {
            out.max_width = self.max_width;
        }
        if self.columns.is_some() {
            out.columns = self.columns;
        }
        out
    }
}

/// One matched custom inline syntax span inside a text slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineRuleMatch {
    /// Index into the compiled inline rule list.
    pub rule_index: usize,
    /// Stable ID of the matching rule.
    pub rule_id: String,
    /// UTF-8 byte range of the full match (including delimiters) relative to the scanned slice.
    pub full_range: Range<usize>,
    /// UTF-8 byte range of the inner payload relative to the scanned slice.
    pub content_range: Range<usize>,
    /// Extracted inner display text (without custom delimiters).
    pub inner_text: String,
}

/// One matched custom block construct spanning one or more top-level CST blocks.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomBlockMatch {
    /// Index into the compiled block rule list.
    pub rule_index: usize,
    /// Stable ID of the matching block rule.
    pub rule_id: String,
    /// Effective rule with any inline `{key=value}` overrides applied.
    pub effective_rule: CustomBlockRule,
    /// Inclusive starting top-level CST block index.
    pub start_block_index: usize,
    /// Inclusive ending top-level CST block index.
    pub end_block_index: usize,
    /// Full document byte range covered by this custom block.
    pub byte_range: Range<usize>,
    /// Optional block title parsed from the opening fence line.
    pub title: String,
    /// Clean body Markdown (excluding opening/closing fence lines).
    pub body: String,
    /// Column slices when `columns > 1` (single-element vec when single-column).
    pub column_slices: Vec<String>,
}

/// Compiled inline matcher representation.
#[derive(Clone, Debug)]
enum CompiledInlineMatcher {
    Delimiter { start: String, end: String },
    Regex(Regex),
}

#[derive(Clone, Debug)]
struct CompiledInlineEntry {
    rule: CustomInlineRule,
    matcher: CompiledInlineMatcher,
}

/// Precompiled, linear-time matcher for a [`CustomSyntaxRuleSet`].
#[derive(Clone, Debug, Default)]
pub struct CompiledSyntaxRules {
    inline: Vec<CompiledInlineEntry>,
    block: Vec<CustomBlockRule>,
}

impl CompiledSyntaxRules {
    /// Compiles all enabled, syntactically valid rules from `ruleset`.
    ///
    /// Invalid regexes or empty delimiters are skipped here (they are flagged
    /// explicitly by [`check_syntax_rules`]).
    #[must_use]
    pub fn compile(ruleset: &CustomSyntaxRuleSet) -> Self {
        let mut inline = Vec::new();
        for rule in &ruleset.inline {
            if !rule.enabled {
                continue;
            }
            if let Some(matcher) = compile_inline_matcher(rule) {
                inline.push(CompiledInlineEntry {
                    rule: rule.clone(),
                    matcher,
                });
            }
        }
        let mut block = Vec::new();
        for rule in &ruleset.block {
            if !rule.enabled {
                continue;
            }
            if !rule.fence_type.trim().is_empty() {
                block.push(rule.clone());
            }
        }
        Self { inline, block }
    }

    /// Returns compiled inline rules.
    #[must_use]
    pub fn inline_rules(&self) -> Vec<&CustomInlineRule> {
        self.inline.iter().map(|e| &e.rule).collect()
    }

    /// Returns compiled block rules.
    #[must_use]
    pub fn block_rules(&self) -> &[CustomBlockRule] {
        &self.block
    }

    /// Looks up a compiled inline rule by index.
    #[must_use]
    pub fn inline_rule(&self, index: usize) -> Option<&CustomInlineRule> {
        self.inline.get(index).map(|e| &e.rule)
    }

    /// Returns `true` when no inline or block rules are compiled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inline.is_empty() && self.block.is_empty()
    }

    /// Scans `text` (whose document byte offset starts at `base_offset`) for
    /// non-overlapping custom inline matches while skipping any byte range in
    /// `protected` (sorted, non-overlapping document byte intervals).
    #[must_use]
    pub fn scan_inline(
        &self,
        text: &str,
        base_offset: usize,
        protected: &[Range<usize>],
    ) -> Vec<InlineRuleMatch> {
        if self.inline.is_empty() || text.is_empty() {
            return Vec::new();
        }
        let mut candidates: Vec<InlineRuleMatch> = Vec::new();
        for (rule_index, entry) in self.inline.iter().enumerate() {
            find_rule_matches_in_slice(
                text,
                base_offset,
                protected,
                rule_index,
                &entry.rule.id,
                &entry.matcher,
                &mut candidates,
            );
        }
        if candidates.is_empty() {
            return candidates;
        }
        // Sort by start offset ascending, then rule priority ascending, then longer match first.
        candidates.sort_by(|a, b| {
            a.full_range
                .start
                .cmp(&b.full_range.start)
                .then_with(|| a.rule_index.cmp(&b.rule_index))
                .then_with(|| b.full_range.end.cmp(&a.full_range.end))
        });
        let mut resolved = Vec::with_capacity(candidates.len());
        let mut cursor = 0_usize;
        for m in candidates {
            if m.full_range.start >= cursor && m.full_range.end > m.full_range.start {
                cursor = m.full_range.end;
                resolved.push(m);
            }
        }
        resolved
    }

    /// Scans top-level CST blocks for matching custom block rules (`:::type ... :::`
    /// or single-line directives), skipping all code blocks, math blocks, HTML
    /// blocks, and frontmatter automatically.
    #[must_use]
    pub fn scan_blocks(
        &self,
        tree: &SyntaxTree,
        source: &(impl TextSource + ?Sized),
    ) -> Vec<CustomBlockMatch> {
        if self.block.is_empty() {
            return Vec::new();
        }
        let top_nodes: Vec<RedNode> = tree.root().child_nodes().collect();
        let mut matches = Vec::new();
        let mut i = 0_usize;

        while i < top_nodes.len() {
            let node = &top_nodes[i];
            if !matches!(node.kind(), SyntaxKind::Paragraph | SyntaxKind::Heading) {
                i += 1;
                continue;
            }
            let raw = source.slice(node.range());
            if node.kind() == SyntaxKind::Heading && !raw.trim_start().starts_with(":::") {
                i += 1;
                continue;
            }
            let Some((first_line, rest_after_first)) = split_first_line(&raw) else {
                i += 1;
                continue;
            };
            let Some(header) = parse_fence_open(first_line) else {
                i += 1;
                continue;
            };
            let Some((rule_index, rule)) = self
                .block
                .iter()
                .enumerate()
                .find(|(_, r)| r.fence_type.eq_ignore_ascii_case(header.fence_type))
            else {
                i += 1;
                continue;
            };
            let effective_rule = header.overrides.apply_to(rule);

            // Case 1: Single-line directive block (`:::banner 提示`).
            if effective_rule.kind == CustomBlockKind::Directive {
                let body = rest_after_first.trim().to_owned();
                let column_slices = split_columns(&body, effective_rule.columns.unwrap_or(1));
                matches.push(CustomBlockMatch {
                    rule_index,
                    rule_id: rule.id.clone(),
                    effective_rule,
                    start_block_index: i,
                    end_block_index: i,
                    byte_range: node.range().start.get()..node.range().end.get(),
                    title: header.title,
                    body,
                    column_slices,
                });
                i += 1;
                continue;
            }

            // Case 2: Single-paragraph fenced container (`:::fold Title\nBody\n:::`).
            if let Some(body) = extract_single_paragraph_fenced_body(rest_after_first) {
                let column_slices = split_columns(&body, effective_rule.columns.unwrap_or(1));
                matches.push(CustomBlockMatch {
                    rule_index,
                    rule_id: rule.id.clone(),
                    effective_rule,
                    start_block_index: i,
                    end_block_index: i,
                    byte_range: node.range().start.get()..node.range().end.get(),
                    title: header.title,
                    body,
                    column_slices,
                });
                i += 1;
                continue;
            }

            // Case 3: Multi-block fenced container spanning `i..=close_idx`.
            let mut close_idx: Option<usize> = None;
            let mut j = i + 1;
            while j < top_nodes.len() {
                if top_nodes[j].kind() == SyntaxKind::Paragraph {
                    let cand = source.slice(top_nodes[j].range());
                    if is_closing_fence_paragraph(&cand) {
                        close_idx = Some(j);
                        break;
                    }
                }
                j += 1;
            }

            if let Some(end_idx) = close_idx {
                let mut body_parts: Vec<String> = Vec::new();
                let first_tail = rest_after_first.trim_matches('\r').trim();
                if !first_tail.is_empty() {
                    body_parts.push(first_tail.to_owned());
                }
                for mid in &top_nodes[(i + 1)..end_idx] {
                    if mid.kind() == SyntaxKind::BlankLines {
                        continue;
                    }
                    let mid_text = source.slice(mid.range());
                    let trimmed = mid_text.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty() {
                        body_parts.push(trimmed.to_owned());
                    }
                }
                let close_raw = source.slice(top_nodes[end_idx].range());
                if let Some(prefix_before_close) = strip_closing_fence_line(&close_raw)
                    && !prefix_before_close.trim().is_empty()
                {
                    body_parts.push(prefix_before_close.trim().to_owned());
                }
                let body = body_parts.join("\n\n");
                let column_slices = split_columns(&body, effective_rule.columns.unwrap_or(1));
                let byte_range =
                    top_nodes[i].range().start.get()..top_nodes[end_idx].range().end.get();
                matches.push(CustomBlockMatch {
                    rule_index,
                    rule_id: rule.id.clone(),
                    effective_rule,
                    start_block_index: i,
                    end_block_index: end_idx,
                    byte_range,
                    title: header.title,
                    body,
                    column_slices,
                });
                i = end_idx + 1;
                continue;
            }

            i += 1;
        }
        matches
    }
}

/// Collects sorted, merged UTF-8 byte ranges of all protected CST regions where
/// custom inline syntax MUST NOT match: fenced/indented code blocks, code spans,
/// display/inline math, frontmatter, HTML blocks/inline HTML, autolinks, and
/// backslash escapes.
#[must_use]
pub fn collect_protected_ranges(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::HtmlBlock => {
                let r = node.range();
                ranges.push(r.start.get()..r.end.get());
            }
            SyntaxKind::InlineContent => {
                let resolved = tree.inline(source, &node);
                collect_inline_protected(&resolved, &mut ranges);
            }
            _ => {
                let children: Vec<RedNode> = node.child_nodes().collect();
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
        }
    }
    merge_ranges(ranges)
}

fn collect_inline_protected(node: &RedNode, out: &mut Vec<Range<usize>>) {
    match node.kind() {
        SyntaxKind::CodeSpan
        | SyntaxKind::InlineMath
        | SyntaxKind::InlineHtml
        | SyntaxKind::Autolink
        | SyntaxKind::Escape => {
            let r = node.range();
            out.push(r.start.get()..r.end.get());
            return;
        }
        _ => {}
    }
    for child in node.children() {
        if let RedElement::Node(child_node) = child {
            collect_inline_protected(&child_node, out);
        }
    }
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            if r.end > last.end {
                last.end = r.end;
            }
            continue;
        }
        merged.push(r);
    }
    merged
}

fn overlaps_protected(protected: &[Range<usize>], start: usize, end: usize) -> bool {
    if protected.is_empty() || start >= end {
        return false;
    }
    let idx = protected.partition_point(|r| r.end <= start);
    protected.get(idx).is_some_and(|r| r.start < end)
}

fn compile_inline_matcher(rule: &CustomInlineRule) -> Option<CompiledInlineMatcher> {
    let has_delims = rule.start.as_deref().is_some_and(|s| !s.is_empty())
        || rule.end.as_deref().is_some_and(|s| !s.is_empty());
    let has_pattern = rule.pattern.as_deref().is_some_and(|p| !p.is_empty());
    if has_delims && has_pattern {
        return None;
    }
    if has_delims {
        let start = rule.start.as_deref()?.to_owned();
        let end = rule.end.as_deref()?.to_owned();
        if start.is_empty() || end.is_empty() {
            return None;
        }
        return Some(CompiledInlineMatcher::Delimiter { start, end });
    }
    if has_pattern {
        let pat = rule.pattern.as_deref()?;
        let re = Regex::new(pat).ok()?;
        if re.is_match("") {
            return None;
        }
        return Some(CompiledInlineMatcher::Regex(re));
    }
    None
}

fn find_rule_matches_in_slice(
    text: &str,
    base_offset: usize,
    protected: &[Range<usize>],
    rule_index: usize,
    rule_id: &str,
    matcher: &CompiledInlineMatcher,
    out: &mut Vec<InlineRuleMatch>,
) {
    match matcher {
        CompiledInlineMatcher::Delimiter { start, end } => {
            let mut pos = 0_usize;
            while pos < text.len() {
                let Some(rel_open) = text[pos..].find(start.as_str()) else {
                    break;
                };
                let open_start = pos + rel_open;
                // Skip backslash-escaped opening delimiter.
                if is_escaped(text, open_start) {
                    pos = next_char_boundary(text, open_start + start.len());
                    continue;
                }
                let content_start = open_start + start.len();
                if content_start >= text.len() {
                    break;
                }
                // Constrain delimiter match to the same line so unclosed delimiters never
                // swallow the entire document.
                let line_limit = text[content_start..]
                    .find('\n')
                    .map_or(text.len(), |nl| content_start + nl);
                let search_window = &text[content_start..line_limit];
                let mut search_pos = 0_usize;
                let mut found_close = None;
                while search_pos < search_window.len() {
                    let Some(rel_close) = search_window[search_pos..].find(end.as_str()) else {
                        break;
                    };
                    let cand_close = content_start + search_pos + rel_close;
                    if cand_close > content_start && !is_escaped(text, cand_close) {
                        found_close = Some(cand_close);
                        break;
                    }
                    search_pos += rel_close + end.len().max(1);
                }
                let Some(content_end) = found_close else {
                    pos = next_char_boundary(text, content_start);
                    continue;
                };
                let full_end = content_end + end.len();
                let doc_start = base_offset + open_start;
                let doc_end = base_offset + full_end;
                if !overlaps_protected(protected, doc_start, doc_end) {
                    let inner = &text[content_start..content_end];
                    if !inner.trim().is_empty() {
                        out.push(InlineRuleMatch {
                            rule_index,
                            rule_id: rule_id.to_owned(),
                            full_range: open_start..full_end,
                            content_range: content_start..content_end,
                            inner_text: inner.to_owned(),
                        });
                    }
                }
                pos = full_end;
            }
        }
        CompiledInlineMatcher::Regex(re) => {
            for caps in re.captures_iter(text) {
                let Some(full) = caps.get(0) else {
                    continue;
                };
                if full.start() >= full.end() {
                    continue;
                }
                let doc_start = base_offset + full.start();
                let doc_end = base_offset + full.end();
                if overlaps_protected(protected, doc_start, doc_end) {
                    continue;
                }
                let inner_match = caps.get(1).unwrap_or(full);
                out.push(InlineRuleMatch {
                    rule_index,
                    rule_id: rule_id.to_owned(),
                    full_range: full.start()..full.end(),
                    content_range: inner_match.start()..inner_match.end(),
                    inner_text: inner_match.as_str().to_owned(),
                });
            }
        }
    }
}

fn is_escaped(text: &str, byte_idx: usize) -> bool {
    let bytes = text.as_bytes();
    let mut count = 0_usize;
    let mut i = byte_idx;
    while i > 0 && bytes[i - 1] == b'\\' {
        count += 1;
        i -= 1;
    }
    count % 2 == 1
}

fn next_char_boundary(text: &str, mut idx: usize) -> usize {
    if idx >= text.len() {
        return text.len();
    }
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

struct ParsedFenceHeader<'a> {
    fence_type: &'a str,
    title: String,
    overrides: BlockAttributeOverrides,
}

fn split_first_line(raw: &str) -> Option<(&str, &str)> {
    if raw.is_empty() {
        return None;
    }
    match raw.find('\n') {
        Some(nl) => Some((raw[..nl].trim_end_matches('\r'), &raw[nl + 1..])),
        None => Some((raw.trim_end_matches('\r'), "")),
    }
}

fn parse_fence_open(line: &str) -> Option<ParsedFenceHeader<'_>> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix(":::")?;
    // Closing fence `:::` (or `::::`) has no type keyword.
    if rest.is_empty() || rest.chars().all(|c| c == ':') {
        return None;
    }
    let after_colon = rest.trim_start_matches(':').trim_start();
    if after_colon.is_empty() {
        return None;
    }
    let type_end = after_colon
        .find(|c: char| c.is_whitespace() || c == '{')
        .unwrap_or(after_colon.len());
    let fence_type = &after_colon[..type_end];
    if fence_type.is_empty()
        || !fence_type
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    let remainder = after_colon[type_end..].trim();
    let (title, overrides) = parse_title_and_attrs(remainder);
    Some(ParsedFenceHeader {
        fence_type,
        title,
        overrides,
    })
}

fn parse_title_and_attrs(remainder: &str) -> (String, BlockAttributeOverrides) {
    if let Some(brace_start) = remainder.rfind('{')
        && remainder.ends_with('}')
    {
        let title = remainder[..brace_start].trim().to_owned();
        let attr_str = &remainder[brace_start + 1..remainder.len() - 1];
        let overrides = parse_kv_overrides(attr_str);
        return (title, overrides);
    }
    (
        remainder.trim().to_owned(),
        BlockAttributeOverrides::default(),
    )
}

fn parse_kv_overrides(raw: &str) -> BlockAttributeOverrides {
    let mut ov = BlockAttributeOverrides::default();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some(eq_idx) = rest.find('=') else {
            break;
        };
        let key = rest[..eq_idx].trim();
        rest = rest[eq_idx + 1..].trim_start();
        let (val, next_rest) = if let Some(after_quote) = rest.strip_prefix('"') {
            if let Some(end_q) = after_quote.find('"') {
                (&after_quote[..end_q], after_quote[end_q + 1..].trim_start())
            } else {
                (after_quote, "")
            }
        } else {
            let end_tok = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (&rest[..end_tok], rest[end_tok..].trim_start())
        };
        rest = next_rest;
        match key {
            "background" => {
                if is_valid_color_token(val) {
                    ov.background = Some(val.to_owned());
                }
            }
            "border_color" => {
                if is_valid_color_token(val) {
                    ov.border_color = Some(val.to_owned());
                }
            }
            "accent_bar_color" => {
                if is_valid_color_token(val) {
                    ov.accent_bar_color = Some(val.to_owned());
                }
            }
            "border_radius" => {
                if let Ok(v) = val.parse::<f32>()
                    && v.is_finite()
                {
                    ov.border_radius = Some(v.clamp(0.0, 20.0));
                }
            }
            "top_bar" => {
                if let Ok(v) = val.parse::<bool>() {
                    ov.top_bar = Some(v);
                }
            }
            "margin_y" => {
                if let Ok(v) = val.parse::<f32>()
                    && v.is_finite()
                {
                    ov.margin_y = Some(v.clamp(0.0, 48.0));
                }
            }
            "padding_x" => {
                if let Ok(v) = val.parse::<f32>()
                    && v.is_finite()
                {
                    ov.padding_x = Some(v.clamp(0.0, 40.0));
                }
            }
            "padding_y" => {
                if let Ok(v) = val.parse::<f32>()
                    && v.is_finite()
                {
                    ov.padding_y = Some(v.clamp(0.0, 32.0));
                }
            }
            "collapsible" => {
                if let Ok(v) = val.parse::<bool>() {
                    ov.collapsible = Some(v);
                }
            }
            "default_collapsed" => {
                if let Ok(v) = val.parse::<bool>() {
                    ov.default_collapsed = Some(v);
                }
            }
            "max_width" => {
                if let Ok(v) = val.parse::<f32>()
                    && v.is_finite()
                {
                    ov.max_width = Some(v.clamp(220.0, 1600.0));
                }
            }
            "columns" => {
                if let Ok(v) = val.parse::<u8>() {
                    ov.columns = Some(v.clamp(1, 4));
                }
            }
            _ => {}
        }
    }
    ov
}

fn is_closing_fence_line(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3 && t.bytes().all(|b| b == b':')
}

fn extract_single_paragraph_fenced_body(rest: &str) -> Option<String> {
    let lines: Vec<&str> = rest.lines().collect();
    let close_pos = lines.iter().rposition(|line| is_closing_fence_line(line))?;
    // Ensure nothing non-blank follows the closing fence in this paragraph.
    if lines[close_pos + 1..].iter().any(|l| !l.trim().is_empty()) {
        return None;
    }
    let body = lines[..close_pos]
        .iter()
        .map(|l| l.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .join("\n");
    Some(body.trim().to_owned())
}

fn is_closing_fence_paragraph(raw: &str) -> bool {
    let non_empty: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    non_empty
        .last()
        .is_some_and(|line| is_closing_fence_line(line))
}

fn strip_closing_fence_line(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.lines().collect();
    let close_pos = lines.iter().rposition(|line| is_closing_fence_line(line))?;
    let before = lines[..close_pos]
        .iter()
        .map(|l| l.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .join("\n");
    Some(before)
}

fn split_columns(body: &str, columns: u8) -> Vec<String> {
    let cols = usize::from(columns.clamp(1, 4));
    if cols <= 1 {
        return vec![body.to_owned()];
    }
    // First check for explicit column separator lines (`---` or `|||`).
    let mut explicit_parts: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut saw_separator = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "|||" {
            saw_separator = true;
            explicit_parts.push(current.join("\n").trim().to_owned());
            current.clear();
        } else {
            current.push(line);
        }
    }
    if saw_separator {
        explicit_parts.push(current.join("\n").trim().to_owned());
        let non_empty: Vec<String> = explicit_parts
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if !non_empty.is_empty() {
            return non_empty;
        }
    }

    // Fallback: distribute paragraphs evenly across requested column count.
    let paras: Vec<&str> = body
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if paras.len() <= 1 {
        return vec![body.to_owned()];
    }
    let chunk_size = paras.len().div_ceil(cols);
    paras
        .chunks(chunk_size)
        .map(|chunk| chunk.join("\n\n"))
        .collect()
}

/// Validates whether `raw` is a `#RGB` / `#RRGGBB` hex color or supported semantic token.
#[must_use]
pub fn is_valid_color_token(raw: &str) -> bool {
    const TOKENS: [&str; 9] = [
        "accent", "ink", "muted", "indigo", "amber", "coral", "violet", "cyan", "rose",
    ];
    let s = raw.trim();
    if s.is_empty() || s.len() > 24 {
        return false;
    }
    if TOKENS.iter().any(|t| t.eq_ignore_ascii_case(s)) {
        return true;
    }
    if let Some(hex) = s.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

// ---------------------------------------------------------------------------
// Built-in Syntax Conflict & Safety Checker
// ---------------------------------------------------------------------------

/// Category of conflict or safety issue reported by [`check_syntax_rules`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// Rule collides with a built-in Markdown syntax construct in the test corpus.
    BuiltinMarkdownConflict,
    /// Two custom rules claim overlapping spans or identical block fence keywords.
    InterRuleConflict,
    /// Rule can match an empty string `""`.
    EmptyMatch,
    /// Pattern matches greedily across excessive text or multiple paragraphs.
    UnboundedGreedy,
    /// Rule definition has an invalid regex, missing delimiter/type, duplicate ID, or bad range.
    InvalidPattern,
    /// Estimated matching time per 100,000 characters exceeds the interactive safety budget.
    PerformanceBudgetExceeded,
}

/// Severity of a syntax check diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictSeverity {
    /// Blocks saving / activating the offending rule to protect documents.
    Error,
    /// Informational caution that does not block activation.
    Warning,
}

/// One concrete conflict or safety diagnostic for a custom syntax rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxConflict {
    /// ID of the rule under inspection.
    pub rule_id: String,
    /// Other conflicting custom rule ID (for [`ConflictKind::InterRuleConflict`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_rule_id: Option<String>,
    /// Conflict category.
    pub kind: ConflictKind,
    /// Blocking error vs non-blocking warning.
    pub severity: ConflictSeverity,
    /// Name of the built-in Markdown construct collided with, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin_syntax: Option<String>,
    /// Representative Markdown snippet where the conflict was detected.
    pub sample_snippet: String,
    /// Matched UTF-8 byte range inside `sample_snippet`.
    pub matched_span: Range<usize>,
    /// Clear, human-readable explanation of why this rule conflicts or is unsafe.
    pub reason: String,
}

/// Complete output of the built-in Syntax Conflict & Safety Checker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyntaxCheckReport {
    /// All discovered conflicts and safety diagnostics in deterministic order.
    pub conflicts: Vec<SyntaxConflict>,
    /// Estimated total matching time in milliseconds for a 100,000-character document.
    pub estimated_ms_per_100k_chars: f64,
}

impl SyntaxCheckReport {
    /// Returns `true` when there are zero blocking [`ConflictSeverity::Error`] issues.
    #[must_use]
    pub fn is_safe(&self) -> bool {
        !self
            .conflicts
            .iter()
            .any(|c| c.severity == ConflictSeverity::Error)
    }

    /// Iterates over blocking errors.
    pub fn errors(&self) -> impl Iterator<Item = &SyntaxConflict> {
        self.conflicts
            .iter()
            .filter(|c| c.severity == ConflictSeverity::Error)
    }

    /// Iterates over non-blocking warnings.
    pub fn warnings(&self) -> impl Iterator<Item = &SyntaxConflict> {
        self.conflicts
            .iter()
            .filter(|c| c.severity == ConflictSeverity::Warning)
    }
}

struct BuiltinCorpusSample {
    syntax_id: &'static str,
    zh_name: &'static str,
    en_name: &'static str,
    sample: &'static str,
    protected_span: Range<usize>,
}

/// Built-in Markdown regression corpus covering every standard and Pica-extended
/// construct that user rules must never hijack.
const BUILTIN_CORPUS: &[BuiltinCorpusSample] = &[
    BuiltinCorpusSample {
        syntax_id: "bold",
        zh_name: "粗体 (**bold**)",
        en_name: "bold (**bold**)",
        sample: "This has **bold** text.",
        protected_span: 9..17,
    },
    BuiltinCorpusSample {
        syntax_id: "italic",
        zh_name: "斜体 (*italic*)",
        en_name: "italic (*italic*)",
        sample: "This has *italic* text.",
        protected_span: 9..17,
    },
    BuiltinCorpusSample {
        syntax_id: "inline_math",
        zh_name: "行内公式 ($...$)",
        en_name: "inline math ($...$)",
        sample: "Formula $a^2 + b^2 = c^2$ inline.",
        protected_span: 8..25,
    },
    BuiltinCorpusSample {
        syntax_id: "display_math",
        zh_name: "行间公式 ($$...$$)",
        en_name: "display math ($$...$$)",
        sample: "$$\n\\int_0^1 x^2 \\, dx = 1/3\n$$",
        protected_span: 0..29,
    },
    BuiltinCorpusSample {
        syntax_id: "display_math_inline_form",
        zh_name: "行间公式 ($$...$$)",
        en_name: "display math ($$...$$)",
        sample: "Block formula $$E = mc^2$$ here.",
        protected_span: 14..26,
    },
    BuiltinCorpusSample {
        syntax_id: "highlight",
        zh_name: "高亮 (==highlight==)",
        en_name: "highlight (==highlight==)",
        sample: "Mark ==highlight== word.",
        protected_span: 5..18,
    },
    BuiltinCorpusSample {
        syntax_id: "link",
        zh_name: "链接 ([link](url))",
        en_name: "link ([link](url))",
        sample: "See [link](https://example.com) now.",
        protected_span: 4..31,
    },
    BuiltinCorpusSample {
        syntax_id: "footnote",
        zh_name: "脚注 ([^1])",
        en_name: "footnote ([^1])",
        sample: "Claim[^1] with note.\n\n[^1]: Footnote body.",
        protected_span: 5..9,
    },
    BuiltinCorpusSample {
        syntax_id: "callout",
        zh_name: "提示块 (> [!NOTE])",
        en_name: "callout (> [!NOTE])",
        sample: "> [!NOTE] Callout\n> Body line.",
        protected_span: 0..17,
    },
    BuiltinCorpusSample {
        syntax_id: "table",
        zh_name: "表格 (| table | cell |)",
        en_name: "table (| table | cell |)",
        sample: "| table | cell |\n| --- | --- |\n| a | b |",
        protected_span: 0..16,
    },
    BuiltinCorpusSample {
        syntax_id: "inline_code",
        zh_name: "行内代码 (`code`)",
        en_name: "inline code (`code`)",
        sample: "Run `cargo test` here.",
        protected_span: 4..16,
    },
];

/// Runs the complete built-in Syntax Conflict & Safety Checker over `ruleset`.
#[must_use]
pub fn check_syntax_rules(ruleset: &CustomSyntaxRuleSet) -> SyntaxCheckReport {
    let mut conflicts = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut valid_inline: Vec<(usize, &CustomInlineRule, CompiledInlineMatcher)> = Vec::new();
    let mut seen_fence_types: BTreeMap<String, String> = BTreeMap::new();

    // 1. Validate inline rules individually & check against built-in corpus + greedy safety.
    for (idx, rule) in ruleset.inline.iter().enumerate() {
        let norm_id = rule.id.trim().to_ascii_lowercase();
        if norm_id.is_empty() {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: None,
                kind: ConflictKind::InvalidPattern,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: String::new(),
                matched_span: 0..0,
                reason: "规则 ID 不能为空 (rule id must not be empty)".to_owned(),
            });
            continue;
        }
        if !seen_ids.insert(norm_id) {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: Some(rule.id.clone()),
                kind: ConflictKind::InvalidPattern,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: String::new(),
                matched_span: 0..0,
                reason: format!("重复的规则 ID `{}` (duplicate rule id)", rule.id),
            });
        }
        validate_inline_style_fields(rule, &mut conflicts);
        if !rule.enabled {
            continue;
        }

        let Some(matcher) = validate_and_compile_inline_matcher(rule, &mut conflicts) else {
            continue;
        };

        // 1a. Check against built-in Markdown corpus.
        check_inline_against_corpus(rule, &matcher, &mut conflicts);

        // 1b. Check greedy / cross-paragraph safety.
        check_inline_greedy_safety(rule, &matcher, &mut conflicts);

        valid_inline.push((idx, rule, matcher));
    }

    // 2. Validate block rules & check duplicate fence_type collisions.
    for rule in &ruleset.block {
        let norm_id = rule.id.trim().to_ascii_lowercase();
        if norm_id.is_empty() {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: None,
                kind: ConflictKind::InvalidPattern,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: String::new(),
                matched_span: 0..0,
                reason: "块级规则 ID 不能为空 (block rule id must not be empty)".to_owned(),
            });
            continue;
        }
        if !seen_ids.insert(norm_id) {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: Some(rule.id.clone()),
                kind: ConflictKind::InvalidPattern,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: String::new(),
                matched_span: 0..0,
                reason: format!("重复的规则 ID `{}` (duplicate rule id)", rule.id),
            });
        }
        validate_block_rule_fields(rule, &mut conflicts);
        if !rule.enabled {
            continue;
        }
        let norm_fence = rule.fence_type.trim().to_ascii_lowercase();
        if norm_fence.is_empty() {
            continue;
        }
        if let Some(prev_id) = seen_fence_types.get(&norm_fence) {
            let sample = format!(":::{norm_fence} Title\nBody\n:::");
            let span_end = sample.len();
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: Some(prev_id.clone()),
                kind: ConflictKind::InterRuleConflict,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: sample,
                matched_span: 0..span_end,
                reason: format!(
                    "块级规则 `{}` 与 `{}` 使用了相同的块类型 `:::{norm_fence}` (duplicate block fence_type)",
                    rule.id, prev_id
                ),
            });
        } else {
            seen_fence_types.insert(norm_fence, rule.id.clone());
        }
    }

    // 3. Inter-rule overlap check across all enabled inline rules.
    check_inter_rule_inline_conflicts(&valid_inline, &mut conflicts);

    // 4. Performance budget estimation (scaled from 2,000-char representative probe to 100k chars).
    let estimated_ms_per_100k_chars = estimate_ms_per_100k(&valid_inline);
    if estimated_ms_per_100k_chars > MAX_SAFE_MS_PER_100K {
        let first_id = valid_inline
            .first()
            .map_or_else(|| "custom_syntax".to_owned(), |(_, r, _)| r.id.clone());
        conflicts.push(SyntaxConflict {
            rule_id: first_id,
            other_rule_id: None,
            kind: ConflictKind::PerformanceBudgetExceeded,
            severity: ConflictSeverity::Warning,
            builtin_syntax: None,
            sample_snippet: String::new(),
            matched_span: 0..0,
            reason: format!(
                "预估 10 万字匹配耗时 {estimated_ms_per_100k_chars:.1} ms，超过推荐上限 {MAX_SAFE_MS_PER_100K:.0} ms (exceeds performance budget)"
            ),
        });
    }

    SyntaxCheckReport {
        conflicts,
        estimated_ms_per_100k_chars,
    }
}

fn validate_inline_style_fields(rule: &CustomInlineRule, conflicts: &mut Vec<SyntaxConflict>) {
    if let Some(c) = rule.color.as_deref()
        && !is_valid_color_token(c)
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: c.to_owned(),
            matched_span: 0..c.len(),
            reason: format!("无效的前景色 `{c}` (invalid color spec)"),
        });
    }
    if let Some(bg) = rule.background.as_deref()
        && !is_valid_color_token(bg)
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: bg.to_owned(),
            matched_span: 0..bg.len(),
            reason: format!("无效的背景色 `{bg}` (invalid background spec)"),
        });
    }
    if let Some(scale) = rule.font_scale
        && (!scale.is_finite() || !(0.75..=1.35).contains(&scale))
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: String::new(),
            matched_span: 0..0,
            reason: format!("字号缩放 font_scale={scale} 超出安全范围 0.75..=1.35"),
        });
    }
    if let Some(r) = rule.border_radius
        && (!r.is_finite() || !(0.0..=12.0).contains(&r))
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: String::new(),
            matched_span: 0..0,
            reason: format!("圆角 border_radius={r} 超出安全范围 0..=12"),
        });
    }
}

fn validate_block_rule_fields(rule: &CustomBlockRule, conflicts: &mut Vec<SyntaxConflict>) {
    let ft = rule.fence_type.trim();
    if ft.is_empty()
        || !ft
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: ft.to_owned(),
            matched_span: 0..ft.len(),
            reason: format!(
                "块类型 fence_type `{ft}` 必须为非空字母/数字/连字符/下划线 (invalid fence_type)"
            ),
        });
    }
    for (label, color_opt) in [
        ("background", rule.background.as_deref()),
        ("border_color", rule.border_color.as_deref()),
        ("accent_bar_color", rule.accent_bar_color.as_deref()),
    ] {
        if let Some(c) = color_opt
            && !is_valid_color_token(c)
        {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: None,
                kind: ConflictKind::InvalidPattern,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: c.to_owned(),
                matched_span: 0..c.len(),
                reason: format!("块级属性 {label}=`{c}` 不是合法颜色值 (invalid color spec)"),
            });
        }
    }
    if let Some(cols) = rule.columns
        && !(1..=4).contains(&cols)
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: String::new(),
            matched_span: 0..0,
            reason: format!("分栏数 columns={cols} 必须在 1..=4 之间"),
        });
    }
    if let Some(mw) = rule.max_width
        && (!mw.is_finite() || !(220.0..=1600.0).contains(&mw))
    {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: String::new(),
            matched_span: 0..0,
            reason: format!("最大宽度 max_width={mw} 必须在 220..=1600 之间"),
        });
    }
}

fn validate_and_compile_inline_matcher(
    rule: &CustomInlineRule,
    conflicts: &mut Vec<SyntaxConflict>,
) -> Option<CompiledInlineMatcher> {
    let start_non_empty = rule.start.as_deref().is_some_and(|s| !s.is_empty());
    let end_non_empty = rule.end.as_deref().is_some_and(|s| !s.is_empty());
    let has_any_delim = rule.start.is_some() || rule.end.is_some();
    let has_pattern = rule.pattern.as_deref().is_some_and(|p| !p.is_empty());

    if has_any_delim && has_pattern {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::InvalidPattern,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: rule.syntax_label(),
            matched_span: 0..0,
            reason: "不能同时设置分隔符 (start/end) 和正则 (pattern)".to_owned(),
        });
        return None;
    }

    if has_any_delim {
        if !start_non_empty || !end_non_empty {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: None,
                kind: ConflictKind::EmptyMatch,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: String::new(),
                matched_span: 0..0,
                reason: "分隔符规则的 start 与 end 都不能为空 (empty delimiter)".to_owned(),
            });
            return None;
        }
        let s = rule.start.as_deref().unwrap_or_default();
        let e = rule.end.as_deref().unwrap_or_default();
        if s.contains('\n')
            || e.contains('\n')
            || s.chars().all(char::is_whitespace)
            || e.chars().all(char::is_whitespace)
        {
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: None,
                kind: ConflictKind::InvalidPattern,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: format!("{s}...{e}"),
                matched_span: 0..0,
                reason: "分隔符不能包含换行或纯空白字符 (invalid whitespace/newline delimiter)"
                    .to_owned(),
            });
            return None;
        }
        return Some(CompiledInlineMatcher::Delimiter {
            start: s.to_owned(),
            end: e.to_owned(),
        });
    }

    if has_pattern {
        let pat = rule.pattern.as_deref().unwrap_or_default();
        match Regex::new(pat) {
            Ok(re) => {
                if re.is_match("") {
                    conflicts.push(SyntaxConflict {
                        rule_id: rule.id.clone(),
                        other_rule_id: None,
                        kind: ConflictKind::EmptyMatch,
                        severity: ConflictSeverity::Error,
                        builtin_syntax: None,
                        sample_snippet: pat.to_owned(),
                        matched_span: 0..pat.len(),
                        reason: format!(
                            "正则 `{pat}` 会匹配空字符串，已拒绝 (regex matches empty string)"
                        ),
                    });
                    return None;
                }
                Some(CompiledInlineMatcher::Regex(re))
            }
            Err(err) => {
                conflicts.push(SyntaxConflict {
                    rule_id: rule.id.clone(),
                    other_rule_id: None,
                    kind: ConflictKind::InvalidPattern,
                    severity: ConflictSeverity::Error,
                    builtin_syntax: None,
                    sample_snippet: pat.to_owned(),
                    matched_span: 0..pat.len(),
                    reason: format!("正则表达式无效: {err}"),
                });
                None
            }
        }
    } else {
        conflicts.push(SyntaxConflict {
            rule_id: rule.id.clone(),
            other_rule_id: None,
            kind: ConflictKind::EmptyMatch,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: String::new(),
            matched_span: 0..0,
            reason: "行内规则必须提供 start/end 分隔符或 pattern 正则".to_owned(),
        });
        None
    }
}

fn check_inline_against_corpus(
    rule: &CustomInlineRule,
    matcher: &CompiledInlineMatcher,
    conflicts: &mut Vec<SyntaxConflict>,
) {
    let mut reported_syntax: HashSet<&str> = HashSet::new();
    let label = rule.syntax_label();

    for sample in BUILTIN_CORPUS {
        let mut hits = Vec::new();
        find_rule_matches_in_slice(sample.sample, 0, &[], 0, &rule.id, matcher, &mut hits);
        for hit in hits {
            let overlaps = hit.full_range.start < sample.protected_span.end
                && hit.full_range.end > sample.protected_span.start;
            if overlaps && reported_syntax.insert(sample.zh_name) {
                let canonical_syntax = if sample.syntax_id == "display_math_inline_form" {
                    "display_math"
                } else {
                    sample.syntax_id
                };
                conflicts.push(SyntaxConflict {
                    rule_id: rule.id.clone(),
                    other_rule_id: None,
                    kind: ConflictKind::BuiltinMarkdownConflict,
                    severity: ConflictSeverity::Error,
                    builtin_syntax: Some(canonical_syntax.to_owned()),
                    sample_snippet: sample.sample.to_owned(),
                    matched_span: hit.full_range,
                    reason: format!(
                        "规则 {label} 会和{}冲突 (conflicts with built-in {})",
                        sample.zh_name, sample.en_name
                    ),
                });
                break;
            }
        }
    }
}

fn check_inline_greedy_safety(
    rule: &CustomInlineRule,
    matcher: &CompiledInlineMatcher,
    conflicts: &mut Vec<SyntaxConflict>,
) {
    let mut probe = String::with_capacity(1400);
    for idx in 0..8 {
        probe.push_str(&format!(
            "Paragraph {idx}: alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu.\n\n"
        ));
    }
    let mut hits = Vec::new();
    find_rule_matches_in_slice(&probe, 0, &[], 0, &rule.id, matcher, &mut hits);
    for hit in hits {
        let matched = &probe[hit.full_range.clone()];
        let len = hit.full_range.end - hit.full_range.start;
        if matched.contains("\n\n") || len > MAX_SAFE_INLINE_MATCH_BYTES {
            let snippet = matched.chars().take(80).collect::<String>();
            let snip_len = snippet.len();
            conflicts.push(SyntaxConflict {
                rule_id: rule.id.clone(),
                other_rule_id: None,
                kind: ConflictKind::UnboundedGreedy,
                severity: ConflictSeverity::Error,
                builtin_syntax: None,
                sample_snippet: snippet,
                matched_span: 0..snip_len,
                reason: format!(
                    "规则 {} 存在过度贪婪或跨段匹配风险（单次匹配 {len} 字节），已拦截 (unbounded/cross-paragraph greedy match)",
                    rule.syntax_label()
                ),
            });
            break;
        }
    }
}

fn check_inter_rule_inline_conflicts(
    rules: &[(usize, &CustomInlineRule, CompiledInlineMatcher)],
    conflicts: &mut Vec<SyntaxConflict>,
) {
    if rules.len() < 2 {
        return;
    }
    // Build probe snippets from each rule's own delimiters/examples.
    let mut probes: Vec<String> = Vec::with_capacity(rules.len() + 1);
    for (_, rule, matcher) in rules {
        match matcher {
            CompiledInlineMatcher::Delimiter { start, end } => {
                probes.push(format!("prefix {start}sample{end} suffix"));
            }
            CompiledInlineMatcher::Regex(_) => {
                probes.push(format!(
                    "prefix {} #TAG-123 @user @@focus@@ %%note%% suffix",
                    rule.name
                ));
            }
        }
    }
    let mut reported_pairs: HashSet<(usize, usize)> = HashSet::new();
    for probe in &probes {
        let mut per_rule_matches: Vec<Vec<InlineRuleMatch>> = Vec::with_capacity(rules.len());
        for (idx, rule, matcher) in rules {
            let mut hits = Vec::new();
            find_rule_matches_in_slice(probe, 0, &[], *idx, &rule.id, matcher, &mut hits);
            per_rule_matches.push(hits);
        }
        for i in 0..rules.len() {
            for j in (i + 1)..rules.len() {
                if reported_pairs.contains(&(i, j)) {
                    continue;
                }
                'outer: for a in &per_rule_matches[i] {
                    for b in &per_rule_matches[j] {
                        if a.full_range.start < b.full_range.end
                            && b.full_range.start < a.full_range.end
                        {
                            reported_pairs.insert((i, j));
                            let rule_a = rules[i].1;
                            let rule_b = rules[j].1;
                            let ov_start = a.full_range.start.min(b.full_range.start);
                            let ov_end = a.full_range.end.max(b.full_range.end);
                            conflicts.push(SyntaxConflict {
                                rule_id: rule_b.id.clone(),
                                other_rule_id: Some(rule_a.id.clone()),
                                kind: ConflictKind::InterRuleConflict,
                                severity: ConflictSeverity::Error,
                                builtin_syntax: None,
                                sample_snippet: probe.clone(),
                                matched_span: ov_start..ov_end,
                                reason: format!(
                                    "规则 {} (`{}`) 与规则 {} (`{}`) 在相同片段上重叠冲突 (overlapping custom rules)",
                                    rule_b.syntax_label(),
                                    rule_b.id,
                                    rule_a.syntax_label(),
                                    rule_a.id,
                                ),
                            });
                            break 'outer;
                        }
                    }
                }
            }
        }
    }
}

fn estimate_ms_per_100k(rules: &[(usize, &CustomInlineRule, CompiledInlineMatcher)]) -> f64 {
    if rules.is_empty() {
        return 0.0;
    }
    let unit = "这是一段用于估算自定义语法匹配耗时的中英文混合正文。Pica renders Markdown cleanly with @@focus@@ and #TAG-42 tags.\n";
    let mut probe = String::with_capacity(2400);
    while probe.len() < 2000 {
        probe.push_str(unit);
    }
    let probe_chars = probe.chars().count().max(1) as f64;
    let start = Instant::now();
    let mut sink = Vec::new();
    for (idx, rule, matcher) in rules {
        sink.clear();
        find_rule_matches_in_slice(&probe, 0, &[], *idx, &rule.id, matcher, &mut sink);
    }
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    (elapsed_ms * (100_000.0 / probe_chars) * 100.0).round() / 100.0
}

// ---------------------------------------------------------------------------
// Export Degradation (Markdown / HTML / PDF)
// ---------------------------------------------------------------------------

/// Degrades all active custom block and inline syntax in `source` (guided by
/// `tree`'s lossless CST so code blocks, inline code, math, and frontmatter are
/// never corrupted) into clean, readable standard Markdown suitable for
/// Markdown, HTML, or PDF export.
#[must_use]
pub fn degrade_markdown_for_export(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    rules: &CustomSyntaxRuleSet,
    target: ExportDegradeTarget,
) -> String {
    let raw_doc = source.slice(tree.root().range()).into_owned();
    if !rules.has_enabled_rules() {
        return raw_doc;
    }
    let compiled = CompiledSyntaxRules::compile(rules);
    if compiled.is_empty() {
        return raw_doc;
    }

    let protected = collect_protected_ranges(tree, source);
    let block_matches = compiled.scan_blocks(tree, source);

    // Collect non-overlapping byte replacements over the original source.
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let mut block_covered_ranges: Vec<Range<usize>> = Vec::with_capacity(block_matches.len());

    for bm in &block_matches {
        block_covered_ranges.push(bm.byte_range.clone());
        let mut degraded_block = degrade_custom_block(&compiled, bm, target);
        if raw_doc
            .get(bm.byte_range.clone())
            .is_some_and(|slice| slice.ends_with("\r\n"))
        {
            degraded_block.push_str("\r\n");
        } else if raw_doc
            .get(bm.byte_range.clone())
            .is_some_and(|slice| slice.ends_with('\n'))
        {
            degraded_block.push('\n');
        }
        replacements.push((bm.byte_range.clone(), degraded_block));
    }
    let block_covered = merge_ranges(block_covered_ranges);

    // Now scan top-level prose outside custom blocks & protected CST ranges for custom inline rules.
    if !compiled.inline.is_empty() {
        let mut combined_skip = protected;
        combined_skip.extend(block_covered);
        let combined_skip = merge_ranges(combined_skip);

        let inline_hits = compiled.scan_inline(&raw_doc, 0, &combined_skip);
        for hit in inline_hits {
            if let Some(rule) = compiled.inline_rule(hit.rule_index) {
                let degraded = degrade_custom_inline(rule, &hit.inner_text);
                replacements.push((hit.full_range, degraded));
            }
        }
    }

    if replacements.is_empty() {
        return raw_doc;
    }
    replacements.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = raw_doc;
    let mut last_start = usize::MAX;
    for (range, replacement) in replacements {
        if range.end <= last_start && range.end <= out.len() && range.start <= range.end {
            out.replace_range(range.clone(), &replacement);
            last_start = range.start;
        }
    }
    out
}

fn degrade_custom_inline(rule: &CustomInlineRule, inner_text: &str) -> String {
    let prefix = rule.icon_prefix.as_deref().unwrap_or("");
    let decorated = format!("{prefix}{inner_text}");
    match rule.export {
        InlineExportStrategy::PlainText => decorated,
        InlineExportStrategy::Bold => format!("**{decorated}**"),
        InlineExportStrategy::Italic => format!("*{decorated}*"),
        InlineExportStrategy::Code => format!("`{inner_text}`"),
        InlineExportStrategy::Brackets => format!("[{decorated}]"),
    }
}

fn degrade_custom_block(
    compiled: &CompiledSyntaxRules,
    bm: &CustomBlockMatch,
    target: ExportDegradeTarget,
) -> String {
    let title = degrade_inline_in_fragment(compiled, bm.title.trim());
    let body_raw = if bm.column_slices.len() > 1 {
        bm.column_slices.join("\n\n")
    } else {
        bm.body.clone()
    };
    let body = degrade_inline_in_fragment(compiled, body_raw.trim());

    match bm.effective_rule.export {
        BlockExportStrategy::PlainBody => {
            if title.is_empty() {
                body
            } else if body.is_empty() {
                title
            } else {
                format!("**{title}**\n\n{body}")
            }
        }
        BlockExportStrategy::TitledSection => {
            if title.is_empty() {
                body
            } else if body.is_empty() {
                format!("#### {title}")
            } else {
                format!("#### {title}\n\n{body}")
            }
        }
        BlockExportStrategy::Blockquote => format_blockquote(&title, &body),
        BlockExportStrategy::HtmlDetails => {
            if target == ExportDegradeTarget::Html {
                let summary = if title.is_empty() {
                    bm.effective_rule.name.clone()
                } else {
                    title
                };
                format!(
                    "<details>\n<summary>{}</summary>\n\n{body}\n\n</details>",
                    escape_html_summary(&summary)
                )
            } else {
                // PDF & portable Markdown degrade cleanly without raw HTML tags.
                format_blockquote(&title, &body)
            }
        }
    }
}

fn format_blockquote(title: &str, body: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !title.is_empty() {
        lines.push(format!("> **{title}**"));
        if !body.is_empty() {
            lines.push(">".to_owned());
        }
    }
    for line in body.lines() {
        if line.trim().is_empty() {
            lines.push(">".to_owned());
        } else {
            lines.push(format!("> {line}"));
        }
    }
    lines.join("\n")
}

fn escape_html_summary(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn degrade_inline_in_fragment(compiled: &CompiledSyntaxRules, text: &str) -> String {
    if text.is_empty() || compiled.inline.is_empty() {
        return text.to_owned();
    }
    let rope = pica_buffer::Rope::from(text);
    let tree = SyntaxTree::parse(&rope, crate::DialectFlags::pica());
    let protected = collect_protected_ranges(&tree, &rope);
    let hits = compiled.scan_inline(text, 0, &protected);
    if hits.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    for hit in hits.into_iter().rev() {
        if let Some(rule) = compiled.inline_rule(hit.rule_index) {
            let replacement = degrade_custom_inline(rule, &hit.inner_text);
            out.replace_range(hit.full_range, &replacement);
        }
    }
    out
}

/// Extracts plain visible text for a CST paragraph/heading without container prefixes.
/// Used by UI helpers when rendering custom syntax previews.
#[must_use]
pub fn block_plain_text(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    if let Some(content) = child_of_kind(node, SyntaxKind::InlineContent) {
        text_without_prefixes(source, &content)
    } else {
        text_without_prefixes(source, node)
    }
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;

    use super::*;
    use crate::DialectFlags;

    fn focus_rule() -> CustomInlineRule {
        CustomInlineRule::default()
    }

    #[test]
    fn toml_roundtrip_and_workspace_merge_override_by_id() {
        let mut global = CustomSyntaxRuleSet {
            inline: vec![focus_rule()],
            block: vec![
                CustomBlockRule::preset_card(),
                CustomBlockRule::preset_fold(),
            ],
        };
        let encoded = global.to_toml().expect("serialize");
        let decoded = CustomSyntaxRuleSet::from_toml(&encoded).expect("deserialize");
        assert_eq!(global, decoded);

        let mut ws_focus = focus_rule();
        ws_focus.color = Some("#DC2626".to_owned());
        ws_focus.icon_prefix = Some("🔥 ".to_owned());

        let workspace = CustomSyntaxRuleSet {
            inline: vec![
                ws_focus.clone(),
                CustomInlineRule {
                    id: "ticket-ref".to_owned(),
                    name: "Ticket".to_owned(),
                    start: None,
                    end: None,
                    pattern: Some(r"#[A-Z]+-[0-9]+".to_owned()),
                    color: Some("indigo".to_owned()),
                    background: Some("indigo".to_owned()),
                    export: InlineExportStrategy::Code,
                    ..CustomInlineRule::default()
                },
            ],
            block: vec![CustomBlockRule::preset_columns()],
        };

        let merged = CustomSyntaxRuleSet::merge(&global, &workspace);
        assert_eq!(merged.inline.len(), 2);
        assert_eq!(merged.inline[0].color.as_deref(), Some("#DC2626"));
        assert_eq!(merged.inline[0].icon_prefix.as_deref(), Some("🔥 "));
        assert_eq!(merged.inline[1].id, "ticket-ref");
        assert_eq!(merged.block.len(), 3);
        global.inline[0].enabled = false;
        assert_ne!(global.signature(), merged.signature());
    }

    #[test]
    fn scope_protection_skips_code_blocks_inline_code_and_math() {
        let doc = concat!(
            "Normal @@重点@@ and #PROJ-123 here.\n\n",
            "Inline code `@@not_match@@` and math $@@not_math@@ + x$.\n\n",
            "```rust\nlet x = \"@@code_block@@\";\n```\n\n",
            "$$\n@@display_math@@\n$$\n",
        );
        let rope = Rope::from(doc);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let rules = CustomSyntaxRuleSet {
            inline: vec![
                focus_rule(),
                CustomInlineRule {
                    id: "ticket".to_owned(),
                    name: "Ticket".to_owned(),
                    start: None,
                    end: None,
                    pattern: Some(r"#[A-Z]+-[0-9]+".to_owned()),
                    ..CustomInlineRule::default()
                },
            ],
            block: vec![],
        };
        let compiled = CompiledSyntaxRules::compile(&rules);
        let protected = collect_protected_ranges(&tree, &rope);
        let matches = compiled.scan_inline(doc, 0, &protected);

        assert_eq!(matches.len(), 2, "matches={matches:?}");
        assert_eq!(matches[0].inner_text, "重点");
        assert_eq!(matches[1].inner_text, "#PROJ-123");
    }

    #[test]
    fn scans_single_and_multi_paragraph_custom_blocks_and_never_inside_code() {
        let doc = concat!(
            ":::fold 展开详情\n这是折叠里的正文，含 @@重点@@。\n:::\n\n",
            ":::card 项目概览 {background=\"#EEF2FF\" max_width=640}\n\n第一段说明\n\n第二段说明\n\n:::\n\n",
            ":::columns 双栏对比\n左栏内容\n---\n右栏内容\n:::\n\n",
            "```md\n:::fold 不应匹配\ninside code\n:::\n```\n",
        );
        let rope = Rope::from(doc);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let rules = CustomSyntaxRuleSet {
            inline: vec![focus_rule()],
            block: vec![
                CustomBlockRule::preset_fold(),
                CustomBlockRule::preset_card(),
                CustomBlockRule::preset_columns(),
            ],
        };
        let compiled = CompiledSyntaxRules::compile(&rules);
        let blocks = compiled.scan_blocks(&tree, &rope);
        assert_eq!(blocks.len(), 3, "blocks={blocks:?}");
        assert_eq!(blocks[0].rule_id, "fold-block");
        assert_eq!(blocks[0].title, "展开详情");
        assert!(blocks[0].body.contains("@@重点@@"));

        assert_eq!(blocks[1].rule_id, "card-block");
        assert_eq!(blocks[1].title, "项目概览");
        assert_eq!(
            blocks[1].effective_rule.background.as_deref(),
            Some("#EEF2FF")
        );
        assert_eq!(blocks[1].effective_rule.max_width, Some(640.0));
        assert!(blocks[1].body.contains("第一段说明"));
        assert!(blocks[1].body.contains("第二段说明"));

        assert_eq!(blocks[2].rule_id, "columns-block");
        assert_eq!(blocks[2].column_slices, vec!["左栏内容", "右栏内容"]);
    }

    #[test]
    fn conflict_checker_blocks_builtin_markdown_collisions() {
        let cases: &[(&str, &str, &str)] = &[
            ("$", "$", "inline_math"),
            ("$$", "$$", "display_math"),
            ("**", "**", "bold"),
            ("*", "*", "italic"),
            ("==", "==", "highlight"),
            ("`", "`", "inline_code"),
        ];
        for &(start, end, expected_syntax) in cases {
            let rules = CustomSyntaxRuleSet {
                inline: vec![CustomInlineRule {
                    id: format!("bad-{expected_syntax}"),
                    name: "Conflict".to_owned(),
                    start: Some(start.to_owned()),
                    end: Some(end.to_owned()),
                    pattern: None,
                    ..CustomInlineRule::default()
                }],
                block: vec![],
            };
            let report = check_syntax_rules(&rules);
            assert!(
                !report.is_safe(),
                "delimiter `{start}...{end}` must be rejected as conflicting with {expected_syntax}"
            );
            assert!(
                report.conflicts.iter().any(|c| {
                    c.kind == ConflictKind::BuiltinMarkdownConflict
                        && c.builtin_syntax.as_deref() == Some(expected_syntax)
                }),
                "expected conflict with {expected_syntax}, got {:?}",
                report.conflicts
            );
        }

        // Also verify link, footnote, callout, and table collisions via regex rules.
        for (pat, expected) in [
            (r"\[[^\]]+\]\([^)]+\)", "link"),
            (r"\[\^[0-9]+\]", "footnote"),
            (r"> \[!NOTE\]", "callout"),
            (r"\| table \|", "table"),
        ] {
            let rules = CustomSyntaxRuleSet {
                inline: vec![CustomInlineRule {
                    id: format!("re-{expected}"),
                    name: "RegexConflict".to_owned(),
                    start: None,
                    end: None,
                    pattern: Some(pat.to_owned()),
                    ..CustomInlineRule::default()
                }],
                block: vec![],
            };
            let report = check_syntax_rules(&rules);
            assert!(
                !report.is_safe(),
                "pattern `{pat}` must conflict with {expected}"
            );
            assert!(
                report
                    .conflicts
                    .iter()
                    .any(|c| c.builtin_syntax.as_deref() == Some(expected)),
                "expected {expected} conflict for `{pat}`, got {:?}",
                report.conflicts
            );
        }
    }

    #[test]
    fn conflict_checker_detects_inter_rule_empty_and_greedy_patterns() {
        // Inter-rule overlap: @@...@@ and @...@ overlap on @@sample@@.
        let overlap = CustomSyntaxRuleSet {
            inline: vec![
                focus_rule(),
                CustomInlineRule {
                    id: "single-at".to_owned(),
                    name: "Single At".to_owned(),
                    start: Some("@".to_owned()),
                    end: Some("@".to_owned()),
                    pattern: None,
                    ..CustomInlineRule::default()
                },
            ],
            block: vec![],
        };
        let rep = check_syntax_rules(&overlap);
        assert!(!rep.is_safe());
        assert!(
            rep.conflicts
                .iter()
                .any(|c| c.kind == ConflictKind::InterRuleConflict)
        );

        // Empty-matching regex rejected.
        let empty = CustomSyntaxRuleSet {
            inline: vec![CustomInlineRule {
                id: "empty-re".to_owned(),
                name: "Empty".to_owned(),
                start: None,
                end: None,
                pattern: Some("a*".to_owned()),
                ..CustomInlineRule::default()
            }],
            block: vec![],
        };
        let rep_empty = check_syntax_rules(&empty);
        assert!(!rep_empty.is_safe());
        assert!(
            rep_empty
                .conflicts
                .iter()
                .any(|c| c.kind == ConflictKind::EmptyMatch)
        );

        // Cross-paragraph greedy regex rejected.
        let greedy = CustomSyntaxRuleSet {
            inline: vec![CustomInlineRule {
                id: "greedy-re".to_owned(),
                name: "Greedy".to_owned(),
                start: None,
                end: None,
                pattern: Some(r"(?s)Paragraph .+mu\.".to_owned()),
                ..CustomInlineRule::default()
            }],
            block: vec![],
        };
        let rep_greedy = check_syntax_rules(&greedy);
        assert!(!rep_greedy.is_safe());
        assert!(
            rep_greedy
                .conflicts
                .iter()
                .any(|c| c.kind == ConflictKind::UnboundedGreedy)
        );

        // Safe rule set passes cleanly.
        let safe = CustomSyntaxRuleSet {
            inline: vec![focus_rule()],
            block: vec![
                CustomBlockRule::preset_card(),
                CustomBlockRule::preset_fold(),
                CustomBlockRule::preset_columns(),
            ],
        };
        let rep_safe = check_syntax_rules(&safe);
        assert!(
            rep_safe.is_safe(),
            "safe rules reported: {:?}",
            rep_safe.conflicts
        );
    }

    #[test]
    fn degrades_custom_syntax_cleanly_for_markdown_html_and_pdf() {
        let doc = concat!(
            "正文包含 @@重点@@，代码 `@@保留@@`，公式 $x+1$。\n\n",
            ":::fold 展开详情\n里面也有 @@子重点@@。\n:::\n\n",
            ":::card 卡片标题\n卡片正文。\n:::\n\n",
            ":::columns 双栏\n左栏\n---\n右栏\n:::\n",
        );
        let rope = Rope::from(doc);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let rules = CustomSyntaxRuleSet {
            inline: vec![focus_rule()],
            block: vec![
                CustomBlockRule::preset_fold(),
                CustomBlockRule::preset_card(),
                CustomBlockRule::preset_columns(),
            ],
        };

        let md = degrade_markdown_for_export(&tree, &rope, &rules, ExportDegradeTarget::Markdown);
        assert!(md.contains("**★ 重点**"), "md={md}");
        assert!(
            md.contains("`@@保留@@`"),
            "code span must stay untouched: {md}"
        );
        assert!(md.contains("> **展开详情**"), "md={md}");
        assert!(md.contains("#### 卡片标题"), "md={md}");
        assert!(!md.contains(":::fold"), "md={md}");
        assert!(!md.contains(":::card"), "md={md}");
        assert!(!md.contains(":::columns"), "md={md}");
        assert!(
            !md.contains("<details>"),
            "Markdown export should avoid raw details: {md}"
        );

        let html = degrade_markdown_for_export(&tree, &rope, &rules, ExportDegradeTarget::Html);
        assert!(
            html.contains("<details>"),
            "HTML export should emit details: {html}"
        );
        assert!(html.contains("<summary>展开详情</summary>"), "html={html}");
        assert!(!html.contains(":::fold"), "html={html}");

        let pdf = degrade_markdown_for_export(&tree, &rope, &rules, ExportDegradeTarget::Pdf);
        assert!(
            !pdf.contains("<details>"),
            "PDF export must avoid raw HTML: {pdf}"
        );
        assert!(pdf.contains("> **展开详情**"), "pdf={pdf}");
        assert!(pdf.contains("**★ 子重点**"), "pdf={pdf}");
    }

    #[test]
    fn benchmark_100k_chars_with_5_custom_rules_is_linear_and_fast() {
        let rules = CustomSyntaxRuleSet {
            inline: vec![
                focus_rule(),
                CustomInlineRule {
                    id: "badge-pct".to_owned(),
                    name: "Note".to_owned(),
                    start: Some("%%".to_owned()),
                    end: Some("%%".to_owned()),
                    pattern: None,
                    ..CustomInlineRule::default()
                },
                CustomInlineRule {
                    id: "ticket-re".to_owned(),
                    name: "Ticket".to_owned(),
                    start: None,
                    end: None,
                    pattern: Some(r"#[A-Z]{2,6}-[0-9]{1,5}".to_owned()),
                    ..CustomInlineRule::default()
                },
                CustomInlineRule {
                    id: "kbd-brace".to_owned(),
                    name: "Key".to_owned(),
                    start: Some("[[+".to_owned()),
                    end: Some("+]]".to_owned()),
                    pattern: None,
                    ..CustomInlineRule::default()
                },
            ],
            block: vec![CustomBlockRule::preset_fold()],
        };
        let report = check_syntax_rules(&rules);
        assert!(report.is_safe(), "conflicts={:?}", report.conflicts);

        let compiled = CompiledSyntaxRules::compile(&rules);
        let para = "这是一段性能压测段落，包含 @@关键结论@@、%%补充说明%%、#PICA-423 和 [[+Cmd+K+]]，以及 `@@代码忽略@@` 和 $a^2+b^2$。\n\n";
        let mut doc = String::with_capacity(160_000);
        while doc.chars().count() < 100_000 {
            doc.push_str(para);
        }
        assert!(doc.chars().count() >= 100_000);

        let rope = Rope::from(doc.as_str());
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let protected = collect_protected_ranges(&tree, &rope);

        let start = Instant::now();
        let matches = compiled.scan_inline(&doc, 0, &protected);
        let block_matches = compiled.scan_blocks(&tree, &rope);
        let elapsed = start.elapsed();

        assert!(
            matches.len() > 2000,
            "expected many matches, got {}",
            matches.len()
        );
        assert!(block_matches.is_empty());
        // Even in unoptimized debug builds, linear-time matching over 100k chars finishes well under 500ms.
        assert!(
            elapsed.as_millis() < 500,
            "100k-char matching with 5 rules took {} ms (expected < 500 ms)",
            elapsed.as_millis()
        );
    }
}
