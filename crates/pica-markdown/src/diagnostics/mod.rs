//! Layered diagnostics (docs §8).
//!
//! [`diagnostics`] is a pure function of a syntax tree and its source: it
//! reads the lossless CST, the [`ReferenceIndex`](crate::ReferenceIndex) and
//! the resolved inline trees. Quick-fix verification may run the same block or
//! inline parser on synthetic text, but never implements a second grammar or
//! mutates the document. Because the incremental tree is identical to a fresh
//! parse, so is the result.
//!
//! Every code has its own analyser working on one block or one document
//! fact list, so a per-block cache can be added without touching them.

mod agent_doc_rules;
mod agent_rules;
mod cache;
mod config;
mod duplicates;
mod facts;
mod html;
mod inline;
mod lint;
mod prefix;
mod registry;
mod table;
mod unclosed;
mod walk;

use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, TextEdit, TextSource};
use serde::{Deserialize, Serialize};

use crate::tree::SyntaxTree;

pub(crate) use cache::DiagnosticCache;
pub use cache::DiagnosticCacheStats;
pub use config::{
    LINT_CONFIG_VERSION, LintConfig, LintConfigError, LintLevel, LintOptions, LintRules,
    MAX_CONSECUTIVE_BLANK_LINES, MIN_CONSECUTIVE_BLANK_LINES,
};
pub use lint::{LintFixError, preferred_diagnostic_edits, preferred_lint_edits};
pub use registry::{
    DeclarativeDiagnosticRule, DeclarativeRuleSpec, DiagnosticRule, DiagnosticRuleDescriptor,
    DiagnosticRuleRegistry, DiagnosticTier, DynTextSource, MAX_DECLARATIVE_RULE_PATTERN_BYTES,
    RuleContext, RuleRegistrationError,
};

/// The stable identifier of a diagnostic rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum DiagnosticCode {
    /// An unclosed fenced code block.
    #[serde(rename = "VMD001")]
    Vmd001,
    /// An unclosed math block.
    #[serde(rename = "VMD002")]
    Vmd002,
    /// A suspicious unmatched inline-code delimiter.
    #[serde(rename = "VMD003")]
    Vmd003,
    /// A suspicious unmatched inline-math delimiter.
    #[serde(rename = "VMD004")]
    Vmd004,
    /// An unclosed frontmatter block.
    #[serde(rename = "VMD005")]
    Vmd005,
    /// An emphasis delimiter run next to CJK text that CommonMark's flanking
    /// rules leave literal, so the emphasis the author wrote is not rendered.
    #[serde(rename = "VMD006")]
    Vmd006,
    /// A nested code fence of the same or greater length truncates or collides
    /// with its outer fence instead of escalating the outer delimiter.
    #[serde(rename = "VMD007")]
    Vmd007,
    /// An unclosed, unmatched, or misnested fold marker (`<!-- fold -->` or `:::fold`).
    #[serde(rename = "VMD008")]
    Vmd008,
    /// Inline math with boundary whitespace (`$ x $`) or fullwidth punctuation misuse.
    #[serde(rename = "VMD009")]
    Vmd009,
    /// A reference link whose label has no definition.
    #[serde(rename = "VMD101")]
    Vmd101,
    /// An undefined footnote reference or an unused footnote definition.
    #[serde(rename = "VMD102")]
    Vmd102,
    /// A duplicate link or footnote definition.
    #[serde(rename = "VMD103")]
    Vmd103,
    /// A table row whose cell count differs from the header's.
    #[serde(rename = "VMD104")]
    Vmd104,
    /// A skipped heading level (e.g. `H1` -> `H3`) or duplicate heading anchor slug.
    #[serde(rename = "VMD105")]
    Vmd105,
    /// A non-portable host absolute filesystem path in a link or image destination.
    #[serde(rename = "VMD106")]
    Vmd106,
    /// Invalid LaTeX in an inline or block math body.
    #[serde(rename = "VMD201")]
    Vmd201,
    /// Invalid Mermaid source in a fenced code block.
    #[serde(rename = "VMD202")]
    Vmd202,
    /// A local relative link or image target that does not exist.
    #[serde(rename = "VMD203")]
    Vmd203,
    /// Raw HTML that the safety policy does not allow.
    #[serde(rename = "VMD204")]
    Vmd204,
    /// Trailing whitespace that is not a CommonMark hard break.
    #[serde(rename = "VML001")]
    Vml001,
    /// A bullet marker that differs from its adjacent visual list.
    #[serde(rename = "VML002")]
    Vml002,
    /// More consecutive blank lines than the configured maximum.
    #[serde(rename = "VML003")]
    Vml003,
    /// A diagnostic contributed by a dynamically registered language or syntax plugin.
    #[serde(rename = "PLUGIN")]
    Plugin,
}

