//! Canonical Syntax Studio data types, TOML serialization/validation helpers,
//! declarative [`NumericSpec`] bounds, and inspector form models.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use pica_markdown::{CustomSyntaxRuleSet, WORKSPACE_SYNTAX_FILE, check_syntax_rules};
use pica_settings::{
    AccentPalette, BLOCK_BORDER_BOTTOM_MAX, BLOCK_BORDER_LEFT_MAX, BLOCK_FONT_SCALE_MAX,
    BLOCK_FONT_SCALE_MIN, BLOCK_LINE_HEIGHT_MAX, BLOCK_LINE_HEIGHT_MIN, BLOCK_MARGIN_MAX,
    BLOCK_PADDING_X_MAX, BLOCK_PADDING_Y_MAX, BLOCK_RADIUS_MAX, CUSTOM_BLOCK_MARGIN_Y_MAX,
    CUSTOM_BLOCK_MAX_WIDTH_MAX, CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_PADDING_X_MAX,
    CUSTOM_BLOCK_PADDING_Y_MAX, CUSTOM_BLOCK_RADIUS_MAX, CUSTOM_INLINE_FONT_SCALE_MAX,
    CUSTOM_INLINE_FONT_SCALE_MIN, CUSTOM_INLINE_RADIUS_MAX, CustomSyntaxSettings,
    INLINE_FONT_SCALE_MAX, INLINE_FONT_SCALE_MIN, INLINE_RADIUS_MAX, Settings,
    SettingsSectionModel as _, StyleSnippet, SyntaxStylesSettings,
};
use rune::TextEdit;
use rune_kit::NumberFieldState;

use crate::setting_item::NumericSpec;
use crate::style_customizer::SyntaxStyleTarget;

/// Active persistence target edited by Syntax Studio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum StudioScope {
    /// Global user configuration (`settings.toml`: `[styles]` & `[custom_syntax]`).
    #[default]
    Global,
    /// Workspace-local rules (`<workspace>/.pica-syntax.toml`).
    Workspace,
}

/// Active inspector representation over the single canonical draft.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum StudioViewMode {
    /// Structured Setting Item controls.
    #[default]
    Visual,
    /// Raw TOML configuration editor backed by the exact Serde schema.
    File,
}

/// Active tab when the Studio narrows below [`super::WIDE_STUDIO_MIN_WIDTH`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum StudioNarrowTab {
    /// Spacious document preview stage.
    #[default]
    Preview,
    /// Grouped built-in + custom syntax library.
    Library,
    /// Current item Visual/File inspector.
    Inspector,
}

/// Live preview canvas source inside Syntax Studio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum StudioPreviewSource {
    /// Built-in 15-module + custom syntax interactive showcase.
    #[default]
    Showcase,
    /// User's currently open workspace Markdown note (when available).
    ActiveNote,
}

/// Initial focus/scope target when opening Syntax Studio from Settings or commands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StudioLaunchTarget {
    /// Preserve last selection and default scope.
    #[default]
    Default,
    /// Focus built-in syntax styles in Global scope.
    BuiltinStyles,
    /// Open a focused style inspector alongside the actual note.
    DocumentStyle(SyntaxStyleTarget),
    /// Focus custom syntax rules in the given scope.
    CustomRules(StudioScope),
}

/// Preset kinds offered by the Syntax Library `+` action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CustomBlockPreset {
    Fold,
    Card,
    Columns,
}

