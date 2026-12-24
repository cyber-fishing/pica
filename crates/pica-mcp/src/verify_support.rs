//! Shared diagnostic enrichment, filtering, custom-syntax conflict checks, and
//! post-write verification gates for both `pica-mcp` and `pica-cli`.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::DocumentSession;
use pica_editor::format::{
    FormatLevel, FormatOptions, format_block_edits, format_edits_with_options,
};
use pica_markdown::{
    BlockIndex, BlockRef, BlockRefResolution, ConflictSeverity, CustomSyntaxRuleSet, Diagnostic,
    DiagnosticCode, DiagnosticSet, DiagnosticSeverity, IndexedBlock, LintConfig,
    WORKSPACE_SYNTAX_FILE, check_syntax_rules, format_path, summarize_excerpt,
};
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolFailure};
use crate::sections::TrackedBlockRef;

/// Maximum snippet character length attached to enriched JSON diagnostics.
pub const MAX_SNIPPET_CHARS: usize = 120;

/// Summary of custom syntax conflict verification for a workspace.
#[derive(Clone, Debug)]
pub struct SyntaxConflictSummary {
    /// Whether any error-severity conflict or `.pica-syntax.toml` parse failure occurred.
    pub has_errors: bool,
    /// Optional TOML load/parse error for `.pica-syntax.toml`.
    pub parse_error: Option<String>,
    /// Serialized conflict objects.
    pub conflicts: Vec<Value>,
}

/// Per-category summary counts for one verified document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerifyCategoryCounts {
    /// Structural Markdown errors (`VMD001`/`002`/`005`/`007`/`008` and custom errors).
    pub markdown_errors: usize,
    /// Style lint warnings (`VML001`–`003`) and non-blocking Markdown warnings.
    pub lint_warnings: usize,
    /// Invalid LaTeX math findings (`VMD201`).
    pub latex_errors: usize,
    /// Invalid Mermaid diagram findings (`VMD202`).
    pub mermaid_errors: usize,
    /// Missing or invalid local relative links / embeds (`VMD203`).
    pub broken_links: usize,
    /// Table rows with mismatched cell counts (`VMD104`).
    pub malformed_tables: usize,
}

impl VerifyCategoryCounts {
    /// Adds another document's counts into `self`.
    pub fn add(&mut self, other: Self) {
        self.markdown_errors += other.markdown_errors;
        self.lint_warnings += other.lint_warnings;
        self.latex_errors += other.latex_errors;
        self.mermaid_errors += other.mermaid_errors;
        self.broken_links += other.broken_links;
        self.malformed_tables += other.malformed_tables;
    }

    /// Total blocking diagnostic count across all error categories.
    #[must_use]
    pub const fn blocking_total(self) -> usize {
        self.markdown_errors
            + self.latex_errors
            + self.mermaid_errors
            + self.broken_links
            + self.malformed_tables
    }
}

/// Full verification report for one document (live or disk-backed).
#[derive(Clone, Debug)]
pub struct DocumentVerifyReport {
    /// Workspace-relative path (or `"<stdin>"`).
    pub path: String,
    /// Category counts.
    pub counts: VerifyCategoryCounts,
    /// Enriched diagnostic JSON entries.
    pub diagnostics: Vec<Value>,
    /// Whether formatting would modify the targeted document/block.
    pub needs_format: bool,
    /// Number of formatting edits needed.
    pub format_edit_count: usize,
    /// Detailed formatting hunks (`start`, `end`, `before`, `after`).
    pub format_hunks: Vec<Value>,
    /// Resolved `block_ref` if scoped to a single block.
    pub scoped_block_ref: Option<String>,
}

impl DocumentVerifyReport {
    /// Whether this document passed verification (no blocking diagnostics and no format drift).
    #[must_use]
    pub fn ok(&self, enforce_format: bool) -> bool {
        self.counts.blocking_total() == 0 && (!enforce_format || !self.needs_format)
    }

