//! Interactive smart delimiter pairing, selection wrapping, closing skip-over,
//! and pair-aware backspace.
//!
//! Plain [`super::insert_text`] and [`super::backspace`] remain strictly
//! unopinionated for programmatic callers and IME commits. Desktop typing routes
//! through [`smart_insert_text`] and [`smart_backspace`] so writers get tactile
//! auto-pairing, selection wrapping (`*`, `` ` ``, `$`, `=`, `(`, `[`, `「`, `《`,
//! `“`, `【`, etc.), closing-delimiter skip-over, and paired deletion while
//! strictly freezing during IME composition (`PaneState::marked_range`).

use std::ops::Range;

use pica_buffer::{
    BufferOffset, Selection, SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy,
};
use pica_markdown::SyntaxKind;

use super::backspace::backspace;
use super::context::{Context, snapped_selections};
use super::edit::finish;
use super::typing::insert_text;
use crate::syntax_query::inline_content_containing;
use crate::{DocumentSession, PaneState};

/// Outcome of an interactive [`smart_insert_text`] keystroke.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmartInput {
    /// A text edit transaction to commit on the document.
    Edit(Transaction),
    /// A pure caret advance (skipping over an already-present closing delimiter)
    /// that leaves the document text and undo history untouched.
    MoveCaret(BufferOffset),
}

/// Returns `(open, close)` for delimiters that wrap a non-empty selection when
/// typed interactively.
#[must_use]
fn selection_wrap_pair(text: &str) -> Option<(&'static str, &'static str)> {
    match text {
        "(" => Some(("(", ")")),
        "[" => Some(("[", "]")),
        "{" => Some(("{", "}")),
        "\"" => Some(("\"", "\"")),
        "'" => Some(("'", "'")),
        "`" => Some(("`", "`")),
        "*" => Some(("*", "*")),
        "_" => Some(("_", "_")),
        "~" => Some(("~", "~")),
        "$" => Some(("$", "$")),
        "=" => Some(("=", "=")),
        "（" => Some(("（", "）")),
        "「" => Some(("「", "」")),
        "『" => Some(("『", "』")),
        "《" => Some(("《", "》")),
        "〈" => Some(("〈", "〉")),
        "“" => Some(("“", "”")),
        "‘" => Some(("‘", "’")),
        "【" => Some(("【", "】")),
        _ => None,
    }
}

/// Returns `(open, close, symmetric)` for delimiters that auto-pair on an empty
/// caret. Single quotes `'`, `*`, `_`, `$`, `=` intentionally do NOT auto-pair
/// on an empty caret so contractions (`don't`), snake_case, and repeated
/// Markdown syntax (`***`, `$$`, `==`) never fight the writer; they shine on
/// selection wrap above.
#[must_use]
fn auto_pair_on_caret(text: &str) -> Option<(&'static str, &'static str, bool)> {
    match text {
        "(" => Some(("(", ")", false)),
        "[" => Some(("[", "]", false)),
        "{" => Some(("{", "}", false)),
        "\"" => Some(("\"", "\"", true)),
        "`" => Some(("`", "`", true)),
        "（" => Some(("（", "）", false)),
        "「" => Some(("「", "」", false)),
        "『" => Some(("『", "』", false)),
        "《" => Some(("《", "》", false)),
        "〈" => Some(("〈", "〉", false)),
        "“" => Some(("“", "”", false)),
        "‘" => Some(("‘", "’", false)),
        "【" => Some(("【", "】", false)),
        _ => None,
    }
}

/// Whether `text` is a closing delimiter eligible for skip-over when already
/// immediately ahead of the caret.
#[must_use]
fn is_skip_over_closer(text: &str) -> bool {
    matches!(
        text,
        ")" | "]" | "}" | "\"" | "`" | "）" | "」" | "』" | "》" | "〉" | "”" | "’" | "】"
    )
}

