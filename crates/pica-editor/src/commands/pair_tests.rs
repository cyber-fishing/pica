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
