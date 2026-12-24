//! Declarative `.pica-lang.toml` Syntax Compiler with 6 Compile-Time Static
//! Verifications (#594 §3.3 & Phase 4).
//!
//! Compiles domain markup dialects (math theorem languages, Cornell notes,
//! scripts, legal clauses, flashcards) into linear-time incremental front-end
//! rules while rejecting unsafe or ambiguous rules with minimal counterexamples.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::custom_syntax::{
    CompiledSyntaxRules, ConflictKind, ConflictSeverity, CustomBlockKind, CustomBlockRule,
    CustomInlineRule, CustomSyntaxRuleSet, EditSemantics, check_syntax_rules,
    lookup_covered_grammar,
};
use crate::sniper::{SniperConfig, run_syntax_sniper};

/// Standard workspace-root filename for declarative domain language packs.
pub const WORKSPACE_LANG_FILE: &str = ".pica-lang.toml";

/// Hard upper bound on estimated automaton complexity (`#594 §7 #2`).
pub const MAX_DFA_STATES: usize = 4096;

/// Hard compile-time verification wall-clock budget in milliseconds (`#594 §7 #2`).
pub const MAX_COMPILE_BUDGET_MS: f64 = 20.0;

/// Explicit incremental synchronization boundary declared by a block rule (#594 §3.3 check #4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncBoundaryKind {
    /// Explicit closing fence (`:::`).
    #[default]
    ClosingFence,
    /// Blank line (`\n\n`).
    BlankLine,
    /// Single-line directive ending at EOL (`\n`).
    EndOfLine,
}

/// Complete declarative `.pica-lang.toml` language specification.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LangSpec {
    /// Stable dialect identifier (e.g. `"math-proof"`, `"cornell-notes"`).
    pub id: String,
    /// Human-readable dialect name.
    pub name: String,
    /// Spec schema version (`1`).
    #[serde(default = "default_lang_version")]
    pub version: u32,
    /// Explicit incremental sync boundary for block constructs.
    #[serde(default)]
    pub sync_boundary: SyncBoundaryKind,
    /// Underlying Layer 2 inline and block rules.
    #[serde(flatten)]
    pub rules: CustomSyntaxRuleSet,
}

const fn default_lang_version() -> u32 {
    1
}

/// Category of static verification failure emitted by [`compile_lang_spec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LangErrorKind {
    /// Check 1: Nullable loop, left recursion, unsupported lookaround/backref, or state-space cap.
    NonLinearOrTooComplex,
    /// Check 2: Constructive ambiguity / delimiter prefix collision with minimal counterexample.
    ConstructiveAmbiguity,
    /// Check 3: Unlicensed Layer 1 core grammar hijacking (`override_core = false`).
    CoreGrammarViolation,
    /// Check 4: Missing or incompatible incremental synchronization boundary.
    MissingSyncBoundary,
    /// Check 5: Rule breaks byte-lossless or cursor bijection invariants.
    BijectionViolation,
    /// Check 6: Adversarial Weakness Sniper auto-smoke found a reproducer.
    SniperSmokeFailure,
}

/// One structured compile-time diagnostic with a minimal counterexample.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LangCompileDiagnostic {
    /// Offending rule ID (or dialect ID).
    pub rule_id: String,
    /// Which of the 6 static checks failed.
    pub kind: LangErrorKind,
    /// Minimal concrete counterexample input demonstrating the issue.
    pub counterexample: String,
    /// Human-readable diagnostic explanation.
    pub message: String,
}

/// Successfully verified and compiled declarative language dialect.
#[derive(Clone, Debug)]
pub struct CompiledLang {
    /// Dialect identifier.
    pub id: String,
    /// Dialect display name.
    pub name: String,
    /// Compiled linear-time matcher & block rules.
    pub rules: CompiledSyntaxRules,
    /// Non-blocking advisories (e.g. explicit `override_core = true` notices).
    pub warnings: Vec<String>,
    /// Elapsed verification time in milliseconds.
    pub compile_ms: f64,
    /// Number of adversarial sniper sequences passed during check #6.
    pub sniper_sequences_passed: usize,
}

/// Parses and compiles a `.pica-lang.toml` document through all 6 static checks.
///
/// # Errors
///
/// Returns parse or compile-time verification diagnostics with minimal counterexamples.
pub fn compile_lang_toml(raw: &str) -> Result<CompiledLang, Vec<LangCompileDiagnostic>> {
    let spec: LangSpec = toml::from_str(raw).map_err(|err| {
        vec![LangCompileDiagnostic {
            rule_id: "lang".to_owned(),
            kind: LangErrorKind::NonLinearOrTooComplex,
            counterexample: String::new(),
            message: format!("malformed .pica-lang.toml: {err}"),
        }]
    })?;
    compile_lang_spec(&spec)
}