/// Whether `(prev, next)` forms an empty auto-pair deleted together by
/// [`smart_backspace`].
#[must_use]
fn is_empty_pair(prev: char, next: char) -> bool {
    matches!(
        (prev, next),
        ('(', ')')
            | ('[', ']')
            | ('{', '}')
            | ('"', '"')
            | ('`', '`')
            | ('（', '）')
            | ('「', '」')
            | ('『', '』')
            | ('《', '》')
            | ('〈', '〉')
            | ('“', '”')
            | ('‘', '’')
            | ('【', '】')
    )
}

fn char_before(session: &DocumentSession, offset: BufferOffset) -> Option<(BufferOffset, char)> {
    if offset == BufferOffset::ZERO {
        return None;
    }
    let prev = session.text().prev_grapheme_boundary(offset);
    let slice = session.text().slice(prev..offset);
    let mut chars = slice.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some((prev, ch))
}

fn char_after(session: &DocumentSession, offset: BufferOffset) -> Option<(BufferOffset, char)> {
    if offset >= session.text().end() {
        return None;
    }
    let next = session.text().next_grapheme_boundary(offset);
    let slice = session.text().slice(offset..next);
    let mut chars = slice.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some((next, ch))
}

fn is_escaped(session: &DocumentSession, offset: BufferOffset) -> bool {
    let mut backslashes = 0_usize;
    let mut cur = offset;
    while let Some((prev, ch)) = char_before(session, cur) {
        if ch == '\\' {
            backslashes += 1;
            cur = prev;
        } else {
            break;
        }
    }
    backslashes % 2 == 1
}

fn allows_asymmetric_auto_pair_before(next: Option<char>) -> bool {
    match next {
        None => true,
        Some(ch) => {
            ch.is_whitespace()
                || matches!(
                    ch,
                    ')' | ']'
                        | '}'
                        | ','
                        | '.'
                        | ';'
                        | ':'
                        | '!'
                        | '?'
                        | '"'
                        | '\''
                        | '，'
                        | '。'
                        | '、'
                        | '；'
                        | '：'
                        | '）'
                        | '」'
                        | '』'
                        | '》'
                        | '〉'
                        | '”'
                        | '’'
                        | '】'
                )
        }
    }
}

/// Returns `true` when `caret` lies inside a fenced or indented code block.
fn is_in_code_block(session: &DocumentSession, caret: BufferOffset) -> bool {
    Context::new(session, caret).leaf().is_some_and(|leaf| {
        matches!(
            leaf.kind(),
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock
        )
    })
}

/// Returns `true` when `caret` lies inside a literal block where Markdown
/// inline formatting delimiters are not parsed.
fn is_in_literal_block(session: &DocumentSession, caret: BufferOffset) -> bool {
    let ctx = Context::new(session, caret);
    let Some(leaf) = ctx.leaf() else {
        return false;
    };
    match leaf.kind() {
        SyntaxKind::FencedCodeBlock => {
            // Toggling strikethrough on an empty line produces `~~|~~`, which
            // temporarily parses as a `~~~~` tilde fence opener; still allow
            // empty-pair backspace to erase `~~|~~` cleanly.
            let on_quad_tilde_opener = leaf.child_nodes().any(|child| {
                child.kind() == SyntaxKind::OpenFence
                    && child.range().start < caret
                    && caret < child.range().end
                    && session.text().slice(child.range()).as_ref() == "~~~~"
            });
            !on_quad_tilde_opener
        }
        SyntaxKind::MathBlock => {
            // An empty inline math pair `$|$` on a blank line parses as a `$$`
            // math fence opener; still allow empty-pair backspace to erase `$|$`.
            let on_double_dollar_opener = leaf.child_nodes().any(|child| {
                child.kind() == SyntaxKind::OpenMathFence
                    && child.range().start < caret
                    && caret < child.range().end
                    && session.text().slice(child.range()).as_ref() == "$$"
            });
            !on_double_dollar_opener
        }
        SyntaxKind::IndentedCodeBlock | SyntaxKind::HtmlBlock | SyntaxKind::Frontmatter => true,
        _ => false,
    }
}

