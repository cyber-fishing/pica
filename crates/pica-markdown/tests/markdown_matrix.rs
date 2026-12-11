//! Layer 1 — Complete Markdown parser syntax matrix, CommonMark 652/652 sanity,
//! GFM / Pica dialect flag isolation, deep nested combinations, lossless CST
//! roundtrip, and incremental-vs-full CST isomorphism (#493).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{assert_lossless, find_all, first_difference, spec_examples, text_of};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::frontmatter::{Frontmatter, FrontmatterFormat};
use pica_markdown::{
    CompiledSyntaxRules, CustomBlockRule, CustomSyntaxRuleSet, DialectFlags, GlossaryIndex,
    HtmlOptions, InputEdit, NodeFlags, RawHtml, RedNode, SyntaxKind, SyntaxTree, UrlPolicy,
    debug_tree, decode_reference, render_html,
};

fn count_block_kind(node: &RedNode, kind: SyntaxKind) -> usize {
    let mut count = usize::from(node.kind() == kind);
    for child in node.child_nodes() {
        count += count_block_kind(&child, kind);
    }
    count
}

fn count_inline_kind(tree: &SyntaxTree, rope: &Rope, kind: SyntaxKind) -> usize {
    let mut total = 0;
    for ic in find_all(&tree.root(), SyntaxKind::InlineContent) {
        let resolved = tree.inline(rope, &ic);
        total += count_block_kind(&resolved, kind);
    }
    total
}

fn max_depth_of(node: &RedNode, kind: SyntaxKind) -> usize {
    let here = usize::from(node.kind() == kind);
    let child_max = node
        .child_nodes()
        .map(|c| max_depth_of(&c, kind))
        .max()
        .unwrap_or(0);
    here + child_max
}

fn snap_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

fn assert_resolved_inlines_lossless(tree: &SyntaxTree, rope: &Rope, label: &str) {
    for ic in find_all(&tree.root(), SyntaxKind::InlineContent) {
        let resolved = tree.inline(rope, &ic);
        let expected = rope.slice(ic.range()).into_owned();
        let rebuilt: String = resolved
            .descendant_tokens()
            .iter()
            .map(|t| rope.slice(t.range()).into_owned())
            .collect();
        assert_eq!(
            rebuilt, expected,
            "[{label}] resolved inline CST failed lossless concatenation"
        );
    }
}

fn assert_trees_isomorphic(
    inc: &SyntaxTree,
    full: &SyntaxTree,
    rope: &Rope,
    label: &str,
    edit_desc: &str,
) {
    let text = rope.to_string();
    assert_lossless(inc, &text);
    assert_resolved_inlines_lossless(inc, rope, label);

    assert_eq!(
        inc.green(),
        full.green(),
        "[{label}] ({edit_desc}) incremental green tree diverged from fresh full parse:\n{}",
        first_difference(inc, full, &text)
    );
    assert_eq!(
        debug_tree(&inc.root(), rope),
        debug_tree(&full.root(), rope),
        "[{label}] ({edit_desc}) debug_tree diverged"
    );
    assert_eq!(
        inc.references(),
        full.references(),
        "[{label}] ({edit_desc}) reference index diverged"
    );

    let inc_inlines = find_all(&inc.root(), SyntaxKind::InlineContent);
    let full_inlines = find_all(&full.root(), SyntaxKind::InlineContent);
    assert_eq!(
        inc_inlines.len(),
        full_inlines.len(),
        "[{label}] ({edit_desc}) InlineContent count diverged"
    );
    for (i_ic, f_ic) in inc_inlines.iter().zip(full_inlines.iter()) {
        assert_eq!(
            debug_tree(&inc.inline(rope, i_ic), rope),
            debug_tree(&full.inline(rope, f_ic), rope),
            "[{label}] ({edit_desc}) resolved inline CST diverged at {:?}",
            i_ic.range()
        );
    }
}