    /// Serializes this file's verification outcome to JSON.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "ok": self.ok(true),
            "block_ref": self.scoped_block_ref,
            "counts": {
                "markdown_errors": self.counts.markdown_errors,
                "lint_warnings": self.counts.lint_warnings,
                "latex_errors": self.counts.latex_errors,
                "mermaid_errors": self.counts.mermaid_errors,
                "broken_links": self.counts.broken_links,
                "malformed_tables": self.counts.malformed_tables,
                "blocking_total": self.counts.blocking_total(),
            },
            "needs_format": self.needs_format,
            "format_edit_count": self.format_edit_count,
            "format_hunks": self.format_hunks,
            "diagnostics": self.diagnostics,
        })
    }
}

/// Returns `true` when `diagnostic` is a blocking error for `pica verify` and
/// `pica doc apply --verify` (all `Error` diagnostics plus broken local links
/// `VMD203` and jagged malformed table rows `VMD104`).
#[must_use]
pub fn is_verify_blocking(diagnostic: &Diagnostic) -> bool {
    diagnostic.severity == DiagnosticSeverity::Error
        || matches!(
            diagnostic.code,
            DiagnosticCode::Vmd203 | DiagnosticCode::Vmd104
        )
}

/// Computes the 1-based line and 1-based Unicode scalar column of `offset`.
#[must_use]
pub fn line_column_of(text: &Rope, offset: BufferOffset) -> (u32, usize) {
    let clamped = offset.min(text.end());
    let point = text.offset_to_point(clamped);
    let line = point.row.saturating_add(1);
    let column = text.line_range(point.row).map_or(1, |row| {
        let upto = clamped.min(row.end);
        text.slice(row.start..upto).chars().count() + 1
    });
    (line, column)
}

/// Parses a CLI/JSON severity filter string (`error`, `warning`, `warn`, `info`).
///
/// # Errors
///
/// Returns a usage message for unrecognized severity values.
pub fn parse_severity(raw: &str) -> Result<DiagnosticSeverity, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "error" | "err" => Ok(DiagnosticSeverity::Error),
        "warning" | "warn" => Ok(DiagnosticSeverity::Warning),
        "info" | "hint" => Ok(DiagnosticSeverity::Info),
        other => Err(format!(
            "unknown severity `{other}`; expected `error`, `warning`, or `info`"
        )),
    }
}

/// Parses a numeric format level (`1` = strict, `2` = constructive).
///
/// # Errors
///
/// Returns an error string for values other than `1` or `2`.
pub fn parse_format_level(level: u8) -> Result<FormatLevel, String> {
    match level {
        1 => Ok(FormatLevel::Strict),
        2 => Ok(FormatLevel::Constructive),
        other => Err(format!(
            "unsupported format level `{other}`; expected `1` (strict) or `2` (constructive)"
        )),
    }
}

/// Resolves a `block_ref` against `doc` and also returns a [`TrackedBlockRef`]
/// when the block moved and was uniquely auto-tracked by fingerprint.
pub(crate) fn resolve_block_ref_tracked(
    doc: &DocumentSession,
    raw_ref: &str,
) -> Result<(IndexedBlock, Option<TrackedBlockRef>), ToolFailure> {
    let parsed = BlockRef::parse(raw_ref)
        .map_err(|err| ToolFailure::new(ErrorCode::InvalidArgument, err.message))?;
    if let Some(exact) = BlockIndex::try_resolve_top_level_exact(doc.syntax(), doc.text(), &parsed)
    {
        return Ok((exact, None));
    }
    let index = BlockIndex::build(doc.syntax(), doc.text());
    match index.resolve(&parsed) {
        BlockRefResolution::Exact(block) => Ok((block.clone(), None)),
        BlockRefResolution::Moved { block, from_path } => Ok((
            block.clone(),
            Some(TrackedBlockRef {
                requested: format!("#{}~{}", format_path(&from_path), block.fingerprint),
                resolved: block.block_ref.clone(),
            }),
        )),
        BlockRefResolution::Stale(stale) => Err(ToolFailure::stale_ref(stale)),
    }
}

