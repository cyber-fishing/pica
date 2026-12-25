//! Multi-seed randomized simulation walker and adversarial fuzzer for `pica-editor`:
//! 1. **Hostile HTML Paste Fuzzer (`html_to_markdown`)**: tests code-fence
//!    info-string breakout, display-math `$$` breakout, image alt newline
//!    injection, leading-whitespace URL encoding, obfuscated unsafe schemes,
//!    and malformed tables/lists/CJK/emoji.
//! 2. **Frontmatter Rewrite & Draft Toggle Walker**: tests YAML/TOML/empty/no-FM
//!    documents with no-op `remove_keys`, empty TOML `+++\n+++\n` draft toggle,
//!    and multiline values containing `---` / `+++`.
//! 3. **Multi-Pane Structural Command, Multi-Cursor, Table & Formatter Walker**:
//!    fires randomized commands across 2 panes, IME composition, multi-cursors,
//!    `table_rewrite`, `format_document`, and `undo`/`redo`, asserting CST sync,
//!    char-boundary selections, formatter idempotence, and byte-exact undo/redo.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, Selection, SelectionSet, Timestamp};
use pica_editor::commands::{
    InlineFormat, SmartInput, backspace, delete_forward, enter, indent, insert_code_block,
    insert_horizontal_rule, insert_math_block, insert_table, insert_text, outdent, paste_html,
    set_heading_level, smart_backspace, smart_insert_text, soft_enter, toggle_blockquote,
    toggle_inline, toggle_ordered_list, toggle_task, toggle_task_list, toggle_unordered_list,
};
use pica_editor::format::{format_document, format_edits};
use pica_editor::html_paste::html_to_markdown;
use pica_editor::{
    ColumnAlignment, DocumentSession, FrontmatterDraft, TableOp, TableView, frontmatter_draft,
    frontmatter_metadata, frontmatter_rewrite, frontmatter_set_draft, table_rewrite,
};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree, debug_tree};
use serde_json::{Map, json};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xED17_0000_2026_0002) ^ env_seed_salt())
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

fn collect_html_nodes(tree: &SyntaxTree, source: &str, node: &RedNode, out: &mut Vec<String>) {
    match node.kind() {
        SyntaxKind::HtmlBlock | SyntaxKind::InlineHtml => {
            let text = source[node.range().start.get()..node.range().end.get()].to_owned();
            out.push(text);
            return;
        }
        SyntaxKind::InlineContent => {
            let resolved = tree.inline(source, node);
            for child in resolved.child_nodes() {
                collect_html_nodes(tree, source, &child, out);
            }
            return;
        }
        _ => {}
    }
    for child in node.child_nodes() {
        collect_html_nodes(tree, source, &child, out);
    }
}