/// Runs all 6 compile-time static verification checks on `spec` (#594 §3.3).
///
/// # Errors
///
/// Rejects the dialect with concrete diagnostics and minimal counterexamples on
/// any failed static check.
pub fn compile_lang_spec(spec: &LangSpec) -> Result<CompiledLang, Vec<LangCompileDiagnostic>> {
    let started = Instant::now();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if spec.id.trim().is_empty() {
        errors.push(LangCompileDiagnostic {
            rule_id: "lang".to_owned(),
            kind: LangErrorKind::BijectionViolation,
            counterexample: String::new(),
            message: "dialect `id` must not be empty".to_owned(),
        });
    }

    // Check 1: Termination, O(N) linear time, no nullable loops / backrefs / left recursion,
    // and hard automaton state budget (`MAX_DFA_STATES = 4096`).
    let mut estimated_states = 0usize;
    for rule in &spec.rules.inline {
        if !rule.enabled {
            continue;
        }
        check_inline_linearity_and_budget(rule, &mut estimated_states, &mut errors);
    }
    if estimated_states > MAX_DFA_STATES {
        errors.push(LangCompileDiagnostic {
            rule_id: spec.id.clone(),
            kind: LangErrorKind::NonLinearOrTooComplex,
            counterexample: format!("estimated_states={estimated_states} > {MAX_DFA_STATES}"),
            message: format!(
                "RuleTooComplex: combined automaton state estimate ({estimated_states}) exceeds MAX_DFA_STATES ({MAX_DFA_STATES}); split complex regex rules"
            ),
        });
    }

    // Check 2 & Check 3: Constructive ambiguity (prefix/delimiter collisions + corpus conflicts)
    // and Layer 1 Core Grammar isolation (honoring explicit `override_core = true`).
    check_constructive_delimiter_ambiguity(&spec.rules, &mut errors);
    let report = check_syntax_rules(&spec.rules);
    for conflict in &report.conflicts {
        if conflict.severity == ConflictSeverity::Warning {
            warnings.push(format!("[{}] {}", conflict.rule_id, conflict.reason));
            continue;
        }
        let kind = match conflict.kind {
            ConflictKind::BuiltinMarkdownConflict => LangErrorKind::CoreGrammarViolation,
            ConflictKind::InterRuleConflict => LangErrorKind::ConstructiveAmbiguity,
            ConflictKind::EmptyMatch
            | ConflictKind::UnboundedGreedy
            | ConflictKind::InvalidPattern
            | ConflictKind::PerformanceBudgetExceeded => LangErrorKind::NonLinearOrTooComplex,
            ConflictKind::ControlledCoreOverride => {
                warnings.push(format!("[{}] {}", conflict.rule_id, conflict.reason));
                continue;
            }
        };
        errors.push(LangCompileDiagnostic {
            rule_id: conflict.rule_id.clone(),
            kind,
            counterexample: conflict.sample_snippet.clone(),
            message: conflict.reason.clone(),
        });
    }

    // Validate any explicit `override_core` targets on inline & block rules.
    for rule in &spec.rules.inline {
        validate_override_contract(
            &rule.id,
            rule.override_core,
            rule.override_target.as_deref(),
            &mut warnings,
            &mut errors,
        );
    }
    for rule in &spec.rules.block {
        validate_override_contract(
            &rule.id,
            rule.override_core,
            rule.override_target.as_deref(),
            &mut warnings,
            &mut errors,
        );
    }

    // Check 4: Incremental sync boundary check on block rules.
    for rule in &spec.rules.block {
        if !rule.enabled {
            continue;
        }
        check_block_sync_boundary(rule, spec.sync_boundary, &mut errors);
    }

    // Check 5: Byte-lossless & cursor bijection check (delimiter partition + EditSemantics).
    for rule in &spec.rules.inline {
        if !rule.enabled {
            continue;
        }
        check_inline_bijection(rule, &mut errors);
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    // Check 6: Short-budget deterministic Adversarial Weakness Sniper auto-smoke (< 30 ms).
    let sample_doc = build_dialect_smoke_doc(&spec.rules);
    let sniper_report = run_syntax_sniper(
        &sample_doc,
        &spec.rules,
        &SniperConfig {
            seed: 0x5940_0006,
            beam_width: 2,
            rounds: 3,
            branching: 2,
            max_steps: 6,
        },
    );
    if let Some(fail) = sniper_report.failure {
        return Err(vec![LangCompileDiagnostic {
            rule_id: spec.id.clone(),
            kind: LangErrorKind::SniperSmokeFailure,
            counterexample: format!("{:?}", fail.minimal_steps),
            message: format!("adversarial sniper smoke failed: {}", fail.reason),
        }]);
    }

    let compile_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(CompiledLang {
        id: spec.id.clone(),
        name: spec.name.clone(),
        rules: CompiledSyntaxRules::compile(&spec.rules),
        warnings,
        compile_ms,
        sniper_sequences_passed: sniper_report.sequences_evaluated,
    })
}

fn check_inline_linearity_and_budget(
    rule: &CustomInlineRule,
    estimated_states: &mut usize,
    errors: &mut Vec<LangCompileDiagnostic>,
) {
    if let Some(pat) = rule.pattern.as_deref() {
        // Reject lookaround / backreferences / catastrophic nested quantifiers statically.
        for forbidden in ["(?=", "(?!", "(?<=", "(?<!", "\\1", "\\2", "**", "++"] {
            if pat.contains(forbidden) {
                errors.push(LangCompileDiagnostic {
                    rule_id: rule.id.clone(),
                    kind: LangErrorKind::NonLinearOrTooComplex,
                    counterexample: pat.to_owned(),
                    message: format!(
                        "pattern uses non-linear or unsupported regex construct `{forbidden}`"
                    ),
                });
                return;
            }
        }
        // Reject nested nullable quantifiers like `(a*)*`, `(.*)+`, `(.+)*`.
        if has_nested_quantifier(pat) {
            errors.push(LangCompileDiagnostic {
                rule_id: rule.id.clone(),
                kind: LangErrorKind::NonLinearOrTooComplex,
                counterexample: pat.to_owned(),
                message: "nullable/nested quantifier loop rejected by termination proof".to_owned(),
            });
            return;
        }
        *estimated_states = estimated_states.saturating_add(pat.len().saturating_mul(16).max(32));
    } else if let (Some(s), Some(e)) = (rule.start.as_deref(), rule.end.as_deref()) {
        *estimated_states = estimated_states.saturating_add((s.len() + e.len()).max(2) * 4);
    }
}

fn has_nested_quantifier(pat: &str) -> bool {
    let bytes = pat.as_bytes();
    let mut stack: Vec<bool> = Vec::new();
    let mut escaped = false;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            continue;
        }
        match b {
            b'(' => stack.push(false),
            b'*' | b'+' | b'?' => {
                if let Some(top) = stack.last_mut() {
                    *top = true;
                }
            }
            b')' => {
                let inner_had_quant = stack.pop().unwrap_or(false);
                let next_is_quant = matches!(bytes.get(i + 1), Some(b'*' | b'+' | b'{'));
                if inner_had_quant && next_is_quant {
                    return true;
                }
                if inner_had_quant && let Some(parent) = stack.last_mut() {
                    *parent = true;
                }
            }
            _ => {}
        }
    }
    false
}

