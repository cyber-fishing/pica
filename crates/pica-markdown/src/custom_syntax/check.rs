//! Built-in Syntax Conflict & Safety Checker for custom inline and block rules.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::time::Instant;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::compile::{CompiledInlineMatcher, find_rule_matches_in_slice};
use super::schema::{
    CUSTOM_BLOCK_MAX_WIDTH_MAX, CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_INLINE_FONT_SCALE_MAX,
    CUSTOM_INLINE_FONT_SCALE_MIN, CUSTOM_INLINE_RADIUS_MAX, CustomBlockRule, CustomInlineRule,
    CustomSyntaxRuleSet, InlineRuleMatch, is_valid_color_token,
};

/// Maximum byte length allowed for a single inline match during greedy safety checks.
const MAX_SAFE_INLINE_MATCH_BYTES: usize = 512;

/// Maximum safe estimated matching time (ms) per 100,000 characters.
const MAX_SAFE_MS_PER_100K: f64 = 250.0;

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
    /// Explicit user-approved override of a Layer 1 construct (`override_core = true`, `#594 §3`).
    ControlledCoreOverride,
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

/// Built-in Markdown regression corpus `(syntax_id, zh_name, en_name, sample, start, end)`
/// covering every standard and Pica-extended construct that user rules must never hijack.
#[rustfmt::skip]
const BUILTIN_CORPUS: &[(&str, &str, &str, &str, usize, usize)] = &[
    ("bold", "粗体 (**bold**)", "bold (**bold**)", "This has **bold** text.", 9, 17),
    ("italic", "斜体 (*italic*)", "italic (*italic*)", "This has *italic* text.", 9, 17),
    ("inline_math", "行内公式 ($...$)", "inline math ($...$)", "Formula $a^2 + b^2 = c^2$ inline.", 8, 25),
    ("display_math", "行间公式 ($$...$$)", "display math ($$...$$)", "$$\n\\int_0^1 x^2 \\, dx = 1/3\n$$", 0, 29),
    ("display_math_inline_form", "行间公式 ($$...$$)", "display math ($$...$$)", "Block formula $$E = mc^2$$ here.", 14, 26),
    ("highlight", "高亮 (==highlight==)", "highlight (==highlight==)", "Mark ==highlight== word.", 5, 18),
    ("link", "链接 ([link](url))", "link ([link](url))", "See [link](https://example.com) now.", 4, 31),
    ("footnote", "脚注 ([^1])", "footnote ([^1])", "Claim[^1] with note.\n\n[^1]: Footnote body.", 5, 9),
    ("callout", "提示块 (> [!NOTE])", "callout (> [!NOTE])", "> [!NOTE] Callout\n> Body line.", 0, 17),
    ("table", "表格 (| table | cell |)", "table (| table | cell |)", "| table | cell |\n| --- | --- |\n| a | b |", 0, 16),
    ("inline_code", "行内代码 (`code`)", "inline code (`code`)", "Run `cargo test` here.", 4, 16),
];

struct Checker {
    conflicts: Vec<SyntaxConflict>,
}

impl Checker {
    fn push(
        &mut self,
        rule_id: &str,
        kind: ConflictKind,
        snippet: impl Into<String>,
        span: Range<usize>,
        reason: impl Into<String>,
    ) -> &mut SyntaxConflict {
        self.conflicts.push(SyntaxConflict {
            rule_id: rule_id.to_owned(),
            other_rule_id: None,
            kind,
            severity: ConflictSeverity::Error,
            builtin_syntax: None,
            sample_snippet: snippet.into(),
            matched_span: span,
            reason: reason.into(),
        });
        let idx = self.conflicts.len() - 1;
        &mut self.conflicts[idx]
    }

    fn err(
        &mut self,
        id: &str,
        kind: ConflictKind,
        snip: impl Into<String>,
        reason: impl Into<String>,
    ) {
        let s = snip.into();
        let len = s.len();
        self.push(id, kind, s, 0..len, reason);
    }

    fn invalid(&mut self, id: &str, snip: impl Into<String>, reason: impl Into<String>) {
        self.err(id, ConflictKind::InvalidPattern, snip, reason);
    }

