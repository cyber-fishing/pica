//! Emphasis that CommonMark's flanking rules leave literal next to CJK text
//! (`VMD006`), with the `PadEmphasisDelimiter` fix.
//!
//! The contract under test: a delimiter is reported when it is what blocks an
//! emphasis the CJK-friendly amendments resolve; a fix resolves the emphasis of
//! its own diagnostic, adds no emphasis the amendments do not have, and never
//! makes the document read worse. A fix that cannot do that is withheld.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::diagnostics_support;

use crate::diagnostics_support::apply;
use pica_markdown::{
    CodeAction, CodeActionKind, Diagnostic, DiagnosticCode, DiagnosticSet, DialectFlags, RedNode,
    SyntaxKind, SyntaxTree, diagnostics, render_html,
};

const VMD006: DiagnosticCode = DiagnosticCode::Vmd006;

const FORMATTING: [SyntaxKind; 5] = [
    SyntaxKind::Emphasis,
    SyntaxKind::Strong,
    SyntaxKind::Strikethrough,
    SyntaxKind::Superscript,
    SyntaxKind::Subscript,
];

fn strict_diagnostics(text: &str) -> DiagnosticSet {
    let mut dialect = DialectFlags::pica();
    dialect.cjk_friendly_emphasis = false;
    let tree = SyntaxTree::parse(text, dialect);
    diagnostics(&tree, text)
}

fn with_code(text: &str) -> Vec<Diagnostic> {
    strict_diagnostics(text)
        .iter()
        .filter(|diagnostic| diagnostic.code == VMD006)
        .cloned()
        .collect()
}

fn html(text: &str, cjk_friendly: bool) -> String {
    let mut dialect = DialectFlags::pica();
    dialect.cjk_friendly_emphasis = cjk_friendly;
    let tree = SyntaxTree::parse(text, dialect);
    render_html(&tree, text, pica_markdown::HtmlOptions::default())
}

/// One formatting node: its kind, its byte range and the byte ranges of its
/// opening and closing delimiters.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Em {
    kind: SyntaxKind,
    start: usize,
    end: usize,
    delimiters: Vec<(usize, usize)>,
}

/// Every formatting node of `text`, sorted by range.
fn emphasis(text: &str, cjk_friendly: bool) -> Vec<Em> {
    let mut dialect = DialectFlags::pica();
    dialect.cjk_friendly_emphasis = cjk_friendly;
    let tree = SyntaxTree::parse(text, dialect);
    let mut out = Vec::new();
    let mut stack = vec![tree.root().clone()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::InlineContent {
            let mut inner = vec![tree.inline(text, &node)];
            while let Some(current) = inner.pop() {
                if FORMATTING.contains(&current.kind()) {
                    let range = current.range();
                    let delimiters = current
                        .child_nodes()
                        .filter(|child| {
                            matches!(child.kind(), SyntaxKind::OpenDelim | SyntaxKind::CloseDelim)
                        })
                        .map(|child| {
                            let delimiter = child.range();
                            (delimiter.start.get(), delimiter.end.get())
                        })
                        .collect();
                    out.push(Em {
                        kind: current.kind(),
                        start: range.start.get(),
                        end: range.end.get(),
                        delimiters,
                    });
                }
                let mut children: Vec<RedNode> = current.child_nodes().collect();
                children.reverse();
                inner.extend(children);
            }
            continue;
        }
        let mut children: Vec<RedNode> = node.child_nodes().collect();
        children.reverse();
        stack.extend(children);
    }
    out.sort_by_key(|node| (node.start, node.end));
    out
}

