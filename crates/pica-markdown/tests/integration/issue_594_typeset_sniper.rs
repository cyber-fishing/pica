//! Issue #594 integration tests covering:
//! - Layer 1 Covered Grammar Manifest & precedence layers
//! - Controlled `override_core = true` vs unlicensed Layer 1 rejection
//! - Unified Document & Typesetting IR (counters, heading resets, QED, `@label` cross-refs)
//! - Deterministic Adversarial Syntax & Input Sniper + Delta-Shrink
//! - `.pica-lang.toml` 6-check declarative syntax compiler

use pica_markdown::{
    COVERED_GRAMMAR_MANIFEST, ConfigPrecedenceLayer, ConflictKind, ConflictSeverity,
    CustomBlockKind, CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet, DialectFlags,
    EditSemantics, LangErrorKind, LangSpec, SniperConfig, SyncBoundaryKind, SyntaxTree,
    TypesetBlockKind, TypesetInline, check_syntax_rules, compile_lang_spec, compile_lang_toml,
    lookup_covered_grammar, lower_to_typeset_ir, run_syntax_sniper,
};

#[test]
fn covered_grammar_manifest_and_controlled_override_contract() {
    assert!(COVERED_GRAMMAR_MANIFEST.len() >= 20);
    assert!(ConfigPrecedenceLayer::Core < ConfigPrecedenceLayer::BuiltinEndogenous);
    assert!(ConfigPrecedenceLayer::BuiltinEndogenous < ConfigPrecedenceLayer::PackTheme);
    assert!(ConfigPrecedenceLayer::PackTheme < ConfigPrecedenceLayer::Workspace);
    assert!(ConfigPrecedenceLayer::Workspace < ConfigPrecedenceLayer::UserOverride);

    let bold = lookup_covered_grammar("bold").expect("bold in manifest");
    assert!(bold.protected_by_default && bold.allow_controlled_override);
    let math = lookup_covered_grammar("inline_math").expect("inline_math in manifest");
    assert!(math.protected_by_default && !math.allow_controlled_override);

    // Unlicensed override of `**...**` fails with blocking Error.
    let mut bad = CustomSyntaxRuleSet::default();
    bad.inline.push(CustomInlineRule {
        id: "hijack-bold".to_owned(),
        name: "Hijack".to_owned(),
        start: Some("**".to_owned()),
        end: Some("**".to_owned()),
        override_core: false,
        override_target: None,
        ..CustomInlineRule::default()
    });
    let r_bad = check_syntax_rules(&bad);
    assert!(!r_bad.is_safe());

    // Explicit `override_core = true` targeting `bold` downgrades to ControlledCoreOverride Warning.
    let mut ok = CustomSyntaxRuleSet::default();
    ok.inline.push(CustomInlineRule {
        id: "custom-bold".to_owned(),
        name: "Custom Bold".to_owned(),
        start: Some("**".to_owned()),
        end: Some("**".to_owned()),
        override_core: true,
        override_target: Some("bold".to_owned()),
        ..CustomInlineRule::default()
    });
    let r_ok = check_syntax_rules(&ok);
    assert!(r_ok.is_safe(), "{:?}", r_ok.conflicts);
    assert!(
        r_ok.conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::ControlledCoreOverride
                && c.severity == ConflictSeverity::Warning)
    );
}