    fn check_id(&mut self, id: &str, empty_msg: &str, seen: &mut HashSet<String>) -> bool {
        let norm = id.trim().to_ascii_lowercase();
        if norm.is_empty() {
            self.invalid(id, "", empty_msg);
            return false;
        }
        if !seen.insert(norm) {
            let reason = format!("重复的规则 ID `{id}` (duplicate rule id)");
            self.push(id, ConflictKind::InvalidPattern, "", 0..0, reason)
                .other_rule_id = Some(id.to_owned());
        }
        true
    }
}

/// Runs the complete built-in Syntax Conflict & Safety Checker over `ruleset`.
#[must_use]
pub fn check_syntax_rules(ruleset: &CustomSyntaxRuleSet) -> SyntaxCheckReport {
    let mut chk = Checker {
        conflicts: Vec::new(),
    };
    let mut seen_ids = HashSet::new();
    let mut valid_inline: Vec<(usize, &CustomInlineRule, CompiledInlineMatcher)> = Vec::new();
    let mut seen_fences: BTreeMap<String, String> = BTreeMap::new();

    for (idx, rule) in ruleset.inline.iter().enumerate() {
        if !chk.check_id(
            &rule.id,
            "规则 ID 不能为空 (rule id must not be empty)",
            &mut seen_ids,
        ) {
            continue;
        }
        validate_inline_style_fields(rule, &mut chk);
        if !rule.enabled {
            continue;
        }
        let Some(matcher) = validate_and_compile_inline_matcher(rule, &mut chk) else {
            continue;
        };
        check_inline_against_corpus(rule, &matcher, &mut chk);
        check_inline_greedy_safety(rule, &matcher, &mut chk);
        valid_inline.push((idx, rule, matcher));
    }

    for rule in &ruleset.block {
        if !chk.check_id(
            &rule.id,
            "块级规则 ID 不能为空 (block rule id must not be empty)",
            &mut seen_ids,
        ) {
            continue;
        }
        validate_block_rule_fields(rule, &mut chk);
        if !rule.enabled {
            continue;
        }
        let norm_fence = rule.fence_type.trim().to_ascii_lowercase();
        if norm_fence.is_empty() {
            continue;
        }
        if let Some(prev_id) = seen_fences.get(&norm_fence) {
            let sample = format!(":::{norm_fence} Title\nBody\n:::");
            let end = sample.len();
            let reason = format!(
                "块级规则 `{}` 与 `{prev_id}` 使用了相同的块类型 `:::{norm_fence}` (duplicate block fence_type)",
                rule.id
            );
            chk.push(
                &rule.id,
                ConflictKind::InterRuleConflict,
                sample,
                0..end,
                reason,
            )
            .other_rule_id = Some(prev_id.clone());
        } else {
            seen_fences.insert(norm_fence, rule.id.clone());
        }
    }

    check_inter_rule_inline_conflicts(&valid_inline, &mut chk);

    let estimated_ms_per_100k_chars = estimate_ms_per_100k(&valid_inline);
    if estimated_ms_per_100k_chars > MAX_SAFE_MS_PER_100K {
        let first_id = valid_inline
            .first()
            .map_or_else(|| "custom_syntax".to_owned(), |(_, r, _)| r.id.clone());
        let reason = format!(
            "预估 10 万字匹配耗时 {estimated_ms_per_100k_chars:.1} ms，超过推荐上限 {MAX_SAFE_MS_PER_100K:.0} ms (exceeds performance budget)"
        );
        chk.push(
            &first_id,
            ConflictKind::PerformanceBudgetExceeded,
            "",
            0..0,
            reason,
        )
        .severity = ConflictSeverity::Warning;
    }

    SyntaxCheckReport {
        conflicts: chk.conflicts,
        estimated_ms_per_100k_chars,
    }
}

fn validate_inline_style_fields(rule: &CustomInlineRule, chk: &mut Checker) {
    for (val, label, en) in [
        (rule.color.as_deref(), "前景色", "color"),
        (rule.background.as_deref(), "背景色", "background"),
    ] {
        if let Some(c) = val
            && !is_valid_color_token(c)
        {
            chk.invalid(
                &rule.id,
                c,
                format!("无效的{label} `{c}` (invalid {en} spec)"),
            );
        }
    }
    if let Some(scale) = rule.font_scale
        && (!scale.is_finite()
            || !(CUSTOM_INLINE_FONT_SCALE_MIN..=CUSTOM_INLINE_FONT_SCALE_MAX).contains(&scale))
    {
        chk.invalid(
            &rule.id,
            "",
            format!("字号缩放 font_scale={scale} 超出安全范围 0.75..=1.35"),
        );
    }
    if let Some(r) = rule.border_radius
        && (!r.is_finite() || !(0.0..=CUSTOM_INLINE_RADIUS_MAX).contains(&r))
    {
        chk.invalid(
            &rule.id,
            "",
            format!("圆角 border_radius={r} 超出安全范围 0..=12"),
        );
    }
}