/// The emphasis of `text` with one space inserted at each of `pads`, mapped
/// back to the coordinates of `text`: the inserted spaces are ignored, and a
/// node that spans an inserted space keeps the text on both sides of it.
fn padded_emphasis(text: &str, pads: &[usize]) -> Vec<Em> {
    let mut padded = String::new();
    // For every byte of the padded text, the byte of `text` it came from.
    let mut origin: Vec<Option<usize>> = Vec::new();
    let mut cursor = 0;
    for &pad in pads {
        padded.push_str(&text[cursor..pad]);
        origin.extend((cursor..pad).map(Some));
        padded.push(' ');
        origin.push(None);
        cursor = pad;
    }
    padded.push_str(&text[cursor..]);
    origin.extend((cursor..text.len()).map(Some));

    let map = |start: usize, end: usize| -> (usize, usize) {
        let first = if origin[start].is_some() {
            start
        } else {
            (start + 1..end)
                .find(|&index| origin[index].is_some())
                .expect("a node of only inserted spaces")
        };
        let last = if origin[end - 1].is_some() {
            end - 1
        } else {
            (start..end - 1)
                .rev()
                .find(|&index| origin[index].is_some())
                .expect("a node of only inserted spaces")
        };
        (
            origin[first].expect("an original byte"),
            origin[last].expect("an original byte") + 1,
        )
    };
    emphasis(&padded, false)
        .into_iter()
        .map(|node| Em {
            kind: node.kind,
            start: map(node.start, node.end).0,
            end: map(node.start, node.end).1,
            delimiters: node
                .delimiters
                .iter()
                .map(|&(start, end)| map(start, end))
                .collect(),
        })
        .collect()
}

/// The emphases of `amended` that `strict` does not have.
fn missing<'a>(amended: &'a [Em], strict: &[Em]) -> Vec<&'a Em> {
    amended
        .iter()
        .filter(|node| !strict.iter().any(|other| same_node(other, node)))
        .collect()
}

fn same_node(left: &Em, right: &Em) -> bool {
    left.kind == right.kind
        && left.start == right.start
        && left.end == right.end
        && left.delimiters == right.delimiters
}

fn remaining(text: &str) -> usize {
    with_code(text).len()
}

/// The only diagnostic of `text`, which must be a `VMD006`.
fn only(text: &str) -> Diagnostic {
    let mut found = with_code(text);
    assert_eq!(found.len(), 1, "{text:?}: {found:?}");
    found.remove(0)
}

/// The only fix of `text`, which must have exactly one diagnostic.
fn fix(text: &str) -> CodeAction {
    let diagnostic = only(text);
    let action = diagnostic
        .fixes
        .first()
        .unwrap_or_else(|| panic!("{text:?} has no fix"));
    assert_eq!(action.kind, CodeActionKind::PadEmphasisDelimiter);
    assert!(action.is_preferred);
    action.clone()
}

