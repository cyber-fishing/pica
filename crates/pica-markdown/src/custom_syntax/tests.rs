use std::time::Instant;

use pica_buffer::Rope;

use super::*;
use crate::DialectFlags;
use crate::tree::SyntaxTree;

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

    assert_eq!(global.next_unique_id("focus-tag"), "focus-tag-2");
    assert_eq!(global.next_unique_id("Card Block"), "card-block-2");
    assert_eq!(global.next_unique_id("new-rule"), "new-rule");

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

#[test]
fn fragmented_fences_keep_crlf_body_and_directives_after_unclosed_blocks() {
    use pica_buffer::{BufferOffset, TextSource};
    struct Chars<'a>(&'a str);
    impl TextSource for Chars<'_> {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn chunk_at(&self, offset: BufferOffset) -> &str {
            let rest = self.0.get(offset.get()..).unwrap_or_default();
            &rest[..rest.chars().next().map_or(0, char::len_utf8)]
        }
    }
    let doc = concat!(
        "开头:\r\n\r\n:::fold 示例\r\n前言\r\n\r\n",
        "文段 A\r\n\r\n文段 B\r\n::::\r\n\r\n",
        ":::fold 没有结尾\r\n\r\n:::fold 同样没有\r\n\r\n",
        ":::banner 仍应显示\r\n",
    );
    let tree = SyntaxTree::parse(doc, DialectFlags::pica());
    let rules = CompiledSyntaxRules::compile(&CustomSyntaxRuleSet {
        inline: Vec::new(),
        block: vec![
            CustomBlockRule::preset_fold(),
            CustomBlockRule::preset_directive(),
        ],
    });
    let blocks = rules.scan_blocks(&tree, &Chars(doc));
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].body, "前言\n\n文段 A\n\n文段 B");
    assert_eq!(blocks[1].title, "仍应显示");
}

#[test]
fn builtin_endogenous_fold_and_proof_work_zero_config_and_allow_user_override() {
    let md = "\
:::proof 策略梯度定理证明
对贝尔曼方程求导即可得到目标梯度。
:::

:::fold 选读细节
这里是补充说明。
:::
";
    let rope = pica_buffer::Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    // Zero-config built-in rules match both `:::proof` and `:::fold` and collapse by default.
    let defaults = CustomSyntaxRuleSet::default()
        .with_builtin_defaults()
        .active_safe_subset();
    let compiled = CompiledSyntaxRules::compile(&defaults);
    let blocks = compiled.scan_blocks(&tree, &rope);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].effective_rule.fence_type, "proof");
    assert_eq!(blocks[0].effective_rule.default_collapsed, Some(true));
    assert_eq!(blocks[1].effective_rule.fence_type, "fold");
    assert_eq!(blocks[1].effective_rule.default_collapsed, Some(true));

    // HTML export degrades cleanly to native `<details><summary>...</summary>`.
    let html_md = degrade_markdown_for_export(&tree, &rope, &defaults, ExportDegradeTarget::Html);
    assert!(html_md.contains("<details>"));
    assert!(html_md.contains("<summary>策略梯度定理证明</summary>"));
    assert!(html_md.contains("<summary>选读细节</summary>"));

    // Markdown & PDF exports degrade cleanly to portable standard blockquotes without raw HTML.
    let portable_md =
        degrade_markdown_for_export(&tree, &rope, &defaults, ExportDegradeTarget::Markdown);
    assert!(!portable_md.contains("<details>"));
    assert!(portable_md.contains("> **策略梯度定理证明**"));
    assert!(portable_md.contains("> **选读细节**"));

    // A user rule targeting `proof` overrides the built-in default with zero conflict errors.
    let user_rules = CustomSyntaxRuleSet {
        inline: Vec::new(),
        block: vec![CustomBlockRule {
            id: "my-proof".to_owned(),
            name: "Custom Proof".to_owned(),
            fence_type: "proof".to_owned(),
            default_collapsed: Some(false),
            ..CustomBlockRule::builtin_proof()
        }],
    };
    let merged = user_rules.with_builtin_defaults();
    let check = check_syntax_rules(&merged);
    assert!(
        check.is_safe(),
        "user override must not conflict with built-in proof: {:?}",
        check.conflicts
    );
    let custom_proof = merged
        .block
        .iter()
        .find(|r| r.fence_type == "proof")
        .expect("proof rule");
    assert_eq!(custom_proof.id, "my-proof");
    assert_eq!(custom_proof.default_collapsed, Some(false));
}