fn validate_block_rule_fields(rule: &CustomBlockRule, chk: &mut Checker) {
    let ft = rule.fence_type.trim();
    if ft.is_empty()
        || !ft
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        chk.invalid(
            &rule.id,
            ft,
            format!(
                "块类型 fence_type `{ft}` 必须为非空字母/数字/连字符/下划线 (invalid fence_type)"
            ),
        );
    }
    for (label, color_opt) in [
        ("background", rule.background.as_deref()),
        ("border_color", rule.border_color.as_deref()),
        ("accent_bar_color", rule.accent_bar_color.as_deref()),
    ] {
        if let Some(c) = color_opt
            && !is_valid_color_token(c)
        {
            chk.invalid(
                &rule.id,
                c,
                format!("块级属性 {label}=`{c}` 不是合法颜色值 (invalid color spec)"),
            );
        }
    }
    if let Some(cols) = rule.columns
        && !(1..=4).contains(&cols)
    {
        chk.invalid(
            &rule.id,
            "",
            format!("分栏数 columns={cols} 必须在 1..=4 之间"),
        );
    }
    if let Some(mw) = rule.max_width
        && (!mw.is_finite()
            || !(CUSTOM_BLOCK_MAX_WIDTH_MIN..=CUSTOM_BLOCK_MAX_WIDTH_MAX).contains(&mw))
    {
        chk.invalid(
            &rule.id,
            "",
            format!("最大宽度 max_width={mw} 必须在 220..=1600 之间"),
        );
    }
}

fn validate_and_compile_inline_matcher(
    rule: &CustomInlineRule,
    chk: &mut Checker,
) -> Option<CompiledInlineMatcher> {
    let start_non_empty = rule.start.as_deref().is_some_and(|s| !s.is_empty());
    let end_non_empty = rule.end.as_deref().is_some_and(|s| !s.is_empty());
    let has_any_delim = rule.start.is_some() || rule.end.is_some();
    let has_pattern = rule.pattern.as_deref().is_some_and(|p| !p.is_empty());

    if has_any_delim && has_pattern {
        chk.push(
            &rule.id,
            ConflictKind::InvalidPattern,
            rule.syntax_label(),
            0..0,
            "不能同时设置分隔符 (start/end) 和正则 (pattern)",
        );
        return None;
    }

    if has_any_delim {
        if !start_non_empty || !end_non_empty {
            chk.err(
                &rule.id,
                ConflictKind::EmptyMatch,
                "",
                "分隔符规则的 start 与 end 都不能为空 (empty delimiter)",
            );
            return None;
        }
        let s = rule.start.as_deref().unwrap_or_default();
        let e = rule.end.as_deref().unwrap_or_default();
        if s.contains('\n')
            || e.contains('\n')
            || s.chars().all(char::is_whitespace)
            || e.chars().all(char::is_whitespace)
        {
            chk.push(
                &rule.id,
                ConflictKind::InvalidPattern,
                format!("{s}...{e}"),
                0..0,
                "分隔符不能包含换行或纯空白字符 (invalid whitespace/newline delimiter)",
            );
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
            Ok(re) if re.is_match("") => {
                chk.err(
                    &rule.id,
                    ConflictKind::EmptyMatch,
                    pat,
                    format!("正则 `{pat}` 会匹配空字符串，已拒绝 (regex matches empty string)"),
                );
                None
            }
            Ok(re) => Some(CompiledInlineMatcher::Regex(re)),
            Err(err) => {
                chk.invalid(&rule.id, pat, format!("正则表达式无效: {err}"));
                None
            }
        }
    } else {
        chk.err(
            &rule.id,
            ConflictKind::EmptyMatch,
            "",
            "行内规则必须提供 start/end 分隔符或 pattern 正则",
        );
        None
    }
}