impl CustomBlockPreset {
    #[must_use]
    pub(crate) fn build_rule(self) -> (&'static str, pica_markdown::CustomBlockRule) {
        match self {
            Self::Fold => (
                "fold-block",
                pica_markdown::CustomBlockRule {
                    name: "折叠详情".to_owned(),
                    kind: pica_markdown::CustomBlockKind::Fenced,
                    fence_type: "fold".to_owned(),
                    background: Some("amber".to_owned()),
                    border_color: Some("amber".to_owned()),
                    accent_bar_color: Some("amber".to_owned()),
                    collapsible: Some(true),
                    default_collapsed: Some(true),
                    export: pica_settings::BlockExportStrategySetting::HtmlDetails,
                    ..pica_markdown::CustomBlockRule::default()
                },
            ),
            Self::Columns => (
                "columns-block",
                pica_markdown::CustomBlockRule {
                    name: "多栏排版".to_owned(),
                    kind: pica_markdown::CustomBlockKind::Fenced,
                    fence_type: "columns".to_owned(),
                    background: Some("cyan".to_owned()),
                    border_color: Some("cyan".to_owned()),
                    accent_bar_color: Some("cyan".to_owned()),
                    top_bar: Some(true),
                    columns: Some(2),
                    export: pica_settings::BlockExportStrategySetting::PlainBody,
                    ..pica_markdown::CustomBlockRule::default()
                },
            ),
            Self::Card => ("card-block", pica_markdown::CustomBlockRule::default()),
        }
    }
}

/// Provenance of one custom rule in the merged Syntax Library list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuleProvenance {
    /// Defined only in global `settings.toml`.
    Global,
    /// Defined only in workspace `.pica-syntax.toml`.
    Workspace,
    /// Defined in global `settings.toml` and overridden by workspace `.pica-syntax.toml`.
    WorkspaceOverride,
}

/// One merged custom syntax rule entry displayed in the Syntax Library.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LibraryRuleEntry {
    pub is_inline: bool,
    pub id: String,
    pub name: String,
    pub summary: String,
    pub enabled: bool,
    pub provenance: RuleProvenance,
    pub has_error: bool,
}

/// Currently inspected syntax target across built-in styles and custom rules.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StudioSelection {
    Builtin(SyntaxStyleTarget),
    CustomInline { id: String, fallback_idx: usize },
    CustomBlock { id: String, fallback_idx: usize },
}

impl Default for StudioSelection {
    fn default() -> Self {
        Self::Builtin(SyntaxStyleTarget::Strong)
    }
}

/// Pending action paused by the unsaved-changes guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingStudioGuard {
    SwitchScope(StudioScope),
    CloseStudio,
}

/// Structured TOML / schema / conflict error surfaced in File mode without
/// overwriting or discarding the user's raw input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StudioFileError {
    pub message: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl StudioFileError {
    #[must_use]
    pub(crate) fn display_line(&self) -> String {
        match (self.line, self.column) {
            (Some(line), Some(col)) => format!("L{line}:{col} — {}", self.message),
            (Some(line), None) => format!("L{line} — {}", self.message),
            _ => self.message.clone(),
        }
    }
}

/// Canonical Global File TOML view of `settings.toml`'s syntax/style slice.
///
/// Reuses `pica_settings` structs directly (`deny_unknown_fields`, zero second
/// schema). Saving Global scope patches ONLY these fields onto the committed
/// [`Settings`], preserving every unrelated field in `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GlobalSyntaxFileDoc {
    pub accent: Option<AccentPalette>,
    pub styles: SyntaxStylesSettings,
    pub custom_syntax: CustomSyntaxSettings,
}

impl GlobalSyntaxFileDoc {
    #[must_use]
    pub(crate) fn from_settings(settings: &Settings) -> Self {
        Self {
            accent: Some(settings.appearance.accent),
            styles: settings.styles.clone(),
            custom_syntax: settings.custom_syntax.clone(),
        }
    }