#[test]
fn hostile_html_paste_breakout_and_url_fuzzer() {
    let hostile_fragments = [
        // Code-fence info-string backtick breakout!
        "<pre><code class=\"language-rust```\">raw\n<script>alert(1)</script>\n</code></pre>",
        "<pre><code class=\"language-py~~~```extra\">x\n<img src=x onerror=alert(2)>\n</code></pre>",
        // Display math `$$` breakout!
        "<div class=\"math display\">a\n$$\n<script>alert(3)</script>\n$$\nb</div>",
        // Image alt newline injection!
        "<img alt=\"图🙂\n\n# Injected\n<script>x</script>\" src=\"https://example.com/a.png\">",
        // Leading/trailing whitespace around valid https URL!
        "<p><a href=\"  https://example.com/ok?x=1  \">链接</a></p>",
        "<p><img alt=\"ok\" src=\"\thttps://example.com/img.png \"></p>",
        // Classic & obfuscated active content / unsafe schemes
        "<script>alert(1)</script><p><a href=\"java&#x73;cript:alert(2)\">click</a></p>",
        "<p><a href=\"data:text/html,&lt;script&gt;alert(3)&lt;/script&gt;\">d</a></p>",
        "<p><img src=\"file:///etc/passwd\" alt=\"[secret]\"></p>",
        // Malformed table with pipes, newlines, nested tags
        "<table><tr><th>列|A</th><th>列B</th></tr><tr><td>a\nb|c</td></tr></table>",
        // Deeply mixed lists & CJK/emoji
        "<ul><li>一🙂<ol start=\"5\"><li>二<code>`x`</code></li></ol></li></ul>",
    ];

    for seed in [0x4B01_0001u64, 0x4B01_0002u64] {
        let mut rng = Rng::new(seed);
        for (i, &frag) in hostile_fragments.iter().enumerate() {
            let md = html_to_markdown(frag)
                .unwrap_or_else(|e| panic!("hostile fragment #{i} unexpectedly errored: {e:?}"));
            let tree = SyntaxTree::parse(md.as_str(), DialectFlags::pica());
            let mut html_nodes = Vec::new();
            collect_html_nodes(&tree, &md, &tree.root(), &mut html_nodes);
            for raw_html in &html_nodes {
                assert!(
                    raw_html.eq_ignore_ascii_case("<br>"),
                    "fragment #{i}: hostile HTML escaped into live Markdown HTML node {raw_html:?}!\nmd={md:?}"
                );
            }
            assert!(
                !md.to_ascii_lowercase().contains("javascript:"),
                "fragment #{i}: javascript: leaked into md={md:?}"
            );
            if frag.contains("language-rust```") {
                assert_eq!(
                    tree.top_level_kind(0),
                    Some(SyntaxKind::FencedCodeBlock),
                    "backticks in language class broke FencedCodeBlock: {md:?}"
                );
                assert_eq!(
                    tree.top_level_count(),
                    1,
                    "code fence body escaped into extra top-level blocks: {md:?}"
                );
            }
            if frag.contains("class=\"math display\"") {
                assert_eq!(
                    tree.top_level_kind(0),
                    Some(SyntaxKind::MathBlock),
                    "inner $$ broke MathBlock: {md:?}"
                );
                assert_eq!(
                    tree.top_level_count(),
                    1,
                    "display math body escaped into extra top-level blocks: {md:?}"
                );
            }
            if frag.contains("  https://example.com/ok?x=1  ") {
                assert!(
                    md.contains("(https://example.com/ok?x=1)"),
                    "leading/trailing whitespace broke valid https link: {md:?}"
                );
            }
            if frag.contains("\thttps://example.com/img.png ") {
                assert!(
                    md.contains("(https://example.com/img.png)"),
                    "leading/trailing whitespace broke valid https img: {md:?}"
                );
            }
            if frag.contains("alt=\"图🙂\n\n# Injected") {
                assert!(
                    md.contains("](https://example.com/a.png)") && !md.contains("\n# Injected"),
                    "newline in <img alt> broke image syntax or injected heading: {md:?}"
                );
            }
        }

        // Combined random compositions of hostile fragments.
        for case in 0..30 {
            let mut combined = String::from("<div>");
            for _ in 0..(2 + rng.range(4)) {
                combined.push_str(hostile_fragments[rng.range(hostile_fragments.len())]);
            }
            combined.push_str("</div>");
            let md = html_to_markdown(&combined).expect("combined hostile HTML converts");
            let tree = SyntaxTree::parse(md.as_str(), DialectFlags::pica());
            let mut html_nodes = Vec::new();
            collect_html_nodes(&tree, &md, &tree.root(), &mut html_nodes);
            for raw_html in &html_nodes {
                assert!(
                    raw_html.eq_ignore_ascii_case("<br>"),
                    "seed={seed:#x} case={case}: raw HTML escaped into Markdown: {raw_html:?}\nmd={md:?}"
                );
            }
        }
    }
}