fn check_inline_against_corpus(
    rule: &CustomInlineRule,
    matcher: &CompiledInlineMatcher,
    chk: &mut Checker,
) {
    let mut reported_syntax: HashSet<&str> = HashSet::new();
    let label = rule.syntax_label();

    for &(syntax_id, zh_name, en_name, sample, p_start, p_end) in BUILTIN_CORPUS {
        let mut hits = Vec::new();
        find_rule_matches_in_slice(sample, 0, &[], 0, &rule.id, matcher, &mut hits);
        for hit in hits {
            if hit.full_range.start < p_end
                && hit.full_range.end > p_start
                && reported_syntax.insert(zh_name)
            {
                let canonical = if syntax_id == "display_math_inline_form" {
                    "display_math"
                } else {
                    syntax_id
                };
                let controlled = rule.override_core
                    && rule
                        .override_target
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(canonical))
                    && super::manifest::lookup_covered_grammar(canonical)
                        .is_some_and(|e| e.allow_controlled_override);
                if controlled {
                    let reason = format!(
                        "规则 {label} 显式受控覆写核心语法 {zh_name} (controlled core override of {en_name})"
                    );
                    let entry = chk.push(
                        &rule.id,
                        ConflictKind::ControlledCoreOverride,
                        sample,
                        hit.full_range,
                        reason,
                    );
                    entry.severity = ConflictSeverity::Warning;
                    entry.builtin_syntax = Some(canonical.to_owned());
                } else {
                    let reason = format!(
                        "规则 {label} 会和{zh_name}冲突 (conflicts with built-in {en_name})"
                    );
                    chk.push(
                        &rule.id,
                        ConflictKind::BuiltinMarkdownConflict,
                        sample,
                        hit.full_range,
                        reason,
                    )
                    .builtin_syntax = Some(canonical.to_owned());
                }
                break;
            }
        }
    }
}

fn check_inline_greedy_safety(
    rule: &CustomInlineRule,
    matcher: &CompiledInlineMatcher,
    chk: &mut Checker,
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
            let snippet: String = matched.chars().take(80).collect();
            chk.err(
                &rule.id,
                ConflictKind::UnboundedGreedy,
                snippet,
                format!(
                    "规则 {} 存在过度贪婪或跨段匹配风险（单次匹配 {len} 字节），已拦截 (unbounded/cross-paragraph greedy match)",
                    rule.syntax_label()
                ),
            );
            break;
        }
    }
}

fn check_inter_rule_inline_conflicts(
    rules: &[(usize, &CustomInlineRule, CompiledInlineMatcher)],
    chk: &mut Checker,
) {
    if rules.len() < 2 {
        return;
    }
    let probes: Vec<String> = rules
        .iter()
        .map(|(_, rule, matcher)| match matcher {
            CompiledInlineMatcher::Delimiter { start, end } => {
                format!("prefix {start}sample{end} suffix")
            }
            CompiledInlineMatcher::Regex(_) => {
                format!(
                    "prefix {} #TAG-123 @user @@focus@@ %%note%% suffix",
                    rule.name
                )
            }
        })
        .collect();
    let mut reported_pairs: HashSet<(usize, usize)> = HashSet::new();
    for probe in &probes {
        let mut per_rule: Vec<Vec<InlineRuleMatch>> = Vec::with_capacity(rules.len());
        for (idx, rule, matcher) in rules {
            let mut hits = Vec::new();
            find_rule_matches_in_slice(probe, 0, &[], *idx, &rule.id, matcher, &mut hits);
            per_rule.push(hits);
        }
        for i in 0..rules.len() {
            for j in (i + 1)..rules.len() {
                if reported_pairs.contains(&(i, j)) {
                    continue;
                }
                'outer: for a in &per_rule[i] {
                    for b in &per_rule[j] {
                        if a.full_range.start < b.full_range.end
                            && b.full_range.start < a.full_range.end
                        {
                            reported_pairs.insert((i, j));
                            let (ra, rb) = (rules[i].1, rules[j].1);
                            let span = a.full_range.start.min(b.full_range.start)
                                ..a.full_range.end.max(b.full_range.end);
                            let reason = format!(
                                "规则 {} (`{}`) 与规则 {} (`{}`) 在相同片段上重叠冲突 (overlapping custom rules)",
                                rb.syntax_label(),
                                rb.id,
                                ra.syntax_label(),
                                ra.id,
                            );
                            chk.push(
                                &rb.id,
                                ConflictKind::InterRuleConflict,
                                probe.clone(),
                                span,
                                reason,
                            )
                            .other_rule_id = Some(ra.id.clone());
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