    pub(crate) fn to_toml(&self) -> Result<String, String> {
        let mut sections: Vec<String> = Vec::new();
        if let Some(accent) = self.accent {
            sections.push(format!("[appearance]\naccent = \"{}\"", accent.slug()));
        }
        if !self.styles.is_empty() {
            let snippet = StyleSnippet {
                accent: None,
                styles: self.styles.clone(),
            };
            let styles_toml = snippet.to_toml().map_err(|e| e.to_string())?;
            let trimmed = styles_toml.trim();
            if !trimmed.is_empty() {
                sections.push(trimmed.to_owned());
            }
        }
        if !self.custom_syntax.is_empty() {
            let raw_rules = self.custom_syntax.to_toml().map_err(|e| e.to_string())?;
            let mut scoped = String::with_capacity(raw_rules.len() + 64);
            for line in raw_rules.lines() {
                if line == "[[inline]]" {
                    scoped.push_str("[[custom_syntax.inline]]\n");
                } else if line == "[[block]]" {
                    scoped.push_str("[[custom_syntax.block]]\n");
                } else {
                    scoped.push_str(line);
                    scoped.push('\n');
                }
            }
            let trimmed = scoped.trim();
            if !trimmed.is_empty() {
                sections.push(trimmed.to_owned());
            }
        }
        if sections.is_empty() {
            Ok(String::new())
        } else {
            Ok(format!("{}\n", sections.join("\n\n")))
        }
    }

    /// Parses and validates Global File TOML strictly via `pica_settings::Settings::from_toml`
    /// and `pica_markdown::check_syntax_rules` (zero second parser, zero regex preprocessing).
    pub(crate) fn from_toml(raw: &str) -> Result<Self, StudioFileError> {
        let parsed = Settings::from_toml(raw).map_err(|err| plain_file_error(err.to_string()))?;
        check_rules_blocking(&parsed.custom_syntax)?;
        Ok(Self {
            accent: Some(parsed.appearance.accent),
            styles: parsed.styles,
            custom_syntax: parsed.custom_syntax,
        })
    }

    /// Patches ONLY syntax/style fields (and optional accent) onto `base`,
    /// preserving all unrelated `settings.toml` sections intact.
    #[must_use]
    pub(crate) fn apply_onto(&self, base: &Settings) -> Settings {
        let mut next = base.clone();
        if let Some(accent) = self.accent {
            next.appearance.accent = accent;
        }
        next.styles = self.styles.clone();
        next.custom_syntax = self.custom_syntax.clone();
        next
    }
}

pub(super) fn plain_file_error(message: String) -> StudioFileError {
    StudioFileError {
        message,
        line: None,
        column: None,
    }
}

pub(super) fn check_rules_blocking(rules: &CustomSyntaxRuleSet) -> Result<(), StudioFileError> {
    let report = check_syntax_rules(rules);
    if let Some(first) = report.errors().next() {
        return Err(plain_file_error(format!(
            "[{}] {}",
            first.rule_id, first.reason
        )));
    }
    Ok(())
}

/// Parses and validates a workspace `.pica-syntax.toml` strictly via Serde +
/// `pica_settings` schema validation + `pica_markdown` conflict/safety checker.
pub(crate) fn parse_workspace_toml(raw: &str) -> Result<CustomSyntaxRuleSet, StudioFileError> {
    let parsed =
        CustomSyntaxRuleSet::from_toml(raw).map_err(|err| plain_file_error(err.to_string()))?;
    parsed
        .validate()
        .map_err(|e| plain_file_error(e.to_string()))?;
    check_rules_blocking(&parsed)?;
    Ok(parsed)
}