/// Resolves a `block_ref` against `doc`, taking the `O(1)` top-level fast path
/// when unmoved and falling back to full [`BlockIndex::build`] otherwise.
///
/// # Errors
///
/// Returns [`ErrorCode::InvalidArgument`] on malformed refs or
/// [`ErrorCode::StaleRef`] with current excerpt on stale/ambiguous refs.
pub fn resolve_block_ref(
    doc: &DocumentSession,
    raw_ref: &str,
) -> Result<IndexedBlock, ToolFailure> {
    resolve_block_ref_tracked(doc, raw_ref).map(|(block, _)| block)
}

/// Returns `true` when `diagnostic` passes optional block, rule, and minimum severity filters.
#[must_use]
pub fn matches_filters(
    diagnostic: &Diagnostic,
    block_span: Option<&Range<BufferOffset>>,
    rules: &[String],
    min_severity: Option<DiagnosticSeverity>,
) -> bool {
    if let Some(span) = block_span {
        let overlaps = if diagnostic.span.start == diagnostic.span.end {
            diagnostic.span.start >= span.start && diagnostic.span.start <= span.end
        } else {
            diagnostic.span.start < span.end && diagnostic.span.end > span.start
        };
        if !overlaps {
            return false;
        }
    }
    if !rules.is_empty() {
        let code = diagnostic.code.as_str();
        let rule = diagnostic.rule_code();
        let matched = rules
            .iter()
            .any(|want| want.eq_ignore_ascii_case(code) || want.eq_ignore_ascii_case(rule));
        if !matched {
            return false;
        }
    }
    if let Some(min) = min_severity {
        // `DiagnosticSeverity` orders `Error < Warning < Info`.
        if diagnostic.severity > min {
            return false;
        }
    }
    true
}

/// Finds the most specific `block_ref` containing `diagnostic`.
#[must_use]
pub fn block_ref_for_diagnostic(blocks: &BlockIndex, diagnostic: &Diagnostic) -> Option<String> {
    // Prefer the deepest indexed block fully containing `diagnostic.span`.
    blocks
        .blocks()
        .iter()
        .filter(|b| b.range.start <= diagnostic.span.start && diagnostic.span.end <= b.range.end)
        .max_by_key(|b| b.depth)
        .or_else(|| blocks.by_range(&diagnostic.owning_block))
        .or_else(|| blocks.in_range(&diagnostic.span).into_iter().next())
        .map(|b| b.block_ref.clone())
}

/// Extracts a single-line source snippet around `span`, bounded to `MAX_SNIPPET_CHARS`.
#[must_use]
pub fn snippet_for_span(text: &Rope, span: &Range<BufferOffset>) -> String {
    let clamped_start = span.start.min(text.end());
    let point = text.offset_to_point(clamped_start);
    let line_range = text
        .line_range(point.row)
        .unwrap_or(clamped_start..span.end.min(text.end()));
    let raw = text.slice(line_range);
    summarize_excerpt(&raw, MAX_SNIPPET_CHARS)
}

/// Builds the structured `suggested_edit` JSON object for `diagnostic`, if any fix exists.
#[must_use]
pub fn suggested_edit_json(text: &Rope, diagnostic: &Diagnostic) -> Option<Value> {
    let action = diagnostic
        .fixes
        .iter()
        .find(|fix| fix.is_preferred && !fix.edits.is_empty())
        .or_else(|| diagnostic.fixes.iter().find(|fix| !fix.edits.is_empty()))?;
    let edits: Vec<Value> = action
        .edits
        .iter()
        .map(|edit| {
            let before = if edit.range.end <= text.end() {
                text.slice(edit.range.clone()).into_owned()
            } else {
                String::new()
            };
            json!({
                "start": edit.range.start.get(),
                "end": edit.range.end.get(),
                "before": before,
                "after": edit.replacement,
            })
        })
        .collect();
    Some(json!({
        "kind": action.kind.as_str(),
        "title": action.fallback_title,
        "preferred": action.is_preferred,
        "edits": edits,
    }))
}

