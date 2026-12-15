//! Integration tests for lossless CST spellcheck skip ranges, natural-language
//! prose spans, false-positive filters, and CJK/English heuristics.

use std::ops::Range;

use pica_buffer::{BufferOffset, InputEdit, Rope};
use pica_markdown::{
    CompiledSyntaxRules, CustomBlockKind, CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet,
    DialectFlags, DocumentSpellRanges, ENGLISH_ANCHOR_SILENCE_THRESHOLD, GlossaryEntry,
    GlossaryIndex, GlossarySource, InlineExportStrategy, SpellRangeOptions, SyntaxTree,
    damerau_levenshtein_distance, english_anchor_ratio, extract_block_spell_ranges,
    extract_spell_ranges, is_code_like_identifier, is_ignorable_token, range_overlaps_any,
    rank_suggestions, should_silence_non_english_prose,
};

fn assert_range_invariants(doc: &str, result: &DocumentSpellRanges) {
    // 1. Document skip_ranges: valid UTF-8 boundaries, non-empty, strictly sorted & merged.
    for r in &result.skip_ranges {
        assert!(r.start < r.end, "empty skip range: {r:?}");
        assert!(r.end <= doc.len(), "skip range out of bounds: {r:?}");
        assert!(
            doc.is_char_boundary(r.start) && doc.is_char_boundary(r.end),
            "skip range not on UTF-8 boundary: {r:?}"
        );
    }
    for win in result.skip_ranges.windows(2) {
        assert!(
            win[0].end < win[1].start,
            "skip ranges not strictly merged/sorted: {:?} vs {:?}",
            win[0],
            win[1]
        );
    }

    // 2. Document checkable_spans: valid UTF-8 boundaries, non-empty, strictly ordered,
    //    disjoint from skip_ranges.
    for r in &result.checkable_spans {
        assert!(r.start < r.end, "empty checkable span: {r:?}");
        assert!(r.end <= doc.len(), "checkable span out of bounds: {r:?}");
        assert!(
            doc.is_char_boundary(r.start) && doc.is_char_boundary(r.end),
            "checkable span not on UTF-8 boundary: {r:?}"
        );
        assert!(
            !range_overlaps_any(&result.skip_ranges, r),
            "checkable span {r:?} ({:?}) overlaps skip_ranges",
            &doc[r.clone()]
        );
    }
    for win in result.checkable_spans.windows(2) {
        assert!(
            win[0].end <= win[1].start,
            "checkable spans not sorted/disjoint: {:?} vs {:?}",
            win[0],
            win[1]
        );
    }

    // 3. Per-block invariants and block-relative conversions.
    for block in &result.blocks {
        let block_text = &doc[block.block_range.clone()];
        for r in &block.skip_ranges {
            assert!(
                r.start >= block.block_range.start && r.end <= block.block_range.end,
                "block skip {r:?} outside block {:?}",
                block.block_range
            );
        }
        for r in block.block_relative_skip_ranges() {
            assert!(
                block_text.is_char_boundary(r.start) && block_text.is_char_boundary(r.end),
                "block-relative skip not on UTF-8 boundary: {r:?}"
            );
        }
        for r in block.block_relative_checkable_spans() {
            assert!(
                block_text.is_char_boundary(r.start) && block_text.is_char_boundary(r.end),
                "block-relative checkable not on UTF-8 boundary: {r:?}"
            );
        }
    }
}

fn find_exact(doc: &str, needle: &str) -> Range<usize> {
    let Some(start) = doc.find(needle) else {
        assert!(doc.contains(needle), "needle not found: {needle:?}");
        return 0..0;
    };
    start..(start + needle.len())
}

fn assert_fully_skipped(doc: &str, result: &DocumentSpellRanges, needle: &str) {
    let range = find_exact(doc, needle);
    assert!(
        !result
            .checkable_spans
            .iter()
            .any(|s| s.start < range.end && range.start < s.end),
        "expected ZERO checkable bytes inside {needle:?} ({range:?}), checkable={:?}",
        result
            .checkable_spans
            .iter()
            .map(|r| (r.clone(), &doc[r.clone()]))
            .collect::<Vec<_>>()
    );
    // Verify every byte in `range` is covered by `result.skip_ranges`.
    let mut covered = range.start;
    for skip in &result.skip_ranges {
        if skip.end <= covered {
            continue;
        }
        if skip.start > covered {
            break;
        }
        covered = covered.max(skip.end);
        if covered >= range.end {
            break;
        }
    }
    assert!(
        covered >= range.end,
        "expected {needle:?} ({range:?}) to be 100% covered by skip_ranges (covered up to {covered}), skips={:?}",
        result.skip_ranges
    );
}

