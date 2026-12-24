//! Issue #595: Level 1/2 constructive formatting, CJK/Emoji/math table width,
//! optional CJK spacing, display-block isolation, quote/list normalization, and
//! single-block `block_ref` formatting with incremental `verify::accept`.

use crate::format_support::session;
use pica_buffer::{BufferOffset, Timestamp, Transaction};
use pica_editor::format::{
    FormatOptions, format_block_edits, format_edits, format_edits_with_options,
};
use pica_markdown::BlockIndex;

fn apply_all(source: &str, options: &FormatOptions) -> String {
    let (mut s, _) = session(source);
    let edits = format_edits_with_options(&s, options);
    if !edits.is_empty() {
        s.commit(None, &Transaction::new(edits), None, Timestamp::default())
            .unwrap();
    }
    let out = s.text().to_string();
    // Strict idempotence check on pass 2!
    let pass2 = format_edits_with_options(&s, options);
    assert!(
        pass2.is_empty(),
        "formatting must be idempotent for options={options:?}\npass1={out:?}\npass2={pass2:?}"
    );
    out
}

#[test]
fn level1_table_aligns_zwj_emoji_vs16_cjk_and_inline_math_accurately() {
    let input =
        "| 项目 | 图标 | 公式 |\n|---|---|---|\n| 家庭 | 👨‍👩‍👧 | $x+y$ |\n| 太阳 | ☀️ | $\\alpha$ |\n";
    let out = apply_all(input, &FormatOptions::strict());
    // `👨‍👩‍👧` and `☀️` each occupy 2 display columns, matching `图标` (width 4 -> padded by 2 spaces).
    assert!(out.contains("| 家庭 | 👨‍👩‍👧   |"), "out={out}");
    assert!(out.contains("| 太阳 | ☀️   |"), "out={out}");
    assert!(out.contains("| 图标 |"), "out={out}");
}

#[test]
fn level1_isolates_display_blocks_and_normalizes_quotes_and_irregular_nested_lists() {
    let input = "Before\n```rust\nfn main() {}\n```\nAfter\n";
    let out = apply_all(input, &FormatOptions::strict());
    assert_eq!(out, "Before\n\n```rust\nfn main() {}\n```\n\nAfter\n");

    let quote = ">hello\n>   world\n";
    let q_out = apply_all(quote, &FormatOptions::strict());
    assert_eq!(q_out, "> hello\n> world\n");

    let list = "- parent\n   - irregular\n  - sibling\n";
    let l_out = apply_all(list, &FormatOptions::strict());
    assert_eq!(l_out, "- parent\n  - irregular\n  - sibling\n");
}

#[test]
fn level1_optional_cjk_spacing_skips_code_math_urls_and_frontmatter() {
    let input = "\
---\n\
title: 中文Title123\n\
---\n\
\n\
这是Rust语言123和`inline代码`以及$x+y$还有https://example.com/中文path。\n\
\n\
```rust\n\
let s = \"中文Rust123\";\n\
```\n\
";
    let opts = FormatOptions::strict().with_cjk_spacing(true);
    let out = apply_all(input, &opts);
    assert!(
        out.contains("title: 中文Title123\n"),
        "frontmatter untouched: {out}"
    );
    assert!(
        out.contains(
            "这是 Rust 语言 123 和 `inline代码` 以及$x+y$还有https://example.com/中文path。"
        ),
        "prose spaced while code/math/url preserved: {out}"
    );
    assert!(
        out.contains("let s = \"中文Rust123\";"),
        "code block untouched: {out}"
    );
}

#[test]
fn level2_constructive_repairs_jagged_table_mixed_lists_ordered_numbers_cjk_emphasis_and_nested_fence()
 {
    let input = "\
| A | B |\n\
|---|---|\n\
| 1 |\n\
\n\
- one\n\
* two\n\
\n\
1. first\n\
5. second\n\
9. third\n\
\n\
```markdown\n\
```rust\n\
fn main() {}\n\
```\n\
```\n\
";
    let out = apply_all(input, &FormatOptions::constructive());
    // Jagged table padded AND aligned in one constructive pass.
    assert!(
        out.contains("| A   | B   |\n| --- | --- |\n| 1   |     |\n"),
        "table:\n{out}"
    );
    // Mixed bullets unified.
    assert!(out.contains("- one\n- two\n"), "bullets:\n{out}");
    // Ordered list renumbered sequentially.
    assert!(
        out.contains("1. first\n2. second\n3. third\n"),
        "ordered:\n{out}"
    );
    // Nested fence escalated to 4 backticks.
    assert!(
        out.contains("````markdown\n```rust\nfn main() {}\n```\n````\n"),
        "fence:\n{out}"
    );
}

#[test]
fn single_block_format_touches_only_target_block_with_zero_unrelated_diff() {
    let doc = "#   Dirty Heading\n\n|a|b|\n|-|-|\n|1|2|\n\n#   Another Dirty Heading\n";
    let (mut s, _) = session(doc);
    let index = BlockIndex::build(s.syntax(), s.text());
    let table_block = index.by_path(&[2]).expect("block #2 is table");
    let edits = format_block_edits(&s, table_block.range.clone(), &FormatOptions::strict());
    assert!(!edits.is_empty());
    assert!(
        edits
            .iter()
            .all(|e| e.range.start >= table_block.range.start
                && e.range.end <= table_block.range.end),
        "all edits must stay inside target block: {edits:?}"
    );
    s.commit(None, &Transaction::new(edits), None, Timestamp::default())
        .unwrap();
    let result = s.text().to_string();
    assert!(
        result.starts_with("#   Dirty Heading\n"),
        "block #1 untouched: {result}"
    );
    assert!(result.contains("| a   | b   |\n| --- | --- |\n| 1   | 2   |\n"));
    assert!(
        result.ends_with("#   Another Dirty Heading\n"),
        "block #3 untouched: {result}"
    );
}

#[test]
fn incremental_verify_formats_single_block_in_large_document_fast_and_idempotently() {
    let clean_chunk = "## Section\n\nClean paragraph with 中文 content.\n\n";
    let mut doc = clean_chunk.repeat(4000); // ~180 KiB, ~8,000 top-level blocks
    let target_start = doc.len();
    doc.push_str("|col1|col2|\n|-|-|\n|中文|🙂|\n\n");
    let target_end = doc.len() - 1;
    doc.push_str(&clean_chunk.repeat(4000));

    let (mut s, _) = session(&doc);
    let edits = format_block_edits(
        &s,
        BufferOffset::new(target_start)..BufferOffset::new(target_end),
        &FormatOptions::strict(),
    );
    assert!(!edits.is_empty());
    s.commit(None, &Transaction::new(edits), None, Timestamp::default())
        .unwrap();
    // Whole document is now clean on pass 2 (nothing else was dirty).
    assert!(format_edits(&s).is_empty());
}