/// Returns `true` when `caret` lies strictly inside an inline `CodeSpan`.
fn is_in_code_span(session: &DocumentSession, caret: BufferOffset) -> bool {
    let Some(content) =
        inline_content_containing(session.syntax(), session.text(), &(caret..caret))
    else {
        return false;
    };
    let mut stack: Vec<_> = content.child_nodes().collect();
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.start < caret && caret < range.end {
            if node.kind() == SyntaxKind::CodeSpan {
                return true;
            }
            stack.extend(node.child_nodes());
        }
    }
    false
}

/// Returns `true` when `caret` sits right at the boundary of a real parsed
/// inline formatting node (e.g. `**a**|**b**` or `` `a`|`b` ``), so we never
/// mistake two adjacent non-empty formatted spans for an empty format pair.
fn touches_parsed_format_edge(session: &DocumentSession, caret: BufferOffset) -> bool {
    let Some(content) =
        inline_content_containing(session.syntax(), session.text(), &(caret..caret))
    else {
        return false;
    };
    let mut stack: Vec<_> = content.child_nodes().collect();
    while let Some(node) = stack.pop() {
        let range = node.range();
        let is_format = matches!(
            node.kind(),
            SyntaxKind::Strong
                | SyntaxKind::Emphasis
                | SyntaxKind::Strikethrough
                | SyntaxKind::Highlight
                | SyntaxKind::Superscript
                | SyntaxKind::Subscript
                | SyntaxKind::CodeSpan
                | SyntaxKind::InlineMath
        );
        if is_format && (range.start == caret || range.end == caret) {
            return true;
        }
        if range.start <= caret && caret <= range.end {
            stack.extend(node.child_nodes());
        }
    }
    false
}

/// Returns the full byte range of an empty Markdown inline formatting pair
/// centred at `caret` (`**|**`, `__|__`, `~~|~~`, `==|==`, `$$|$$`, `*|*`,
/// `_|_`, `` `|` ``, `$|$`, `^|^`, `~|~`), or `None` when not inside one.
fn empty_markdown_pair(
    session: &DocumentSession,
    caret: BufferOffset,
) -> Option<Range<BufferOffset>> {
    if is_in_literal_block(session, caret) {
        return None;
    }
    let text = session.text();
    let total = text.len();
    let pos = caret.get();
    const PAIRS: &[(u8, usize)] = &[
        (b'*', 2),
        (b'_', 2),
        (b'~', 2),
        (b'=', 2),
        (b'$', 2),
        (b'*', 1),
        (b'_', 1),
        (b'~', 1),
        (b'`', 1),
        (b'$', 1),
        (b'^', 1),
    ];
    for &(byte, len) in PAIRS {
        if pos < len || pos + len > total {
            continue;
        }
        let left_start = BufferOffset::new(pos - len);
        let right_end = BufferOffset::new(pos + len);
        if !text.is_char_boundary(left_start) || !text.is_char_boundary(right_end) {
            continue;
        }
        if !text.slice(left_start..caret).bytes().all(|b| b == byte)
            || !text.slice(caret..right_end).bytes().all(|b| b == byte)
        {
            continue;
        }
        // Require exact delimiter run length on both sides so `**a**|*b*` or
        // `***|***` does not match a shorter pair.
        let before_same = left_start > BufferOffset::ZERO
            && char_before(session, left_start).is_some_and(|(_, c)| c == char::from(byte));
        let after_same = right_end < text.end()
            && char_after(session, right_end).is_some_and(|(_, c)| c == char::from(byte));
        if before_same || after_same || is_escaped(session, left_start) {
            continue;
        }
        if touches_parsed_format_edge(session, caret) {
            return None;
        }
        return Some(left_start..right_end);
    }
    None
}

