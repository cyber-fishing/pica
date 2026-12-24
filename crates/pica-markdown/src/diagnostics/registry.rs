//! Plugin diagnostic rule registration contract.
//!
//! Language and syntax plugins register diagnostic rules, default severities,
//! execution tiers (`Fast` vs `Slow`), and structured QuickFix generators
//! through [`DiagnosticRuleRegistry`] instead of hard-coding every new rule
//! directly into `diagnostics/mod.rs`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, TextEdit, TextSource};
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, DiagnosticSeverity};
use crate::cst::child_of_kind;
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Maximum regex pattern length accepted by a declarative plugin rule.
pub const MAX_DECLARATIVE_RULE_PATTERN_BYTES: usize = 512;

/// Execution latency tier of a diagnostic rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticTier {
    /// Microsecond CST/structural/lightweight lint rule safe on the hot editing path.
    #[default]
    Fast,
    /// Heavier sub-language parsing or external/disk check scheduled asynchronously.
    Slow,
}

/// Static metadata describing one registered diagnostic rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticRuleDescriptor {
    /// Stable rule identifier (e.g. `"VMD007"` or `"plugin.docs.todo_marker"`).
    pub id: String,
    /// Owning plugin identifier (e.g. `"markdown_checks"` or `"org.example.lint"`).
    pub plugin_id: String,
    /// Default severity when no workspace override is active.
    pub default_severity: DiagnosticSeverity,
    /// Fast (hot-path) vs Slow (async debounced) scheduling tier.
    pub tier: DiagnosticTier,
    /// Concise human-readable description of the rule.
    pub description: String,
    /// Whether this rule can emit structured QuickFix edits.
    pub supports_autofix: bool,
}

/// Object-safe view over any [`TextSource`] passed to dynamically registered rules.
pub trait DynTextSource {
    /// Total UTF-8 byte length of the source document.
    fn len(&self) -> usize;

    /// Returns `true` when the document is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Slices a valid UTF-8 byte range of the source document.
    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str>;

    /// Resolves an `InlineContent` node against `tree` without copying the full document.
    fn resolve_inline(&self, tree: &SyntaxTree, content: &RedNode) -> RedNode;
}

struct SourceAdapter<'a, S: TextSource + ?Sized>(&'a S);

impl<S: TextSource + ?Sized> DynTextSource for SourceAdapter<'_, S> {
    fn len(&self) -> usize {
        TextSource::len(self.0)
    }

    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str> {
        TextSource::slice(self.0, range)
    }

    fn resolve_inline(&self, tree: &SyntaxTree, content: &RedNode) -> RedNode {
        tree.inline(self.0, content)
    }
}

/// Immutable context supplied to a registered [`DiagnosticRule`].
pub struct RuleContext<'a> {
    /// Lossless CST of the document.
    pub tree: &'a SyntaxTree,
    /// Exact text the tree was parsed from.
    pub source: &'a dyn DynTextSource,
    /// Cooperative cancellation probe.
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> RuleContext<'a> {
    /// Creates a new rule context over `tree` and `source`.
    #[must_use]
    pub fn new(
        tree: &'a SyntaxTree,
        source: &'a dyn DynTextSource,
        cancelled: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            tree,
            source,
            cancelled,
        }
    }

    /// Returns `true` when the host requested cancellation.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        (self.cancelled)()
    }

    /// Resolves an `InlineContent` node using the underlying `TextSource` without copying.
    #[must_use]
    pub fn resolve_inline(&self, content: &RedNode) -> RedNode {
        self.source.resolve_inline(self.tree, content)
    }

    /// Owning top-level block span containing `offset`, falling back to `fallback`.
    #[must_use]
    pub fn owning_block_for(
        &self,
        offset: BufferOffset,
        fallback: Range<BufferOffset>,
    ) -> Range<BufferOffset> {
        self.tree
            .top_level_index_at(offset)
            .and_then(|idx| self.tree.top_level_range(idx))
            .unwrap_or(fallback)
    }
}

/// Trait implemented by language, syntax, or host plugins contributing diagnostic rules.
pub trait DiagnosticRule: Send + Sync {
    /// Static metadata for discovery, UI display, and severity override routing.
    fn descriptor(&self) -> DiagnosticRuleDescriptor;

