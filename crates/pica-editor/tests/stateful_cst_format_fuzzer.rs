//! Stateful multi-pane, multi-cursor, CST/formatter/table/frontmatter/projection
//! randomized simulation fuzzer for `pica-editor`.
//!
//! Unlike one-shot formatting tests, this fuzzer maintains a live
//! `DocumentSession` with two independent panes (`LiveWysiwyg` + `RawSource`),
//! tracked selections, and a carried incremental `ViewportProjection` cache
//! across hundreds of interleaved mutations:
//! - multi-cursor arbitrary insertions & deletions (including mixed CRLF/LF,
//!   CJK, ZWJ emoji, combining accents, pipe tables, fences, math, callouts,
//!   YAML/TOML frontmatter),
//! - structural editing commands (`enter`, `soft_enter`, `backspace`,
//!   `delete_forward`, `indent`, `outdent`, `toggle_inline`, `toggle_task`,
//!   `toggle_blockquote`, `toggle_unordered_list`, `toggle_ordered_list`,
//!   `set_heading_level`, `smart_insert_text`, `smart_backspace`,
//!   `insert_link_template`, `insert_table`, `insert_code_block`,
//!   `insert_math_block`),
//! - `table_rewrite` 2D table mutations,
//! - `frontmatter_rewrite` metadata patches,
//! - `format_document` with immediate strict idempotence check,
//! - `undo` / `redo` / `break_undo_step` / full undo-to-root & redo-to-tip.
//!
//! Unforgiving Oracles enforced on EVERY step:
//! 1. Exact incremental CST == cold full `SyntaxTree::parse` isomorphism.
//! 2. Exact incremental `ViewportProjection` == cold `ViewportProjection` folds.
//! 3. `present_block` and `document_spell_ranges` never panic and yield valid
//!    UTF-8 char-boundary ranges within `0..text.len()`.
//! 4. Every pane's selections and tracked selections remain valid & in bounds.
//! 5. `format_document` is strictly idempotent (`format_edits` empty on pass 2)
//!    and never panics or corrupts CST/line-ending invariants.
//! 6. Adversarial `html_to_markdown` fuzzing never panics, never emits active
//!    script/javascript payloads, and produces valid idempotently-formattable MD.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::Range;

use pica_buffer::{
    Bias, BufferMetadata, BufferOffset, LineEnding, Rope, Selection, SelectionSet, TextEdit,
    TextSource, Timestamp, Transaction, UndoPolicy,
};
use pica_editor::commands::{self, InlineFormat, SmartInput};
use pica_editor::format::{format_document, format_edits};
use pica_editor::html_paste::html_to_markdown;
use pica_editor::{
    ColumnAlignment, Direction, DocumentSession, FindOptions, FindState, FoldSource, PaneId,
    PreparedBulk, ProjectionPolicy, ReplaceScope, TableOp, TableView, ViewportProjection,
    caret_step, frontmatter_rewrite, present_block, table_rewrite,
};
use pica_markdown::{
    DialectFlags, RedElement, RedNode, SpellRangeOptions, SyntaxKind, SyntaxTree, TokenKind,
};
use serde_json::{Map, Value, json};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xD1B5_4A32_D192_ED03) ^ env_seed_salt())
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

/// Canonical lossless CST signature: kind, exact byte range, and token bytes.
#[derive(Debug, PartialEq, Eq)]
enum CstElem {
    Node(SyntaxKind, usize, usize, Vec<CstElem>),
    Token(TokenKind, usize, usize, String),
}

fn snapshot_node(node: &RedNode, text: &Rope) -> CstElem {
    let r = node.range();
    let children = node
        .children()
        .map(|elem| match elem {
            RedElement::Node(child) => snapshot_node(&child, text),
            RedElement::Token(tok) => {
                let tr = tok.range();
                CstElem::Token(
                    tok.kind(),
                    tr.start.get(),
                    tr.end.get(),
                    text.slice(tr).into_owned(),
                )
            }
        })
        .collect();
    CstElem::Node(node.kind(), r.start.get(), r.end.get(), children)
}

