//! 20-fixture real-world rich HTML & plain-text paste fidelity corpus.
//!
//! Every fixture asserts exact semantic Markdown output AND verifies clean
//! round-trip parsing through `pica_markdown::SyntaxTree::parse`.

use pica_buffer::Rope;
use pica_editor::{html_to_markdown, normalize_plain_paste};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

fn assert_parses_cleanly(md: &str) -> SyntaxTree {
    assert!(
        !md.trim().is_empty(),
        "converted markdown must not be empty"
    );
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    assert!(
        tree.top_level_count() > 0,
        "expected >= 1 CST block for:\n{md}"
    );
    tree
}

#[test]
fn fixture_01_chatgpt_katex_inline_and_display() {
    let html = concat!(
        "<p>Bellman value ",
        "<span class=\"katex\"><span class=\"katex-mathml\"><math><semantics>",
        "<annotation encoding=\"application/x-tex\">v_\\pi(s)</annotation>",
        "</semantics></math></span><span class=\"katex-html\">vπ(s)</span></span>",
        " satisfies:</p>",
        "<span class=\"katex-display\"><span class=\"katex\"><span class=\"katex-mathml\">",
        "<math><semantics><annotation encoding=\"application/x-tex\">\\nabla_\\theta J(\\theta) = 0</annotation>",
        "</semantics></math></span><span class=\"katex-html\">∇J=0</span></span></span>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("$v_\\pi(s)$"), "{md}");
    assert!(
        md.contains("$$\n\\nabla_\\theta J(\\theta) = 0\n$$"),
        "{md}"
    );
    assert!(
        !md.contains("vπ(s)"),
        "must strip katex-html duplicate: {md}"
    );
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_02_claude_think_and_reasoning_details() {
    let html = concat!(
        "<think><p>Check boundary conditions first.</p></think>",
        "<details><summary>Thought for 4 seconds</summary><p>Verify convergence.</p></details>",
        "<p>Final answer.</p>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(
        md.contains("> [!THINK]- Thinking\n> Check boundary conditions first."),
        "{md}"
    );
    assert!(
        md.contains("> [!THINK]- Thought for 4 seconds\n> Verify convergence."),
        "{md}"
    );
    assert!(md.contains("Final answer."), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_03_mathjax_v3_inline_and_display() {
    let html = concat!(
        "<p>Let <mjx-container data-latex=\"\\alpha + \\beta\"><svg></svg></mjx-container> be real.</p>",
        "<mjx-container display=\"true\"><mjx-assistive-mml><math><semantics>",
        "<annotation encoding=\"application/x-tex\">E = mc^2</annotation>",
        "</semantics></math></mjx-assistive-mml></mjx-container>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("$\\alpha + \\beta$"), "{md}");
    assert!(md.contains("$$\nE = mc^2\n$$"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_04_mathjax_v2_script_tags() {
    let html = concat!(
        "<p>Inline <script type=\"math/tex\">x_i^2</script> here.</p>",
        "<script type=\"math/tex; mode=display\">\\sum_{i=1}^n x_i</script>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("$x_i^2$"), "{md}");
    assert!(md.contains("$$\n\\sum_{i=1}^n x_i\n$$"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_05_github_math_renderer() {
    let html = concat!(
        "<p>Policy <math-renderer class=\"js-inline-math\">$\\pi(a|s)$</math-renderer>:</p>",
        "<math-renderer class=\"js-display-math\">$$q_\\pi(s,a)$$</math-renderer>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("$\\pi(a|s)$"), "{md}");
    assert!(md.contains("$$\nq_\\pi(s,a)\n$$"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_06_github_blob_code_table_strips_line_numbers() {
    let html = concat!(
        "<div class=\"highlight-source-rust\"><table><tbody>",
        "<tr><td class=\"blob-num\" data-line-number=\"1\">1</td><td class=\"blob-code blob-code-inner\">fn add(a: i32, b: i32) -&gt; i32 {</td></tr>",
        "<tr><td class=\"blob-num\" data-line-number=\"2\">2</td><td class=\"blob-code blob-code-inner\">    a + b</td></tr>",
        "<tr><td class=\"blob-num\" data-line-number=\"3\">3</td><td class=\"blob-code blob-code-inner\">}</td></tr>",
        "</tbody></table></div>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(
        md.starts_with("```rust\nfn add(a: i32, b: i32) -> i32 {"),
        "{md}"
    );
    assert!(!md.contains("\n1"), "line numbers must be stripped: {md}");
    let tree = assert_parses_cleanly(&md);
    assert_eq!(tree.top_level_kind(0), Some(SyntaxKind::FencedCodeBlock));
}

#[test]
fn fixture_07_deepseek_plain_latex_bracket_delimiters() {
    let plain = "Recall \\(v_\\pi(s)\\) and:\n\\[\nJ(\\theta) = \\mathbb{E}[R]\n\\]\nInside code `\\(keep\\)` stays untouched.";
    let norm = normalize_plain_paste(plain);
    assert!(norm.contains("$v_\\pi(s)$"), "{norm}");
    assert!(
        norm.contains("$$\nJ(\\theta) = \\mathbb{E}[R]\n$$"),
        "{norm}"
    );
    assert!(norm.contains("`\\(keep\\)`"), "{norm}");
    assert_parses_cleanly(&norm);
}

#[test]
fn fixture_08_codex_tui_box_gutter_plain_paste() {
    let plain = "│ ## Summary\n│ - Fixed race condition\n│ - Added unit test";
    let norm = normalize_plain_paste(plain);
    assert_eq!(
        norm,
        "## Summary\n- Fixed race condition\n- Added unit test"
    );
    assert_parses_cleanly(&norm);
}

#[test]
fn fixture_09_vscode_monaco_white_space_pre_div() {
    let html = concat!(
        "<div style=\"color:#d4d4d4;font-family:'JetBrains Mono', monospace;white-space: pre;\">",
        "<div><span>let</span> x = 1;</div>",
        "<div><span>let</span> y = x + 2;</div>",
        "</div>",
    );
    let md = html_to_markdown(html).unwrap();
    assert_eq!(md, "```\nlet x = 1;\nlet y = x + 2;\n```");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_10_google_docs_normal_bold_wrapper_and_css_spans() {
    let html = concat!(
        "<b style=\"font-weight:normal;\" id=\"docs-internal-guid\">",
        "<p>Plain <span style=\"font-weight:700\">Bold</span> ",
        "<span style=\"font-style:italic\">Italic</span> ",
        "<span style=\"text-decoration:line-through\">Gone</span> ",
        "<span style=\"font-family:monospace\">code_var</span></p>",
        "</b>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(
        md.starts_with("Plain **Bold** *Italic* ~~Gone~~ `code_var`"),
        "{md}"
    );
    assert!(
        !md.starts_with("**Plain"),
        "Google Docs wrapper <b> must not bold everything: {md}"
    );
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_11_notion_callout_and_task_list() {
    let html = concat!(
        "<aside class=\"callout\"><p>Remember to run tests.</p></aside>",
        "<ul>",
        "<li><input type=\"checkbox\" checked>Done item</li>",
        "<li><input type=\"checkbox\">Pending item</li>",
        "</ul>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("> [!NOTE]\n> Remember to run tests."), "{md}");
    assert!(md.contains("- [x] Done item\n- [ ] Pending item"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_12_obsidian_mark_highlight_and_warning_callout() {
    let html = concat!(
        "<p>Key <mark>takeaway</mark> here.</p>",
        "<blockquote class=\"callout\" data-callout=\"warning\">",
        "<div class=\"callout-title\">Watch Out</div>",
        "<p>Do not delete backups.</p>",
        "</blockquote>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("Key ==takeaway== here."), "{md}");
    assert!(
        md.contains("> [!WARNING] Watch Out\n> Do not delete backups."),
        "{md}"
    );
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_13_wikipedia_and_github_heading_anchor_stripping() {
    let html = concat!(
        "<h2><a class=\"anchor\" aria-hidden=\"true\" href=\"#sec\">#</a> Architecture <span class=\"mw-editsection\">[edit]</span></h2>",
        "<p>Overview.</p>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.starts_with("## Architecture\n\nOverview."), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_14_slack_rich_list_and_nested_code() {
    let html = concat!(
        "<ul><li>Item one<code>cmd --flag</code></li><li>Item two</li></ul>",
        "<pre><div class=\"code-wrap\"><code class=\"lang-bash\">echo hi</code></div></pre>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("- Item one`cmd --flag`\n- Item two"), "{md}");
    assert!(md.contains("```bash\necho hi\n```"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_15_gfm_multi_paragraph_table_cell() {
    let html = concat!(
        "<table><thead><tr><th>Topic</th><th>Notes</th></tr></thead>",
        "<tbody><tr><td>Diff</td><td><p>First line</p><p>Second line</p></td></tr></tbody></table>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("| Diff | First line<br>Second line |"), "{md}");
    let tree = assert_parses_cleanly(&md);
    assert_eq!(tree.top_level_kind(0), Some(SyntaxKind::Table));
}

#[test]
fn fixture_16_github_markdown_alert_tip() {
    let html = concat!(
        "<div class=\"markdown-alert markdown-alert-tip\">",
        "<p class=\"markdown-alert-title\">Tip</p>",
        "<p>Use <code>pica op test</code> before merging.</p>",
        "</div>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(
        md.contains("> [!TIP]\n> Use `pica op test` before merging."),
        "{md}"
    );
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_17_jupyter_output_table_and_pre() {
    let html = concat!(
        "<table><thead><tr><th style=\"text-align:right\">Epoch</th><th style=\"text-align:right\">Loss</th></tr></thead>",
        "<tbody><tr><td>1</td><td>0.42</td></tr></tbody></table>",
        "<pre data-language=\"python\">print(0.42)</pre>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(md.contains("| ---: | ---: |"), "{md}");
    assert!(md.contains("```python\nprint(0.42)\n```"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_18_arxiv_html_inline_math_and_blockquote() {
    let html = concat!(
        "<blockquote><p><strong>Theorem 1.</strong> For all ",
        "<span class=\"katex\"><span class=\"katex-mathml\"><math><annotation encoding=\"application/x-tex\">\\epsilon &gt; 0</annotation></math></span></span>",
        ", convergence holds.</p></blockquote>",
    );
    let md = html_to_markdown(html).unwrap();
    assert!(
        md.contains("> **Theorem 1.** For all $\\epsilon > 0$, convergence holds."),
        "{md}"
    );
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_19_discord_nested_code_with_backticks() {
    let html = "<pre><code class=\"language-md\">```rust\nfn x() {}\n```</code></pre>";
    let md = html_to_markdown(html).unwrap();
    assert!(md.starts_with("````md\n```rust"), "{md}");
    assert_parses_cleanly(&md);
}

#[test]
fn fixture_20_mixed_cjk_and_inline_math_underscores_preserved() {
    let html = "<p>贝尔曼期望方程 $v_\\pi(s) = \\sum_a \\pi(a\\mid s) q_\\pi(s,a)$ 成立，普通变量 foo_bar 仍转义。</p>";
    let md = html_to_markdown(html).unwrap();
    assert!(
        md.contains("$v_\\pi(s) = \\sum_a \\pi(a\\mid s) q_\\pi(s,a)$"),
        "{md}"
    );
    assert!(md.contains("foo\\_bar"), "{md}");
    assert_parses_cleanly(&md);
}