impl DiagnosticCode {
    /// The code as written, for example `"VMD001"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vmd001 => "VMD001",
            Self::Vmd002 => "VMD002",
            Self::Vmd003 => "VMD003",
            Self::Vmd004 => "VMD004",
            Self::Vmd005 => "VMD005",
            Self::Vmd006 => "VMD006",
            Self::Vmd007 => "VMD007",
            Self::Vmd008 => "VMD008",
            Self::Vmd009 => "VMD009",
            Self::Vmd101 => "VMD101",
            Self::Vmd102 => "VMD102",
            Self::Vmd103 => "VMD103",
            Self::Vmd104 => "VMD104",
            Self::Vmd105 => "VMD105",
            Self::Vmd106 => "VMD106",
            Self::Vmd201 => "VMD201",
            Self::Vmd202 => "VMD202",
            Self::Vmd203 => "VMD203",
            Self::Vmd204 => "VMD204",
            Self::Vml001 => "VML001",
            Self::Vml002 => "VML002",
            Self::Vml003 => "VML003",
            Self::Plugin => "PLUGIN",
        }
    }

    /// Whether this is a configurable style lint rather than a structural or
    /// semantic Markdown diagnostic.
    #[must_use]
    pub const fn is_lint(self) -> bool {
        matches!(self, Self::Vml001 | Self::Vml002 | Self::Vml003)
    }

    /// Whether this rule belongs to the asynchronous slow tier (sub-language
    /// parsing or local filesystem probing).
    #[must_use]
    pub const fn is_slow(self) -> bool {
        matches!(self, Self::Vmd201 | Self::Vmd202 | Self::Vmd203)
    }
}

/// How serious a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    /// The document is malformed.
    Error,
    /// The document is valid but probably not what was meant.
    Warning,
    /// A hint.
    Info,
}

/// The kind of a suggested fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeActionKind {
    /// Insert a closing fence before the first blank line of the body.
    CloseFenceAtBreak,
    /// Insert a closing fence at the end of the block.
    CloseFenceAtEnd,
    /// Turn the opening fence back into text: delete its line when the fence
    /// stands alone, or escape the fence run when a container marker shares
    /// the line, so the marker survives.
    DisableOpeningFence,
    /// Append the missing empty cells to a table row.
    PadTableRow,
    /// Delete one non-hard-break trailing whitespace token.
    RemoveTrailingWhitespace,
    /// Replace one bullet marker with the adjacent list's first marker.
    NormalizeListMarker,
    /// Delete whole blank lines beyond the configured maximum.
    CollapseBlankLines,
    /// Escape one unmatched inline-code or inline-math delimiter.
    EscapeInlineDelimiter,
    /// Insert a space next to an emphasis delimiter run that CommonMark's
    /// flanking rules leave literal.
    PadEmphasisDelimiter,
    /// Escalate outer code-fence delimiters to wrap nested fences cleanly.
    EscalateCodeFence,
    /// Insert the missing closing fold marker (`:::` or `<!-- /fold -->`).
    CloseFoldMarker,
    /// Trim boundary whitespace and replace fullwidth punctuation inside `$...$`.
    NormalizeInlineMath,
    /// Adjust a skipped heading marker to the expected next depth.
    NormalizeHeadingLevel,
    /// Replace a non-portable host absolute path with a relative path.
    RewriteRelativePath,
    /// Apply a QuickFix contributed by a registered plugin diagnostic rule.
    PluginFix,
}

impl CodeActionKind {
    /// The `snake_case` name of the kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CloseFenceAtBreak => "close_fence_at_break",
            Self::CloseFenceAtEnd => "close_fence_at_end",
            Self::DisableOpeningFence => "disable_opening_fence",
            Self::PadTableRow => "pad_table_row",
            Self::RemoveTrailingWhitespace => "remove_trailing_whitespace",
            Self::NormalizeListMarker => "normalize_list_marker",
            Self::CollapseBlankLines => "collapse_blank_lines",
            Self::EscapeInlineDelimiter => "escape_inline_delimiter",
            Self::PadEmphasisDelimiter => "pad_emphasis_delimiter",
            Self::EscalateCodeFence => "escalate_code_fence",
            Self::CloseFoldMarker => "close_fold_marker",
            Self::NormalizeInlineMath => "normalize_inline_math",
            Self::NormalizeHeadingLevel => "normalize_heading_level",
            Self::RewriteRelativePath => "rewrite_relative_path",
            Self::PluginFix => "plugin_fix",
        }
    }
}