fn assert_checkable_contains(doc: &str, result: &DocumentSpellRanges, needle: &str) {
    let range = find_exact(doc, needle);
    assert!(
        result
            .checkable_spans
            .iter()
            .any(|s| s.start <= range.start && range.end <= s.end),
        "expected {needle:?} ({range:?}) inside a checkable span; spans={:?}",
        result
            .checkable_spans
            .iter()
            .map(|r| (r.clone(), &doc[r.clone()]))
            .collect::<Vec<_>>()
    );
}

#[test]
fn skips_all_code_math_frontmatter_html_links_and_technical_tokens() {
    let doc = concat!(
        "---\n",
        "title: FrontmatterMisspeling\n",
        "tags: [rust_lang, pica_core]\n",
        "---\n\n",
        "# Heading With Misspeling\n\n",
        "Plain prose with `inline_cod_typo`, $x_i + \\alpha$, $$\\sum_i y_i$$, and \\(\\beta + \\gamma\\) here.\n\n",
        "```rust\n",
        "fn mispeled_fn() { let teh = 1; }\n",
        "```\n\n",
        "```mermaid\n",
        "graph TD;\n",
        "  A[MispeledNode] --> B[EndNode];\n",
        "```\n\n",
        "    indented_code_misspeling = 42\n",
        "    another_indented_line()\n\n",
        "$$\n",
        "\\int_0^1 f(x)\\,dx = \\text{mathblock_typo}\n",
        "$$\n\n",
        "\\[\n",
        "E = mc^2 + \\text{bracket_math_typo}\n",
        "\\]\n\n",
        "\\[ \\nabla \\cdot E = \\rho \\]\n\n",
        "<div class=\"raw_html_typo\">\n",
        "  <span>inside_html_block</span>\n",
        "</div>\n\n",
        "<!-- html_comment_misspeling -->\n\n",
        "Inline HTML <span data-x=\"attr_typo\">visible prose</span> <!-- inline_comment_typo --> ok.\n\n",
        "Links [visible link text](https://example.com/bad_url_typo \"title_typo\"), ",
        "![alt caption](./foo/bar.png), <https://autolink.example.org/typo>, ",
        "and https://extended.example.org/path.\n\n",
        "Paths ./foo/bar.png, /usr/local/bin, crates/pica-ui/src/lib.rs, and C:\\Users\\alice\\notes.md stay skipped while and/or stays prose.\n\n",
        "Mentions @octocat and @alice_dev, commit 76a81aa and deadbeef01, semver v1.2.3-beta.1, hex 0xDEAD_BEEF, compound non-blocking, and defaced word.\n\n",
        "Identifiers snake_case_ident, camelCaseIdent, UPPER_SNAKE_CONST, SyntaxTree, and El::spellcheck_skip.\n\n",
        ":::tip Custom Title {columns=2 border_radius=8}\n",
        "Body inside custom fence with teh typo.\n",
        ":::\n\n",
        "Glossary ref [[term:CST]] and [[term:KV Cache|Key Cache]] in prose.\n\n",
        "[^fn1]: Footnote prose with `fn_code`.\n\n",
        "[ref]: https://reference.example.com/ref_typo \"ref_title\"\n",
    );

    let tree = SyntaxTree::parse(doc, DialectFlags::pica());
    let res = extract_spell_ranges(&tree, doc, &SpellRangeOptions::default());
    assert_range_invariants(doc, &res);

    // Must be 100% skipped (zero false-check bytes).
    for skipped in [
        "title: FrontmatterMisspeling",
        "tags: [rust_lang, pica_core]",
        "`inline_cod_typo`",
        "$x_i + \\alpha$",
        "$$\\sum_i y_i$$",
        "\\(\\beta + \\gamma\\)",
        "fn mispeled_fn() { let teh = 1; }",
        "A[MispeledNode] --> B[EndNode];",
        "indented_code_misspeling = 42",
        "\\int_0^1 f(x)\\,dx = \\text{mathblock_typo}",
        "E = mc^2 + \\text{bracket_math_typo}",
        "\\[ \\nabla \\cdot E = \\rho \\]",
        "<div class=\"raw_html_typo\">",
        "<span>inside_html_block</span>",
        "<!-- html_comment_misspeling -->",
        "<span data-x=\"attr_typo\">",
        "</span>",
        "<!-- inline_comment_typo -->",
        "https://example.com/bad_url_typo",
        "./foo/bar.png",
        "<https://autolink.example.org/typo>",
        "https://extended.example.org/path",
        "/usr/local/bin",
        "crates/pica-ui/src/lib.rs",
        "C:\\Users\\alice\\notes.md",
        "@octocat",
        "@alice_dev",
        "76a81aa",
        "deadbeef01",
        "v1.2.3-beta.1",
        "0xDEAD_BEEF",
        "non-blocking",
        "snake_case_ident",
        "camelCaseIdent",
        "UPPER_SNAKE_CONST",
        "SyntaxTree",
        "El::spellcheck_skip",
        ":::tip",
        "{columns=2 border_radius=8}",
        ":::\n",
        "[[term:CST]]",
        "[[term:KV Cache|Key Cache]]",
        "[^fn1]:",
        "`fn_code`",
        "[ref]: https://reference.example.com/ref_typo \"ref_title\"",
    ] {
        // Trim trailing newline for closing `:::` lookup while keeping exact check.
        let needle = skipped.trim_end_matches('\n');
        assert_fully_skipped(doc, &res, needle);
    }

    // Natural-language prose MUST remain checkable.
    for prose in [
        "Heading With Misspeling",
        "Plain prose with",
        "visible prose",
        "visible link text",
        "alt caption",
        "and/or stays prose.",
        "defaced word.",
        "Custom Title",
        "Body inside custom fence with teh typo.",
        "Footnote prose with",
    ] {
        assert_checkable_contains(doc, &res, prose);
    }
}