/// Interactive typing handler adding selection wrapping, closing-delimiter
/// skip-over, and auto-pairing on top of [`insert_text`].
///
/// Strictly falls back to plain [`insert_text`] while an IME composition is
/// active (`PaneState::marked_range`) or for multi-character input.
#[must_use]
pub fn smart_insert_text(
    session: &DocumentSession,
    pane: &PaneState,
    text: &str,
) -> Option<SmartInput> {
    if pane.marked_range().is_some() {
        return insert_text(session, pane, text).map(SmartInput::Edit);
    }

    let selections = snapped_selections(session, pane);
    let sel_slice = selections.selections();
    let all_non_empty = !sel_slice.is_empty() && sel_slice.iter().all(|s| !s.is_empty());

    // 1. Selection wrap: wrap every selected span and keep the inner text selected
    //    so pressing `*` twice on `word` turns it into `**word**` seamlessly.
    if all_non_empty && let Some((open, close)) = selection_wrap_pair(text) {
        let mut edits = Vec::with_capacity(sel_slice.len() * 2);
        let mut after = Vec::with_capacity(sel_slice.len());
        let mut shift = 0_usize;
        for sel in sel_slice {
            let range = sel.range();
            edits.push(TextEdit::insert(range.start, open));
            edits.push(TextEdit::insert(range.end, close));
            let inner_start = BufferOffset::new(range.start.get() + shift + open.len());
            let inner_end = BufferOffset::new(range.end.get() + shift + open.len());
            let wrapped = if sel.anchor <= sel.head {
                Selection::new(inner_start, inner_end)
            } else {
                Selection::new(inner_end, inner_start)
            };
            after.push(wrapped);
            shift += open.len() + close.len();
        }
        let primary_idx = selections
            .primary_index()
            .min(after.len().saturating_sub(1));
        let primary_after = after[primary_idx];
        let others = after
            .into_iter()
            .enumerate()
            .filter_map(|(i, s)| (i != primary_idx).then_some(s));
        let sel_set = SelectionSet::new(primary_after, others);
        return finish(edits, sel_set, UndoPolicy::Boundary).map(SmartInput::Edit);
    }

    // Single-caret smart behaviors: skip-over and auto-pair.
    if sel_slice.len() == 1
        && selections.primary().is_empty()
        && !is_escaped(session, selections.primary().head)
    {
        let caret = selections.primary().head;
        let prev_ch = char_before(session, caret).map(|(_, ch)| ch);
        let next_info = char_after(session, caret);
        let next_ch = next_info.map(|(_, ch)| ch);

        // 2. Skip-over: typing a closing delimiter that is already right after
        //    the caret advances past it without duplicating (disabled for
        //    backticks inside fenced/indented code blocks so literal backticks
        //    never skip into surrounding code or fences).
        let suppress_backtick_skip = text == "`" && is_in_code_block(session, caret);
        if !suppress_backtick_skip
            && is_skip_over_closer(text)
            && let Some((next_end, ch)) = next_info
            && text.chars().count() == 1
            && text.starts_with(ch)
        {
            return Some(SmartInput::MoveCaret(next_end));
        }

        // 3. Auto-pair on empty caret.
        if let Some((open, close, symmetric)) = auto_pair_on_caret(text) {
            let should_pair = if symmetric {
                let prev_word = prev_ch.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                let next_word = next_ch.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                // Don't auto-pair backticks when typing ``` fences or inside
                // code blocks / inline code spans.
                let backtick_blocked = open == "`"
                    && (prev_ch == Some('`')
                        || is_in_code_block(session, caret)
                        || is_in_code_span(session, caret));
                !prev_word && !next_word && !backtick_blocked
            } else {
                allows_asymmetric_auto_pair_before(next_ch)
            };
            if should_pair {
                let paired = format!("{open}{close}");
                let inside = BufferOffset::new(caret.get() + open.len());
                return finish(
                    vec![TextEdit::insert(caret, paired)],
                    SelectionSet::caret(inside),
                    UndoPolicy::Boundary,
                )
                .map(SmartInput::Edit);
            }
        }
    }

    insert_text(session, pane, text).map(SmartInput::Edit)
}