/// Serializes one [`Diagnostic`] into an Agent-ready JSON object carrying both
/// legacy fields (`code`, `severity`, `span`, `owning_block`, `fallback_message`,
/// `fixes`, `line`) and `#595` self-correction fields (`rule_id`, `message`,
/// `range`, `column`, `block_ref`, `can_auto_fix`, `suggested_edit`, `snippet`).
#[must_use]
pub fn enrich_diagnostic_json(
    path: Option<&str>,
    text: &Rope,
    blocks: &BlockIndex,
    diagnostic: &Diagnostic,
) -> Value {
    let (line, column) = line_column_of(text, diagnostic.span.start);
    let block_ref = block_ref_for_diagnostic(blocks, diagnostic);
    let can_auto_fix = diagnostic
        .fixes
        .iter()
        .any(|fix| fix.is_preferred && !fix.edits.is_empty());
    let suggested_edit = suggested_edit_json(text, diagnostic);
    let snippet = snippet_for_span(text, &diagnostic.span);
    let mut value = serde_json::to_value(diagnostic).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        if let Some(p) = path {
            obj.insert("path".to_owned(), json!(p));
        }
        obj.insert("code".to_owned(), json!(diagnostic.rule_code()));
        obj.insert("message".to_owned(), json!(diagnostic.fallback_message));
        obj.insert(
            "range".to_owned(),
            json!({
                "start": diagnostic.span.start.get(),
                "end": diagnostic.span.end.get(),
            }),
        );
        obj.insert("line".to_owned(), json!(line));
        obj.insert("column".to_owned(), json!(column));
        obj.insert("block_ref".to_owned(), json!(block_ref));
        obj.insert("can_auto_fix".to_owned(), json!(can_auto_fix));
        obj.insert("suggested_edit".to_owned(), json!(suggested_edit));
        obj.insert("snippet".to_owned(), json!(snippet));
    }
    value
}

/// Computes newly introduced blocking diagnostics by comparing pre-edit and
/// post-edit diagnostic multisets so pre-existing unrelated issues elsewhere in
/// the document never cause false rejections.
#[must_use]
pub fn newly_introduced_blocking(before: &DiagnosticSet, after: &DiagnosticSet) -> Vec<Diagnostic> {
    let mut baseline: HashMap<(DiagnosticCode, Option<String>, String), usize> = HashMap::new();
    for diag in before.iter().filter(|d| is_verify_blocking(d)) {
        let key = (
            diag.code,
            diag.rule_id.clone(),
            diag.fallback_message.clone(),
        );
        *baseline.entry(key).or_insert(0) += 1;
    }
    let mut introduced = Vec::new();
    for diag in after.iter().filter(|d| is_verify_blocking(d)) {
        let key = (
            diag.code,
            diag.rule_id.clone(),
            diag.fallback_message.clone(),
        );
        if let Some(remaining) = baseline.get_mut(&key)
            && *remaining > 0
        {
            *remaining -= 1;
            continue;
        }
        introduced.push(diag.clone());
    }
    introduced
}