/// Asserts the invariants every offered fix must satisfy, and returns the
/// text it produces.
fn assert_valid_fix(text: &str, diagnostic: &Diagnostic) -> String {
    let action = diagnostic
        .fixes
        .first()
        .unwrap_or_else(|| panic!("{text:?} has a diagnostic without a fix"));
    assert_eq!(action.kind, CodeActionKind::PadEmphasisDelimiter);
    assert!(action.is_preferred);
    // The edits are sorted, disjoint, on character boundaries, and all
    // insertions of one space.
    let mut cursor = 0;
    for edit in &action.edits {
        let (start, end) = (edit.range.start.get(), edit.range.end.get());
        assert!(start >= cursor && start <= end && end <= text.len());
        assert!(text.is_char_boundary(start) && text.is_char_boundary(end));
        assert_eq!(edit.replacement, " ");
        cursor = end;
    }
    let pads: Vec<usize> = action
        .edits
        .iter()
        .map(|edit| edit.range.start.get())
        .collect();
    // The fix touches the delimiter it is offered for.
    let (span_start, span_end) = (diagnostic.span.start.get(), diagnostic.span.end.get());
    assert!(
        pads.iter().any(|&pad| pad == span_start || pad == span_end),
        "{text:?}: {pads:?} does not touch its delimiter"
    );
    let fixed = apply(text, action);
    let amended = emphasis(text, true);
    let strict = emphasis(text, false);
    let padded = padded_emphasis(text, &pads);
    // No emphasis the amendments do not have.
    for node in &padded {
        assert!(
            amended.iter().any(|other| same_node(other, node)),
            "{text:?} -> {fixed:?}: {node:?} is not in {amended:?}"
        );
    }
    // Nothing the document already read the amended way is lost.
    for node in strict
        .iter()
        .filter(|node| amended.iter().any(|o| same_node(o, node)))
    {
        assert!(
            padded.iter().any(|other| same_node(other, node)),
            "{text:?} -> {fixed:?}: lost {node:?}"
        );
    }
    // The fix resolved an emphasis the amendments read and the document did
    // not, through this delimiter. A delimiter run can be split between an
    // opener and a closer, so the emphasis may cover only part of the run.
    let resolved_through_run: Vec<&Em> = missing(&amended, &strict)
        .into_iter()
        .filter(|node| {
            node.delimiters
                .iter()
                .any(|&(start, end)| span_start <= start && end <= span_end)
        })
        .filter(|node| padded.iter().any(|other| same_node(other, node)))
        .collect();
    assert!(
        !resolved_through_run.is_empty(),
        "{text:?} -> {fixed:?}: nothing resolved through this delimiter"
    );
    // A fix always removes its own diagnostic: the delimiter is no longer
    // blocked once a space sits beside it.
    let moved = |offset: usize| offset + pads.iter().filter(|&&pad| pad <= offset).count();
    let after = strict_diagnostics(&fixed);
    assert!(
        !after.iter().any(|other| other.code == VMD006
            && other.span.start.get() == moved(span_start)
            && other.span.end.get() == moved(span_end)),
        "{text:?} -> {fixed:?}: its own diagnostic remains"
    );
    fixed
}

#[test]
fn the_reported_case_is_diagnosed_with_one_space_that_resolves_it() {
    let text = "这是**内容（括号）**后面\n";
    let diagnostic = only(text);
    assert_eq!(
        &text[diagnostic.span.start.get()..diagnostic.span.end.get()],
        "**"
    );
    assert_eq!(
        diagnostic.args,
        vec![("delimiter".to_owned(), "**".to_owned())]
    );
    assert_eq!(
        diagnostic.fallback_message,
        "Emphasis delimiter `**` is not recognised next to CJK text"
    );
    let action = fix(text);
    assert_eq!(action.fallback_title, "Add a space beside `**`");
    assert_eq!(action.edits.len(), 1);
    assert_eq!(apply(text, &action), "这是**内容（括号）** 后面\n");
    assert_eq!(
        html("这是**内容（括号）** 后面\n", false),
        "<p>这是<strong>内容（括号）</strong> 后面</p>\n"
    );
    assert_eq!(remaining("这是**内容（括号）** 后面\n"), 0);
}

#[test]
fn one_space_is_enough_for_every_reported_delimiter() {
    for (text, fixed) in [
        ("这是**内容（括号）**后面\n", "这是**内容（括号）** 后面\n"),
        ("这是**内容(括号)**后面\n", "这是**内容(括号)** 后面\n"),
        ("这是**内容🙂**后面\n", "这是**内容🙂** 后面\n"),
        ("**中文。**标点\n", "**中文。** 标点\n"),
        ("**（内容）**后面\n", "**（内容）** 后面\n"),
        ("*甲。*乙\n", "*甲。* 乙\n"),
        ("a**内容（括号）**b\n", "a**内容（括号）** b\n"),
        ("***甲。***乙\n", "***甲。*** 乙\n"),
        ("> 这是**内容。**后面\n", "> 这是**内容。** 后面\n"),
        ("这是**内容。**后面\r\n", "这是**内容。** 后面\r\n"),
        ("甲**乙。**丙\n", "甲**乙。** 丙\n"),
    ] {
        let action = fix(text);
        assert_eq!(action.edits.len(), 1, "{text:?}");
        assert_eq!(apply(text, &action), fixed, "{text:?}");
        // The document now reads exactly as the amendments read it.
        let pad = [action.edits[0].range.start.get()];
        assert_eq!(
            padded_emphasis(text, &pad),
            emphasis(text, true),
            "{text:?}"
        );
        assert_eq!(remaining(fixed), 0, "{fixed:?}");
    }
}