fn assert_cst_isomorphism(session: &DocumentSession, ctx: &str) {
    let text = session.text();
    let live = snapshot_node(&session.syntax().root(), text);
    let cold_tree = SyntaxTree::parse(&text.reader(), session.syntax().dialect());
    let cold = snapshot_node(&cold_tree.root(), text);
    assert_eq!(
        live,
        cold,
        "{ctx}: INCREMENTAL CST DIVERGED FROM COLD FULL PARSE! text={:?}",
        text.to_string()
    );
}

fn assert_projection_and_presentation_oracles(
    session: &DocumentSession,
    pane: PaneId,
    policy: ProjectionPolicy,
    prev: Option<&ViewportProjection>,
    ctx: &str,
) -> ViewportProjection {
    let text = session.text();
    let syntax = session.syntax();
    let reveal: Vec<Range<BufferOffset>> = session
        .pane(pane)
        .expect("pane")
        .selections()
        .iter()
        .map(|s| s.range())
        .collect();

    let inc = ViewportProjection::new(text, syntax, policy, &reveal, prev);
    let cold = ViewportProjection::new(text, syntax, policy, &reveal, None);

    let full = BufferOffset::ZERO..BufferOffset::new(text.len());
    let inc_folds: Vec<_> = inc.folds_in(&full).collect();
    let cold_folds: Vec<_> = cold.folds_in(&full).collect();
    assert_eq!(
        inc_folds,
        cold_folds,
        "{ctx}: INCREMENTAL ViewportProjection DIVERGED FROM COLD PROJECTION! policy={policy:?} text={:?}",
        text.to_string()
    );

    // Every fold range must lie on valid UTF-8 char boundaries and be non-empty.
    for fold in &inc_folds {
        assert!(
            fold.range.start < fold.range.end,
            "{ctx}: empty fold {fold:?}"
        );
        assert!(
            fold.range.end.get() <= text.len(),
            "{ctx}: OOB fold {fold:?}"
        );
        assert!(
            text.is_char_boundary(fold.range.start),
            "{ctx}: non-char fold start"
        );
        assert!(
            text.is_char_boundary(fold.range.end),
            "{ctx}: non-char fold end"
        );
    }

    // `present_block` must succeed on every top-level block without panicking.
    for block_idx in 0..syntax.top_level_count() {
        let pres = present_block(text, syntax, &inc, block_idx)
            .unwrap_or_else(|| panic!("{ctx}: present_block returned None for block {block_idx}"));
        assert!(
            pres.range.end.get() <= text.len(),
            "{ctx}: OOB presentation"
        );
        for leaf in &pres.leaves {
            assert!(leaf.range.end.get() <= text.len(), "{ctx}: OOB leaf");
        }
    }

    // Spell-range extraction must stay on UTF-8 char boundaries within `0..text.len()`.
    let spell = session.document_spell_ranges(&SpellRangeOptions::default());
    for span in &spell.checkable_spans {
        assert!(
            span.start <= span.end && span.end <= text.len(),
            "{ctx}: OOB spell range"
        );
        assert!(
            text.is_char_boundary(BufferOffset::new(span.start)),
            "{ctx}: bad spell start"
        );
        assert!(
            text.is_char_boundary(BufferOffset::new(span.end)),
            "{ctx}: bad spell end"
        );
    }

    // `caret_step` in both directions from every pane caret must land on a valid
    // char boundary and make strict progress (no infinite loop / stall).
    for sel in session.pane(pane).expect("pane").selections().iter() {
        let head = sel.head;
        let left = caret_step(text, &inc, head, Direction::Left);
        let right = caret_step(text, &inc, head, Direction::Right);
        assert!(
            left <= head && text.is_char_boundary(left),
            "{ctx}: bad caret_step Left {head:?} -> {left:?}"
        );
        assert!(
            right >= head && text.is_char_boundary(right),
            "{ctx}: bad caret_step Right {head:?} -> {right:?}"
        );
        if head > BufferOffset::ZERO {
            assert!(left < head, "{ctx}: caret_step Left stalled at {head:?}");
        }
        if head.get() < text.len() {
            assert!(right > head, "{ctx}: caret_step Right stalled at {head:?}");
        }
    }

    inc
}