/// Checks `.pica-syntax.toml` (merged with built-in rules) for syntax conflicts.
#[must_use]
pub fn check_workspace_syntax_conflicts(workspace_root: &Path) -> SyntaxConflictSummary {
    let syntax_path = workspace_root.join(WORKSPACE_SYNTAX_FILE);
    let rules = match std::fs::read_to_string(&syntax_path) {
        Ok(raw) => match CustomSyntaxRuleSet::from_toml(&raw) {
            Ok(parsed) => parsed.with_builtin_defaults(),
            Err(err) => {
                return SyntaxConflictSummary {
                    has_errors: true,
                    parse_error: Some(format!("malformed {WORKSPACE_SYNTAX_FILE}: {err}")),
                    conflicts: Vec::new(),
                };
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            CustomSyntaxRuleSet::builtin_endogenous()
        }
        Err(err) => {
            return SyntaxConflictSummary {
                has_errors: true,
                parse_error: Some(format!("cannot read {WORKSPACE_SYNTAX_FILE}: {err}")),
                conflicts: Vec::new(),
            };
        }
    };
    let report = check_syntax_rules(&rules);
    let has_errors = report
        .conflicts
        .iter()
        .any(|c| c.severity == ConflictSeverity::Error);
    let conflicts = report
        .conflicts
        .into_iter()
        .map(|c| {
            json!({
                "severity": match c.severity {
                    ConflictSeverity::Error => "error",
                    ConflictSeverity::Warning => "warning",
                },
                "kind": c.kind,
                "rule_id": c.rule_id,
                "other_rule_id": c.other_rule_id,
                "builtin_syntax": c.builtin_syntax,
                "sample_snippet": c.sample_snippet,
                "reason": c.reason,
            })
        })
        .collect();
    SyntaxConflictSummary {
        has_errors,
        parse_error: None,
        conflicts,
    }
}

/// Scope and formatting options for [`verify_one_document`].
#[derive(Clone, Debug)]
pub struct VerifyDocOptions<'a> {
    /// Optional single-block byte span when scoped via `--block-ref`.
    pub block_span: Option<&'a Range<BufferOffset>>,
    /// Canonical `block_ref` matching `block_span`, if any.
    pub scoped_block_ref: Option<String>,
    /// Formatter strictness level (`Strict` = 1, `Constructive` = 2).
    pub format_level: FormatLevel,
    /// Whether to include formatting drift checks in the verification result.
    pub check_format: bool,
}

/// Verifies one document (structural/lint + LaTeX + Mermaid + local links + format check).
#[must_use]
pub fn verify_one_document(
    path_label: &str,
    lint: &LintConfig,
    doc: &DocumentSession,
    diagnostics: &DiagnosticSet,
    options: VerifyDocOptions<'_>,
) -> DocumentVerifyReport {
    let VerifyDocOptions {
        block_span,
        scoped_block_ref,
        format_level,
        check_format,
    } = options;
    let blocks = BlockIndex::build(doc.syntax(), doc.text());
    let mut counts = VerifyCategoryCounts::default();
    let mut items = Vec::new();
    for diag in diagnostics {
        if !matches_filters(diag, block_span, &[], None) {
            continue;
        }
        match diag.code {
            DiagnosticCode::Vmd201 => counts.latex_errors += 1,
            DiagnosticCode::Vmd202 => counts.mermaid_errors += 1,
            DiagnosticCode::Vmd203 => counts.broken_links += 1,
            DiagnosticCode::Vmd104 => counts.malformed_tables += 1,
            _ if diag.severity == DiagnosticSeverity::Error => counts.markdown_errors += 1,
            _ => counts.lint_warnings += 1,
        }
        items.push(enrich_diagnostic_json(
            Some(path_label),
            doc.text(),
            &blocks,
            diag,
        ));
    }

    let format_edits = if check_format {
        let mut opts = match format_level {
            FormatLevel::Strict => FormatOptions::strict(),
            FormatLevel::Constructive => FormatOptions::constructive(),
        };
        opts.lint = lint.clone();
        match block_span {
            Some(span) => format_block_edits(doc, span.clone(), &opts),
            None => format_edits_with_options(doc, &opts),
        }
    } else {
        Vec::new()
    };
    let format_hunks: Vec<Value> = format_edits
        .iter()
        .map(|edit| {
            json!({
                "start": edit.range.start.get(),
                "end": edit.range.end.get(),
                "before": doc.text().slice(edit.range.clone()).into_owned(),
                "after": edit.replacement,
            })
        })
        .collect();

    DocumentVerifyReport {
        path: path_label.to_owned(),
        counts,
        diagnostics: items,
        needs_format: !format_edits.is_empty(),
        format_edit_count: format_hunks.len(),
        format_hunks,
        scoped_block_ref,
    }
}