/// Asserts BOTH lossless CST concatenation (block + resolved inlines) AND
/// incremental-vs-full structural isomorphism across single-char insert
/// (ASCII + CJK), single-char delete, and newline insert edits at multiple offsets.
fn assert_matrix_invariants(label: &str, source: &str, dialect: DialectFlags) {
    let rope = Rope::from(source);
    let base = SyntaxTree::parse(&rope, dialect);
    assert_lossless(&base, source);
    assert_resolved_inlines_lossless(&base, &rope, label);

    let len = source.len();
    let mut probe_points = vec![
        0,
        snap_char_boundary(source, len / 4),
        snap_char_boundary(source, len / 2),
        snap_char_boundary(source, (len * 3) / 4),
        len,
    ];
    probe_points.sort_unstable();
    probe_points.dedup();

    for &at in &probe_points {
        // 1. Single-char ASCII insert
        for (tag, insertion) in [
            ("insert-ascii", "x"),
            ("insert-cjk", "中"),
            ("insert-newline", "\n"),
        ] {
            let mut edited = rope.clone();
            let start = BufferOffset::new(at);
            edited.replace(start..start, insertion).unwrap();
            let inc = base.reparse(
                &edited,
                InputEdit {
                    start,
                    old_end: start,
                    new_end: start + insertion.len(),
                },
            );
            let full = SyntaxTree::parse(&edited, dialect);
            assert_trees_isomorphic(&inc, &full, &edited, label, &format!("{tag}@{at}"));
        }

        // 2. Single-char delete (when a character exists at `at`)
        if at < len
            && let Some(ch) = source[at..].chars().next()
        {
            let ch_len = ch.len_utf8();
            let mut edited = rope.clone();
            let start = BufferOffset::new(at);
            let old_end = start + ch_len;
            edited.replace(start..old_end, "").unwrap();
            let inc = base.reparse(
                &edited,
                InputEdit {
                    start,
                    old_end,
                    new_end: start,
                },
            );
            let full = SyntaxTree::parse(&edited, dialect);
            assert_trees_isomorphic(&inc, &full, &edited, label, &format!("delete-char@{at}"));
        }
    }
}

#[test]
fn commonmark_652_conformance_and_lossless_cst_sanity() {
    let examples = spec_examples();
    assert_eq!(
        examples.len(),
        652,
        "CommonMark 0.31.2 corpus has 652 cases"
    );
    let options = HtmlOptions {
        raw_html: RawHtml::Passthrough,
        urls: UrlPolicy::AsWritten,
    };
    let cm = DialectFlags::commonmark();
    let mut failures = Vec::new();
    for example in &examples {
        let tree = SyntaxTree::parse(example.markdown.as_str(), cm);
        assert_lossless(&tree, &example.markdown);
        let html = render_html(&tree, example.markdown.as_str(), options);
        if html != example.html {
            failures.push(example.number);
        }
    }
    assert!(
        failures.is_empty(),
        "CommonMark 652/652 regression on examples: {failures:?}"
    );
}