#[test]
fn skips_toml_frontmatter_completely() {
    let doc = "+++\ntitle = \"TomlMisspeling\"\ndraft = true\n+++\n\nThis paragraph is real English prose.\n";
    let tree = SyntaxTree::parse(doc, DialectFlags::pica());
    let res = extract_spell_ranges(&tree, doc, &SpellRangeOptions::default());
    assert_range_invariants(doc, &res);

    assert_fully_skipped(doc, &res, "title = \"TomlMisspeling\"");
    assert_checkable_contains(doc, &res, "This paragraph is real English prose.");
}

#[test]
fn skips_custom_inline_delimiters_and_glossary_matches() {
    let mut ruleset = CustomSyntaxRuleSet::default();
    ruleset.inline.push(CustomInlineRule {
        id: "badge".into(),
        name: "Badge".into(),
        enabled: true,
        start: Some("{{".into()),
        end: Some("}}".into()),
        pattern: None,
        export: InlineExportStrategy::PlainText,
        ..CustomInlineRule::default()
    });
    ruleset.inline.push(CustomInlineRule {
        id: "kbd_code".into(),
        name: "Keycap".into(),
        enabled: true,
        start: Some("<<".into()),
        end: Some(">>".into()),
        pattern: None,
        export: InlineExportStrategy::Code,
        ..CustomInlineRule::default()
    });
    ruleset.block.push(CustomBlockRule {
        id: "tip".into(),
        name: "Tip".into(),
        enabled: true,
        kind: CustomBlockKind::Fenced,
        fence_type: "tip".into(),
        export: pica_markdown::BlockExportStrategy::Blockquote,
        ..CustomBlockRule::default()
    });
    let compiled = CompiledSyntaxRules::compile(&ruleset);

    let doc = concat!(
        "We support {{highlighted prose}} and <<Cmd+K>> with PicaTerm and KV Cache in notes.\n\n",
        "*[PicaTerm]: Custom glossary term defined in this document.\n",
    );
    let tree = SyntaxTree::parse(doc, DialectFlags::pica());
    let ws_glossary = vec![GlossaryEntry::simple(
        "KV Cache",
        "Key-value cache for transformer inference.",
        GlossarySource::Workspace,
        None,
    )];
    let glossary = GlossaryIndex::extract(&tree, doc, &ws_glossary);

    let opts = SpellRangeOptions::default()
        .with_custom_syntax(&compiled)
        .with_glossary(&glossary);
    let res = extract_spell_ranges(&tree, doc, &opts);
    assert_range_invariants(doc, &res);

    // Custom delimiters `{{` and `}}` skipped, inner prose stays checkable.
    assert_fully_skipped(doc, &res, "{{");
    assert_fully_skipped(doc, &res, "}}");
    assert_checkable_contains(doc, &res, "highlighted prose");

    // `InlineExportStrategy::Code` skips the entire custom inline span `<<Cmd+K>>`.
    assert_fully_skipped(doc, &res, "<<Cmd+K>>");

    // Glossary term matches in prose AND `*[PicaTerm]:` definition prefix are skipped.
    assert_fully_skipped(doc, &res, "PicaTerm");
    assert_fully_skipped(doc, &res, "KV Cache");
    assert_fully_skipped(doc, &res, "*[PicaTerm]:");
    assert_checkable_contains(doc, &res, "Custom glossary term defined in this document.");
}