fn assert_all_panes_valid(session: &DocumentSession, ctx: &str) {
    let text = session.text();
    for id in session.pane_ids() {
        let pane = session.pane(id).expect("pane");
        assert!(
            pane.selections().check(text).is_ok(),
            "{ctx}: pane {id:?} invalid selections {:?} for len {}",
            pane.selections(),
            text.len()
        );
        for sel in pane.selections().iter() {
            assert!(
                text.is_char_boundary(sel.anchor),
                "{ctx}: anchor off char boundary"
            );
            assert!(
                text.is_char_boundary(sel.head),
                "{ctx}: head off char boundary"
            );
        }
        if let Some(marked) = pane.marked_range() {
            assert!(
                marked.start <= marked.end && marked.end.get() <= text.len(),
                "{ctx}: pane {id:?} OOB marked_range {marked:?} for len {}",
                text.len()
            );
            assert!(
                text.is_char_boundary(marked.start),
                "{ctx}: pane {id:?} marked_range.start off char boundary"
            );
            assert!(
                text.is_char_boundary(marked.end),
                "{ctx}: pane {id:?} marked_range.end off char boundary"
            );
        }
    }
}

fn snap_grapheme(text: &Rope, raw: usize) -> BufferOffset {
    let clipped = text.clip_offset(BufferOffset::new(raw % (text.len() + 1)), Bias::Left);
    if text.is_grapheme_boundary(clipped) {
        clipped
    } else {
        text.prev_grapheme_boundary(clipped)
    }
}

fn random_selections(rng: &mut Rng, text: &Rope, count: usize) -> SelectionSet {
    let mut sels = Vec::with_capacity(count);
    for _ in 0..count {
        let a = snap_grapheme(text, rng_offset(rng, text.len()));
        let b = if rng.coin() {
            a
        } else {
            snap_grapheme(text, rng_offset(rng, text.len()))
        };
        sels.push(Selection::new(a, b));
    }
    let mut iter = sels.into_iter();
    let primary = iter.next().unwrap_or_default();
    SelectionSet::new(primary, iter)
}

fn rng_offset(rng: &mut Rng, len: usize) -> usize {
    if len == 0 { 0 } else { rng.range(len + 1) }
}

const NASTY_SNIPPETS: &[&str] = &[
    " ",
    "  \n",
    "\r\n",
    "\n\n\n",
    "# ",
    "##  Title  ##  ",
    "- [ ] task ",
    "> [!NOTE]\n> body",
    "| a | b |\n| :- | -: |\n| 你好 | 👨‍👩‍👧‍👦 |\n",
    "|",
    "```rust\nlet x = 1;\n```\n",
    "$$\nx^2 + y^2\n$$\n",
    "---\ntitle: 测试\npublish: false\n---\n",
    "**bold** _em_ `code` ~~del~~",
    "[link](https://example.org/a(b))",
    "e\u{0301}",
    "\u{00A0}",
    "<!-- comment -->",
    "[^1]: foot\n",
    "[ref]: https://example.org \"Title\"\n",
    "[click][ref] and [^1] ",
    "a\\|b",
    "\\*escaped\\* ",
    "====\n",
    "----\n",
];