#[test]
fn gfm_and_pica_dialect_flag_isolation() {
    // One rich fixture containing every single dialect-gated construct so flipping
    // one flag proves BOTH that the target extension disables AND that every other
    // extension in the same document stays completely unaffected.
    let fixture = concat!(
        "---\n",
        "title: dialect-isolation\n",
        "---\n\n",
        "| ColA | ColB |\n",
        "| :--- | ---: |\n",
        "| 1 | 2 |\n\n",
        "- [x] task item\n",
        "- parent\n",
        "  - \n\n",
        "> [!NOTE] Callout Title\n",
        "> callout body\n\n",
        "Text with ~~strike~~, ==mark==, ^sup^, ~sub~, $x^2$, \\(y_1\\), ",
        "https://example.com/auto, [^fn1], [[term:Rust|系统]], and 中文**（加粗）**测试。\n\n",
        "$$\n",
        "a + b = c\n",
        "$$\n\n",
        "\\[\n",
        "E = mc^2\n",
        "\\]\n\n",
        "[^fn1]: Footnote body.\n",
    );

    let pica = DialectFlags::pica();
    let rope = Rope::from(fixture);
    let base = SyntaxTree::parse(&rope, pica);
    assert_matrix_invariants("dialect-isolation-pica", fixture, pica);

    #[derive(Debug, PartialEq, Eq)]
    struct Profile {
        frontmatter: usize,
        tables: usize,
        task_checkboxes: usize,
        empty_nested_depth: usize,
        callouts: usize,
        math_blocks: usize,
        inline_math: usize,
        footnote_defs: usize,
        footnote_refs: usize,
        strikethrough: usize,
        highlight: usize,
        superscript: usize,
        subscript: usize,
        autolinks: usize,
        term_refs: usize,
        strong: usize,
    }

    let measure = |dialect: DialectFlags| -> Profile {
        let tree = SyntaxTree::parse(&rope, dialect);
        assert_lossless(&tree, fixture);
        Profile {
            frontmatter: count_block_kind(&tree.root(), SyntaxKind::Frontmatter),
            tables: count_block_kind(&tree.root(), SyntaxKind::Table),
            task_checkboxes: count_block_kind(&tree.root(), SyntaxKind::TaskCheckbox),
            empty_nested_depth: max_depth_of(&tree.root(), SyntaxKind::ListItem),
            callouts: count_block_kind(&tree.root(), SyntaxKind::Callout),
            math_blocks: count_block_kind(&tree.root(), SyntaxKind::MathBlock),
            inline_math: count_inline_kind(&tree, &rope, SyntaxKind::InlineMath),
            footnote_defs: count_block_kind(&tree.root(), SyntaxKind::FootnoteDefinition),
            footnote_refs: count_inline_kind(&tree, &rope, SyntaxKind::FootnoteRef),
            strikethrough: count_inline_kind(&tree, &rope, SyntaxKind::Strikethrough),
            highlight: count_inline_kind(&tree, &rope, SyntaxKind::Highlight),
            superscript: count_inline_kind(&tree, &rope, SyntaxKind::Superscript),
            subscript: count_inline_kind(&tree, &rope, SyntaxKind::Subscript),
            autolinks: count_inline_kind(&tree, &rope, SyntaxKind::Autolink),
            term_refs: count_inline_kind(&tree, &rope, SyntaxKind::TermRef),
            strong: count_inline_kind(&tree, &rope, SyntaxKind::Strong),
        }
    };

    let full = measure(pica);
    assert_eq!(full.frontmatter, 1);
    assert_eq!(full.tables, 1);
    assert_eq!(full.task_checkboxes, 1);
    assert_eq!(full.empty_nested_depth, 2);
    assert_eq!(full.callouts, 1);
    assert_eq!(full.math_blocks, 2);
    assert_eq!(full.inline_math, 2);
    assert_eq!(full.footnote_defs, 1);
    assert_eq!(full.footnote_refs, 1);
    assert_eq!(full.strikethrough, 1);
    assert_eq!(full.highlight, 1);
    assert_eq!(full.superscript, 1);
    assert_eq!(full.subscript, 1);
    assert_eq!(full.autolinks, 1);
    assert_eq!(full.term_refs, 1);
    assert_eq!(full.strong, 1);

    // 1. Disabling each flag individually disables ONLY that construct.
    assert_eq!(
        measure(DialectFlags {
            frontmatter: false,
            ..pica
        }),
        Profile {
            frontmatter: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            tables: false,
            ..pica
        }),
        Profile { tables: 0, ..full }
    );
    assert_eq!(
        measure(DialectFlags {
            task_lists: false,
            ..pica
        }),
        Profile {
            task_checkboxes: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            empty_nested_list_items: false,
            ..pica
        }),
        Profile {
            empty_nested_depth: 1,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            callouts: false,
            ..pica
        }),
        Profile {
            callouts: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            math: false,
            ..pica
        }),
        Profile {
            math_blocks: 0,
            inline_math: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            footnotes: false,
            ..pica
        }),
        Profile {
            footnote_defs: 0,
            footnote_refs: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            strikethrough: false,
            ..pica
        }),
        Profile {
            strikethrough: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            highlight: false,
            ..pica
        }),
        Profile {
            highlight: 0,
            ..full
        }
    );
    // When `superscript_subscript` is off while GFM `strikethrough` is on,
    // `^sup^` becomes plain text and single-tilde `~sub~` falls back to GFM Strikethrough.
    assert_eq!(
        measure(DialectFlags {
            superscript_subscript: false,
            ..pica
        }),
        Profile {
            superscript: 0,
            subscript: 0,
            strikethrough: 2,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            gfm_autolinks: false,
            ..pica
        }),
        Profile {
            autolinks: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            glossary: false,
            ..pica
        }),
        Profile {
            term_refs: 0,
            ..full
        }
    );
    assert_eq!(
        measure(DialectFlags {
            cjk_friendly_emphasis: false,
            ..pica
        }),
        Profile { strong: 0, ..full }
    );
    // Consumer-level semantic switches (`mermaid`, `safe_inline_html`) never perturb CST parsing.
    assert_eq!(
        measure(DialectFlags {
            mermaid: false,
            safe_inline_html: false,
            ..pica
        }),
        full
    );

    // 2. Strict CommonMark disables every single extension; GFM enables only the 4 GFM extensions.
    assert_eq!(
        measure(DialectFlags::commonmark()),
        Profile {
            frontmatter: 0,
            tables: 0,
            task_checkboxes: 0,
            empty_nested_depth: 1,
            callouts: 0,
            math_blocks: 0,
            inline_math: 0,
            footnote_defs: 0,
            footnote_refs: 0,
            strikethrough: 0,
            highlight: 0,
            superscript: 0,
            subscript: 0,
            autolinks: 0,
            term_refs: 0,
            strong: 0,
        }
    );
    assert_eq!(
        measure(DialectFlags::gfm()),
        Profile {
            frontmatter: 0,
            tables: 1,
            task_checkboxes: 1,
            empty_nested_depth: 1,
            callouts: 0,
            math_blocks: 0,
            inline_math: 0,
            footnote_defs: 0,
            footnote_refs: 0,
            strikethrough: 2, // `~~strike~~` + single-tilde `~sub~` per GFM spec
            highlight: 0,
            superscript: 0,
            subscript: 0,
            autolinks: 1,
            term_refs: 0,
            strong: 0,
        }
    );
    let _ = base;
}