#[test]
fn silences_cjk_dominant_paragraphs_and_checks_english_majority() {
    let doc = concat!(
        "这是一段纯中文技术笔记，讨论 Rust、CST、Rope 与 GFM 扩展，以及 API 和 CLI 设计方案。\n\n",
        "这是一段中文说明文档，里面只出现了 this is a test 四个英文词，其余全是中文正文，应当被自动静默。\n\n",
        "This paragraph is written in English and mentions 中文 once, with a teh typo that must be checked.\n\n",
        "Pure English prose with no CJK characters and a recieve spelling mistake.\n",
    );

    let tree = SyntaxTree::parse(doc, DialectFlags::pica());
    let res = extract_spell_ranges(&tree, doc, &SpellRangeOptions::default());
    assert_range_invariants(doc, &res);

    let paragraphs: Vec<_> = res
        .blocks
        .iter()
        .filter(|b| !doc[b.block_range.clone()].trim().is_empty())
        .collect();
    assert_eq!(paragraphs.len(), 4);

    // Paragraph 0 & 1: Chinese-dominant (< 35% English anchor ratio) -> silenced.
    assert!(paragraphs[0].silenced_non_english);
    assert!(paragraphs[0].checkable_spans.is_empty());
    assert!(paragraphs[1].silenced_non_english);
    assert!(paragraphs[1].checkable_spans.is_empty());

    // Paragraph 2: Majority English with occasional CJK -> checked.
    assert!(!paragraphs[2].silenced_non_english);
    assert!(!paragraphs[2].checkable_spans.is_empty());
    assert_checkable_contains(doc, &res, "teh typo that must be checked.");

    // Paragraph 3: Pure English -> checked.
    assert!(!paragraphs[3].silenced_non_english);
    assert_checkable_contains(doc, &res, "recieve spelling mistake.");

    // Verify direct heuristic helpers.
    assert!(
        english_anchor_ratio("本文使用 Rust 和 API 实现增量解析。")
            < ENGLISH_ANCHOR_SILENCE_THRESHOLD
    );
    assert!(should_silence_non_english_prose(
        "本文使用 Rust 和 API 实现增量解析。"
    ));
    assert!(
        english_anchor_ratio("This sentence is mostly English with 中文 inside.")
            >= ENGLISH_ANCHOR_SILENCE_THRESHOLD
    );
    assert!(!should_silence_non_english_prose(
        "This sentence is mostly English with 中文 inside."
    ));

    // Disabling non-English silencing checks all paragraphs.
    let unsilenced = extract_spell_ranges(
        &tree,
        doc,
        &SpellRangeOptions::default().with_silence_non_english_prose(false),
    );
    assert_range_invariants(doc, &unsilenced);
    assert!(unsilenced.blocks.iter().all(|b| !b.silenced_non_english));
    assert_checkable_contains(doc, &unsilenced, "这是一段纯中文技术笔记");
}

