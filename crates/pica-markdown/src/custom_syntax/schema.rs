//! Canonical custom syntax schema shared by workspace `.pica-syntax.toml`
//! files, global `settings.toml` (`pica-settings`), Live Preview, and export.

use std::collections::HashSet;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::check::check_syntax_rules;

/// Standard workspace-root filename for project-local custom syntax rules.
pub const WORKSPACE_SYNTAX_FILE: &str = ".pica-syntax.toml";
/// Maximum UTF-8 byte length for a custom syntax rule ID.
pub const CUSTOM_RULE_ID_MAX_BYTES: usize = 64;
/// Maximum UTF-8 byte length for a custom syntax rule display name.
pub const CUSTOM_RULE_NAME_MAX_BYTES: usize = 120;
/// Maximum UTF-8 byte length for a delimiter or regex pattern.
pub const CUSTOM_RULE_PATTERN_MAX_BYTES: usize = 256;
/// Maximum UTF-8 byte length for an inline icon prefix.
pub const CUSTOM_RULE_ICON_MAX_BYTES: usize = 24;
/// Minimum allowed custom inline font scale.
pub const CUSTOM_INLINE_FONT_SCALE_MIN: f32 = 0.75;
/// Maximum allowed custom inline font scale.
pub const CUSTOM_INLINE_FONT_SCALE_MAX: f32 = 1.35;
/// Maximum allowed custom inline corner radius.
pub const CUSTOM_INLINE_RADIUS_MAX: f32 = 12.0;
/// Maximum allowed custom block corner radius.
pub const CUSTOM_BLOCK_RADIUS_MAX: f32 = 20.0;
/// Maximum allowed custom block vertical margin.
pub const CUSTOM_BLOCK_MARGIN_Y_MAX: f32 = 48.0;
/// Maximum allowed custom block horizontal padding.
pub const CUSTOM_BLOCK_PADDING_X_MAX: f32 = 40.0;
/// Maximum allowed custom block vertical padding.
pub const CUSTOM_BLOCK_PADDING_Y_MAX: f32 = 32.0;
/// Minimum allowed custom block max width.
pub const CUSTOM_BLOCK_MAX_WIDTH_MIN: f32 = 220.0;
/// Maximum allowed custom block max width.
pub const CUSTOM_BLOCK_MAX_WIDTH_MAX: f32 = 1600.0;

/// Supported semantic color token names accepted anywhere a custom color string
/// is allowed (in addition to `#RGB` / `#RRGGBB` hex colors).
pub const SEMANTIC_COLOR_TOKENS: [&str; 9] = [
    "accent", "ink", "muted", "indigo", "amber", "coral", "violet", "cyan", "rose",
];