#[test]
fn deep_nested_lists_empty_subitems_and_lazy_continuations() {
    let pica = DialectFlags::pica();
    let cases = [
        (
            "mixed-4-level-list",
            concat!(
                "- level 1 bullet\n",
                "  1. level 2 ordered\n",
                "     - [ ] level 3 unchecked\n",
                "     - [x] level 3 checked\n",
                "       * level 4 bullet\n",
                "         + \n",
            ),
            6,
            5,
            2,
        ),
        (
            "empty-subitems-and-ordered-paren",
            concat!(
                "1) parent one\n",
                "   1) child one\n",
                "      - \n",
                "2) parent two\n",
                "   - [ ] task child\n",
                "     * \n",
            ),
            6,
            3,
            1,
        ),
        (
            "lazy-continuations-deep",
            concat!(
                "- first item\n",
                "lazy line one\n",
                "  - nested item\n",
                "lazy line two\n",
                "    1. deep ordered\n",
                "lazy line three\n",
            ),
            3,
            3,
            0,
        ),
    ];

    for (label, src, expected_items, expected_depth, expected_tasks) in cases {
        let tree = SyntaxTree::parse(src, pica);
        assert_eq!(
            count_block_kind(&tree.root(), SyntaxKind::ListItem),
            expected_items,
            "{label}: {}",
            debug_tree(&tree.root(), src)
        );
        assert_eq!(
            max_depth_of(&tree.root(), SyntaxKind::ListItem),
            expected_depth,
            "{label}: {}",
            debug_tree(&tree.root(), src)
        );
        assert_eq!(
            count_block_kind(&tree.root(), SyntaxKind::TaskCheckbox),
            expected_tasks,
            "{label}"
        );
        assert_eq!(
            count_block_kind(&tree.root(), SyntaxKind::Heading),
            0,
            "{label}: nested empty bullet must never become Setext heading"
        );
        assert_matrix_invariants(label, src, pica);
    }
}