#[test]
fn utf8_cjk_emoji_crlf_and_unaligned_extra_protected_safety() {
    let doc = concat!(
        "\u{feff}# 🚀 Release v1.2.3-beta.1\r\n",
        "\r\n",
        "This English sentence includes emoji 👨‍👩‍👧‍👦 and 中文 plus @alice_dev and ./img/pic.png!\r\n",
        "\r\n",
        "> [!NOTE] Callout title with 🚀\r\n",
        "> Paragraph inside callout with **bold** and _italic_.\r\n",
        "\r\n",
        "| Col One | Col Two |\r\n",
        "| --- | ---: |\r\n",
        "| Hello 🌍 | `code_cell` |\r\n",
    );

    // Intentionally pass a mid-UTF-8-char range inside `中文` to verify safe snapping.
    let zh_start = doc.find("中文").unwrap();
    let mid_utf8 = (zh_start + 1)..(zh_start + 5);
    let extra = [mid_utf8];

    let tree = SyntaxTree::parse(doc, DialectFlags::pica());
    let opts = SpellRangeOptions::default().with_extra_protected(&extra);
    let res = extract_spell_ranges(&tree, doc, &opts);
    assert_range_invariants(doc, &res);

    assert_fully_skipped(doc, &res, "v1.2.3-beta.1");
    assert_fully_skipped(doc, &res, "@alice_dev");
    assert_fully_skipped(doc, &res, "./img/pic.png");
    assert_fully_skipped(doc, &res, "中文");
    assert_fully_skipped(doc, &res, "`code_cell`");
    assert_fully_skipped(doc, &res, "[!NOTE]");
    assert_checkable_contains(doc, &res, "Callout title with 🚀");
    assert_checkable_contains(doc, &res, "bold");
    assert_checkable_contains(doc, &res, "italic");
    assert_checkable_contains(doc, &res, "Hello 🌍");

    // Spans never cross paragraph/block boundaries.
    for span in &res.checkable_spans {
        let text = &doc[span.clone()];
        assert!(
            !text.contains("\r\n\r\n") && !text.contains("\n\n"),
            "checkable span crossed paragraph boundary: {text:?}"
        );
    }
}

#[test]
fn incremental_reparse_matches_fresh_parse_identically() {
    let initial = concat!(
        "---\n",
        "title: Demo\n",
        "---\n\n",
        "# Title\n\n",
        "This is a teh paragraph with `code_span` and $a + b$.\n\n",
        "这是一个中文段落，包含 Rust 和 API。\n\n",
        "```rust\n",
        "let x = 1;\n",
        "```\n\n",
        "Final paragraph with @dev and 76a81aa.\n",
    );

    let mut rope = Rope::from(initial);
    let mut tree = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());
    let opts = SpellRangeOptions::default();

    assert_eq!(
        extract_spell_ranges(&tree, &rope.reader(), &opts),
        extract_spell_ranges(
            &SyntaxTree::parse(&rope.reader(), DialectFlags::pica()),
            &rope.reader(),
            &opts,
        )
    );

    // Sequence of edits: fix a word, insert inline code, add a new English paragraph, delete math.
    let edits: Vec<(&str, &str)> = vec![
        ("teh", "the"),
        ("paragraph with", "paragraph `inserted_code` with"),
        ("API。", "API 和 SDK。"),
        (
            "76a81aa.",
            "76a81aa.\n\nAnother new English paragraph with v2.0.0-rc.1.\n",
        ),
    ];

    for (target, replacement) in edits {
        let current = rope.to_string();
        let start = current.find(target).unwrap();
        let old_end = start + target.len();
        let new_end = start + replacement.len();
        let edit = InputEdit {
            start: BufferOffset::new(start),
            old_end: BufferOffset::new(old_end),
            new_end: BufferOffset::new(new_end),
        };
        let mut next_text = current;
        next_text.replace_range(start..old_end, replacement);
        rope = Rope::from(next_text.as_str());
        tree = tree.reparse(&rope.reader(), edit);

        let fresh = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());
        let inc_ranges = extract_spell_ranges(&tree, &rope.reader(), &opts);
        let fresh_ranges = extract_spell_ranges(&fresh, &rope.reader(), &opts);
        assert_range_invariants(&next_text, &inc_ranges);
        assert_eq!(inc_ranges, fresh_ranges);

        // Per-block API must match document blocks identically.
        for idx in 0..tree.top_level_count() {
            assert_eq!(
                extract_block_spell_ranges(&tree, &rope.reader(), idx, &opts),
                inc_ranges.blocks.get(idx).cloned()
            );
        }
    }
}

