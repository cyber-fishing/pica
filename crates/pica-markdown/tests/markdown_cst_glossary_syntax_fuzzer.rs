//! Multi-seed randomized simulation fuzzer for `pica-markdown`:
//! exercises incremental `SyntaxTree::reparse`, `BlockIndex` / `BlockRef`,
//! `GlossaryIndex::extract` / `collect_term_refs` / `find_term_matches`,
//! `CompiledSyntaxRules` / `degrade_markdown_for_export`, `diagnostics_with_lints`
//! with `preferred_lint_edits` / `preferred_diagnostic_edits`, and `extract_spell_ranges`
//! over adversarial CJK, ZWJ emoji, mixed CRLF/LF/lone-CR, BOM, frontmatter,
//! tables, links, code spans, math, and custom-syntax documents.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, InputEdit, Rope, TextEdit, TextSource};
use pica_markdown::{
    BlockExportStrategy, BlockIndex, BlockRef, BlockRefResolution, CompiledSyntaxRules,
    CustomBlockKind, CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet, DialectFlags,
    ExportDegradeTarget, GlossaryEntry, GlossaryIndex, GlossarySource, InlineExportStrategy,
    LintConfig, SpellRangeOptions, SyntaxKind, SyntaxTree, collect_protected_ranges, debug_tree,
    degrade_markdown_for_export, diagnostics_with_lints, extract_spell_ranges,
    preferred_diagnostic_edits, preferred_lint_edits,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x4D44_C570_2026_0001) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(2)
    }
}

fn sample_custom_rules() -> CustomSyntaxRuleSet {
    CustomSyntaxRuleSet {
        inline: vec![
            CustomInlineRule {
                id: "mark-braces".to_owned(),
                name: "Brace Highlight".to_owned(),
                enabled: true,
                start: Some("{{".to_owned()),
                end: Some("}}".to_owned()),
                bold: Some(true),
                export: InlineExportStrategy::Bold,
                ..Default::default()
            },
            CustomInlineRule {
                id: "kbd-angle".to_owned(),
                name: "Code Token".to_owned(),
                enabled: true,
                start: Some("<<".to_owned()),
                end: Some(">>".to_owned()),
                export: InlineExportStrategy::Code,
                ..Default::default()
            },
            CustomInlineRule {
                id: "mention-re".to_owned(),
                name: "Mention".to_owned(),
                enabled: true,
                pattern: Some(r"@([A-Za-z0-9_]+)".to_owned()),
                icon_prefix: Some("@".to_owned()),
                export: InlineExportStrategy::Brackets,
                ..Default::default()
            },
        ],
        block: vec![
            CustomBlockRule {
                id: "card-box".to_owned(),
                name: "Card".to_owned(),
                enabled: true,
                fence_type: "card".to_owned(),
                kind: CustomBlockKind::Fenced,
                export: BlockExportStrategy::Blockquote,
                ..Default::default()
            },
            CustomBlockRule {
                id: "banner-dir".to_owned(),
                name: "Banner".to_owned(),
                enabled: true,
                fence_type: "banner".to_owned(),
                kind: CustomBlockKind::Directive,
                export: BlockExportStrategy::HtmlDetails,
                ..Default::default()
            },
        ],
    }
}

struct StrictUtf8Source<'a> {
    rope: &'a Rope,
    flat: String,
}

impl<'a> StrictUtf8Source<'a> {
    fn new(rope: &'a Rope) -> Self {
        Self {
            rope,
            flat: rope.to_string(),
        }
    }
}

impl TextSource for StrictUtf8Source<'_> {
    fn len(&self) -> usize {
        self.rope.len()
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        let off = offset.get();
        assert!(
            off <= self.flat.len() && self.flat.is_char_boundary(off),
            "TextSource::chunk_at called on non-UTF-8 boundary {off} (len={}) in {:?}",
            self.flat.len(),
            &self.flat[..self.flat.len().min(80)]
        );
        self.rope.chunk_at(offset)
    }

    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str> {
        let start = range.start.get();
        let end = range.end.get().min(self.flat.len());
        assert!(
            start <= self.flat.len() && self.flat.is_char_boundary(start),
            "TextSource::slice start {start} is NOT a UTF-8 char boundary (range={start}..{end})"
        );
        assert!(
            self.flat.is_char_boundary(end),
            "TextSource::slice end {end} is NOT a UTF-8 char boundary (range={start}..{end}) in {:?}",
            &self.flat[start..self.flat.len().min(start + 40)]
        );
        self.rope.slice(range)
    }
}