#[test]
fn deep_blockquotes_nested_callouts_and_container_combinations() {
    let pica = DialectFlags::pica();

    // 1. `[!NOTE]` nested inside `[!WARNING]` + 3-level quotes + Callout inside list.
    let nested_callouts = concat!(
        "> [!WARNING] Outer Warning\n",
        "> Outer body paragraph.\n",
        ">\n",
        "> > [!NOTE]- Inner Folded Note\n",
        "> > Inner note body.\n",
        "> > > Level 3 blockquote inside inner callout.\n\n",
        "- List item containing callout\n",
        "  > [!TIP]+ List Callout\n",
        "  > - Nested bullet inside callout\n",
        "  >   - Deeper bullet\n\n",
        "> Level 1\n",
        "> > Level 2\n",
        "> > > Level 3\n",
        "> > > > Level 4\n",
    );
    let tree = SyntaxTree::parse(nested_callouts, pica);
    assert_eq!(
        count_block_kind(&tree.root(), SyntaxKind::Callout),
        3,
        "expected outer WARNING, nested NOTE, and list-hosted TIP:\n{}",
        debug_tree(&tree.root(), nested_callouts)
    );
    assert!(
        max_depth_of(&tree.root(), SyntaxKind::Callout) >= 2,
        "expected Callout nested directly inside Callout"
    );
    assert!(max_depth_of(&tree.root(), SyntaxKind::BlockQuote) >= 4);
    assert_matrix_invariants("nested-callouts-and-quotes", nested_callouts, pica);
}