const INITIAL_DOCS: &[(&str, LineEnding)] = &[
    (
        "---\ntitle: Initial\ndraft: false\n---\n\n# Heading  \n\n| Col A | Col B |\n| :--- | ---: |\n| 你好 | 🙂 |\n| x | y |\n\n- [ ]  one\n- [x]   two\n\n> [!TIP]\n> nested [jump][ref]\n\n[ref]: https://example.org/one\n\n```rust\nfn main() {}\n```\n",
        LineEnding::Lf,
    ),
    (
        "+++\r\ntitle = \"TOML 笔记\"\r\npublish = true\r\n+++\r\n\r\n##  Section  ##  \r\n\r\nPara with **bold** and $x+1$ and `code` and [link][r1].\r\n\r\n|a|b|c|\r\n|:-|-:|:-:|\r\n|1|你好|👨‍👩‍👧|\r\n\r\n[r1]: https://example.org/crlf\r\n",
        LineEnding::Crlf,
    ),
    (
        "# Mixed & Tricky\n\n> > quote  \r\n> -   item\n\n$$\n\\sum_i x_i\r\n$$\n\n[ref]:   https://example.org  \n\n<div>raw</div>\n\n| H1 | H2 |\n| --- | --- |\n| a\\|b | c |\n",
        LineEnding::Lf,
    ),
    (
        "\n\n#   Leading Blanks   \n\n\n\n- [ ] item 1\n  - [x] nested\n\nSetext  \n===  \n\n[a][b]\n\n[b]: https://example.org/b\n",
        LineEnding::Lf,
    ),
    (
        "> - ```\n>   unclosed fence inside quote list\n> | p | q |\n> | - | - |\n> | 1 | 2 |\n\nNormal after\n",
        LineEnding::Lf,
    ),
    (
        "---\ninvalid: [yaml\n---\n\n# After broken FM\n\n| x | y |\n| :-: | :-: |\n| e\u{0301} | \u{00A0} |\n",
        LineEnding::Lf,
    ),
];

fn find_first_table(session: &DocumentSession) -> Option<TableView> {
    let syntax = session.syntax();
    for i in 0..syntax.top_level_count() {
        if let Some(node) = syntax.top_level_block(i)
            && node.kind() == SyntaxKind::Table
            && let Some(view) = TableView::new(&node)
        {
            return Some(view);
        }
    }
    None
}