fn char_boundaries(s: &str) -> Vec<usize> {
    let mut b: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    b.push(s.len());
    b
}

fn assert_tree_matches_fresh(
    seed: u64,
    step: usize,
    rope: &Rope,
    dialect: DialectFlags,
    reparse_tree: &SyntaxTree,
) {
    let fresh = SyntaxTree::parse(rope, dialect);
    assert_eq!(
        debug_tree(&reparse_tree.root(), rope),
        debug_tree(&fresh.root(), rope),
        "seed={seed:#x} step={step}: incremental SyntaxTree::reparse diverged from fresh parse!\ntext={:?}",
        rope.to_string()
    );
    let idx_reparse = BlockIndex::build(reparse_tree, rope);
    let idx_fresh = BlockIndex::build(&fresh, rope);
    assert_eq!(
        idx_reparse, idx_fresh,
        "seed={seed:#x} step={step}: BlockIndex diverged between reparse and fresh parse"
    );
    for blk in idx_reparse.blocks() {
        let parsed = BlockRef::parse(&blk.block_ref).expect("generated block_ref must parse");
        assert_eq!(
            idx_reparse.resolve(&parsed),
            BlockRefResolution::Exact(blk),
            "seed={seed:#x} step={step}: BlockRef roundtrip failed for {}",
            blk.block_ref
        );
    }
}

fn assert_protected_spans_preserved(
    seed: u64,
    step: usize,
    raw: &str,
    degraded: &str,
    protected: &[Range<usize>],
    block_ranges: &[Range<usize>],
) {
    for r in protected {
        let overlaps_custom_block = block_ranges
            .iter()
            .any(|b| b.start < r.end && r.start < b.end);
        if overlaps_custom_block {
            continue;
        }
        let slice = &raw[r.clone()];
        if slice.len() >= 4 {
            assert!(
                degraded.contains(slice),
                "seed={seed:#x} step={step}: degrade_markdown_for_export corrupted protected CST span {slice:?}!\nraw={raw:?}\ndegraded={degraded:?}"
            );
        }
    }
}