/// Interactive backspace handler that deletes both halves of an empty
/// Markdown format pair (`**|**`, `__|__`, `~~|~~`, `==|==`, `$$|$$`, `*|*`,
/// `_|_`, `` `|` ``, `$|$`, `^|^`, `~|~`) or empty auto-pair (`(|)`, `[|]`,
/// `{|}`, `"|"`, `（|）`, `「|」`, `『|』`, `《|》`, `〈|〉`, `“|”`, `‘|’`,
/// `【|】`) in one stroke before falling back to [`backspace`].
#[must_use]
pub fn smart_backspace(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if selections.selections().len() == 1 && selections.primary().is_empty() {
        let caret = selections.primary().head;
        if let Some(pair) = empty_markdown_pair(session, caret) {
            return finish(
                vec![TextEdit::delete(pair.clone())],
                SelectionSet::caret(pair.start),
                UndoPolicy::Boundary,
            );
        }
        if let Some((prev_start, prev_ch)) = char_before(session, caret)
            && let Some((next_end, next_ch)) = char_after(session, caret)
            && is_empty_pair(prev_ch, next_ch)
            && !is_escaped(session, prev_start)
        {
            return finish(
                vec![TextEdit::delete(prev_start..next_end)],
                SelectionSet::caret(prev_start),
                UndoPolicy::Boundary,
            );
        }
    }
    backspace(session, pane)
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferMetadata, BufferOffset, Rope, Selection, SelectionSet, Timestamp};
    use pica_markdown::DialectFlags;

    use super::*;

    fn doc_with(text: &str, sel: Selection) -> (DocumentSession, crate::PaneId) {
        let mut session = DocumentSession::new(
            Rope::from(text),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = session.attach_pane();
        session
            .pane_mut(pane)
            .expect("pane")
            .set_selections(SelectionSet::single(sel));
        (session, pane)
    }

    fn apply_smart(session: &mut DocumentSession, pane: crate::PaneId, text: &str) {
        let pane_state = session.pane(pane).expect("pane");
        match smart_insert_text(session, pane_state, text) {
            Some(SmartInput::Edit(tx)) => {
                session
                    .commit(Some(pane), &tx, None, Timestamp::from_millis(0))
                    .expect("commit");
            }
            Some(SmartInput::MoveCaret(at)) => {
                session
                    .pane_mut(pane)
                    .expect("pane")
                    .set_selections(SelectionSet::caret(at));
            }
            None => {}
        }
    }

    #[test]
    fn selection_wrap_handles_english_cjk_and_double_emphasis() {
        let (mut doc, pane) = doc_with(
            "hello 世界",
            Selection::new(BufferOffset::new(0), BufferOffset::new(5)),
        );
        apply_smart(&mut doc, pane, "*");
        assert_eq!(doc.text().to_string(), "*hello* 世界");
        // Inner `hello` stays selected so pressing `*` again yields `**hello**`!
        apply_smart(&mut doc, pane, "*");
        assert_eq!(doc.text().to_string(), "**hello** 世界");

        // Wrap CJK phrase in Chinese corner brackets `「...」`.
        let start = doc.text().to_string().find("世界").unwrap();
        let end = start + "世界".len();
        doc.pane_mut(pane)
            .expect("pane")
            .set_selections(SelectionSet::single(Selection::new(
                BufferOffset::new(start),
                BufferOffset::new(end),
            )));
        apply_smart(&mut doc, pane, "「");
        assert_eq!(doc.text().to_string(), "**hello** 「世界」");
    }

    #[test]
    fn auto_pair_skip_over_and_pair_backspace_work_for_ascii_and_cjk() {
        let (mut doc, pane) = doc_with("", Selection::caret(BufferOffset::ZERO));
        apply_smart(&mut doc, pane, "(");
        assert_eq!(doc.text().to_string(), "()");
        assert_eq!(
            doc.pane(pane).unwrap().selections().primary().head,
            BufferOffset::new(1)
        );
        // Typing closing `)` skips over without duplicating.
        apply_smart(&mut doc, pane, ")");
        assert_eq!(doc.text().to_string(), "()");
        assert_eq!(
            doc.pane(pane).unwrap().selections().primary().head,
            BufferOffset::new(2)
        );

        // CJK parentheses auto-pair and pair-delete cleanly.
        apply_smart(&mut doc, pane, "（");
        assert_eq!(doc.text().to_string(), "()（）");
        let tx = smart_backspace(&doc, doc.pane(pane).unwrap()).expect("pair backspace");
        doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
            .unwrap();
        assert_eq!(doc.text().to_string(), "()");
    }

    #[test]
    fn triple_backtick_and_contractions_never_mis_pair() {
        let (mut doc, pane) = doc_with("don", Selection::caret(BufferOffset::new(3)));
        apply_smart(&mut doc, pane, "'");
        assert_eq!(doc.text().to_string(), "don'");

        let (mut fence_doc, fp) = doc_with("", Selection::caret(BufferOffset::ZERO));
        apply_smart(&mut fence_doc, fp, "`");
        assert_eq!(fence_doc.text().to_string(), "``");
        // Second backtick skips over to end (`|` -> ``|), third inserts literal ` -> ```!
        apply_smart(&mut fence_doc, fp, "`");
        assert_eq!(fence_doc.text().to_string(), "``");
        apply_smart(&mut fence_doc, fp, "`");
        assert_eq!(fence_doc.text().to_string(), "```");
    }

    #[test]
    fn ime_composition_freezes_smart_pairing_and_backspace() {
        let (mut doc, pane) = doc_with("()", Selection::caret(BufferOffset::new(1)));
        doc.pane_mut(pane)
            .expect("pane")
            .set_marked_range(Some(BufferOffset::new(1)..BufferOffset::new(1)));
        assert!(smart_backspace(&doc, doc.pane(pane).unwrap()).is_none());
        let res = smart_insert_text(&doc, doc.pane(pane).unwrap(), "(");
        assert!(matches!(res, Some(SmartInput::Edit(_))));
        // Plain insert_text inserts single "(" without pairing during IME.
        if let Some(SmartInput::Edit(tx)) = res {
            doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
                .unwrap();
        }
        assert_eq!(doc.text().to_string(), "(()");
    }

    #[test]
    fn empty_markdown_format_pairs_delete_atomically_on_backspace() {
        for (source, caret, expected) in [
            ("****", 2, ""),
            ("____", 2, ""),
            ("~~~~", 2, ""),
            ("====", 2, ""),
            ("$$$$", 2, ""),
            ("**", 1, ""),
            ("__", 1, ""),
            ("``", 1, ""),
            ("$$", 1, ""),
            ("^^", 1, ""),
            ("~~", 1, ""),
            ("a **** b", 4, "a  b"),
            ("中文____文本", "中文__".len(), "中文文本"),
        ] {
            let (mut doc, pane) = doc_with(source, Selection::caret(BufferOffset::new(caret)));
            let tx = smart_backspace(&doc, doc.pane(pane).unwrap())
                .unwrap_or_else(|| panic!("expected pair backspace for {source:?}"));
            doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
                .unwrap();
            assert_eq!(doc.text().to_string(), expected, "source {source:?}");
        }

        // Mismatched runs and non-Markdown operators must NOT be eaten as empty pairs.
        // `**a**|*b*`: mismatched run lengths (2 vs 1) deletes only 1 `*`.
        let (mut doc, pane) = doc_with("**a***b*", Selection::caret(BufferOffset::new(5)));
        let tx = smart_backspace(&doc, doc.pane(pane).unwrap()).unwrap();
        doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
            .unwrap();
        assert_eq!(doc.text().to_string(), "**a**b*");

        // `a =|= b`: single `=` is not a Markdown format pair, so only 1 `=` deletes.
        let (mut doc, pane) = doc_with("a == b", Selection::caret(BufferOffset::new(3)));
        let tx = smart_backspace(&doc, doc.pane(pane).unwrap()).unwrap();
        doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
            .unwrap();
        assert_eq!(doc.text().to_string(), "a = b");

        // Inside a fenced code block, `**|**` is literal code, not a Markdown pair.
        let code = "```py\n****\n```\n";
        let mid = code.find("****").unwrap() + 2;
        let (mut doc, pane) = doc_with(code, Selection::caret(BufferOffset::new(mid)));
        let tx = smart_backspace(&doc, doc.pane(pane).unwrap()).unwrap();
        doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
            .unwrap();
        assert_eq!(doc.text().to_string(), "```py\n***\n```\n");
    }

    #[test]
    fn backtick_auto_pair_is_suppressed_inside_code_blocks_and_code_spans() {
        // Inside a fenced code block: typing `` ` `` inserts a single literal backtick.
        let fenced = "```js\nconst s = \n```\n";
        let at = fenced.find("= ").unwrap() + 2;
        let (mut doc, pane) = doc_with(fenced, Selection::caret(BufferOffset::new(at)));
        apply_smart(&mut doc, pane, "`");
        assert_eq!(doc.text().to_string(), "```js\nconst s = `\n```\n");

        // Inside an indented code block: single literal backtick.
        let indented = "    let s = ";
        let (mut doc, pane) = doc_with(
            indented,
            Selection::caret(BufferOffset::new(indented.len())),
        );
        apply_smart(&mut doc, pane, "`");
        assert_eq!(doc.text().to_string(), "    let s = `");

        // Inside an inline double-backtick code span: single literal backtick.
        let span = "``a b``";
        let (mut doc, pane) = doc_with(span, Selection::caret(BufferOffset::new(4)));
        apply_smart(&mut doc, pane, "`");
        assert_eq!(doc.text().to_string(), "``a `b``");

        // At the closing edge of an inline code span `` `code|` ``: skip-over still exits cleanly!
        let (mut doc, pane) = doc_with("`code`", Selection::caret(BufferOffset::new(5)));
        apply_smart(&mut doc, pane, "`");
        assert_eq!(doc.text().to_string(), "`code`");
        assert_eq!(
            doc.pane(pane).unwrap().selections().primary().head,
            BufferOffset::new(6)
        );
    }

    #[test]
    fn cjk_smart_pairs_cover_double_corner_angle_and_single_quotes() {
        for (open, close) in [("『", "』"), ("〈", "〉"), ("‘", "’")] {
            // Auto-pair + skip-over
            let (mut doc, pane) = doc_with("", Selection::caret(BufferOffset::ZERO));
            apply_smart(&mut doc, pane, open);
            assert_eq!(doc.text().to_string(), format!("{open}{close}"));
            assert_eq!(
                doc.pane(pane).unwrap().selections().primary().head,
                BufferOffset::new(open.len())
            );
            apply_smart(&mut doc, pane, close);
            assert_eq!(doc.text().to_string(), format!("{open}{close}"));
            assert_eq!(
                doc.pane(pane).unwrap().selections().primary().head,
                BufferOffset::new(open.len() + close.len())
            );

            // Empty pair backspace
            let (mut doc, pane) = doc_with(
                &format!("{open}{close}"),
                Selection::caret(BufferOffset::new(open.len())),
            );
            let tx = smart_backspace(&doc, doc.pane(pane).unwrap()).expect("pair bs");
            doc.commit(Some(pane), &tx, None, Timestamp::from_millis(0))
                .unwrap();
            assert_eq!(doc.text().to_string(), "");

            // Selection wrapping
            let phrase = "示例";
            let (mut doc, pane) = doc_with(
                phrase,
                Selection::new(BufferOffset::ZERO, BufferOffset::new(phrase.len())),
            );
            apply_smart(&mut doc, pane, open);
            assert_eq!(doc.text().to_string(), format!("{open}{phrase}{close}"));
        }
    }
}