#[test]
fn skip_code_identifiers_toggle_and_suggestion_ranking() {
    let doc = "Check snake_case_var and camelCaseVar in this sentence.\n";
    let tree = SyntaxTree::parse(doc, DialectFlags::pica());

    let skipped = extract_spell_ranges(&tree, doc, &SpellRangeOptions::default());
    assert_fully_skipped(doc, &skipped, "snake_case_var");
    assert_fully_skipped(doc, &skipped, "camelCaseVar");

    let kept = extract_spell_ranges(
        &tree,
        doc,
        &SpellRangeOptions::default().with_skip_code_identifiers(false),
    );
    assert_checkable_contains(doc, &kept, "snake_case_var");
    assert_checkable_contains(doc, &kept, "camelCaseVar");

    assert!(is_ignorable_token("v1.2.3-beta.1"));
    assert!(is_ignorable_token("76a81aa"));
    assert!(is_code_like_identifier("UPPER_SNAKE_CASE"));

    assert_eq!(damerau_levenshtein_distance("recieve", "receive"), 1);
    assert_eq!(damerau_levenshtein_distance("teh", "the"), 1);
    let ranked = rank_suggestions(
        "recieve",
        &[
            "relieve".to_owned(),
            "deceive".to_owned(),
            "receive".to_owned(),
            "received".to_owned(),
        ],
    );
    assert_eq!(ranked.first().map(String::as_str), Some("receive"));
}

#[test]
fn unclosed_fences_and_multilingual_lists_behave_cleanly() {
    let unclosed = "Prose before fence.\n\n```rust\nlet mispeled_unclosed = 1;\n";
    let tree = SyntaxTree::parse(unclosed, DialectFlags::pica());
    let res = extract_spell_ranges(&tree, unclosed, &SpellRangeOptions::default());
    assert_range_invariants(unclosed, &res);
    assert_checkable_contains(unclosed, &res, "Prose before fence.");
    assert_fully_skipped(unclosed, &res, "let mispeled_unclosed = 1;");

    let mixed_list = concat!(
        "- 这是第一条中文列表项，包含 Rust 和 API 术语。\n",
        "- This second list item is English prose with a teh typo.\n",
        "- これは日本語の段落です。Rust と API を使います。\n",
        "- 한국어 문서 테스트입니다. API 호출을 확인합니다.\n",
        "- Это текст на русском языке с упоминанием Rust и API.\n",
    );
    let tree = SyntaxTree::parse(mixed_list, DialectFlags::pica());
    let res = extract_spell_ranges(&tree, mixed_list, &SpellRangeOptions::default());
    assert_range_invariants(mixed_list, &res);

    assert_fully_skipped(
        mixed_list,
        &res,
        "这是第一条中文列表项，包含 Rust 和 API 术语。",
    );
    assert_fully_skipped(
        mixed_list,
        &res,
        "これは日本語の段落です。Rust と API を使います。",
    );
    assert_fully_skipped(
        mixed_list,
        &res,
        "한국어 문서 테스트입니다. API 호출을 확인합니다.",
    );
    assert_fully_skipped(
        mixed_list,
        &res,
        "Это текст на русском языке с упоминанием Rust и API.",
    );
    assert_checkable_contains(
        mixed_list,
        &res,
        "This second list item is English prose with a teh typo.",
    );
}

proptest::proptest! {
    #[test]
    fn arbitrary_markdown_always_satisfies_utf8_and_disjoint_invariants(
        text in "[#*_`~$\\-=+.:|<>\\[\\]()!^&;'\"\\\\/@ \t\r\na-zA-Z0-9中🙂\u{301}\u{feff}]{0,240}"
    ) {
        let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
        let opts = SpellRangeOptions::default();
        let res = extract_spell_ranges(&tree, text.as_str(), &opts);
        assert_range_invariants(&text, &res);
    }
}