#[test]
fn unified_typeset_ir_evaluates_counters_resets_qed_and_cross_refs() {
    let mut rules = CustomSyntaxRuleSet::default();
    rules.block.push(CustomBlockRule {
        id: "thm".to_owned(),
        name: "Theorem".to_owned(),
        fence_type: "thm".to_owned(),
        counter: Some("theorem".to_owned()),
        counter_reset_on: Some(1),
        qed_symbol: None,
        ..CustomBlockRule::preset_card()
    });
    rules.block.push(CustomBlockRule {
        id: "proof".to_owned(),
        name: "Proof".to_owned(),
        fence_type: "proof".to_owned(),
        qed_symbol: Some("□".to_owned()),
        ..CustomBlockRule::preset_card()
    });

    let md = "\
# Foundations

:::thm First Law {#thm:first}
Alpha holds.
:::

:::proof
By induction.
:::

# Applications

:::thm Second Law {#thm:second}
Follows from @thm:first.
:::

By @thm:first and @thm:second, see @eq:euler.

$$
e^{i\\pi} + 1 = 0 \\label{eq:euler}
$$
";
    let tree = SyntaxTree::parse(md, DialectFlags::pica());
    let ir = lower_to_typeset_ir(&tree, md, &rules);

    assert_eq!(ir.cross_refs["thm:first"].display, "Theorem 1.1");
    assert_eq!(ir.cross_refs["thm:second"].display, "Theorem 2.1");
    assert_eq!(ir.cross_refs["eq:euler"].display, "(1)");

    // Proof block carries read-only trailing QED adornment `□` without altering `Rope` bytes.
    let proof_block = ir
        .blocks
        .iter()
        .find(|b| matches!(&b.kind, TypesetBlockKind::Environment { fence_type, .. } if fence_type == "proof"))
        .expect("proof block");
    assert!(proof_block.adornments.iter().any(|a| a.text == "□"));

    // Paragraph resolves `@thm:first`, `@thm:second`, and `@eq:euler`.
    let ref_para = ir
        .blocks
        .iter()
        .find_map(|b| match &b.kind {
            TypesetBlockKind::Paragraph { inlines }
                if inlines
                    .iter()
                    .any(|i| matches!(i, TypesetInline::CrossRef { .. })) =>
            {
                Some(inlines)
            }
            _ => None,
        })
        .expect("resolved cross-ref paragraph");
    let resolved: Vec<&str> = ref_para
        .iter()
        .filter_map(|i| match i {
            TypesetInline::CrossRef { resolved_text, .. } => Some(resolved_text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(resolved, vec!["Theorem 1.1", "Theorem 2.1", "(1)"]);
}

#[test]
fn adversarial_syntax_sniper_is_deterministic_and_passes_all_five_invariants() {
    let mut rules = CustomSyntaxRuleSet::default();
    rules.inline.push(CustomInlineRule {
        id: "tag".to_owned(),
        name: "Tag".to_owned(),
        start: Some("@@".to_owned()),
        end: Some("@@".to_owned()),
        ..CustomInlineRule::default()
    });
    let seed_doc = "# Title\n\n| $a|b$ | `code` |\n| --- | --- |\n| @@tag@@ | 中文 |\n\n## Fold <!-- fold -->\n\nBody.\n";
    let cfg = SniperConfig {
        seed: 0x5940_BEEF,
        beam_width: 4,
        rounds: 5,
        branching: 4,
        max_steps: 10,
    };
    let r1 = run_syntax_sniper(seed_doc, &rules, &cfg);
    let r2 = run_syntax_sniper(seed_doc, &rules, &cfg);
    assert!(r1.failure.is_none(), "sniper failure: {:?}", r1.failure);
    assert_eq!(r1.sequences_evaluated, r2.sequences_evaluated);
    assert_eq!(r1.reparses_executed, r2.reparses_executed);
    assert!(r1.sequences_evaluated >= 40);
    assert!(r1.peak_energy > 0.0);
}

#[test]
fn declarative_pica_lang_toml_compiler_enforces_all_six_static_checks() {
    // 1. Valid math-proof dialect passes all 6 static checks including sniper auto-smoke!
    let valid_toml = r#"
id = "math-proof"
name = "Mathematical Proof Dialect"
version = 1
sync_boundary = "closing_fence"

[[inline]]
id = "cite-tag"
name = "Citation Tag"
start = "@@"
end = "@@"
export = "brackets"
edit_semantics = "inline_editable_span"

[[block]]
id = "theorem-env"
name = "Theorem"
kind = "fenced"
fence_type = "thm"
counter = "theorem"
counter_reset_on = 1
qed_symbol = "□"
export = "titled_section"
"#;
    let compiled = compile_lang_toml(valid_toml).expect("valid dialect compiles");
    assert_eq!(compiled.id, "math-proof");
    assert!(compiled.sniper_sequences_passed > 0);

    // 2. Check #1: nested nullable quantifier `(a*)*` rejected by termination proof.
    let mut bad_loop = LangSpec {
        id: "bad-loop".to_owned(),
        name: "Bad Loop".to_owned(),
        ..LangSpec::default()
    };
    bad_loop.rules.inline.push(CustomInlineRule {
        id: "evil".to_owned(),
        name: "Evil".to_owned(),
        start: None,
        end: None,
        pattern: Some("(a*)*b".to_owned()),
        ..CustomInlineRule::default()
    });
    let errs = compile_lang_spec(&bad_loop).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.kind == LangErrorKind::NonLinearOrTooComplex)
    );

    // 3. Check #2: prefix-ambiguous delimiters emit a minimal counterexample.
    let mut bad_ambig = LangSpec {
        id: "ambig".to_owned(),
        name: "Ambig".to_owned(),
        ..LangSpec::default()
    };
    bad_ambig.rules.inline.push(CustomInlineRule {
        id: "r1".to_owned(),
        name: "R1".to_owned(),
        start: Some("@@".to_owned()),
        end: Some("@@".to_owned()),
        ..CustomInlineRule::default()
    });
    bad_ambig.rules.inline.push(CustomInlineRule {
        id: "r2".to_owned(),
        name: "R2".to_owned(),
        start: Some("@@@".to_owned()),
        end: Some("@@@".to_owned()),
        ..CustomInlineRule::default()
    });
    let errs = compile_lang_spec(&bad_ambig).unwrap_err();
    assert!(errs.iter().any(|e| {
        e.kind == LangErrorKind::ConstructiveAmbiguity && !e.counterexample.is_empty()
    }));

    // 4. Check #3: protected core grammar (`inline_math`) refuses even `override_core = true`.
    let mut bad_override = LangSpec {
        id: "bad-ov".to_owned(),
        name: "Bad Ov".to_owned(),
        ..LangSpec::default()
    };
    bad_override.rules.inline.push(CustomInlineRule {
        id: "math-hijack".to_owned(),
        name: "Math Hijack".to_owned(),
        start: Some("$".to_owned()),
        end: Some("$".to_owned()),
        override_core: true,
        override_target: Some("inline_math".to_owned()),
        ..CustomInlineRule::default()
    });
    let errs = compile_lang_spec(&bad_override).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.kind == LangErrorKind::CoreGrammarViolation)
    );

    // 5. Check #4: fenced multi-line block with incompatible `end_of_line` sync boundary rejected.
    let mut bad_sync = LangSpec {
        id: "bad-sync".to_owned(),
        name: "Bad Sync".to_owned(),
        sync_boundary: SyncBoundaryKind::EndOfLine,
        ..LangSpec::default()
    };
    bad_sync.rules.block.push(CustomBlockRule {
        id: "thm".to_owned(),
        name: "Theorem".to_owned(),
        kind: CustomBlockKind::Fenced,
        fence_type: "thm".to_owned(),
        ..CustomBlockRule::preset_card()
    });
    let errs = compile_lang_spec(&bad_sync).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.kind == LangErrorKind::MissingSyncBoundary)
    );

    // 6. Check #5: delimiter-backed inline rule marked `ReadOnlyAdornment` breaks bijection.
    let mut bad_biject = LangSpec {
        id: "bad-biject".to_owned(),
        name: "Bad Biject".to_owned(),
        ..LangSpec::default()
    };
    bad_biject.rules.inline.push(CustomInlineRule {
        id: "ro-inline".to_owned(),
        name: "RO".to_owned(),
        start: Some("@@".to_owned()),
        end: Some("@@".to_owned()),
        edit_semantics: EditSemantics::ReadOnlyAdornment,
        ..CustomInlineRule::default()
    });
    let errs = compile_lang_spec(&bad_biject).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.kind == LangErrorKind::BijectionViolation)
    );
}