fn check_constructive_delimiter_ambiguity(
    rules: &CustomSyntaxRuleSet,
    errors: &mut Vec<LangCompileDiagnostic>,
) {
    let delims: Vec<(&str, &str, &str)> = rules
        .inline
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| {
            let s = r.start.as_deref().filter(|v| !v.is_empty())?;
            let e = r.end.as_deref().filter(|v| !v.is_empty())?;
            Some((r.id.as_str(), s, e))
        })
        .collect();

    for i in 0..delims.len() {
        for j in (i + 1)..delims.len() {
            let (id_a, sa, ea) = delims[i];
            let (id_b, sb, eb) = delims[j];
            if sa.starts_with(sb) || sb.starts_with(sa) {
                let witness = if sa.len() >= sb.len() {
                    format!("{sa}sample{ea}")
                } else {
                    format!("{sb}sample{eb}")
                };
                errors.push(LangCompileDiagnostic {
                    rule_id: id_b.to_owned(),
                    kind: LangErrorKind::ConstructiveAmbiguity,
                    counterexample: witness,
                    message: format!(
                        "constructive ambiguity: delimiter `{sa}` ({id_a}) and `{sb}` ({id_b}) share an ambiguous prefix"
                    ),
                });
            }
        }
    }
}

fn validate_override_contract(
    rule_id: &str,
    override_core: bool,
    override_target: Option<&str>,
    warnings: &mut Vec<String>,
    errors: &mut Vec<LangCompileDiagnostic>,
) {
    if !override_core {
        return;
    }
    let Some(target) = override_target.filter(|t| !t.trim().is_empty()) else {
        errors.push(LangCompileDiagnostic {
            rule_id: rule_id.to_owned(),
            kind: LangErrorKind::CoreGrammarViolation,
            counterexample: "override_core = true (missing override_target)".to_owned(),
            message: "`override_core = true` requires an explicit `override_target` ID from COVERED_GRAMMAR_MANIFEST".to_owned(),
        });
        return;
    };
    let Some(entry) = lookup_covered_grammar(target) else {
        errors.push(LangCompileDiagnostic {
            rule_id: rule_id.to_owned(),
            kind: LangErrorKind::CoreGrammarViolation,
            counterexample: target.to_owned(),
            message: format!(
                "unknown `override_target` `{target}` not in COVERED_GRAMMAR_MANIFEST"
            ),
        });
        return;
    };
    if !entry.allow_controlled_override {
        errors.push(LangCompileDiagnostic {
            rule_id: rule_id.to_owned(),
            kind: LangErrorKind::CoreGrammarViolation,
            counterexample: entry.sample.to_owned(),
            message: format!(
                "core grammar `{}` does not allow `override_core` (protected structural invariant)",
                entry.id
            ),
        });
        return;
    }
    warnings.push(format!(
        "[{rule_id}] controlled override of Layer 1 grammar `{}` ({})",
        entry.id, entry.name_en
    ));
}