/// Validates whether `raw` is a `#RGB` / `#RRGGBB` hex color or supported semantic token.
#[must_use]
pub fn is_valid_color_token(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 24 {
        return false;
    }
    if SEMANTIC_COLOR_TOKENS
        .iter()
        .any(|t| t.eq_ignore_ascii_case(s))
    {
        return true;
    }
    if let Some(hex) = s.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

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
            fence_type: "fold".to_owned(),
            background: Some("amber".to_owned()),
            border_color: Some("amber".to_owned()),
            accent_bar_color: Some("amber".to_owned()),
            padding_y: Some(10.0),
            collapsible: Some(true),
            default_collapsed: Some(true),
            export: BlockExportStrategy::HtmlDetails,
            ..Self::preset_card()
        }
    }

    /// Built-in preset for `:::columns ... :::`.
    #[must_use]
    pub fn preset_columns() -> Self {
        Self {
            id: "columns-block".to_owned(),
            name: "多栏排版".to_owned(),
            fence_type: "columns".to_owned(),
            background: Some("cyan".to_owned()),
            border_color: Some("cyan".to_owned()),
            accent_bar_color: None,
            top_bar: Some(true),
            margin_y: Some(12.0),
            padding_x: Some(14.0),
            columns: Some(2),
            export: BlockExportStrategy::PlainBody,
            ..Self::preset_card()
        }
    }

    /// Built-in preset for single-line directive `:::banner 提示`.
    #[must_use]
    pub fn preset_directive() -> Self {
        Self {
            id: "banner-directive".to_owned(),
            name: "单行横幅".to_owned(),
            kind: CustomBlockKind::Directive,
            fence_type: "banner".to_owned(),
            background: Some("violet".to_owned()),
            border_color: Some("violet".to_owned()),
            border_radius: Some(6.0),
            accent_bar_color: Some("violet".to_owned()),
            margin_y: Some(8.0),
            padding_x: Some(14.0),
            padding_y: Some(8.0),
            export: BlockExportStrategy::Blockquote,
            ..Self::preset_card()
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

    /// Allocates a unique case-insensitive rule ID starting from `base`.
    #[must_use]
    pub fn next_unique_id(&self, base: &str) -> String {
        let seed: String = base
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let seed = seed.trim_matches(['-', '_']);
        let seed = if seed.is_empty() { "rule" } else { seed };
        let exists = |cand: &str| {
            self.inline.iter().any(|r| r.id.eq_ignore_ascii_case(cand))
                || self.block.iter().any(|r| r.id.eq_ignore_ascii_case(cand))
        };
        if !exists(seed) {
            return seed.to_owned();
        }
        for idx in 2..=9999_u32 {
            let cand = format!("{seed}-{idx}");
            if !exists(&cand) {
                return cand;
            }
        }
        format!("{seed}-x")
    }

    /// Merges a global rule set with a workspace `.pica-syntax.toml` rule set.
    ///
    /// Workspace rules with the same case-insensitive `id` override the
    /// corresponding global rule in place; new workspace rules are appended
    /// in declaration order.
    #[must_use]
    pub fn merge(global: &Self, workspace: &Self) -> Self {
        Self {
            inline: merge_rules_by_id(&global.inline, &workspace.inline, |r| &r.id),
            block: merge_rules_by_id(&global.block, &workspace.block, |r| &r.id),
        }
    }

    /// Returns a filtered copy containing only rules that have no blocking errors
    /// according to [`check_syntax_rules`].
    #[must_use]
    pub fn active_safe_subset(&self) -> Self {
        let report = check_syntax_rules(self);
        let blocked: HashSet<String> = report
            .errors()
            .map(|c| c.rule_id.to_ascii_lowercase())
            .collect();
        let keep = |enabled: bool, id: &str| {
            enabled && (blocked.is_empty() || !blocked.contains(&id.to_ascii_lowercase()))
        };
        Self {
            inline: self
                .inline
                .iter()
                .filter(|r| keep(r.enabled, &r.id))
                .cloned()
                .collect(),
            block: self
                .block
                .iter()
                .filter(|r| keep(r.enabled, &r.id))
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

fn merge_rules_by_id<T: Clone>(
    global: &[T],
    workspace: &[T],
    id_of: impl Fn(&T) -> &str,
) -> Vec<T> {
    let mut out = global.to_vec();
    for ws in workspace {
        if let Some(slot) = out
            .iter_mut()
            .find(|r| id_of(r).eq_ignore_ascii_case(id_of(ws)))
        {
            *slot = ws.clone();
        } else {
            out.push(ws.clone());
        }
    }
    out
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
        macro_rules! override_opt {
            (clone: $($field:ident),+) => {
                $(if self.$field.is_some() { out.$field.clone_from(&self.$field); })+
            };
            (copy: $($field:ident),+) => {
                $(if self.$field.is_some() { out.$field = self.$field; })+
            };
        }
        override_opt!(clone: background, border_color, accent_bar_color);
        override_opt!(copy:
            border_radius, top_bar, margin_y, padding_x, padding_y,
            collapsible, default_collapsed, max_width, columns
        );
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