#[test]
fn frontmatter_rewrite_and_draft_toggle_walker() {
    let dialect = DialectFlags::pica();

    // ORACLE 1: Removing nonexistent keys from a plain doc with NO frontmatter
    // MUST be a no-op (`Ok(None)`), NEVER injecting an empty `---\n{}\n---` block!
    let plain = "# 无头文档 🙂\n\n正文内容。\n";
    let plain_tree = SyntaxTree::parse(plain, dialect);
    let noop = frontmatter_rewrite(&plain_tree, plain, &Map::new(), &["missing".to_owned()])
        .expect("remove_keys on no-FM doc should not error");
    assert!(
        noop.is_none(),
        "frontmatter_rewrite injected frontmatter when patch was empty on a no-FM document: {noop:?}"
    );

    // ORACLE 2: Empty TOML frontmatter (`+++\n+++\n`) MUST support `frontmatter_set_draft(true)`
    // just like empty YAML frontmatter (`---\n---\n`)!
    for (label, doc) in [
        ("empty-yaml-lf", "---\n---\n\n# Body\n"),
        ("empty-yaml-crlf", "---\r\n---\r\n\r\n# Body\r\n"),
        ("empty-toml-lf", "+++\n+++\n\n# Body\n"),
        ("empty-toml-crlf", "+++\r\n+++\r\n\r\n# Body\r\n"),
    ] {
        let mut session = DocumentSession::from_bytes(doc.as_bytes(), dialect).unwrap();
        let tx = frontmatter_set_draft(session.syntax(), session.text(), true)
            .unwrap_or_else(|err| panic!("{label}: frontmatter_set_draft(true) failed: {err:?}"))
            .expect("empty frontmatter should produce a draft=true transaction");
        session
            .commit(None, &tx, None, Timestamp::from_millis(10))
            .unwrap();
        let meta = frontmatter_metadata(session.syntax(), session.text()).unwrap_or_else(|| {
            panic!(
                "{label}: metadata became invalid after set_draft:\n{}",
                session.text()
            )
        });
        assert_eq!(
            frontmatter_draft(&meta),
            FrontmatterDraft::Draft,
            "{label}: draft state not Draft after toggle"
        );
        assert!(
            session.text().to_string().ends_with("# Body\n")
                || session.text().to_string().ends_with("# Body\r\n"),
            "{label}: markdown body altered: {:?}",
            session.text().to_string()
        );
    }

    // ORACLE 3: Randomized YAML & TOML rewrite cycles preserve Markdown body byte-for-byte
    // and never allow multiline values containing `---` or `+++` to break out of frontmatter!
    let values = [
        json!("普通标题 🙂"),
        json!("line1\n---\nline2"),
        json!("line1\n+++\nline2"),
        json!(true),
        json!(42),
        json!(["tag-a", "中文标签"]),
    ];
    let keys = ["title", "summary", "note", "draft", "tags"];

    for seed in [0x4B02_0001u64, 0x4B02_0002u64] {
        let mut rng = Rng::new(seed);
        let body = "\n# 正文标题 🙂\n\n绝对不能被破坏的正文 `code`。\n";
        let initial = if rng.coin() {
            format!("---\ntitle: init\n---\n{body}")
        } else {
            format!("+++\ntitle = \"init\"\n+++\n{body}")
        };
        let mut session = DocumentSession::from_bytes(initial.as_bytes(), dialect).unwrap();

        for step in 0..20 {
            let mut patch = Map::new();
            let mut remove = Vec::new();
            let k = keys[rng.range(keys.len())];
            if rng.range(4) == 0 {
                remove.push(k.to_owned());
            } else {
                patch.insert(k.to_owned(), values[rng.range(values.len())].clone());
            }
            if let Ok(Some(edit)) =
                frontmatter_rewrite(session.syntax(), session.text(), &patch, &remove)
            {
                let tx = pica_buffer::Transaction::new(vec![edit]);
                session
                    .commit(None, &tx, None, Timestamp::from_millis(step as u64 + 1))
                    .expect("frontmatter rewrite commit");
                let text = session.text().to_string();
                assert!(
                    text.ends_with(body),
                    "seed={seed:#x} step={step}: frontmatter_rewrite corrupted body!\ntext={text:?}"
                );
                let meta = frontmatter_metadata(session.syntax(), session.text())
                    .unwrap_or_else(|| {
                        panic!("seed={seed:#x} step={step}: invalid frontmatter after rewrite!\ntext={text:?}")
                    });
                for (pk, pv) in &patch {
                    assert!(
                        meta.contains_key(pk),
                        "seed={seed:#x} step={step}: patched key {pk:?} ({pv:?}) missing from parsed meta={meta:?}\ntext={text:?}"
                    );
                }
            }
        }
    }
}

fn char_boundaries(s: &str) -> Vec<usize> {
    let mut b: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    b.push(s.len());
    b
}