#[test]
fn both_delimiters_of_an_unopenable_emphasis_are_reported_and_padded() {
    // Neither run can flank under strict CommonMark: the opener sits between
    // a CJK letter and a CJK punctuation mark, the closer before CJK text.
    // One diagnostic per delimiter, each with the two spaces the pair needs.
    let text = "后面**（内容）**结尾\n";
    let found = with_code(text);
    assert_eq!(found.len(), 2, "{found:?}");
    for diagnostic in &found {
        assert_eq!(diagnostic.fixes.len(), 1, "{diagnostic:?}");
        assert_eq!(diagnostic.fixes[0].edits.len(), 2);
        assert_eq!(
            assert_valid_fix(text, diagnostic),
            "后面 **（内容）** 结尾\n"
        );
    }
    assert_eq!(
        html("后面 **（内容）** 结尾\n", false),
        "<p>后面 <strong>（内容）</strong> 结尾</p>\n"
    );
    assert_eq!(remaining("后面 **（内容）** 结尾\n"), 0);
}

#[test]
fn a_fix_resolves_its_own_emphasis_and_leaves_the_others_to_their_diagnostics() {
    // Under strict CommonMark the first closer cannot close, so the runs after
    // it pair across the text. Each diagnostic fixes the emphasis it blocks;
    // applying both gives the amended reading with the spaces.
    let text = "**甲。**乙**丙。**丁\n";
    assert_eq!(
        html(text, false),
        "<p>**甲。<strong>乙</strong>丙。**丁</p>\n"
    );
    assert_eq!(
        html(text, true),
        "<p><strong>甲。</strong>乙<strong>丙。</strong>丁</p>\n"
    );
    let found = with_code(text);
    assert_eq!(found.len(), 2, "{found:?}");
    // Each diagnostic's own fix leaves the other emphasis to its own
    // diagnostic, so the first fix alone still reports one delimiter.
    let first = assert_valid_fix(text, &found[0]);
    assert_eq!(first, "**甲。** 乙**丙。**丁\n");
    assert_eq!(remaining(&first), 1);
    // Applying every reported fix gives the amended reading with the spaces.
    let mut all: Vec<pica_buffer::TextEdit> = Vec::new();
    for diagnostic in &found {
        all.extend(diagnostic.fixes[0].edits.clone());
    }
    all.sort_by_key(|edit| edit.range.start);
    all.dedup_by_key(|edit| edit.range.start);
    let both = diagnostics_support::apply_edits(text, &all);
    assert_eq!(both, "**甲。** 乙**丙。** 丁\n");
    assert_eq!(
        html(&both, false),
        "<p><strong>甲。</strong> 乙<strong>丙。</strong> 丁</p>\n"
    );
    assert_eq!(remaining(&both), 0);
}

#[test]
fn padding_never_nests_emphasis_the_amendments_keep_separate() {
    // The reading that a naive one-space fix produced before: `<strong>甲。
    // <strong>乙</strong>丙。</strong>`. No offered fix may produce emphasis
    // the amendments do not have, so this is checked for every diagnostic.
    for text in [
        "**甲。**乙**丙。**丁\n",
        "甲**乙。**丙**丁。**戊\n",
        "**甲。**乙**丙。**丁**戊。**己\n",
        "后面**（内容）**结尾**更多**\n",
        "*甲。*乙*丙。*丁\n",
        "***甲。***乙**丙。**丁\n",
        "甲**乙。**丙*丁。*戊**己。**庚\n",
    ] {
        assert!(
            !missing(&emphasis(text, true), &emphasis(text, false)).is_empty(),
            "{text:?}"
        );
        let found = with_code(text);
        assert!(!found.is_empty(), "{text:?}");
        for diagnostic in &found {
            let fixed = assert_valid_fix(text, diagnostic);
            // The padded text emphasises the same text as the amendments do,
            // at least for the emphasis this diagnostic is about; nothing
            // else is wrongly emphasised.
            let pads: Vec<usize> = diagnostic.fixes[0]
                .edits
                .iter()
                .map(|edit| edit.range.start.get())
                .collect();
            for node in padded_emphasis(text, &pads) {
                assert!(
                    emphasis(text, true)
                        .iter()
                        .any(|other| same_node(other, &node)),
                    "{text:?} -> {fixed:?}: {node:?}"
                );
            }
        }
    }
}