    /// Evaluates the rule against `ctx` and appends findings to `out`.
    fn check(&self, ctx: &RuleContext<'_>, out: &mut Vec<Diagnostic>);
}

/// Why a plugin rule registration was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleRegistrationError {
    /// Rule ID or plugin ID was empty or contained invalid characters.
    InvalidId(String),
    /// A rule with the same ID is already registered.
    DuplicateRuleId(String),
    /// Declarative regex pattern was empty, oversized, or failed compilation.
    InvalidPattern(String),
}

impl fmt::Display for RuleRegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(msg) => write!(f, "invalid diagnostic rule id: {msg}"),
            Self::DuplicateRuleId(id) => write!(f, "duplicate diagnostic rule id `{id}`"),
            Self::InvalidPattern(msg) => write!(f, "invalid diagnostic rule pattern: {msg}"),
        }
    }
}

impl std::error::Error for RuleRegistrationError {}

/// Declarative rule specification loadable from TOML/JSON plugin manifests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeRuleSpec {
    /// Stable rule ID (e.g. `"custom.no_raw_todo"`).
    pub id: String,
    /// Owning plugin ID.
    pub plugin_id: String,
    /// Default severity (`error`, `warning`, or `info`).
    pub severity: DiagnosticSeverity,
    /// Execution tier (defaults to `fast`).
    #[serde(default)]
    pub tier: DiagnosticTier,
    /// Human-readable description of the rule.
    pub description: String,
    /// Message reported on each match.
    pub message: String,
    /// Regular expression matched against prose text (or target fenced language body).
    pub pattern: String,
    /// When `Some`, inspects only `FencedCodeBlock` bodies with this language info string;
    /// when `None`, inspects prose text while automatically skipping code/math/frontmatter/HTML.
    #[serde(default)]
    pub fenced_language: Option<String>,
    /// Optional replacement text offering a structured `CodeActionKind::PluginFix`.
    #[serde(default)]
    pub replacement: Option<String>,
    /// Optional QuickFix title (defaults to `"Apply plugin fix"`).
    #[serde(default)]
    pub fix_title: Option<String>,
}

/// Compiled declarative diagnostic rule backed by Pica's lossless CST protection.
pub struct DeclarativeDiagnosticRule {
    descriptor: DiagnosticRuleDescriptor,
    message: String,
    regex: Regex,
    fenced_language: Option<String>,
    replacement: Option<String>,
    fix_title: String,
}

impl DeclarativeDiagnosticRule {
    /// Validates and compiles a [`DeclarativeRuleSpec`].
    ///
    /// # Errors
    ///
    /// Returns [`RuleRegistrationError`] when the ID or regex pattern is invalid.
    pub fn compile(spec: DeclarativeRuleSpec) -> Result<Self, RuleRegistrationError> {
        validate_identifier(&spec.id)?;
        validate_identifier(&spec.plugin_id)?;
        if spec.pattern.is_empty() || spec.pattern.len() > MAX_DECLARATIVE_RULE_PATTERN_BYTES {
            return Err(RuleRegistrationError::InvalidPattern(format!(
                "pattern length must be 1..={MAX_DECLARATIVE_RULE_PATTERN_BYTES} bytes"
            )));
        }
        let regex = Regex::new(&spec.pattern)
            .map_err(|err| RuleRegistrationError::InvalidPattern(err.to_string()))?;
        let descriptor = DiagnosticRuleDescriptor {
            id: spec.id,
            plugin_id: spec.plugin_id,
            default_severity: spec.severity,
            tier: spec.tier,
            description: spec.description,
            supports_autofix: spec.replacement.is_some(),
        };
        Ok(Self {
            descriptor,
            message: spec.message,
            regex,
            fenced_language: spec.fenced_language.map(|s| s.to_ascii_lowercase()),
            replacement: spec.replacement,
            fix_title: spec
                .fix_title
                .unwrap_or_else(|| "Apply plugin fix".to_owned()),
        })
    }