fn assert_editor_invariants(
    seed: u64,
    step: usize,
    session: &DocumentSession,
    panes: &[pica_editor::PaneId],
) {
    let text = session.text().to_string();
    let fresh = SyntaxTree::parse(session.text(), DialectFlags::pica());
    assert_eq!(
        debug_tree(&session.syntax().root(), session.text()),
        debug_tree(&fresh.root(), session.text()),
        "seed={seed:#x} step={step}: DocumentSession syntax tree diverged from fresh parse!"
    );
    for &pid in panes {
        let pane = session.pane(pid).expect("pane exists");
        let mut last_end = 0;
        for sel in pane.selections().iter() {
            let r = sel.range();
            assert!(
                r.start.get() >= last_end && r.end.get() <= text.len(),
                "seed={seed:#x} step={step}: invalid selection {sel:?} for len={}",
                text.len()
            );
            assert!(
                text.is_char_boundary(r.start.get()) && text.is_char_boundary(r.end.get()),
                "seed={seed:#x} step={step}: selection {sel:?} landed inside UTF-8 char!"
            );
            last_end = r.end.get();
        }
        if let Some(marked) = pane.marked_range() {
            assert!(
                marked.start <= marked.end
                    && marked.end.get() <= text.len()
                    && text.is_char_boundary(marked.start.get())
                    && text.is_char_boundary(marked.end.get()),
                "seed={seed:#x} step={step}: invalid marked_range {marked:?}"
            );
        }
    }
}