#[test]
fn emphasis_that_already_reads_as_written_is_never_reported() {
    for text in [
        // The end of the line counts as whitespace, so nothing is blocked.
        "这是**内容（括号）**\n",
        "甲**乙。**\n",
        // `_` between CJK letters is intraword under both readings.
        "左_中_右\n",
        "这是_内容。_后面\n",
        // Strict CommonMark already accepts this one.
        "正體字。_Traditional._\n",
        // `~~` is not an emphasis delimiter in strict CommonMark.
        "这是~~内容。~~后面\n",
        // CJK text next to the delimiter, which strict CommonMark accepts.
        "**中文**标点\n",
        "这是 **内容（括号）** 后面\n",
        // Ordinary emphasis and unmatched delimiters.
        "*a* **b** __c__\n",
        "未匹配的 * 和 _\n",
        // Literal regions are not prose.
        "```\n这是**内容。**后面\n```\n",
        "`这是**内容。**后面`\n",
        "\\*这是内容。\\*后面\n",
        // A blocked delimiter the amendments leave literal anyway: strict
        // CommonMark and the amendments read this the same way.
        "这是_内容。_后面\n",
    ] {
        assert_eq!(with_code(text), Vec::new(), "{text:?}");
    }
}

#[test]
fn the_switch_turns_the_diagnostic_off() {
    let text = "这是**内容（括号）**后面\n\n后面**（内容）**结尾\n";
    assert_eq!(with_code(text).len(), 3);
    let mut dialect = DialectFlags::pica();
    dialect.cjk_friendly_emphasis = true;
    let tree = SyntaxTree::parse(text, dialect);
    let set = diagnostics(&tree, text);
    assert!(
        !set.iter().any(|diagnostic| diagnostic.code == VMD006),
        "{set:?}"
    );
}

#[test]
fn a_fix_keeps_the_document_lossless_around_crlf_and_prefixes() {
    // The edits sit in document coordinates, on character boundaries, and
    // never touch the line ending or a container prefix.
    let text = "> 这是**内容。**后面\r\n> **甲。**乙\r\n";
    let found = with_code(text);
    assert_eq!(found.len(), 2, "{found:?}");
    for diagnostic in &found {
        let fixed = assert_valid_fix(text, diagnostic);
        assert!(fixed.contains("\r\n"), "{fixed:?}");
        assert!(fixed.starts_with("> 这是"), "{fixed:?}");
        assert!(
            fixed.lines().all(|line| line.starts_with("> ")),
            "{fixed:?}"
        );
    }
}

#[test]
fn a_delimiter_is_reported_exactly_once_per_inline_content() {
    // The analyser reads each inline content once, so a delimiter inside a
    // link's text or an already resolved emphasis is not reported twice.
    for text in [
        "这是[**内容（括号）**](/u)后面\n",
        "后面[**（内容）**](/u)结尾\n",
        "**外层**（**内容。**后面）\n",
        "> - 这是**内容。**后面\n",
        "# 这是**内容。**后面\n",
        "| 这是**内容。**后面 |\n| --- |\n",
    ] {
        let found = with_code(text);
        let mut spans: Vec<_> = found.iter().map(|d| d.span.clone()).collect();
        spans.sort_by_key(|span| (span.start, span.end));
        let before = spans.len();
        spans.dedup();
        assert_eq!(spans.len(), before, "{text:?}: duplicate spans");
        for diagnostic in &found {
            assert_valid_fix(text, diagnostic);
        }
    }
}