    fn emit_matches(
        &self,
        ctx: &RuleContext<'_>,
        text: &str,
        base: BufferOffset,
        owning: &Range<BufferOffset>,
        out: &mut Vec<Diagnostic>,
    ) {
        for mat in self.regex.find_iter(text) {
            if ctx.is_cancelled() {
                return;
            }
            let span = (base + mat.start())..(base + mat.end());
            let mut diag = Diagnostic::new(
                DiagnosticCode::Plugin,
                span.clone(),
                owning.clone(),
                vec![
                    ("rule".to_owned(), self.descriptor.id.clone()),
                    ("plugin".to_owned(), self.descriptor.plugin_id.clone()),
                    ("match".to_owned(), mat.as_str().to_owned()),
                ],
                self.message.clone(),
            )
            .with_rule_id(self.descriptor.id.clone())
            .with_severity(self.descriptor.default_severity);
            if let Some(ref replacement) = self.replacement {
                diag.fixes.push(CodeAction {
                    kind: CodeActionKind::PluginFix,
                    fallback_title: self.fix_title.clone(),
                    is_preferred: true,
                    edits: vec![TextEdit::replace(span, replacement.clone())],
                });
            }
            out.push(diag);
        }
    }
}

impl DiagnosticRule for DeclarativeDiagnosticRule {
    fn descriptor(&self) -> DiagnosticRuleDescriptor {
        self.descriptor.clone()
    }

    fn check(&self, ctx: &RuleContext<'_>, out: &mut Vec<Diagnostic>) {
        for block in ctx.tree.root().child_nodes() {
            if ctx.is_cancelled() {
                return;
            }
            let owning = block.range();
            let mut stack = vec![block];
            while let Some(node) = stack.pop() {
                if ctx.is_cancelled() {
                    return;
                }
                match (&self.fenced_language, node.kind()) {
                    (Some(lang), SyntaxKind::FencedCodeBlock) => {
                        let matches_lang = child_of_kind(&node, SyntaxKind::InfoString)
                            .is_some_and(|info| {
                                let raw = ctx.source.slice(info.range());
                                raw.split_whitespace()
                                    .next()
                                    .is_some_and(|token| token.eq_ignore_ascii_case(lang))
                            });
                        if matches_lang
                            && let Some(body) = child_of_kind(&node, SyntaxKind::CodeBody)
                        {
                            let range = body.range();
                            let text = ctx.source.slice(range.clone());
                            self.emit_matches(ctx, &text, range.start, &owning, out);
                        }
                    }
                    (Some(_), SyntaxKind::CodeBody | SyntaxKind::MathBody) => {}
                    (Some(_), _) => {
                        let children: Vec<RedNode> = node.child_nodes().collect();
                        stack.extend(children.into_iter().rev());
                    }
                    (
                        None,
                        SyntaxKind::FencedCodeBlock
                        | SyntaxKind::IndentedCodeBlock
                        | SyntaxKind::MathBlock
                        | SyntaxKind::Frontmatter
                        | SyntaxKind::HtmlBlock,
                    ) => {}
                    (None, SyntaxKind::InlineContent) => {
                        let resolved = ctx.resolve_inline(&node);
                        let mut spans: Vec<Range<BufferOffset>> = Vec::new();
                        let mut inline_stack = vec![resolved];
                        while let Some(in_node) = inline_stack.pop() {
                            if ctx.is_cancelled() {
                                return;
                            }
                            if matches!(
                                in_node.kind(),
                                SyntaxKind::CodeSpan
                                    | SyntaxKind::InlineMath
                                    | SyntaxKind::InlineHtml
                                    | SyntaxKind::Autolink
                                    | SyntaxKind::Destination
                                    | SyntaxKind::Title
                                    | SyntaxKind::ContainerPrefix
                            ) {
                                continue;
                            }
                            let children: Vec<RedElement> = in_node.children().collect();
                            for child in children.into_iter().rev() {
                                match child {
                                    RedElement::Node(c) => inline_stack.push(c),
                                    RedElement::Token(tok) => {
                                        let r = tok.range();
                                        if let Some(last) = spans.last_mut()
                                            && last.end == r.start
                                        {
                                            last.end = r.end;
                                        } else {
                                            spans.push(r);
                                        }
                                    }
                                }
                            }
                        }
                        for span in spans {
                            let piece = ctx.source.slice(span.clone());
                            self.emit_matches(ctx, &piece, span.start, &owning, out);
                        }
                    }
                    (None, _) => {
                        let children: Vec<RedNode> = node.child_nodes().collect();
                        stack.extend(children.into_iter().rev());
                    }
                }
            }
        }
    }
}

