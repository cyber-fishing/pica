//! Content-invariant randomized property tests (`#624`) covering Rules 1–4:
//!
//! 1. Copy/paste preserves rendered output (`#616` HTML paste, `#618` Pica copy-paste).
//! 2. Cut + in-place paste preserves source text and container structure (`#617`).
//! 3. Level 1 & Level 2 formatting preserves rendered semantics and is idempotent (`#619`, `#620`).
//! 4. Preferred diagnostics/lint quickfixes reduce issues and converge cleanly (`#621`, `#622`).
//!
//! Regular `cargo test` runs deterministic fixed seeds; nightly overrides via
//! `PICA_SEED=<u64>` (decimal or `0x`-hex) and `PICA_TEST_SEEDS=<usize>`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, Rope, Selection, SelectionSet, TextEdit, Timestamp, Transaction,
};
use pica_editor::commands;
use pica_editor::format::{FormatOptions, format_edits_with_options};
use pica_editor::{DocumentSession, PaneId};
use pica_markdown::{
    DiagnosticCode, DialectFlags, HtmlOptions, LintConfig, SyntaxKind, SyntaxTree,
    diagnostics_with_lints, preferred_diagnostic_edits, render_html,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x6240_2026_1225_0001)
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

fn parse_u64_env(name: &str) -> Option<u64> {
    let raw = std::env::var(name).ok()?;
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn seed_config(default_base: u64, default_count: usize) -> (u64, usize) {
    let base = parse_u64_env("PICA_SEED").unwrap_or(default_base);
    let count = std::env::var("PICA_TEST_SEEDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default_count);
    (base, count)
}

fn session(text: &str) -> (DocumentSession, PaneId) {
    let mut s = DocumentSession::new(
        Rope::from(text),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let p = s.attach_pane();
    (s, p)
}

fn html_of(md: &str) -> String {
    let tree = SyntaxTree::parse(md, DialectFlags::pica());
    render_html(&tree, md, HtmlOptions::default())
}

fn assert_cst_sync(s: &DocumentSession, ctx: &str) {
    let text = s.text();
    let cold = SyntaxTree::parse(&text.reader(), s.syntax().dialect());
    let live_dump = pica_markdown::debug_tree(&s.syntax().root(), text);
    let cold_dump = pica_markdown::debug_tree(&cold.root(), text);
    assert_eq!(live_dump, cold_dump, "{ctx}: incremental CST diverged");
}

fn shrink_blocks(blocks: &[String], fails: impl Fn(&[String]) -> bool) -> Vec<String> {
    let mut cur = blocks.to_vec();
    let mut step = (cur.len() / 2).max(1);
    while cur.len() > 1 {
        let mut removed = false;
        let mut i = 0;
        while i < cur.len() && cur.len() > 1 {
            let end = (i + step).min(cur.len());
            let mut cand = cur[..i].to_vec();
            cand.extend_from_slice(&cur[end..]);
            if !cand.is_empty() && fails(&cand) {
                cur = cand;
                removed = true;
            } else {
                i += step;
            }
        }
        if !removed {
            if step == 1 {
                break;
            }
            step /= 2;
        }
    }
    cur
}

fn gen_rich_blocks(rng: &mut Rng, count: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let block = match rng.range(10) {
            0 => "# 标题 Heading\n\n正文包含 **粗体**、`code` 和 [文字] 以及 \\[保留\\]。\n"
                .to_owned(),
            1 => "> [!NOTE] 提示\n> 提示框里的 **强调** 与 `行内代码`。\n".to_owned(),
            2 => "> 引用块\n>\n>     indented_code_in_quote()\n".to_owned(),
            3 => "> 引用里的围栏：\n> ```rust\n> let x = 1;\n> ```\n".to_owned(),
            4 => "脚注示例[^f1]。\n\n[^f1]: 这是脚注内容。\n".to_owned(),
            5 => "$$\na^2 + b^2 = c^2\n$$\n".to_owned(),
            6 => "| A | B |\n|---|---|\n| 1 | 2 |\n| 中文 | ok |\n".to_owned(),
            7 => "- 项目一\n  - 子项\n- [x] 任务完成\n- [ ] 待办事项\n".to_owned(),
            8 => {
                let mut list = String::new();
                let n = 10 + rng.range(3);
                for i in 1..=n {
                    let marker = if rng.coin() { i } else { 1 };
                    list.push_str(&format!("{marker}. 第 {i} 项\n"));
                    if i == 10 || i == 1 {
                        let pad = " ".repeat(if marker >= 10 { 4 } else { 3 });
                        match rng.range(3) {
                            0 => list.push_str(&format!("{pad}续行段落。\n")),
                            1 => list.push_str(&format!("{pad}- 子列表项\n")),
                            _ => list.push_str(&format!("{pad}```txt\n{pad}code-{i}\n{pad}```\n")),
                        }
                    }
                }
                list
            }
            _ => "普通段落包含 $x + y$ 与表情 🙂。\n".to_owned(),
        };
        out.push(block);
    }
    out
}

fn gen_web_html(rng: &mut Rng) -> String {
    let pieces = [
        "<p>括号示例 [alpha] 和 [beta, gamma]。</p>",
        "<p>转义公式 \\[not math\\] 与普通文本。</p>",
        "<p>上标 x<sup>2</sup> 和下标 H<sub>2</sub>O。</p>",
        "<p>强调 <strong>粗体</strong>、<em>斜体</em> 与 <code>fn()</code>。</p>",
        "<blockquote><p>引用段落</p></blockquote>",
        "<ul><li>一</li><li>二</li></ul>",
        "<pre><code class=\"language-rust\">let a = [1, 2];\n</code></pre>",
        "<table><tr><th>列A</th><th>列B</th></tr><tr><td>1</td><td>2</td></tr></table>",
    ];
    let n = 1 + rng.range(5);
    let mut html = String::new();
    for _ in 0..n {
        html.push_str(pieces[rng.range(pieces.len())]);
    }
    html
}

fn has_math_block(tree: &SyntaxTree) -> bool {
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::MathBlock {
            return true;
        }
        stack.extend(node.child_nodes());
    }
    false
}

#[test]
fn prop_copy_paste_preserves_rendered_html() {
    let (base, count) = seed_config(0x0061_6618_0001, 24);
    for i in 0..count {
        let seed = base.wrapping_add(i as u64);
        let mut rng = Rng::new(seed);

        // Part A (#616): Web HTML paste must never turn literal `[...]` or `\[...\]`
        // into display math blocks, and must preserve sup/sub scripts cleanly.
        let html = gen_web_html(&mut rng);
        let (mut dst, pane) = session("");
        if let Ok(Some(tx)) = commands::paste_html(&dst, dst.pane(pane).unwrap(), &html) {
            dst.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
                .unwrap();
            assert_cst_sync(&dst, &format!("html-paste seed={seed:#x}"));
            let pasted = dst.text().to_string();
            assert!(
                !has_math_block(dst.syntax()),
                "rule 1 (#616) FAILED: web HTML paste created unexpected MathBlock!\n\
                 Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_copy_paste_preserves_rendered_html\n\
                 html={html:?}\npasted={pasted:?}"
            );
            if html.contains("<sup>2</sup>") {
                assert!(
                    pasted.contains("^2^"),
                    "rule 1 (#616) FAILED: lost <sup>2</sup>! seed={seed:#x} pasted={pasted:?}"
                );
            }
            if html.contains("<sub>2</sub>") {
                assert!(
                    pasted.contains("~2~"),
                    "rule 1 (#616) FAILED: lost <sub>2</sub>! seed={seed:#x} pasted={pasted:?}"
                );
            }
        }

        // Part B (#618): Pica-internal Markdown copy -> paste_plain_raw round-trip
        // must produce identical rendered HTML (preserving callouts, footnotes, frontmatter).
        let mut blocks = Vec::new();
        if rng.coin() {
            blocks.push("---\ntitle: 测试笔记\ntags: [a, b]\n---\n".to_owned());
        }
        let n_blocks = 2 + rng.range(5);
        blocks.extend(gen_rich_blocks(&mut rng, n_blocks));
        let doc_md = blocks.join("\n");
        let (mut rt_dst, rt_pane) = session("");
        let tx = commands::paste_plain_raw(&rt_dst, rt_dst.pane(rt_pane).unwrap(), &doc_md)
            .expect("paste_plain_raw");
        rt_dst
            .commit(Some(rt_pane), &tx, None, Timestamp::from_millis(1))
            .unwrap();
        let pasted_md = rt_dst.text().to_string();
        if html_of(&doc_md) != html_of(&pasted_md) {
            let min = shrink_blocks(&blocks, |cand| {
                let s = cand.join("\n");
                let (mut d, p) = session("");
                let Some(tx) = commands::paste_plain_raw(&d, d.pane(p).unwrap(), &s) else {
                    return false;
                };
                d.commit(Some(p), &tx, None, Timestamp::from_millis(1))
                    .unwrap();
                html_of(&s) != html_of(&d.text().to_string())
            });
            panic!(
                "rule 1 (#618) FAILED: copy/paste changed rendered HTML!\n\
                 Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_copy_paste_preserves_rendered_html\n\
                 minimal_blocks={min:?}"
            );
        }
    }
}

#[test]
fn prop_cut_paste_in_place_preserves_source_text() {
    let (base, count) = seed_config(0x617_0001, 24);
    let container_docs = [
        "- alpha\n- beta\n- gamma\n",
        "- item one\n  - nested a\n  - nested b\n- item two\n",
        "> line one\n> line two\n> line three\n",
        "> - quote item 1\n> - quote item 2\n",
        "- list quote\n  > quoted inside list\n  > second quote line\n- next item\n",
        "- [ ] todo one\n- [x] todo two\n",
    ];

    for i in 0..count {
        let seed = base.wrapping_add(i as u64);
        let mut rng = Rng::new(seed);
        let base_doc = container_docs[rng.range(container_docs.len())];
        let mut lines: Vec<String> = base_doc.lines().map(str::to_owned).collect();
        if rng.coin() {
            lines.push(
                container_docs[rng.range(container_docs.len())]
                    .trim_end()
                    .to_owned(),
            );
        }
        let doc = format!("{}\n", lines.join("\n"));

        // Collect valid char boundaries.
        let bounds: Vec<usize> = doc
            .char_indices()
            .map(|(idx, _)| idx)
            .chain(std::iter::once(doc.len()))
            .collect();

        for trial in 0..4 {
            let a_i = rng.range(bounds.len() - 1);
            let b_i = a_i + 1 + rng.range(bounds.len() - 1 - a_i);
            let start = bounds[a_i];
            let end = bounds[b_i];
            let copied = &doc[start..end];

            // 1. Verbatim Pica cut -> paste_plain_raw must ALWAYS be byte-identical.
            let (mut s, p) = session(&doc);
            s.pane_mut(p)
                .unwrap()
                .set_selections(SelectionSet::single(Selection::new(
                    BufferOffset::new(start),
                    BufferOffset::new(end),
                )));
            let cut_tx = commands::backspace(&s, s.pane(p).unwrap()).expect("cut");
            s.commit(Some(p), &cut_tx, None, Timestamp::from_millis(1))
                .unwrap();
            let paste_tx =
                commands::paste_plain_raw(&s, s.pane(p).unwrap(), copied).expect("paste_plain_raw");
            s.commit(Some(p), &paste_tx, None, Timestamp::from_millis(2))
                .unwrap();
            assert_eq!(
                s.text().to_string(),
                doc,
                "rule 2 (#617) FAILED (raw) seed={seed:#x} trial={trial} range={start}..{end}\n\
                 Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_cut_paste_in_place_preserves_source_text\n\
                 doc={doc:?}\ncopied={copied:?}"
            );

            // 2. Full-line container cut -> external commands::paste must preserve exact text
            //    without doubling prefixes or merging adjacent list/quote items (#617).
            let line_starts: Vec<usize> = std::iter::once(0)
                .chain(doc.match_indices('\n').map(|(idx, _)| idx + 1))
                .filter(|&off| off < doc.len())
                .collect();
            if !line_starts.is_empty() {
                let l0 = rng.range(line_starts.len());
                let l1 = l0 + rng.range(line_starts.len() - l0);
                let ls = line_starts[l0];
                let le = if l1 + 1 < line_starts.len() {
                    line_starts[l1 + 1]
                } else {
                    doc.len()
                };
                let slice = &doc[ls..le];
                let (mut s2, p2) = session(&doc);
                s2.pane_mut(p2)
                    .unwrap()
                    .set_selections(SelectionSet::single(Selection::new(
                        BufferOffset::new(ls),
                        BufferOffset::new(le),
                    )));
                if let Some(cut2) = commands::backspace(&s2, s2.pane(p2).unwrap()) {
                    s2.commit(Some(p2), &cut2, None, Timestamp::from_millis(1))
                        .unwrap();
                    if let Some(paste2) = commands::paste(&s2, s2.pane(p2).unwrap(), slice) {
                        s2.commit(Some(p2), &paste2, None, Timestamp::from_millis(2))
                            .unwrap();
                        assert_cst_sync(&s2, &format!("cut-paste seed={seed:#x}"));
                        assert_eq!(
                            s2.text().to_string(),
                            doc,
                            "rule 2 (#617) FAILED (container paste) seed={seed:#x} lines={l0}..={l1}\n\
                             Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_cut_paste_in_place_preserves_source_text\n\
                             doc={doc:?}\nslice={slice:?}\ngot={:?}",
                            s2.text().to_string()
                        );
                    }
                }
            }
        }
    }
}

fn format_once(md: &str, opts: &FormatOptions) -> String {
    let (mut s, p) = session(md);
    let edits = format_edits_with_options(&s, opts);
    if !edits.is_empty() {
        s.commit(
            Some(p),
            &Transaction::new(edits),
            None,
            Timestamp::from_millis(1),
        )
        .expect("apply format edits");
    }
    assert_cst_sync(&s, "after format");
    s.text().to_string()
}

fn normalize_html_for_format(html: &str) -> String {
    // Strip harmless formatting-only whitespace diffs inside ordered-list numbering
    // attributes if a parser normalizes them; structural tags, nesting, and code
    // text must stay strictly identical so #619 and #620 always fail if reverted.
    html.to_owned()
}

#[test]
fn prop_format_preserves_rendered_html_and_is_idempotent() {
    let (base, count) = seed_config(0x0061_9620_0001, 24);
    for i in 0..count {
        let seed = base.wrapping_add(i as u64);
        let mut rng = Rng::new(seed);
        let n = 2 + rng.range(5);
        let mut blocks = gen_rich_blocks(&mut rng, n);
        // Always bias toward #619 (quoted fenced/indented code) and #620 (10+ ordered list).
        if i % 2 == 0 {
            blocks.push(">  ```rust\n>  fn f() {}\n>  ```\n".to_owned());
            blocks.push(">     indented_line_1()\n>     indented_line_2()\n".to_owned());
        } else {
            blocks.push(
                "1. a\n   -   \n2. b\n3. c\n4. d\n5. e\n6. f\n7. g\n8. h\n9. i\n1. j\n   child paragraph\n   ```txt\n   inside-10\n   ```\n"
                    .to_owned(),
            );
        }
        let doc = blocks.join("\n");

        for (label, opts) in [
            ("Level1", FormatOptions::strict()),
            ("Level2", FormatOptions::constructive()),
        ] {
            let formatted = format_once(&doc, &opts);
            let before_html = normalize_html_for_format(&html_of(&doc));
            let after_html = normalize_html_for_format(&html_of(&formatted));
            if before_html != after_html {
                let min = shrink_blocks(&blocks, |cand| {
                    let s = cand.join("\n");
                    let f = format_once(&s, &opts);
                    normalize_html_for_format(&html_of(&s))
                        != normalize_html_for_format(&html_of(&f))
                });
                panic!(
                    "rule 3 (#619/#620) FAILED ({label}): formatting changed rendered HTML!\n\
                     Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_format_preserves_rendered_html_and_is_idempotent\n\
                     minimal_blocks={min:?}\nbefore_html={before_html}\nafter_html={after_html}"
                );
            }
            let (s2, _) = session(&formatted);
            let second_edits = format_edits_with_options(&s2, &opts);
            assert!(
                second_edits.is_empty(),
                "rule 3 FAILED ({label}): formatter not idempotent!\n\
                 Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_format_preserves_rendered_html_and_is_idempotent\n\
                 formatted={formatted:?}\nsecond_edits={second_edits:?}"
            );
        }
    }
}

fn collect_all_quickfix_edits(doc: &DocumentSession) -> Result<Vec<TextEdit>, String> {
    let set = diagnostics_with_lints(doc.syntax(), doc.text(), &LintConfig::default());
    preferred_diagnostic_edits(&set).map_err(|e| e.to_string())
}

#[test]
fn prop_preferred_quickfixes_reduce_and_converge() {
    let (base, count) = seed_config(0x0062_1622_0001, 24);
    let snippets = [
        "\\[\nx^2 + 1\n",
        "$$\nE = mc^2\n",
        "```rust\nfn main() {}\n",
        "~~~\nhello\n",
        "| a | b |\n|---|---|\n| 1 | \n",
        "| x | y | z |\n| --- | --- | --- |\n| 1 |   \n",
        "hello   \n\n\n\n- one\n* two\n",
        "1. a\n   -   \n",
    ];

    for i in 0..count {
        let seed = base.wrapping_add(i as u64);
        let mut rng = Rng::new(seed);
        let mut doc = String::new();
        let n = 1 + rng.range(3);
        for _ in 0..n {
            doc.push_str(snippets[rng.range(snippets.len())]);
            doc.push('\n');
        }
        // Guarantee coverage of #621 and #622 on every sweep.
        if i % 4 == 0 {
            doc = "text\n\n\\[\nx^2 + 1\n".to_owned();
        } else if i % 4 == 1 {
            doc = "| a | b |\n|---|---|\n| 1 | \n".to_owned();
        }

        // Part A: single preferred diagnostic fix must never increase its own rule count.
        let (s0, _) = session(&doc);
        let diags0 = diagnostics_with_lints(s0.syntax(), s0.text(), &LintConfig::default());
        for diag in diags0.iter() {
            let Some(fix) = diag
                .fixes
                .iter()
                .find(|f| f.is_preferred && !f.edits.is_empty())
            else {
                continue;
            };
            let code: DiagnosticCode = diag.code;
            let before_count = diags0.iter().filter(|d| d.code == code).count();
            let (mut trial, p) = session(&doc);
            if trial
                .commit(
                    Some(p),
                    &Transaction::new(fix.edits.clone()),
                    None,
                    Timestamp::from_millis(1),
                )
                .is_ok()
            {
                let after =
                    diagnostics_with_lints(trial.syntax(), trial.text(), &LintConfig::default());
                let after_count = after.iter().filter(|d| d.code == code).count();
                // Closing an outer unclosed fence (`VMD001`) or display math (`VMD002`)
                // can unmask a previously swallowed inner unclosed block; verify the
                // targeted diagnostic itself disappeared, while Part B guarantees full
                // convergence.
                let ok = if matches!(code, DiagnosticCode::Vmd001 | DiagnosticCode::Vmd002) {
                    after_count < before_count
                        || (after_count == before_count
                            && !after
                                .iter()
                                .any(|d| d.code == code && d.span.start == diag.span.start))
                } else {
                    after_count < before_count
                };
                assert!(
                    ok,
                    "rule 4 (#621/#622) FAILED: preferred fix for {code:?} did not reduce count ({before_count} -> {after_count})!\n\
                     Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_preferred_quickfixes_reduce_and_converge\n\
                     doc={doc:?}\nafter={:?}",
                    trial.text().to_string()
                );
            }
        }

        // Part B: combining preferred diagnostic + lint edits must converge in <= 4 rounds.
        let (mut s, p) = session(&doc);
        let mut converged = false;
        for round in 0..5 {
            let edits = collect_all_quickfix_edits(&s).unwrap_or_else(|err| {
                panic!(
                    "rule 4 (#622) FAILED: quickfix conflict on round {round}: {err}\n\
                     Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_preferred_quickfixes_reduce_and_converge\n\
                     text={:?}",
                    s.text().to_string()
                )
            });
            if edits.is_empty() {
                converged = true;
                break;
            }
            s.commit(
                Some(p),
                &Transaction::new(edits),
                None,
                Timestamp::from_millis(round + 1),
            )
            .expect("commit quickfix round");
            assert_cst_sync(&s, &format!("quickfix round {round} seed={seed:#x}"));
        }
        assert!(
            converged,
            "rule 4 (#621) FAILED: quickfixes did not converge within 4 rounds!\n\
             Reproduce: PICA_SEED={seed:#x} cargo test -p pica-editor --test content_invariants_props prop_preferred_quickfixes_reduce_and_converge\n\
             original={doc:?}\nfinal={:?}",
            s.text().to_string()
        );
    }
}

#[test]
fn nested_unclosed_math_blocks_unmask_and_converge() {
    for doc in [
        "\\[\nx^2 + 1\n\n$$\nE = mc^2\n\n~~~\nhello\n\n",
        "$$\nE = mc^2\n\n\\[\nx^2 + 1\n\n",
    ] {
        let diags0 = {
            let (s, _) = session(doc);
            diagnostics_with_lints(s.syntax(), s.text(), &LintConfig::default())
        };
        let outer = diags0
            .iter()
            .find(|d| d.code == DiagnosticCode::Vmd002)
            .expect("outer unclosed display math diagnostic");
        let fix = outer
            .fixes
            .iter()
            .find(|f| f.is_preferred && !f.edits.is_empty())
            .expect("preferred quick fix for outer display math");
        let before_count = diags0
            .iter()
            .filter(|d| d.code == DiagnosticCode::Vmd002)
            .count();

        let (mut trial, p) = session(doc);
        trial
            .commit(
                Some(p),
                &Transaction::new(fix.edits.clone()),
                None,
                Timestamp::from_millis(1),
            )
            .expect("apply outer math quick fix");
        let after = diagnostics_with_lints(trial.syntax(), trial.text(), &LintConfig::default());
        let after_count = after
            .iter()
            .filter(|d| d.code == DiagnosticCode::Vmd002)
            .count();
        assert!(
            after_count < before_count
                || (after_count == before_count
                    && !after.iter().any(|d| {
                        d.code == DiagnosticCode::Vmd002 && d.span.start == outer.span.start
                    })),
            "expected outer VMD002 at {:?} to disappear after fix for {doc:?} ({before_count} -> {after_count})",
            outer.span
        );

        let (mut s, p) = session(doc);
        let mut converged = false;
        for round in 0..5 {
            let edits = collect_all_quickfix_edits(&s).expect("quickfix edits without conflict");
            if edits.is_empty() {
                converged = true;
                break;
            }
            s.commit(
                Some(p),
                &Transaction::new(edits),
                None,
                Timestamp::from_millis(round + 1),
            )
            .expect("commit quickfix round");
            assert_cst_sync(&s, &format!("nested math round {round}"));
        }
        assert!(
            converged,
            "nested unclosed math quickfixes must converge for {doc:?}, got {:?}",
            s.text().to_string()
        );
    }
}