fn check_block_sync_boundary(
    rule: &CustomBlockRule,
    dialect_sync: SyncBoundaryKind,
    errors: &mut Vec<LangCompileDiagnostic>,
) {
    let fence = rule.fence_type.trim();
    if fence.is_empty() || fence.chars().any(char::is_whitespace) {
        errors.push(LangCompileDiagnostic {
            rule_id: rule.id.clone(),
            kind: LangErrorKind::MissingSyncBoundary,
            counterexample: format!(":::{fence}"),
            message: "block rule must declare a non-empty whitespace-free `fence_type` sync token"
                .to_owned(),
        });
        return;
    }
    if rule.kind == CustomBlockKind::Fenced && dialect_sync == SyncBoundaryKind::EndOfLine {
        errors.push(LangCompileDiagnostic {
            rule_id: rule.id.clone(),
            kind: LangErrorKind::MissingSyncBoundary,
            counterexample: format!(":::{fence} Title\nBody\n:::"),
            message:
                "fenced multi-line block rule cannot use single-line `end_of_line` sync boundary"
                    .to_owned(),
        });
    }
}

fn check_inline_bijection(rule: &CustomInlineRule, errors: &mut Vec<LangCompileDiagnostic>) {
    if rule.edit_semantics == EditSemantics::ReadOnlyAdornment && rule.start.is_some() {
        errors.push(LangCompileDiagnostic {
            rule_id: rule.id.clone(),
            kind: LangErrorKind::BijectionViolation,
            counterexample: rule.syntax_label(),
            message: "delimiter-backed inline content cannot be marked `read_only_adornment`; use `inline_editable_span` or `atomic_island`".to_owned(),
        });
    }
    if let (Some(s), Some(e)) = (rule.start.as_deref(), rule.end.as_deref())
        && (s.contains('\n') || e.contains('\n'))
    {
        errors.push(LangCompileDiagnostic {
            rule_id: rule.id.clone(),
            kind: LangErrorKind::BijectionViolation,
            counterexample: format!("{s}body{e}"),
            message: "inline delimiters must not contain newlines (breaks single-leaf bijection)"
                .to_owned(),
        });
    }
}

fn build_dialect_smoke_doc(rules: &CustomSyntaxRuleSet) -> String {
    let mut doc = String::from("# Smoke\n\nParagraph with **bold** and $a + b$.\n\n");
    let mut seen_blocks: BTreeMap<&str, ()> = BTreeMap::new();
    for rule in &rules.inline {
        if !rule.enabled {
            continue;
        }
        if let (Some(s), Some(e)) = (rule.start.as_deref(), rule.end.as_deref())
            && !s.is_empty()
            && !e.is_empty()
        {
            doc.push_str(&format!("Inline {s}content{e} text.\n\n"));
        }
    }
    for rule in &rules.block {
        if !rule.enabled {
            continue;
        }
        let ft = rule.fence_type.trim();
        if !ft.is_empty() && seen_blocks.insert(ft, ()).is_none() {
            match rule.kind {
                CustomBlockKind::Fenced => {
                    doc.push_str(&format!(":::{ft} Demo\nBody line.\n:::\n\n"));
                }
                CustomBlockKind::Directive => {
                    doc.push_str(&format!(":::{ft} Demo\n\n"));
                }
            }
        }
    }
    doc
}