/// Atomically persists workspace `.pica-syntax.toml` after validating through
/// the canonical schema & conflict checker.
pub(crate) fn save_workspace_rules_atomic(
    workspace_root: &Path,
    rules: &CustomSyntaxRuleSet,
) -> Result<(), String> {
    rules.validate().map_err(|e| e.to_string())?;
    check_rules_blocking(rules).map_err(|e| e.message)?;
    let encoded = rules.to_toml().map_err(|e| e.to_string())?;
    let dest = workspace_root.join(WORKSPACE_SYNTAX_FILE);
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_file_name(format!(".pica-syntax.{}.{seq}.tmp", std::process::id()));
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    use std::io::Write as _;
    if let Err(err) = file
        .write_all(encoded.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    drop(file);
    if let Err(err) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

/// Canonical `NumericSpec` definitions sourced directly from `pica-settings` /
/// `pica-markdown` constants (zero duplicated magic bounds).
pub(crate) const SPEC_INLINE_SCALE: NumericSpec = NumericSpec::decimal(
    INLINE_FONT_SCALE_MIN as f64,
    INLINE_FONT_SCALE_MAX as f64,
    0.05,
    2,
)
.unit("×")
.width(124.0);

pub(crate) const SPEC_INLINE_RADIUS: NumericSpec =
    NumericSpec::decimal(0.0, INLINE_RADIUS_MAX as f64, 1.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_BLOCK_SCALE: NumericSpec = NumericSpec::decimal(
    BLOCK_FONT_SCALE_MIN as f64,
    BLOCK_FONT_SCALE_MAX as f64,
    0.08,
    2,
)
.unit("×")
.width(124.0);

pub(crate) const SPEC_BLOCK_LH: NumericSpec = NumericSpec::decimal(
    BLOCK_LINE_HEIGHT_MIN as f64,
    BLOCK_LINE_HEIGHT_MAX as f64,
    0.05,
    2,
)
.unit("×")
.width(124.0);

pub(crate) const SPEC_BLOCK_MARGIN: NumericSpec =
    NumericSpec::decimal(0.0, BLOCK_MARGIN_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_BLOCK_PADDING_X: NumericSpec =
    NumericSpec::decimal(0.0, BLOCK_PADDING_X_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_BLOCK_PADDING_Y: NumericSpec =
    NumericSpec::decimal(0.0, BLOCK_PADDING_Y_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_BLOCK_BORDER_LEFT: NumericSpec =
    NumericSpec::decimal(0.0, BLOCK_BORDER_LEFT_MAX as f64, 1.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_BLOCK_BORDER_BOTTOM: NumericSpec =
    NumericSpec::decimal(0.0, BLOCK_BORDER_BOTTOM_MAX as f64, 1.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_BLOCK_RADIUS: NumericSpec =
    NumericSpec::decimal(0.0, BLOCK_RADIUS_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_CUSTOM_INLINE_SCALE: NumericSpec = NumericSpec::decimal(
    CUSTOM_INLINE_FONT_SCALE_MIN as f64,
    CUSTOM_INLINE_FONT_SCALE_MAX as f64,
    0.04,
    2,
)
.unit("×")
.width(124.0);

pub(crate) const SPEC_CUSTOM_INLINE_RADIUS: NumericSpec =
    NumericSpec::decimal(0.0, CUSTOM_INLINE_RADIUS_MAX as f64, 1.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_CUSTOM_BLOCK_RADIUS: NumericSpec =
    NumericSpec::decimal(0.0, CUSTOM_BLOCK_RADIUS_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_CUSTOM_BLOCK_MARGIN_Y: NumericSpec =
    NumericSpec::decimal(0.0, CUSTOM_BLOCK_MARGIN_Y_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_CUSTOM_BLOCK_PADDING_X: NumericSpec =
    NumericSpec::decimal(0.0, CUSTOM_BLOCK_PADDING_X_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_CUSTOM_BLOCK_PADDING_Y: NumericSpec =
    NumericSpec::decimal(0.0, CUSTOM_BLOCK_PADDING_Y_MAX as f64, 2.0, 1)
        .unit("px")
        .width(124.0);

pub(crate) const SPEC_CUSTOM_BLOCK_MAX_WIDTH: NumericSpec = NumericSpec::decimal(
    CUSTOM_BLOCK_MAX_WIDTH_MIN as f64,
    CUSTOM_BLOCK_MAX_WIDTH_MAX as f64,
    40.0,
    0,
)
.unit("px")
.width(132.0)
.allow_empty(true);

pub(crate) const SPEC_CUSTOM_BLOCK_COLUMNS: NumericSpec =
    NumericSpec::integer(1.0, 4.0, 1.0).width(124.0);

/// Typed widget models backing the Visual Inspector controls (`setting_item::*`).
pub(crate) struct StudioInspectorForm {
    pub hex_fg: TextEdit,
    pub hex_bg: TextEdit,
    pub hex_accent: TextEdit,
    pub hex_border: TextEdit,
    pub hex_error: Option<String>,
    pub font_scale: NumberFieldState,
    pub line_height: NumberFieldState,
    pub margin_top: NumberFieldState,
    pub margin_bottom: NumberFieldState,
    pub padding_x: NumberFieldState,
    pub padding_y: NumberFieldState,
    pub border_left: NumberFieldState,
    pub border_bottom: NumberFieldState,
    pub radius: NumberFieldState,
    pub rule_id: TextEdit,
    pub rule_name: TextEdit,
    pub inline_start: TextEdit,
    pub inline_end: TextEdit,
    pub inline_pattern: TextEdit,
    pub inline_icon: TextEdit,
    pub block_fence_type: TextEdit,
    pub block_max_width: NumberFieldState,
    pub block_columns: NumberFieldState,
}

impl Default for StudioInspectorForm {
    fn default() -> Self {
        Self {
            hex_fg: TextEdit::default(),
            hex_bg: TextEdit::default(),
            hex_accent: TextEdit::default(),
            hex_border: TextEdit::default(),
            hex_error: None,
            font_scale: NumberFieldState::empty(),
            line_height: NumberFieldState::empty(),
            margin_top: NumberFieldState::empty(),
            margin_bottom: NumberFieldState::empty(),
            padding_x: NumberFieldState::empty(),
            padding_y: NumberFieldState::empty(),
            border_left: NumberFieldState::empty(),
            border_bottom: NumberFieldState::empty(),
            radius: NumberFieldState::empty(),
            rule_id: TextEdit::default(),
            rule_name: TextEdit::default(),
            inline_start: TextEdit::default(),
            inline_end: TextEdit::default(),
            inline_pattern: TextEdit::default(),
            inline_icon: TextEdit::default(),
            block_fence_type: TextEdit::default(),
            block_max_width: NumberFieldState::empty(),
            block_columns: NumberFieldState::empty(),
        }
    }
}

pub(super) fn sync_num(state: &mut NumberFieldState, spec: NumericSpec, value: Option<f64>) {
    match value {
        Some(v) => state.set_value_formatted(Some(v), spec.format_bound(v)),
        None => state.set_value_formatted(None, String::new()),
    }
}

pub(super) fn builtin_block_defaults(
    target: SyntaxStyleTarget,
) -> (f64, f64, f64, f64, f64, f64, f64, f64, f64) {
    // (font_scale, line_height, margin_top, margin_bottom, padding_x, padding_y, border_left, border_bottom, radius)
    match target {
        SyntaxStyleTarget::H1 => (1.85, 1.30, 24.0, 10.0, 0.0, 0.0, 0.0, 1.0, 0.0),
        SyntaxStyleTarget::H2 => (1.45, 1.35, 20.0, 8.0, 0.0, 0.0, 0.0, 1.0, 0.0),
        SyntaxStyleTarget::H3 => (1.22, 1.40, 16.0, 6.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        SyntaxStyleTarget::Quote => (1.0, 1.55, 8.0, 8.0, 14.0, 8.0, 3.0, 0.0, 4.0),
        SyntaxStyleTarget::Callout => (1.0, 1.55, 10.0, 10.0, 14.0, 10.0, 3.0, 0.0, 6.0),
        SyntaxStyleTarget::CodeBlock => (0.90, 1.50, 10.0, 10.0, 14.0, 10.0, 0.0, 0.0, 6.0),
        SyntaxStyleTarget::Table => (0.94, 1.45, 10.0, 10.0, 10.0, 6.0, 0.0, 0.0, 6.0),
        SyntaxStyleTarget::MathBlock => (1.0, 1.50, 10.0, 10.0, 12.0, 10.0, 0.0, 0.0, 6.0),
        _ => (1.0, 1.60, 0.0, 8.0, 0.0, 0.0, 0.0, 0.0, 0.0),
    }
}