#[test]
fn code_blocks_math_tables_escaped_pipes_and_thematic_breaks_in_containers() {
    let pica = DialectFlags::pica();

    // 1. Fenced + 4-space indented code blocks (top-level, in lists, in quotes).
    let code_doc = concat!(
        "```rust\n",
        "fn top() { println!(\"🦀\"); }\n",
        "```\n\n",
        "    let indented_top = 1;\n",
        "    let indented_second = 2;\n\n",
        "> ~~~python\n",
        "> def quoted():\n",
        ">     return 42\n",
        "> ~~~\n",
        ">\n",
        ">     quoted_indented = True\n\n",
        "- list item\n",
        "  ```js\n",
        "  const x = `template`;\n",
        "  ```\n\n",
        "      list_indented = 3\n",
    );
    let code_tree = SyntaxTree::parse(code_doc, pica);
    assert_eq!(
        count_block_kind(&code_tree.root(), SyntaxKind::FencedCodeBlock),
        3
    );
    assert_eq!(
        count_block_kind(&code_tree.root(), SyntaxKind::IndentedCodeBlock),
        3
    );
    assert_matrix_invariants("code-blocks-fenced-and-indented", code_doc, pica);

    // 2. Math blocks (`$$`, `\[...\]`) vs inline math (`$...$`, `\(...\)`, single-line `$$...$$`).
    let math_doc = concat!(
        "$$\n",
        "a^2 + b^2 = c^2\n",
        "$$\n\n",
        "\\[\n",
        "\\int_0^1 x^2\\,dx = \\frac{1}{3}\n",
        "\\]\n\n",
        "\\[ E = mc^2 \\]\n\n",
        "> $$\n",
        "> \\alpha + \\beta\n",
        "> $$\n\n",
        "- \\[\n",
        "  \\sum_{i=1}^n i\n",
        "  \\]\n\n",
        "Inline $x + y$, paren \\(u \\cdot v\\), and inline display $$ \\pi r^2 $$ here.\n\n",
        "Prices $5 and $10 plus $100 and $200 are not math, nor \\[a\\]\\[b\\].\n",
    );
    let math_rope = Rope::from(math_doc);
    let math_tree = SyntaxTree::parse(&math_rope, pica);
    assert_eq!(
        count_block_kind(&math_tree.root(), SyntaxKind::MathBlock),
        5
    );
    assert_eq!(
        count_inline_kind(&math_tree, &math_rope, SyntaxKind::InlineMath),
        3
    );
    assert_matrix_invariants("math-blocks-and-inline", math_doc, pica);

    // 3. GFM tables with `\|` (odd: escaped pipe), `\\|` (even: literal backslash + column split),
    //    and `\\\|` (odd: literal backslash + escaped pipe), plus tables inside containers.
    let table_doc = concat!(
        "| C1 | C2 | C3 |\n",
        "| :--- | :---: | ---: |\n",
        "| a\\|b | c\\\\| d |\n",
        "| e\\\\\\|f | g | h |\n\n",
        "> | Q1 | Q2 |\n",
        "> | --- | --- |\n",
        "> | x\\|y | z |\n\n",
        "- | L1 | L2 |\n",
        "  | --- | --- |\n",
        "  | m | n |\n",
    );
    let table_tree = SyntaxTree::parse(table_doc, pica);
    let tables = find_all(&table_tree.root(), SyntaxKind::Table);
    assert_eq!(tables.len(), 3);
    let body_rows = find_all(&tables[0], SyntaxKind::TableBodyRow);
    assert_eq!(body_rows.len(), 2);
    let row0_cells: Vec<&str> = find_all(&body_rows[0], SyntaxKind::TableCell)
        .iter()
        .map(|c| text_of(c, table_doc).trim())
        .collect();
    assert_eq!(
        row0_cells,
        vec!["a\\|b", "c\\\\", "d"],
        "`\\|` stays in cell while `\\\\|` splits column"
    );
    let row1_cells: Vec<&str> = find_all(&body_rows[1], SyntaxKind::TableCell)
        .iter()
        .map(|c| text_of(c, table_doc).trim())
        .collect();
    assert_eq!(
        row1_cells,
        vec!["e\\\\\\|f", "g", "h"],
        "`\\\\\\|` stays in cell"
    );
    assert_matrix_invariants("tables-escaped-pipes-and-nested", table_doc, pica);

    // 4. Thematic breaks inside lists and blockquotes (preceded by intro so
    //    byte-0 `---` is not claimed by YAML frontmatter).
    let hr_doc = concat!(
        "intro\n\n",
        "---\n\n",
        "> ---\n",
        ">\n",
        "> > ***\n\n",
        "- ---\n",
        "- item\n",
        "  1. ___\n",
    );
    let hr_tree = SyntaxTree::parse(hr_doc, pica);
    assert_eq!(
        count_block_kind(&hr_tree.root(), SyntaxKind::ThematicBreak),
        5
    );
    assert_matrix_invariants("thematic-breaks-in-containers", hr_doc, pica);
}