/// A suggested fix: a set of edits and how to describe them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeAction {
    /// What the fix does; a UI localises by this.
    pub kind: CodeActionKind,
    /// A short English title, for UIs that do not localise.
    pub fallback_title: String,
    /// `true` for the fix a UI should offer first.
    pub is_preferred: bool,
    /// The edits, sorted and non-overlapping, in the coordinates of the
    /// text the diagnostic was computed from, on character boundaries.
    pub edits: Vec<TextEdit>,
}

/// One finding about a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// The rule that produced the finding.
    pub code: DiagnosticCode,
    /// Optional stable plugin rule identifier when [`Self::code`] is [`DiagnosticCode::Plugin`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// How serious it is.
    pub severity: DiagnosticSeverity,
    /// The text the finding is about.
    pub span: Range<BufferOffset>,
    /// The top-level block that contains `span`.
    pub owning_block: Range<BufferOffset>,
    /// The variable parts of the message, so a UI can localise it.
    pub args: Vec<(String, String)>,
    /// A short English message, for UIs that do not localise.
    pub fallback_message: String,
    /// Suggested fixes, best first.
    pub fixes: Vec<CodeAction>,
}

impl Diagnostic {
    /// A diagnostic without fixes; the severity follows from the code.
    ///
    /// Host adapters use this for embedded-language and resource diagnostics;
    /// `span` and `owning_block` must come from the same CST/source snapshot.
    #[must_use]
    pub fn new(
        code: DiagnosticCode,
        span: Range<BufferOffset>,
        owning_block: Range<BufferOffset>,
        args: Vec<(String, String)>,
        fallback_message: impl Into<String>,
    ) -> Self {
        let severity = match code {
            DiagnosticCode::Vmd001
            | DiagnosticCode::Vmd002
            | DiagnosticCode::Vmd005
            | DiagnosticCode::Vmd007
            | DiagnosticCode::Vmd008
            | DiagnosticCode::Vmd201
            | DiagnosticCode::Vmd202 => DiagnosticSeverity::Error,
            _ => DiagnosticSeverity::Warning,
        };
        Self {
            code,
            rule_id: None,
            severity,
            span,
            owning_block,
            args,
            fallback_message: fallback_message.into(),
            fixes: Vec::new(),
        }
    }

    /// Returns the effective rule identifier (`rule_id` for plugin rules, or `code.as_str()`).
    #[must_use]
    pub fn rule_code(&self) -> &str {
        self.rule_id
            .as_deref()
            .unwrap_or_else(|| self.code.as_str())
    }

    /// Attaches an explicit plugin rule identifier to this diagnostic.
    #[must_use]
    pub fn with_rule_id(mut self, rule_id: impl Into<String>) -> Self {
        self.rule_id = Some(rule_id.into());
        self
    }

    /// Overrides this diagnostic's severity.
    #[must_use]
    pub const fn with_severity(mut self, severity: DiagnosticSeverity) -> Self {
        self.severity = severity;
        self
    }
}

/// The diagnostics of a document, sorted by `(span.start, span.end, code)`.
/// Backed by `Arc<[Diagnostic]>` so cached diagnostic lookups are `O(1)` zero-copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticSet {
    items: Arc<[Diagnostic]>,
}

impl Default for DiagnosticSet {
    fn default() -> Self {
        Self {
            items: Arc::from([]),
        }
    }
}

impl Serialize for DiagnosticSet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.items.serialize(serializer)
    }
}

impl DiagnosticSet {
    /// The diagnostics in order.
    #[must_use]
    pub fn as_slice(&self) -> &[Diagnostic] {
        &self.items
    }

    /// Iterates over the diagnostics in order.
    pub fn iter(&self) -> std::slice::Iter<'_, Diagnostic> {
        self.items.iter()
    }

    /// The number of diagnostics.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when there are no diagnostics.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The diagnostics whose span intersects or touches `range`.
    pub fn in_range<'a>(
        &'a self,
        range: &'a Range<BufferOffset>,
    ) -> impl Iterator<Item = &'a Diagnostic> + 'a {
        let reachable = self
            .items
            .partition_point(|diagnostic| diagnostic.span.start <= range.end);
        self.items
            .iter()
            .take(reachable)
            .filter(|diagnostic| diagnostic.span.end >= range.start)
    }
}

impl IntoIterator for DiagnosticSet {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        let mut items = Vec::with_capacity(self.items.len());
        items.extend(self.items.iter().cloned());
        items.into_iter()
    }
}

impl<'a> IntoIterator for &'a DiagnosticSet {
    type Item = &'a Diagnostic;
    type IntoIter = std::slice::Iter<'a, Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl FromIterator<Diagnostic> for DiagnosticSet {
    fn from_iter<T: IntoIterator<Item = Diagnostic>>(iter: T) -> Self {
        let mut items: Vec<_> = iter.into_iter().collect();
        items.sort_by(|a, b| {
            (a.span.start, a.span.end, a.code).cmp(&(b.span.start, b.span.end, b.code))
        });
        Self {
            items: Arc::from(items),
        }
    }
}