#[test]
fn multi_seed_incremental_cst_glossary_custom_syntax_and_lint_fuzzer() {
    let rules = sample_custom_rules();
    let compiled = CompiledSyntaxRules::compile(&rules);
    let dialect = DialectFlags::pica();
    let ws_glossary = vec![
        GlossaryEntry::simple("KV Cache", "键值缓存", GlossarySource::Workspace, None),
        GlossaryEntry::simple("语法树", "无损具体语法树", GlossarySource::Workspace, None),
    ];

    let block_pool = [
        "中文段落内容很长🙂包含很多多字节字符，并且引用 [[term:KV Cache|键值缓存]] 与 {{高亮}}。",
        "![图片](assets/{{keep_img}}/@user.png) 与 [链接](https://example.com/{{keep_url}}/@alice) 还有 <https://example.com/{{keep_auto}}>。",
        "[ref-link]: https://example.com/{{keep_ref}}/@bob \"标题\"\n\n参考 [ref-link]。",
        "行内代码 `{{keep_code}} @carol` 与反引号 <<a`b>> 和公式 ${{keep_math}}$。",
        "*[CST]: 无损具体语法树\n*[API]: 应用程序接口",
        "```rust\nlet keep_fence = \"{{keep_fence}} @dave\";\n```",
        ":::card 卡片标题 {{标签}}\n正文内容 **加粗** 与 `{{keep_in_card}}`\n:::",
        ":::banner 提示 {{重点}}",
        "| 列一 | 列二 |\n| --- | ---: |\n| 语法树 | KV Cache |\n| *斜体* | <<x`y>> |",
        "- 第一项   \n* 混合列表项 🙂\n+ 第三项",
        "> 引用段落\n> [[term:语法树]] 与 **中文（括号）**测试",
        "[^fn1]: 脚注正文 `code` 与 {{标注}}\n\n引用脚注[^fn1]。",
    ];

    let edit_snips = [
        "中文编辑🙂",
        "\r\n",
        "\n",
        "\r",
        "---",
        "+++",
        "```",
        "*[新术语]: 解释\n",
        "{{标}}",
        "<<a`b>>",
        "[x](https://example.com/{{u}})",
        "[[term:KV Cache]]",
        "   \n",
        "",
    ];

    for seed in [
        0x4A01_0001u64,
        0x4A01_0002u64,
        0x4A01_0003u64,
        0x4A01_0004u64,
    ] {
        let mut rng = Rng::new(seed);
        let eol = if rng.coin() { "\r\n" } else { "\n" };

        let mut initial = String::new();
        match rng.range(3) {
            0 => initial.push_str(&format!(
                "---{eol}title: 初始文档 🙂{eol}draft: false{eol}---{eol}{eol}"
            )),
            1 => initial.push_str(&format!("+++{eol}title = \"TOML 标题\"{eol}+++{eol}{eol}")),
            _ => {}
        }
        let n_blocks = 4 + rng.range(6);
        for _ in 0..n_blocks {
            let blk = block_pool[rng.range(block_pool.len())];
            initial.push_str(&blk.replace('\n', eol));
            initial.push_str(eol);
            initial.push_str(eol);
        }

        let mut rope = Rope::from(initial.as_str());
        let mut tree = SyntaxTree::parse(&rope, dialect);

        for step in 0..24 {
            let text = rope.to_string();
            let strict = StrictUtf8Source::new(&rope);

            // ORACLE 1: Incremental CST matches fresh parse + BlockRef roundtrip.
            assert_tree_matches_fresh(seed, step, &rope, dialect, &tree);

            // ORACLE 2: Glossary extraction NEVER violates TextSource UTF-8 boundaries
            // on CJK/emoji + `*[` blocks, and all extracted ranges are valid boundaries.
            let glossary = GlossaryIndex::extract(&tree, &strict, &ws_glossary);
            for block in &glossary.blocks {
                assert!(text.is_char_boundary(block.range.start.get()));
                assert!(text.is_char_boundary(block.range.end.get()));
                for entry in &block.entries {
                    if let Some(ref r) = entry.def_range {
                        assert!(text.is_char_boundary(r.start.get()));
                        assert!(text.is_char_boundary(r.end.get()));
                    }
                }
            }
            for occ in &glossary.term_refs {
                assert!(text.is_char_boundary(occ.range.start.get()));
                assert!(text.is_char_boundary(occ.range.end.get()));
            }
            let matches = glossary.find_term_matches(&text);
            let mut prev_end = 0;
            for m in &matches {
                assert!(m.start >= prev_end && m.start < m.end && m.end <= text.len());
                assert!(text.is_char_boundary(m.start) && text.is_char_boundary(m.end));
                prev_end = m.end;
            }

            // ORACLE 3: Custom syntax protected ranges + export degradation NEVER
            // corrupt code blocks, code spans, math, link/image URLs, or ref defs,
            // and InlineExportStrategy::Code with backticks produces valid code spans!
            let protected = collect_protected_ranges(&tree, &strict);
            for r in &protected {
                assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
            }
            let target = match step % 3 {
                0 => ExportDegradeTarget::Markdown,
                1 => ExportDegradeTarget::Html,
                _ => ExportDegradeTarget::Pdf,
            };
            let block_ranges: Vec<Range<usize>> = compiled
                .scan_blocks(&tree, &strict)
                .into_iter()
                .map(|m| m.byte_range)
                .collect();
            let degraded = degrade_markdown_for_export(&tree, &strict, &rules, target);
            assert_protected_spans_preserved(
                seed,
                step,
                &text,
                &degraded,
                &protected,
                &block_ranges,
            );
            assert!(
                !degraded.contains("**卡片标题 {**"),
                "seed={seed:#x} step={step}: custom block title with {{{{...}}}} was mutilated!\ndegraded={degraded:?}"
            );
            // If `<<a`b>>` was degraded in prose (outside protected ranges), verify
            // we emitted a valid double-backtick span `` ``a`b`` ``, never broken single backticks!
            if text.contains("<<a`b>>") && !degraded.contains("<<a`b>>") {
                assert!(
                    degraded.contains("``a`b``"),
                    "seed={seed:#x} step={step}: InlineExportStrategy::Code emitted broken backtick span!\ndegraded={degraded:?}"
                );
            }

            // ORACLE 4: Diagnostics + preferred lint/diagnostic edits are disjoint,
            // char-boundary valid, and apply cleanly to Rope without error!
            let diag_set = diagnostics_with_lints(&tree, &strict, &LintConfig::default());
            for edits_res in [
                preferred_lint_edits(&diag_set),
                preferred_diagnostic_edits(&diag_set),
            ] {
                let Ok(edits) = edits_res else {
                    continue;
                };
                let mut sorted_end = 0usize;
                for e in &edits {
                    assert!(e.range.start.get() >= sorted_end);
                    assert!(e.range.start <= e.range.end && e.range.end.get() <= text.len());
                    assert!(text.is_char_boundary(e.range.start.get()));
                    assert!(text.is_char_boundary(e.range.end.get()));
                    sorted_end = e.range.end.get();
                }
                if !edits.is_empty() {
                    let mut copy = rope.clone();
                    copy.apply_edits(&edits).unwrap_or_else(|err| {
                        panic!("seed={seed:#x} step={step}: preferred edits failed Rope::apply_edits: {err:?}")
                    });
                }
            }

            // ORACLE 5: Spell ranges are strictly sorted, char-boundary valid, and
            // skip_ranges never overlap checkable_spans.
            let spell_opts = SpellRangeOptions::default()
                .with_custom_syntax(&compiled)
                .with_glossary(&glossary);
            let spell = extract_spell_ranges(&tree, &strict, &spell_opts);
            let mut last_skip = 0;
            for r in &spell.skip_ranges {
                assert!(r.start >= last_skip && r.start < r.end && r.end <= text.len());
                assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
                last_skip = r.end;
            }
            for r in &spell.checkable_spans {
                assert!(r.start < r.end && r.end <= text.len());
                assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
                assert!(
                    !spell.overlaps_skip(r),
                    "seed={seed:#x} step={step}: checkable span {r:?} overlaps skip_ranges!"
                );
            }

            // Mutate document with a random valid char-boundary edit and incrementally reparse.
            let bounds = char_boundaries(&text);
            let a = rng.range(bounds.len());
            let b = rng.range(bounds.len());
            let (s_idx, e_idx) = if a <= b { (a, b) } else { (b, a) };
            let start = bounds[s_idx];
            // Keep edits localized most of the time so incremental reuse actually fires.
            let end = if rng.range(4) == 0 {
                bounds[e_idx]
            } else {
                bounds[(s_idx + rng.range(12)).min(bounds.len() - 1)]
            };
            let replacement = edit_snips[rng.range(edit_snips.len())];
            let edit = TextEdit::replace(
                BufferOffset::new(start)..BufferOffset::new(end),
                replacement,
            );
            let input_edit = InputEdit {
                start: BufferOffset::new(start),
                old_end: BufferOffset::new(end),
                new_end: BufferOffset::new(start + replacement.len()),
            };
            rope.apply_edits(&[edit]).expect("valid char-boundary edit");
            tree = tree.reparse(&rope, input_edit);

            // Sanity: top-level kinds stay valid.
            let _kinds: HashSet<SyntaxKind> = (0..tree.top_level_count())
                .filter_map(|i| tree.top_level_kind(i))
                .collect();
        }
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