#[test]
fn cjk_emphasis_scripts_glossary_custom_syntax_footnotes_refs_html_and_frontmatter() {
    let pica = DialectFlags::pica();

    // 1. CJK-friendly emphasis, sup/sub, glossary, footnotes, link refs, HTML comments/entities/safe HTML,
    //    custom syntax blocks (`:::card`, `:::fold`, `:::columns`), and closed YAML frontmatter.
    let full_doc = concat!(
        "---\n",
        "title: 全语法矩阵\n",
        "tags:\n",
        "  - rust\n",
        "  - pica\n",
        "---\n\n",
        "中文**「加粗重点」**与*（斜体）*、x^2^ + H~2~O、==高亮==、~~删除~~。\n\n",
        "术语 [[term:Rust]] 与 [[term:CST|具体语法树]]，链接 [参考][doc-ref]，脚注[^a][^b]。\n\n",
        "实体 &amp; &mdash; &copy; &#35; &#x1F600; 与安全内联 HTML：",
        "<kbd>Ctrl</kbd>+<kbd>K</kbd> <u>下划线</u> <mark>标记</mark> <sup>2</sup> <sub>i</sub> a<br>b。\n\n",
        "<!-- 单行注释 -->\n\n",
        "<!--\n多行 HTML 注释\n-->\n\n",
        "<details>\n<summary>折叠详情</summary>\n正文 **粗体**\n</details>\n\n",
        ":::card 卡片标题\n",
        "卡片正文含 **加粗** 与 `code`。\n",
        ":::\n\n",
        ":::fold 折叠块\n",
        "折叠块隐藏内容。\n",
        ":::\n\n",
        ":::columns\n",
        "左列内容\n\n",
        "---\n\n",
        "右列内容\n",
        ":::\n\n",
        "[doc-ref]: https://pica.dev \"Pica Docs\"\n\n",
        "[^a]: 第一条脚注定义。\n\n    第二段延续。\n\n",
        "[^b]: 第二条脚注定义。\n\n",
        "*[Rust]: 内存安全系统编程语言\n",
        "*[CST]: 字节级无损具体语法树\n",
    );

    let rope = Rope::from(full_doc);
    let tree = SyntaxTree::parse(&rope, pica);
    assert_matrix_invariants("full-pica-extensions-yaml", full_doc, pica);

    // Closed YAML frontmatter parses cleanly.
    let fm_node = tree.top_level_block(0).unwrap();
    let fm = Frontmatter::read(&rope, &fm_node).expect("closed YAML frontmatter");
    assert_eq!(fm.format, FrontmatterFormat::Yaml);
    let meta = fm.metadata().expect("YAML metadata map");
    assert_eq!(
        meta.get("title").and_then(|v| v.as_str()),
        Some("全语法矩阵")
    );

    // Inline constructs.
    assert!(count_inline_kind(&tree, &rope, SyntaxKind::Strong) >= 1);
    assert!(count_inline_kind(&tree, &rope, SyntaxKind::Emphasis) >= 1);
    assert_eq!(count_inline_kind(&tree, &rope, SyntaxKind::Superscript), 1);
    assert_eq!(count_inline_kind(&tree, &rope, SyntaxKind::Subscript), 1);
    assert_eq!(count_inline_kind(&tree, &rope, SyntaxKind::Highlight), 1);
    assert_eq!(
        count_inline_kind(&tree, &rope, SyntaxKind::Strikethrough),
        1
    );
    assert_eq!(count_inline_kind(&tree, &rope, SyntaxKind::TermRef), 2);
    assert_eq!(count_inline_kind(&tree, &rope, SyntaxKind::FootnoteRef), 2);
    assert!(count_inline_kind(&tree, &rope, SyntaxKind::CharacterReference) >= 5);
    assert!(count_inline_kind(&tree, &rope, SyntaxKind::InlineHtml) >= 11);

    // Decode check for HTML entities.
    assert_eq!(decode_reference("&amp;").as_deref(), Some("&"));
    assert_eq!(decode_reference("&mdash;").as_deref(), Some("—"));
    assert_eq!(decode_reference("&copy;").as_deref(), Some("©"));
    assert_eq!(decode_reference("&#35;").as_deref(), Some("#"));
    assert_eq!(decode_reference("&#x1F600;").as_deref(), Some("😀"));

    // Reference index, footnotes, link ref defs, HTML comments/blocks, and glossary index.
    assert_eq!(
        count_block_kind(&tree.root(), SyntaxKind::LinkReferenceDefinition),
        1
    );
    assert!(tree.references().link("doc-ref").is_some());
    assert_eq!(
        count_block_kind(&tree.root(), SyntaxKind::FootnoteDefinition),
        2
    );
    assert!(count_block_kind(&tree.root(), SyntaxKind::HtmlBlock) >= 3);
    let glossary = GlossaryIndex::extract(&tree, &rope, &[]);
    assert_eq!(glossary.term_refs.len(), 2);
    assert_eq!(glossary.entries.len(), 2);
    assert_eq!(glossary.footnotes.len(), 2);

    // Custom syntax block scanner matches `:::card`, `:::fold`, and `:::columns`.
    let rules = CompiledSyntaxRules::compile(&CustomSyntaxRuleSet {
        inline: Vec::new(),
        block: vec![
            CustomBlockRule::preset_card(),
            CustomBlockRule::preset_fold(),
            CustomBlockRule::preset_columns(),
        ],
    });
    let matched_blocks = rules.scan_blocks(&tree, &rope);
    assert_eq!(
        matched_blocks.len(),
        3,
        "expected :::card, :::fold, and :::columns matches, got {matched_blocks:?}"
    );

    // 2. Closed TOML frontmatter + unclosed YAML & TOML frontmatter.
    let toml_closed = "+++\ntitle = \"TOML 标题\"\ndraft = false\n+++\n\n正文。\n";
    let toml_rope = Rope::from(toml_closed);
    let toml_tree = SyntaxTree::parse(&toml_rope, pica);
    let toml_fm = Frontmatter::read(&toml_rope, &toml_tree.top_level_block(0).unwrap())
        .expect("closed TOML frontmatter");
    assert_eq!(toml_fm.format, FrontmatterFormat::Toml);
    assert_eq!(
        toml_fm
            .metadata()
            .unwrap()
            .get("title")
            .and_then(|v| v.as_str()),
        Some("TOML 标题")
    );
    assert_matrix_invariants("toml-closed-frontmatter", toml_closed, pica);

    for (label, unclosed) in [
        (
            "unclosed-yaml-frontmatter",
            "---\ntitle: draft\nauthor: 写作中\n",
        ),
        ("unclosed-toml-frontmatter", "+++\ntitle = \"draft\"\n"),
    ] {
        let r = Rope::from(unclosed);
        let t = SyntaxTree::parse(&r, pica);
        let blk = t.top_level_block(0).unwrap();
        assert_eq!(blk.kind(), SyntaxKind::Frontmatter, "{label}");
        assert!(
            blk.green().flags().contains(NodeFlags::MISSING_CLOSE),
            "{label} must carry MISSING_CLOSE flag"
        );
        assert!(
            Frontmatter::read(&r, &blk).is_none(),
            "{label}: unclosed frontmatter must return None from Frontmatter::read"
        );
        assert_matrix_invariants(label, unclosed, pica);
    }
}

#[test]
fn crlf_multiline_kitchen_sink_lossless_and_incremental() {
    let pica = DialectFlags::pica();
    let crlf_doc = concat!(
        "---\r\n",
        "title: CRLF 回归\r\n",
        "---\r\n\r\n",
        "Setext 标题\r\n",
        "===\r\n\r\n",
        "- 外层\r\n",
        "  1. 嵌套有序\r\n",
        "     - [ ] 任务\r\n",
        "       - \r\n\r\n",
        "> [!WARNING]\r\n",
        "> > [!NOTE]- 内层\r\n",
        "> > $$\r\n",
        "> > x^2 + y^2 = z^2\r\n",
        "> > $$\r\n\r\n",
        "| A | B |\r\n",
        "| --- | --- |\r\n",
        "| 1\\|2 | 3\\\\|4 |\r\n",
    );
    assert_matrix_invariants("crlf-kitchen-sink", crlf_doc, pica);
}