#[test]
fn multi_seed_stateful_editor_cst_format_table_projection_fuzzer() {
    for round in 0..2 {
        for (doc_idx, &(initial, line_ending)) in INITIAL_DOCS.iter().enumerate() {
            let seed = 0xED17_0000u64 + (round as u64) * 100 + doc_idx as u64;
            let mut rng = Rng::new(seed);
            let mut session = DocumentSession::new(
                Rope::from(initial),
                BufferMetadata {
                    has_bom: doc_idx == 1,
                    line_ending,
                },
                DialectFlags::pica(),
            );
            let pane_a = session.attach_pane();
            let pane_b = session.attach_pane();
            let tracked_id = session.track(SelectionSet::caret(BufferOffset::ZERO));

            let mut proj_a: Option<ViewportProjection> = None;
            let mut proj_b: Option<ViewportProjection> = None;
            let mut ts = 1u64;

            let check_all = |session: &DocumentSession,
                             proj_a: &mut Option<ViewportProjection>,
                             proj_b: &mut Option<ViewportProjection>,
                             ctx: &str| {
                assert_cst_isomorphism(session, ctx);
                assert_all_panes_valid(session, ctx);
                if let Some(tracked) = session.tracked(tracked_id) {
                    assert!(
                        tracked.check(session.text()).is_ok(),
                        "{ctx}: tracked selection invalid"
                    );
                }
                let next_a = assert_projection_and_presentation_oracles(
                    session,
                    pane_a,
                    ProjectionPolicy::LiveWysiwyg,
                    proj_a.as_ref(),
                    ctx,
                );
                let next_b = assert_projection_and_presentation_oracles(
                    session,
                    pane_b,
                    ProjectionPolicy::RawSource,
                    proj_b.as_ref(),
                    ctx,
                );
                *proj_a = Some(next_a);
                *proj_b = Some(next_b);
            };

            check_all(
                &session,
                &mut proj_a,
                &mut proj_b,
                &format!("seed={seed} init"),
            );

            for step in 0..150 {
                let ctx = format!("seed={seed} step={step}");
                let active_pane = if rng.coin() { pane_a } else { pane_b };

                // Randomize active pane selection (1..=3 cursors) before command.
                let sel_count = if rng.range(4) == 0 {
                    2 + rng.range(2)
                } else {
                    1
                };
                let sels = random_selections(&mut rng, session.text(), sel_count);
                session
                    .pane_mut(active_pane)
                    .expect("pane")
                    .set_selections(sels);

                // Occasionally attach an active IME marked_range on the INACTIVE pane
                // so cross-pane edits, bulk replaces, formatting, and undo/redo must
                // remap or clear it without breaking UTF-8 char boundaries.
                let inactive_pane = if active_pane == pane_a {
                    pane_b
                } else {
                    pane_a
                };
                if step % 11 == 0 && !session.text().is_empty() {
                    let text = session.text();
                    let m1 = snap_grapheme(text, rng_offset(&mut rng, text.len()));
                    let m2 = snap_grapheme(text, rng_offset(&mut rng, text.len()));
                    let range = if m1 <= m2 { m1..m2 } else { m2..m1 };
                    session
                        .pane_mut(inactive_pane)
                        .expect("inactive pane")
                        .set_marked_range((!range.is_empty()).then_some(range));
                } else if step % 11 == 5 {
                    session
                        .pane_mut(inactive_pane)
                        .expect("inactive pane")
                        .set_marked_range(None);
                }

                ts += 1000;
                let stamp = Timestamp::from_millis(ts);
                let op = rng.range(100);

                if op < 20 {
                    // Multi-cursor arbitrary insert/replace with nasty Markdown/Unicode snippets.
                    let snippet = NASTY_SNIPPETS[rng.range(NASTY_SNIPPETS.len())];
                    let tx = commands::insert_text(
                        &session,
                        session.pane(active_pane).unwrap(),
                        snippet,
                    );
                    if let Some(tx) = tx {
                        session
                            .commit(Some(active_pane), &tx, None, stamp)
                            .expect(&ctx);
                    }
                } else if op < 52 {
                    // Structural editing commands.
                    let pane = session.pane(active_pane).unwrap();
                    let maybe_tx = match rng.range(18) {
                        0 => commands::enter(&session, pane),
                        1 => commands::soft_enter(&session, pane),
                        2 => commands::backspace(&session, pane),
                        3 => commands::delete_forward(&session, pane),
                        4 => commands::indent(&session, pane),
                        5 => commands::outdent(&session, pane),
                        6 => commands::toggle_inline(&session, pane, InlineFormat::Strong),
                        7 => commands::toggle_inline(&session, pane, InlineFormat::Emphasis),
                        8 => commands::toggle_inline(&session, pane, InlineFormat::Code),
                        9 => commands::toggle_inline(&session, pane, InlineFormat::Strikethrough),
                        10 => commands::toggle_blockquote(&session, pane),
                        11 => commands::toggle_unordered_list(&session, pane),
                        12 => commands::toggle_ordered_list(&session, pane),
                        13 => commands::toggle_task_list(&session, pane),
                        14 => commands::toggle_task_at_caret(&session, pane),
                        15 => commands::set_heading_level(&session, pane, (rng.range(7)) as u8),
                        16 => {
                            let ch = match rng.range(5) {
                                0 => "*",
                                1 => "`",
                                2 => "[",
                                3 => "(",
                                _ => "$",
                            };
                            match commands::smart_insert_text(&session, pane, ch) {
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
                        _ => commands::smart_backspace(&session, pane),
                    };
                    if let Some(tx) = maybe_tx {
                        session
                            .commit(Some(active_pane), &tx, None, stamp)
                            .expect(&ctx);
                    }
                } else if op < 62 {
                    // Insert block structures or link templates.
                    let pane = session.pane(active_pane).unwrap();
                    let maybe_tx = match rng.range(5) {
                        0 => commands::insert_table(
                            &session,
                            pane,
                            2 + rng.range(2),
                            2 + rng.range(2),
                        ),
                        1 => commands::insert_code_block(&session, pane, "rust"),
                        2 => commands::insert_math_block(&session, pane),
                        3 => commands::insert_link_template(&session, pane),
                        _ => commands::insert_horizontal_rule(&session, pane),
                    };
                    if let Some(tx) = maybe_tx {
                        session
                            .commit(Some(active_pane), &tx, None, stamp)
                            .expect(&ctx);
                    }
                } else if op < 72 {
                    // 2D table_rewrite on any live table in the document!
                    if let Some(view) = find_first_table(&session) {
                        let rows = 1 + view.body_row_count();
                        let cols = view.column_count();
                        if rows > 0 && cols > 0 {
                            let table_op = match rng.range(6) {
                                0 => TableOp::SetCell {
                                    row: rng.range(rows),
                                    column: rng.range(cols),
                                    text: if rng.coin() {
                                        "cell | pipe 你好".to_owned()
                                    } else {
                                        "  padded 🙂 ".to_owned()
                                    },
                                },
                                1 => TableOp::InsertRow {
                                    at: 1 + rng.range(rows),
                                },
                                2 if rows > 1 => TableOp::DeleteRow {
                                    row: 1 + rng.range(rows - 1),
                                },
                                3 => TableOp::InsertColumn {
                                    at: rng.range(cols + 1),
                                },
                                4 if cols > 1 => TableOp::DeleteColumn {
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
                                table_rewrite(session.text(), session.syntax(), &view, &table_op)
                            {
                                session
                                    .commit(Some(active_pane), &tx, None, stamp)
                                    .expect(&ctx);
                            }
                        }
                    }
                } else if op < 78 {
                    // frontmatter_rewrite patching/removing metadata keys!
                    let mut patch = Map::new();
                    patch.insert("title".to_owned(), json!(format!("Doc {step} 你好")));
                    if rng.coin() {
                        patch.insert("publish".to_owned(), Value::Bool(rng.coin()));
                    }
                    let remove = if rng.coin() {
                        vec!["draft".to_owned()]
                    } else {
                        Vec::new()
                    };
                    if let Ok(Some(edit)) =
                        frontmatter_rewrite(session.syntax(), session.text(), &patch, &remove)
                    {
                        let tx =
                            Transaction::new(vec![edit]).with_undo_policy(UndoPolicy::Boundary);
                        session
                            .commit(Some(active_pane), &tx, None, stamp)
                            .expect(&ctx);
                    }
                } else if op < 84 {
                    // Bulk Find & Replace via `PreparedBulk` + `commit_bulk`!
                    let query = match rng.range(4) {
                        0 => "ref",
                        1 => "你好",
                        2 => "a",
                        _ => "\\|",
                    };
                    let mut find = FindState::new();
                    if find
                        .set_query(
                            query,
                            FindOptions {
                                regex: query == "\\|",
                                case_sensitive: false,
                                whole_word: false,
                            },
                        )
                        .is_ok()
                    {
                        let rev = session.revision();
                        find.search(session.text(), rev);
                        let repl = if rng.coin() { "REPL_🙂" } else { "ref2" };
                        if let Ok(Some(bulk)) =
                            find.replace_batch(session.text(), repl, ReplaceScope::All, 64)
                        {
                            let prepared = PreparedBulk::new(session.syntax(), bulk);
                            session
                                .commit_bulk(Some(active_pane), prepared, rev)
                                .expect(&ctx);
                        }
                    }
                } else if op < 92 {
                    // Format Document + STRICT IDEMPOTENCE ORACLE on the LIVE incremental CST!
                    let before_text = session.text().to_string();
                    let was_pure_lf = !before_text.contains('\r');
                    let was_pure_crlf = before_text.contains("\r\n")
                        && !before_text.replace("\r\n", "").contains('\n');
                    if let Some(tx) = format_document(&session, session.pane(active_pane).unwrap())
                    {
                        session
                            .commit(Some(active_pane), &tx, None, stamp)
                            .expect(&ctx);
                        let after_text = session.text().to_string();
                        if was_pure_lf {
                            assert!(
                                !after_text.contains('\r'),
                                "{ctx}: format_document introduced CR into pure-LF doc: {after_text:?}"
                            );
                        }
                        if was_pure_crlf {
                            assert!(
                                !after_text.replace("\r\n", "").contains('\n'),
                                "{ctx}: format_document introduced bare LF into pure-CRLF doc: {after_text:?}"
                            );
                        }
                        let second_edits = format_edits(&session);
                        assert!(
                            second_edits.is_empty(),
                            "{ctx}: FORMAT DOCUMENT NOT IDEMPOTENT!\nbefore={before_text:?}\nafter={after_text:?}\nsecond_edits={second_edits:?}"
                        );
                        assert!(
                            format_document(&session, session.pane(active_pane).unwrap()).is_none(),
                            "{ctx}: second format_document returned Some"
                        );
                    }
                } else if op < 96 {
                    // Undo / Redo interleaving.
                    if rng.coin() && session.can_undo() {
                        let _ = session.undo(Some(active_pane)).expect(&ctx);
                    } else if session.can_redo() {
                        let _ = session.redo(Some(active_pane)).expect(&ctx);
                    } else {
                        session.break_undo_step();
                    }
                } else {
                    // Direct raw TextEdit splice at random char boundary.
                    let text = session.text();
                    let a = snap_grapheme(text, rng_offset(&mut rng, text.len()));
                    let b = snap_grapheme(text, rng_offset(&mut rng, text.len()));
                    let (start, end) = if a <= b { (a, b) } else { (b, a) };
                    let repl = if rng.coin() {
                        ""
                    } else {
                        NASTY_SNIPPETS[rng.range(NASTY_SNIPPETS.len())]
                    };
                    let tx = Transaction::new(vec![TextEdit::replace(start..end, repl)])
                        .with_undo_policy(UndoPolicy::Boundary);
                    session
                        .commit(Some(active_pane), &tx, None, stamp)
                        .expect(&ctx);
                }

                check_all(&session, &mut proj_a, &mut proj_b, &ctx);
            }

            // END-OF-SEED ORACLE: Full undo-to-root & redo-to-tip exact recovery!
            let tip_text = session.text().to_string();
            let mut undo_steps = 0usize;
            while session.can_undo() {
                session.undo(Some(pane_a)).expect("undo to root");
                undo_steps += 1;
                assert!(undo_steps < 500, "seed={seed}: infinite undo loop");
            }
            assert_eq!(
                session.text().to_string(),
                initial,
                "seed={seed}: full undo did not recover exact initial text"
            );
            assert!(
                !session.is_dirty(),
                "seed={seed}: document stayed dirty after undoing back to saved initial state"
            );
            check_all(
                &session,
                &mut proj_a,
                &mut proj_b,
                &format!("seed={seed} at-root"),
            );

            let mut redo_steps = 0usize;
            while session.can_redo() {
                session.redo(Some(pane_a)).expect("redo to tip");
                redo_steps += 1;
                assert!(redo_steps < 500, "seed={seed}: infinite redo loop");
            }
            assert_eq!(
                session.text().to_string(),
                tip_text,
                "seed={seed}: full redo did not recover exact tip text"
            );
            check_all(
                &session,
                &mut proj_a,
                &mut proj_b,
                &format!("seed={seed} back-at-tip"),
            );
        }
    }
}

#[test]
fn adversarial_html_paste_sanitizer_and_format_fuzzer() {
    let chunks = [
        "<h1>标题 <b>粗体</b></h1>",
        "<p>Hello <a href=\"javascript:alert(1)\">bad</a> and <a href=\"https://example.org/ok\">good</a></p>",
        "<p><a href=\"   JaVaScRiPt:evil()\">mixed-case</a> <a href=\"data:text/html,<script>x</script>\">data</a></p>",
        "<script>alert('CANARY_XSS_SCRIPT')</script>",
        "<style>body{background:url(CANARY_CSS_LEAK)}</style>",
        "<iframe src=\"https://evil.test\">CANARY_IFRAME</iframe>",
        "<table><tr><th>A|B</th><th>C</th></tr><tr><td>你\n好</td><td><code>x|y</code></td></tr></table>",
        "<ul><li><input type=\"checkbox\" checked> done</li><li>item 2<ul><li>nested</li></ul></li></ul>",
        "<blockquote><pre><code class=\"language-rust\">fn f() { println!(\"```\"); }</code></pre></blockquote>",
        "<img src=\"javascript:alert(2)\" alt=\"badimg\"><img src=\"https://example.org/a.png\" alt=\"ok\">",
        "<!-- CANARY_HTML_COMMENT --><p>Text &amp; &lt;tag&gt; 👨‍👩‍👧‍👦</p>",
        "<div onclick=\"CANARY_ONCLICK\">plain</div>",
        "<p><a href=\"&#106;avascript:alert(3)\">dec-ent</a> <a href=\"&#x6a;avascript:alert(4)\">hex-ent</a></p>",
        "<p><a href=\"java&#x09;script:alert(5)\">tab-ent</a> <a href=\"vbscript:msgbox(6)\">vbs</a></p>",
        "<svg onload=\"CANARY_SVG_ONLOAD\"><script>CANARY_SVG_SCRIPT</script></svg>",
        "<table><tr><td><table><tr><td>nested|pipe</td></tr></table></td></tr></table>",
        "<pre><code>``````\nfenced inside 6 ticks\n``````</code></pre>",
    ];

    let mut rng = Rng::new(0x4711_CAFEu64);
    for case in 0..80 {
        let mut html = String::from("<html><body>");
        let count = 1 + rng.range(10);
        for _ in 0..count {
            html.push_str(chunks[rng.range(chunks.len())]);
        }
        html.push_str("</body></html>");

        let md = html_to_markdown(&html).unwrap_or_else(|e| panic!("case {case}: {e:?}"));

        // ORACLE 1: Active elements / script/style/comment/event canaries MUST NOT leak!
        for forbidden in [
            "CANARY_XSS_SCRIPT",
            "CANARY_CSS_LEAK",
            "CANARY_IFRAME",
            "CANARY_HTML_COMMENT",
            "CANARY_ONCLICK",
            "CANARY_SVG_ONLOAD",
            "CANARY_SVG_SCRIPT",
            "javascript:",
            "JaVaScRiPt:",
            "vbscript:",
            "data:text/html",
            "alert(1)",
            "alert(2)",
            "alert(3)",
            "alert(4)",
            "alert(5)",
            "msgbox(6)",
        ] {
            assert!(
                !md.contains(forbidden),
                "case {case}: html_to_markdown leaked forbidden `{forbidden}`!\nhtml={html}\nmd={md}"
            );
        }

        // ORACLE 2: Resulting Markdown parses cleanly and formats idempotently!
        let mut session = DocumentSession::new(
            Rope::from(md.as_str()),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = session.attach_pane();
        assert_cst_isomorphism(&session, &format!("html-case-{case} before-format"));
        if let Some(tx) = format_document(&session, session.pane(pane).unwrap()) {
            session
                .commit(Some(pane), &tx, None, Timestamp::from_millis(1))
                .expect("commit formatted html paste");
            assert!(
                format_edits(&session).is_empty(),
                "case {case}: formatted HTML paste not idempotent!\nmd={md:?}\nformatted={:?}",
                session.text().to_string()
            );
        }
    }

    // Deep nesting guard must reject without stack overflow.
    let deep = format!("{}hi{}", "<div>".repeat(160), "</div>".repeat(160));
    assert!(
        html_to_markdown(&deep).is_err(),
        "depth > 128 must be rejected"
    );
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