#[test]
fn a_fix_that_would_change_block_structure_is_withheld() {
    // The space after `div` makes this a type-6 HTML block. The synthetic
    // inline reading alone would accept the emphasis, so block shape is part
    // of verification too. A diagnostic without an action is the safe result.
    let text = "<div*（x*\n";
    assert!(html(text, true).contains("<em>"));
    assert!(!html(text, false).contains("<em>"));
    let diagnostic = only(text);
    assert!(diagnostic.fixes.is_empty(), "{diagnostic:?}");
}

#[test]
fn block_verification_preserves_quote_tab_stops() {
    // The tab starts at column two after the real `> ` continuation, not at
    // column zero as it does in prefix-stripped virtual text. A space after
    // `div` therefore creates a raw HTML block in the actual quote.
    let text = "> intro\n> \t<div*（x*\n";
    assert!(html(text, true).contains("<em>"));
    let diagnostic = only(text);
    assert_eq!(diagnostic.span.start.get(), 15);
    assert!(diagnostic.fixes.is_empty(), "{diagnostic:?}");
    let mut unsafe_fix = text.to_owned();
    unsafe_fix.insert(15, ' ');
    assert!(!html(&unsafe_fix, false).contains("<em>"));
}

#[test]
fn block_verification_keeps_a_safe_atx_heading_fix() {
    // Dropping the `# ` prefix would make the padded virtual text an HTML
    // block and wrongly withhold this fix. The actual heading source keeps
    // its block shape and gains the intended emphasis.
    let text = "# <div*（x*\n";
    let diagnostic = only(text);
    let fixed = assert_valid_fix(text, &diagnostic);
    assert_eq!(fixed, "# <div *（x*\n");
    let rendered = html(&fixed, false);
    assert!(rendered.starts_with("<h1>"), "{rendered}");
    assert!(rendered.contains("<em>（x</em>"), "{rendered}");
}

#[test]
fn block_verification_retains_an_open_paragraphs_list_interruption_context() {
    // `2.` cannot interrupt the paragraph that begins with the reference
    // definition, so the second line is an ordinary paragraph in the document.
    // Reparsing only that line would instead create an ordered list.
    let text = "[r]: /u\n2. 甲**乙。**丙\n";
    let diagnostic = only(text);
    let fixed = assert_valid_fix(text, &diagnostic);
    assert_eq!(fixed, "[r]: /u\n2. 甲**乙。** 丙\n");
    let rendered = html(&fixed, false);
    assert!(
        rendered.contains("<p>2. 甲<strong>乙。</strong> 丙</p>"),
        "{rendered}"
    );
}

#[test]
fn block_verification_does_not_treat_a_later_bom_as_document_start() {
    // U+FEFF is ordinary text outside the first line. A standalone reparse of
    // the second paragraph would wrongly consume it as a BOM and see HTML.
    let text = "a\n\n\u{feff}<div*（x*\n";
    let diagnostic = only(text);
    let fixed = assert_valid_fix(text, &diagnostic);
    assert_eq!(fixed, "a\n\n\u{feff}<div *（x*\n");
    let rendered = html(&fixed, false);
    assert!(
        rendered.contains("\u{feff}&lt;div <em>（x</em>"),
        "{rendered}"
    );
}

#[test]
fn block_verification_maps_zero_width_table_cells() {
    // The empty second header cell is a real zero-width node. Its boundary
    // must map through the inserted space without invalidating the shape.
    let text = "|甲**乙。**丙||\n|-|-|\n";
    let diagnostic = only(text);
    let fixed = assert_valid_fix(text, &diagnostic);
    assert_eq!(fixed, "|甲**乙。** 丙||\n|-|-|\n");
    let rendered = html(&fixed, false);
    assert!(rendered.contains("<strong>乙。</strong>"), "{rendered}");
    assert_eq!(rendered.matches("<th>").count(), 2, "{rendered}");
}