/// Computes the diagnostics of the document `tree` was parsed from.
///
/// `source` must be that exact text. The result depends on nothing else, so
/// an incrementally reparsed tree gives the same set as a fresh parse.
#[must_use]
pub fn diagnostics(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> DiagnosticSet {
    structural_diagnostics(tree, source, &|| false).unwrap_or_default()
}

fn structural_diagnostics(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    cancelled: &dyn Fn() -> bool,
) -> Option<DiagnosticSet> {
    if cancelled() {
        return None;
    }
    if let Some(items) = tree.diagnostic_cache().document(tree.green()) {
        return Some(DiagnosticSet { items });
    }
    let mut items = walk::analyse_document(tree, source, cancelled)?;
    items.sort_by(|a, b| {
        (a.span.start, a.span.end, a.code).cmp(&(b.span.start, b.span.end, b.code))
    });
    let items: Arc<[Diagnostic]> = Arc::from(items);
    tree.diagnostic_cache()
        .insert_document(tree.green(), Arc::clone(&items));
    Some(DiagnosticSet { items })
}

/// Computes structural/semantic diagnostics and the enabled workspace lints.
/// `config` must have passed [`LintConfig::validate`]; workspace sessions do so
/// when they load `.pica-lint.toml`.
#[must_use]
pub fn diagnostics_with_lints(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    config: &LintConfig,
) -> DiagnosticSet {
    diagnostics_with_lints_cancellable(tree, source, config, || false).unwrap_or_default()
}

/// Computes a complete diagnostic set or returns `None` when cancelled.
#[must_use]
pub fn diagnostics_with_lints_cancellable(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    config: &LintConfig,
    cancelled: impl Fn() -> bool,
) -> Option<DiagnosticSet> {
    if cancelled() {
        return None;
    }
    if config.rules.all_off() {
        return structural_diagnostics(tree, source, &cancelled);
    }
    if let Some(items) = tree
        .diagnostic_cache()
        .linted_document(tree.green(), config)
    {
        return Some(DiagnosticSet { items });
    }
    let structural = structural_diagnostics(tree, source, &cancelled)?;
    let lints = lint::analyse(tree, source, config, &cancelled);
    if cancelled() {
        return None;
    }
    if lints.is_empty() {
        tree.diagnostic_cache().insert_linted_document(
            tree.green(),
            config,
            Arc::clone(&structural.items),
        );
        return Some(structural);
    }
    let mut items = Vec::with_capacity(structural.items.len() + lints.len());
    items.extend(structural.items.iter().cloned());
    items.extend(lints);
    items.sort_by(|a, b| {
        (a.span.start, a.span.end, a.code, a.rule_id.as_deref()).cmp(&(
            b.span.start,
            b.span.end,
            b.code,
            b.rule_id.as_deref(),
        ))
    });
    if cancelled() {
        return None;
    }
    let items: Arc<[Diagnostic]> = Arc::from(items);
    tree.diagnostic_cache()
        .insert_linted_document(tree.green(), config, Arc::clone(&items));
    Some(DiagnosticSet { items })
}

/// Computes structural, lint, and plugin-registered diagnostics.
#[must_use]
pub fn diagnostics_with_registry(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    config: &LintConfig,
    registry: &DiagnosticRuleRegistry,
) -> DiagnosticSet {
    diagnostics_with_registry_cancellable(tree, source, config, registry, None, || false)
        .unwrap_or_default()
}

/// Computes structural, lint, and plugin-registered diagnostics with cooperative cancellation.
#[must_use]
pub fn diagnostics_with_registry_cancellable(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    config: &LintConfig,
    registry: &DiagnosticRuleRegistry,
    plugin_tier: Option<DiagnosticTier>,
    cancelled: impl Fn() -> bool,
) -> Option<DiagnosticSet> {
    let base = diagnostics_with_lints_cancellable(tree, source, config, &cancelled)?;
    let extra = registry.run(tree, source, plugin_tier, &cancelled)?;
    if cancelled() {
        return None;
    }
    if extra.is_empty() {
        return Some(base);
    }
    let mut items = Vec::with_capacity(base.items.len() + extra.len());
    items.extend(base.items.iter().cloned());
    items.extend(extra);
    items.sort_by(|a, b| {
        (a.span.start, a.span.end, a.code, a.rule_id.as_deref()).cmp(&(
            b.span.start,
            b.span.end,
            b.code,
            b.rule_id.as_deref(),
        ))
    });
    (!cancelled()).then_some(DiagnosticSet {
        items: Arc::from(items),
    })
}