/// Registry holding dynamically registered plugin diagnostic rules and overrides.
#[derive(Clone, Default)]
pub struct DiagnosticRuleRegistry {
    rules: BTreeMap<String, Arc<dyn DiagnosticRule>>,
    /// Per-rule override: `Some(None)` disables the rule; `Some(Some(sev))` overrides severity.
    overrides: HashMap<String, Option<DiagnosticSeverity>>,
}

impl fmt::Debug for DiagnosticRuleRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiagnosticRuleRegistry")
            .field("rule_ids", &self.rules.keys().collect::<Vec<_>>())
            .field("overrides", &self.overrides)
            .finish()
    }
}

impl DiagnosticRuleRegistry {
    /// Creates an empty plugin rule registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a custom [`DiagnosticRule`] implementation.
    ///
    /// # Errors
    ///
    /// Returns [`RuleRegistrationError`] if the rule ID is invalid or already registered.
    pub fn register(&mut self, rule: Arc<dyn DiagnosticRule>) -> Result<(), RuleRegistrationError> {
        let desc = rule.descriptor();
        validate_identifier(&desc.id)?;
        validate_identifier(&desc.plugin_id)?;
        if self.rules.contains_key(&desc.id) {
            return Err(RuleRegistrationError::DuplicateRuleId(desc.id));
        }
        self.rules.insert(desc.id, rule);
        Ok(())
    }

    /// Compiles and registers a declarative plugin rule specification.
    ///
    /// # Errors
    ///
    /// Returns [`RuleRegistrationError`] on invalid ID, duplicate ID, or bad regex.
    pub fn register_declarative(
        &mut self,
        spec: DeclarativeRuleSpec,
    ) -> Result<(), RuleRegistrationError> {
        let compiled = DeclarativeDiagnosticRule::compile(spec)?;
        self.register(Arc::new(compiled))
    }

    /// Sets or clears a severity override (`None` disables the rule).
    pub fn set_severity_override(
        &mut self,
        rule_id: impl Into<String>,
        severity: Option<DiagnosticSeverity>,
    ) {
        self.overrides.insert(rule_id.into(), severity);
    }

    /// Lists all registered rule descriptors in deterministic ID order.
    #[must_use]
    pub fn descriptors(&self) -> Vec<DiagnosticRuleDescriptor> {
        self.rules.values().map(|rule| rule.descriptor()).collect()
    }

    /// Number of registered plugin rules.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Returns `true` when no plugin rules are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Executes all registered rules matching `tier` (or all tiers when `None`).
    pub fn run<S: TextSource + ?Sized>(
        &self,
        tree: &SyntaxTree,
        source: &S,
        tier: Option<DiagnosticTier>,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Vec<Diagnostic>> {
        if self.rules.is_empty() {
            return Some(Vec::new());
        }
        let adapter = SourceAdapter(source);
        let ctx = RuleContext::new(tree, &adapter, cancelled);
        let mut out = Vec::new();
        for (id, rule) in &self.rules {
            if cancelled() {
                return None;
            }
            let desc = rule.descriptor();
            if tier.is_some_and(|want| desc.tier != want) {
                continue;
            }
            let severity_override = match self.overrides.get(id) {
                Some(None) => continue,
                Some(Some(sev)) => Some(*sev),
                None => None,
            };
            let start_idx = out.len();
            rule.check(&ctx, &mut out);
            if cancelled() {
                return None;
            }
            for diag in &mut out[start_idx..] {
                if diag.rule_id.is_none() {
                    diag.rule_id = Some(id.clone());
                }
                if let Some(sev) = severity_override {
                    diag.severity = sev;
                }
            }
        }
        Some(out)
    }
}

fn validate_identifier(raw: &str) -> Result<(), RuleRegistrationError> {
    if raw.is_empty()
        || raw.len() > 128
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/'))
    {
        return Err(RuleRegistrationError::InvalidId(format!(
            "`{raw}` must be 1..=128 ASCII alphanumeric/._-/ characters"
        )));
    }
    Ok(())
}