#[test]
fn multi_seed_editor_commands_multicursor_table_and_formatter_walker() {
    let dialect = DialectFlags::pica();
    let snips = ["你好🙂", "a", "*", "`", "[", "-", "1. ", "|c|", "\n", "  "];
    let html_snips = [
        "<p><strong>粗体</strong> 与 <a href=\"https://example.com\">链接</a></p>",
        "<ul><li>项1</li><li>项2</li></ul>",
    ];

    for seed in [0x4B03_0001u64, 0x4B03_0002u64, 0x4B03_0003u64] {
        let mut rng = Rng::new(seed);
        let initial = concat!(
            "# 编辑器测试 🙂\n\n",
            "- [ ] 任务一\n",
            "- 普通列表项\n\n",
            "| 列A | 列B |\n",
            "| :--- | ---: |\n",
            "| 值1 | 中文值2 |\n\n",
            "> 引用文本\n\n",
            "普通段落内容。\n",
        );
        let mut session = DocumentSession::from_bytes(initial.as_bytes(), dialect).unwrap();
        let p1 = session.attach_pane();
        let p2 = session.attach_pane();
        let panes = [p1, p2];

        for step in 0..80 {
            let active_pane = panes[rng.range(panes.len())];
            let text = session.text().to_string();
            let bounds = char_boundaries(&text);

            // Randomly position 1 or 2 cursors/selections on valid char boundaries.
            if rng.range(3) != 0 {
                let mut sels = Vec::new();
                let count = if rng.range(4) == 0 { 2 } else { 1 };
                for _ in 0..count {
                    let a = bounds[rng.range(bounds.len())];
                    let b = bounds[rng.range(bounds.len())];
                    sels.push(Selection::new(BufferOffset::new(a), BufferOffset::new(b)));
                }
                let primary = sels.remove(0);
                let set = SelectionSet::new(primary, sels);
                session.pane_mut(active_pane).unwrap().set_selections(set);
            }

            // Occasionally toggle IME marked_range to verify structural commands freeze cleanly.
            if rng.range(12) == 0 {
                let a = bounds[rng.range(bounds.len())];
                let b = bounds[(rng.range(bounds.len())).min(bounds.len() - 1)];
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                session.pane_mut(active_pane).unwrap().set_marked_range(
                    (lo < hi).then_some(BufferOffset::new(lo)..BufferOffset::new(hi)),
                );
            } else if rng.range(3) == 0 {
                session
                    .pane_mut(active_pane)
                    .unwrap()
                    .set_marked_range(None);
            }

            let pane_snapshot = session.pane(active_pane).unwrap().clone();
            let ts = Timestamp::from_millis((step as u64 + 1) * 500);

            let maybe_tx = match rng.range(24) {
                0 => insert_text(&session, &pane_snapshot, snips[rng.range(snips.len())]),
                1 => backspace(&session, &pane_snapshot),
                2 => delete_forward(&session, &pane_snapshot),
                3 => enter(&session, &pane_snapshot),
                4 => soft_enter(&session, &pane_snapshot),
                5 => {
                    match smart_insert_text(&session, &pane_snapshot, snips[rng.range(snips.len())])
                    {
                        Some(SmartInput::Edit(tx)) => Some(tx),
                        Some(SmartInput::MoveCaret(off)) => {
                            session
                                .pane_mut(active_pane)
                                .unwrap()
                                .set_selections(SelectionSet::caret(off));
                            None
                        }
                        None => None,
                    }
                }
                6 => smart_backspace(&session, &pane_snapshot),
                7 => {
                    let fmts = [
                        InlineFormat::Strong,
                        InlineFormat::Emphasis,
                        InlineFormat::Code,
                        InlineFormat::Strikethrough,
                    ];
                    toggle_inline(&session, &pane_snapshot, fmts[rng.range(fmts.len())])
                }
                8 => toggle_unordered_list(&session, &pane_snapshot),
                9 => toggle_ordered_list(&session, &pane_snapshot),
                10 => toggle_task_list(&session, &pane_snapshot),
                11 => toggle_blockquote(&session, &pane_snapshot),
                12 => set_heading_level(&session, &pane_snapshot, rng.range(7) as u8),
                13 => indent(&session, &pane_snapshot),
                14 => outdent(&session, &pane_snapshot),
                15 => insert_table(&session, &pane_snapshot, 1 + rng.range(3), 1 + rng.range(3)),
                16 => insert_code_block(
                    &session,
                    &pane_snapshot,
                    if rng.coin() { "rust" } else { "" },
                ),
                17 => insert_math_block(&session, &pane_snapshot),
                18 => insert_horizontal_rule(&session, &pane_snapshot),
                19 => {
                    let off = pane_snapshot.selections().primary().head;
                    toggle_task(&session, &pane_snapshot, off)
                }
                20 => paste_html(
                    &session,
                    &pane_snapshot,
                    html_snips[rng.range(html_snips.len())],
                )
                .unwrap(),
                21 => {
                    // Find any live table in document and execute a randomized TableOp!
                    let mut tx_out = None;
                    for i in 0..session.syntax().top_level_count() {
                        if session.syntax().top_level_kind(i) == Some(SyntaxKind::Table)
                            && let Some(blk) = session.syntax().top_level_block(i)
                            && let Some(tv) = TableView::at(session.syntax(), blk.range().start)
                        {
                            let cols = tv.column_count().max(1);
                            let rows = tv.body_row_count();
                            let op = match rng.range(6) {
                                0 => TableOp::SetCell {
                                    row: rng.range(rows + 1),
                                    column: rng.range(cols),
                                    text: "细胞|值🙂\n换行".to_owned(),
                                },
                                1 => TableOp::InsertRow {
                                    at: 1 + rng.range(rows + 1),
                                },
                                2 => TableOp::DeleteRow {
                                    row: 1 + rng.range(rows.max(1)),
                                },
                                3 => TableOp::InsertColumn {
                                    at: rng.range(cols + 1),
                                },
                                4 => TableOp::DeleteColumn {
                                    column: rng.range(cols),
                                },
                                _ => TableOp::SetAlignment {
                                    column: rng.range(cols),
                                    alignment: match rng.range(4) {
                                        0 => ColumnAlignment::None,
                                        1 => ColumnAlignment::Left,
                                        2 => ColumnAlignment::Center,
                                        _ => ColumnAlignment::Right,
                                    },
                                },
                            };
                            if let Ok(tx) =
                                table_rewrite(session.text(), session.syntax(), &tv, &op)
                            {
                                tx_out = Some(tx);
                            }
                            break;
                        }
                    }
                    tx_out
                }
                22 => {
                    // ORACLE: Format Document MUST be strictly idempotent!
                    if let Some(tx) = format_document(&session, &pane_snapshot) {
                        session.commit(Some(active_pane), &tx, None, ts).unwrap();
                        let second = format_edits(&session);
                        assert!(
                            second.is_empty(),
                            "seed={seed:#x} step={step}: format_document is NOT idempotent! second edits={second:?}\ntext={:?}",
                            session.text().to_string()
                        );
                    }
                    None
                }
                _ => {
                    // ORACLE: Undo followed by Redo restores byte-exact text!
                    let before = session.text().to_string();
                    if matches!(session.undo(Some(active_pane)), Ok(Some(_))) {
                        assert_editor_invariants(seed, step, &session, &panes);
                        let _ = session.redo(Some(active_pane));
                        assert_eq!(
                            session.text().to_string(),
                            before,
                            "seed={seed:#x} step={step}: undo->redo failed to restore exact text!"
                        );
                    }
                    None
                }
            };

            if let Some(tx) = maybe_tx {
                session
                    .commit(Some(active_pane), &tx, None, ts)
                    .unwrap_or_else(|err| {
                        panic!("seed={seed:#x} step={step}: command returned uncommittable transaction: {err:?}")
                    });
            }

            assert_editor_invariants(seed, step, &session, &panes);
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