#[test]
fn over_budget_verification_rejects_a_long_non_clean_restart_chain() {
    // Every alternating list marker starts while the previous list is open,
    // hence with a non-clean state. The shared prefix already exceeds the
    // block budget, so every candidate must be rejected before collecting or
    // walking the restart span's baseline nodes.
    let mut text = "x".repeat((16 << 20) + 1);
    text.push('\n');
    text.push_str(&"- 甲**乙。**丙\n+ 甲**乙。**丙\n".repeat(128));
    let found = with_code(&text);
    assert_eq!(found.len(), 256, "{} diagnostics", found.len());
    assert!(
        found.iter().all(|diagnostic| diagnostic.fixes.is_empty()),
        "an over-budget verification span must not offer actions"
    );
}

#[test]
fn a_non_cjk_punctuation_variation_sequence_is_not_a_cjk_diagnostic() {
    // The amended parser legitimately changes this `_` because ∩ + VS1 is a
    // non-CJK punctuation sequence. Nothing CJK adjoins the run, however, so
    // VMD006 must not describe it as an emphasis-next-to-CJK problem.
    let text = "∩\u{fe00}_x_\n";
    assert!(html(text, true).contains("<em>x</em>"));
    assert!(!html(text, false).contains("<em>"));
    assert_eq!(with_code(text), Vec::new());
}

#[test]
fn the_joint_candidate_is_verified_after_the_per_run_budget_is_exhausted() {
    // Own and joint are the same one-space candidate. The content is too long
    // for per-run verification, but the documented one-time joint fallback
    // must still run instead of treating an untried candidate as a duplicate.
    let mut text = "a".repeat(1 << 20);
    text.push_str(" **甲。**乙\n");
    let diagnostic = only(&text);
    assert_eq!(diagnostic.fixes.len(), 1, "{diagnostic:?}");
    assert_eq!(diagnostic.fixes[0].edits.len(), 1);
    let fixed = apply(&text, &diagnostic.fixes[0]);
    assert!(fixed.ends_with(" **甲。** 乙\n"));
    assert_eq!(remaining(&fixed), 0);
}

#[test]
fn long_chains_do_not_copy_a_joint_edit_vector_into_every_diagnostic() {
    let text = format!("{}\n", "甲**（乙）**丙 ".repeat(80).trim_end());
    let found = with_code(&text);
    assert_eq!(found.len(), 160, "{} diagnostics", found.len());
    let total_edits: usize = found
        .iter()
        .flat_map(|diagnostic| &diagnostic.fixes)
        .map(|action| {
            assert!(action.edits.len() <= 64);
            action.edits.len()
        })
        .sum();
    assert!(total_edits <= 64 * found.len(), "{total_edits}");
}

#[test]
fn every_offered_fix_resolves_what_the_amendments_resolve_for_its_delimiter() {
    // A property over a deterministic spread of CJK text: whatever is
    // reported, a fix is either absent or valid by the contract above.
    let alphabet = [
        "甲", "乙", "丙", "中", "文", "。", "（", "）", "、", ")", "(", ".", "!", " ", "*", "**",
        "***", "_", "__", "🙂", "a",
    ];
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    let mut reported = 0;
    let mut fixed = 0;
    for _ in 0..4_000 {
        let len = 2 + next() % 11;
        let mut text = String::new();
        for _ in 0..len {
            text.push_str(alphabet[next() % alphabet.len()]);
        }
        text.push('\n');
        for diagnostic in with_code(&text) {
            reported += 1;
            if diagnostic.fixes.is_empty() {
                continue;
            }
            fixed += 1;
            assert_valid_fix(&text, &diagnostic);
        }
    }
    // The spread does exercise the diagnostic.
    assert!(reported > 100, "{reported}");
    assert!(fixed > 100, "{fixed}");
}
