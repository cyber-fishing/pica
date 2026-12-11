//! Integration tests for revision-fenced spellcheck QuickFix replacement and
//! visible-block-prioritized `SpellCheckPlan` scheduling.

use std::fmt::Write as _;

use pica_buffer::{
    BufferMetadata, BufferOffset, Rope, Selection, SelectionSet, Timestamp, TransactionOrigin,
    UndoPolicy,
};
use pica_editor::commands::{insert_text, replace_spell_range, replace_spell_range_with_options};
use pica_editor::{BlockCheckPriority, DocumentSession, SpellCheckPlan, SpellCheckWindow};
use pica_markdown::{
    DialectFlags, GlossaryEntry, GlossaryIndex, GlossarySource, SpellRangeOptions,
};

fn session_with(text: &str) -> (DocumentSession, pica_editor::PaneId) {
    let mut session = DocumentSession::new(
        Rope::from(text),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let pane = session.attach_pane();
    (session, pane)
}

#[test]
fn revision_fence_and_slice_fence_reject_stale_or_mismatched_edits() {
    let (mut session, pane) = session_with("This paragraph has a teh typo.\n");
    let rev0 = session.revision();
    let start = session.text().to_string().find("teh").unwrap();
    let range = start..(start + 3);

    // Wrong slice at valid revision -> rejected.
    assert!(
        replace_spell_range(
            &session,
            session.pane(pane).unwrap(),
            rev0,
            range.clone(),
            "the",
            "that",
        )
        .is_none()
    );

    // No-op replacement -> rejected.
    assert!(
        replace_spell_range(
            &session,
            session.pane(pane).unwrap(),
            rev0,
            range.clone(),
            "teh",
            "teh",
        )
        .is_none()
    );

    // Active IME composition freezes spellcheck replacement.
    session
        .pane_mut(pane)
        .unwrap()
        .set_marked_range(Some(BufferOffset::new(0)..BufferOffset::new(4)));
    assert!(
        replace_spell_range(
            &session,
            session.pane(pane).unwrap(),
            rev0,
            range.clone(),
            "teh",
            "the",
        )
        .is_none()
    );
    session.pane_mut(pane).unwrap().set_marked_range(None);

    // Commit an unrelated edit to advance revision.
    let doc_len = session.text().len();
    session
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(BufferOffset::new(doc_len)));
    let typing = insert_text(&session, session.pane(pane).unwrap(), " Extra.").unwrap();
    session
        .commit(Some(pane), &typing, Some(rev0), Timestamp::from_millis(10))
        .unwrap();

    // Old revision `rev0` is now stale -> rejected even though bytes at `range` still say `"teh"`.
    assert_ne!(session.revision(), rev0);
    assert!(
        replace_spell_range(
            &session,
            session.pane(pane).unwrap(),
            rev0,
            range.clone(),
            "teh",
            "the",
        )
        .is_none()
    );

    // Current revision succeeds with User origin and Boundary undo policy.
    let rev1 = session.revision();
    let tx = replace_spell_range(
        &session,
        session.pane(pane).unwrap(),
        rev1,
        range,
        "teh",
        "the",
    )
    .expect("fresh revision and matching slice must produce transaction");
    assert_eq!(tx.origin, TransactionOrigin::User);
    assert_eq!(tx.undo_policy, UndoPolicy::Boundary);

    session
        .commit(Some(pane), &tx, Some(rev1), Timestamp::from_millis(20))
        .unwrap();
    assert_eq!(
        session.text().to_string(),
        "This paragraph has a the typo.\n Extra."
    );
}

#[test]
fn refuses_mutations_inside_protected_or_skip_ranges_and_utf8_mid_chars() {
    let doc = concat!(
        "---\n",
        "title: teh\n",
        "---\n\n",
        "```rust\n",
        "let teh = 1;\n",
        "```\n\n",
        "Inline `teh_code`, $teh$, [teh link](https://example.com/teh), @teh_user, 76a81aa, v1.2.3-beta.1, ./foo/teh.png, [[term:teh]], and **teh**.\n\n",
        "中文段落里包含 teh 缩写，应当被静默保护。\n",
    );
    let (session, pane) = session_with(doc);
    let rev = session.revision();
    let pane_state = session.pane(pane).unwrap();

    // Helper to locate Nth occurrence of needle.
    let find_at = |needle: &str, after: usize| -> std::ops::Range<usize> {
        let rel = doc[after..].find(needle).unwrap();
        let s = after + rel;
        s..(s + needle.len())
    };

    // 1. Inside frontmatter -> refused.
    let r_fm = find_at("teh", 0);
    assert!(replace_spell_range(&session, pane_state, rev, r_fm.clone(), "teh", "the").is_none());

    // 2. Inside fenced code block -> refused.
    let r_code_block = find_at("teh", r_fm.end);
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            r_code_block.clone(),
            "teh",
            "the"
        )
        .is_none()
    );

    // 3. Inside inline code -> refused.
    let r_inline_code = find_at("teh_code", r_code_block.end);
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            r_inline_code.clone(),
            "teh_code",
            "the_code"
        )
        .is_none()
    );

    // 4. Inside inline math -> refused.
    let r_math = find_at("teh", r_inline_code.end);
    assert!(replace_spell_range(&session, pane_state, rev, r_math.clone(), "teh", "the").is_none());

    // 5. Inside visible link text `[teh link]` -> ALLOWED!
    let r_link_text = find_at("teh", r_math.end);
    assert!(
        replace_spell_range(&session, pane_state, rev, r_link_text.clone(), "teh", "the").is_some()
    );

    // 6. Inside link destination URL -> refused.
    let r_link_dest = find_at("teh", r_link_text.end);
    assert!(
        replace_spell_range(&session, pane_state, rev, r_link_dest.clone(), "teh", "the").is_none()
    );

    // 7. Inside `@teh_user` -> refused.
    let r_handle = find_at("@teh_user", r_link_dest.end);
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            r_handle.clone(),
            "@teh_user",
            "@the"
        )
        .is_none()
    );

    // 8. Inside Git SHA, semver, local path, `[[term:teh]]` -> all refused.
    let r_sha = find_at("76a81aa", r_handle.end);
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            r_sha.clone(),
            "76a81aa",
            "0000000"
        )
        .is_none()
    );

    let r_semver = find_at("v1.2.3-beta.1", r_sha.end);
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            r_semver.clone(),
            "v1.2.3-beta.1",
            "v1.2.3"
        )
        .is_none()
    );

    let r_path = find_at("./foo/teh.png", r_semver.end);
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            r_path.clone(),
            "./foo/teh.png",
            "./foo/the.png"
        )
        .is_none()
    );

    let r_term = find_at("teh", r_path.end);
    assert!(replace_spell_range(&session, pane_state, rev, r_term.clone(), "teh", "the").is_none());

    // 9. Inside bold prose `**teh**` -> ALLOWED!
    let r_bold = find_at("teh", r_term.end);
    assert!(replace_spell_range(&session, pane_state, rev, r_bold.clone(), "teh", "the").is_some());

    // 10. Inside silenced CJK paragraph -> refused.
    let r_cjk = find_at("teh", r_bold.end);
    assert!(replace_spell_range(&session, pane_state, rev, r_cjk, "teh", "the").is_none());

    // 11. Invalid mid-UTF-8 char boundary inside `中文` -> refused cleanly without panic.
    let zh_pos = doc.find("中文").unwrap();
    assert!(
        replace_spell_range(
            &session,
            pane_state,
            rev,
            (zh_pos + 1)..(zh_pos + 4),
            "",
            "x"
        )
        .is_none()
    );

    // 12. Glossary matched term protection via `replace_spell_range_with_options`.
    let (g_session, g_pane) = session_with("We use CustomTerm in this sentence.\n");
    let g_rev = g_session.revision();
    let glossary = GlossaryIndex::from_entries(vec![GlossaryEntry::simple(
        "CustomTerm",
        "A protected glossary term.",
        GlossarySource::Workspace,
        None,
    )]);
    let term_start = g_session.text().to_string().find("CustomTerm").unwrap();
    let opts = SpellRangeOptions::default().with_glossary(&glossary);
    assert!(
        replace_spell_range_with_options(
            &g_session,
            g_session.pane(g_pane).unwrap(),
            g_rev,
            term_start..(term_start + "CustomTerm".len()),
            "CustomTerm",
            "Other",
            &opts,
        )
        .is_none()
    );
}

#[test]
fn preserves_cursor_positions_and_restores_cleanly_on_undo() {
    // 1. Caret AFTER replaced word shifts by exact byte delta and restores on undo.
    let original = "Hello teh world 🚀!\r\n";
    let (mut session, pane) = session_with(original);
    let pane2 = session.attach_pane();

    let caret_after = BufferOffset::new(original.find("🚀").unwrap());
    session
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(caret_after));
    // Second split pane has caret BEFORE the typo.
    let caret_before = BufferOffset::new(2);
    session
        .pane_mut(pane2)
        .unwrap()
        .set_selections(SelectionSet::caret(caret_before));

    let rev = session.revision();
    let start = original.find("teh").unwrap();
    let tx = replace_spell_range(
        &session,
        session.pane(pane).unwrap(),
        rev,
        start..(start + 3),
        "teh",
        "these", // +2 bytes
    )
    .unwrap();
    session
        .commit(Some(pane), &tx, Some(rev), Timestamp::from_millis(100))
        .unwrap();

    assert_eq!(session.text().to_string(), "Hello these world 🚀!\r\n");
    // Primary pane caret shifted by +2 bytes, still landing directly on `🚀`.
    assert_eq!(
        session.pane(pane).unwrap().selections().primary().head,
        BufferOffset::new(caret_after.get() + 2)
    );
    // Split pane caret before the edit stayed untouched.
    assert_eq!(
        session.pane(pane2).unwrap().selections().primary().head,
        caret_before
    );

    // Mod+Z undo restores both text and exact pre-edit cursor.
    session.undo(Some(pane)).unwrap();
    assert_eq!(session.text().to_string(), original);
    assert_eq!(
        session.pane(pane).unwrap().selections().primary().head,
        caret_after
    );
    assert_eq!(
        session.pane(pane2).unwrap().selections().primary().head,
        caret_before
    );

    // 2. Caret INSIDE replaced word moves to end of replacement, and undo restores exact inner offset.
    let inner_caret = BufferOffset::new(start + 1);
    session
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(inner_caret));
    let rev2 = session.revision();
    let tx2 = replace_spell_range(
        &session,
        session.pane(pane).unwrap(),
        rev2,
        start..(start + 3),
        "teh",
        "the",
    )
    .unwrap();
    session
        .commit(Some(pane), &tx2, Some(rev2), Timestamp::from_millis(200))
        .unwrap();
    assert_eq!(session.text().to_string(), "Hello the world 🚀!\r\n");
    assert_eq!(
        session.pane(pane).unwrap().selections().primary().head,
        BufferOffset::new(start + 3)
    );
    session.undo(Some(pane)).unwrap();
    assert_eq!(session.text().to_string(), original);
    assert_eq!(
        session.pane(pane).unwrap().selections().primary().head,
        inner_caret
    );

    // 3. QuickFix creates its own UndoPolicy::Boundary step, separate from coalesced typing.
    let end = BufferOffset::new(session.text().len());
    session
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(end));
    for (idx, ch) in ["O", "k"].into_iter().enumerate() {
        let t = insert_text(&session, session.pane(pane).unwrap(), ch).unwrap();
        let r = session.revision();
        session
            .commit(
                Some(pane),
                &t,
                Some(r),
                Timestamp::from_millis(300 + idx as u64 * 10),
            )
            .unwrap();
    }
    let after_typing = session.text().to_string();
    assert!(after_typing.ends_with("Ok"));

    let rev_fix = session.revision();
    let fix_tx = replace_spell_range(
        &session,
        session.pane(pane).unwrap(),
        rev_fix,
        start..(start + 3),
        "teh",
        "the",
    )
    .unwrap();
    session
        .commit(
            Some(pane),
            &fix_tx,
            Some(rev_fix),
            Timestamp::from_millis(320),
        )
        .unwrap();
    assert!(session.text().to_string().contains("Hello the world"));

    // One undo reverts ONLY the QuickFix, preserving the previously typed "Ok".
    session.undo(Some(pane)).unwrap();
    assert_eq!(session.text().to_string(), after_typing);

    // 4. Selection spanning the replaced word tracks the replacement extent and restores on undo.
    let sel = SelectionSet::single(Selection::new(
        BufferOffset::new(start),
        BufferOffset::new(start + 3),
    ));
    session.pane_mut(pane).unwrap().set_selections(sel.clone());
    let rev_sel = session.revision();
    let sel_tx = replace_spell_range(
        &session,
        session.pane(pane).unwrap(),
        rev_sel,
        start..(start + 3),
        "teh",
        "these",
    )
    .unwrap();
    session
        .commit(
            Some(pane),
            &sel_tx,
            Some(rev_sel),
            Timestamp::from_millis(400),
        )
        .unwrap();
    assert_eq!(
        session.pane(pane).unwrap().selections().primary(),
        Selection::new(BufferOffset::new(start), BufferOffset::new(start + 5))
    );
    session.undo(Some(pane)).unwrap();
    assert_eq!(session.pane(pane).unwrap().selections(), &sel);

    // 5. Selection strictly inside the replaced word collapses to a caret at end of replacement.
    let inner_sel = SelectionSet::single(Selection::new(
        BufferOffset::new(start + 1),
        BufferOffset::new(start + 2),
    ));
    session
        .pane_mut(pane)
        .unwrap()
        .set_selections(inner_sel.clone());
    let rev_inner = session.revision();
    let inner_tx = replace_spell_range(
        &session,
        session.pane(pane).unwrap(),
        rev_inner,
        start..(start + 3),
        "teh",
        "the",
    )
    .unwrap();
    session
        .commit(
            Some(pane),
            &inner_tx,
            Some(rev_inner),
            Timestamp::from_millis(450),
        )
        .unwrap();
    assert_eq!(
        session.pane(pane).unwrap().selections().primary(),
        Selection::caret(BufferOffset::new(start + 3))
    );
    session.undo(Some(pane)).unwrap();
    assert_eq!(session.pane(pane).unwrap().selections(), &inner_sel);
}

#[test]
fn spell_check_plan_prioritizes_visible_blocks_and_tracks_freshness() {
    let mut doc = String::new();
    for i in 0..120 {
        match i % 4 {
            0 => {
                let _ = writeln!(
                    doc,
                    "Paragraph {i} is English prose with a teh typo and `code_{i}`.\n"
                );
            }
            1 => {
                let _ = writeln!(doc, "第 {i} 段是纯中文内容，包含 Rust 和 API 术语。\n");
            }
            2 => {
                let _ = writeln!(doc, "```rust\nlet val_{i} = {i};\n```\n");
            }
            _ => {
                let _ = writeln!(
                    doc,
                    "Mixed block {i} links https://example.com/{i} and @user_{i}.\n"
                );
            }
        }
    }

    let (mut session, pane) = session_with(&doc);
    let total_blocks = session.syntax().top_level_count();
    assert!(total_blocks >= 200);

    let window = SpellCheckWindow::new(100..105)
        .with_overscan(4)
        .with_max_blocks(11);
    let opts = SpellRangeOptions::default();
    let plan = session.spell_check_plan(&window, &opts);

    assert!(plan.is_fresh(&session));
    assert_eq!(plan.total_blocks, total_blocks);
    assert!(plan.truncated);
    assert_eq!(plan.blocks.len(), 11);

    // First 5 planned blocks MUST be the exact visible blocks in document order.
    let visible_indices: Vec<usize> = plan.blocks[..5]
        .iter()
        .map(|b| {
            assert_eq!(b.priority, BlockCheckPriority::Visible);
            b.ranges.block_index
        })
        .collect();
    assert_eq!(visible_indices, vec![100, 101, 102, 103, 104]);

    // Next 6 planned blocks MUST expand symmetrically around 100..105 as Nearby.
    let nearby_indices: Vec<usize> = plan.blocks[5..]
        .iter()
        .map(|b| {
            assert_eq!(b.priority, BlockCheckPriority::Nearby);
            b.ranges.block_index
        })
        .collect();
    assert_eq!(nearby_indices, vec![99, 105, 98, 106, 97, 107]);

    // Block-relative skip ranges match direct block extraction.
    for planned in &plan.blocks {
        let idx = planned.ranges.block_index;
        let direct = session.block_spell_ranges(idx, &opts).unwrap();
        assert_eq!(planned.ranges, direct);
        assert_eq!(
            plan.block_relative_skip_ranges(idx),
            Some(direct.block_relative_skip_ranges())
        );
    }

    // Full plan covers every block and matches document_spell_ranges.
    let full = SpellCheckPlan::full(&session, &opts);
    assert!(!full.truncated);
    assert_eq!(full.blocks.len(), total_blocks);
    let doc_ranges = session.document_spell_ranges(&opts);
    assert_eq!(
        full.document_ordered_checkable_spans(),
        doc_ranges.checkable_spans
    );
    assert_eq!(full.merged_skip_ranges(), doc_ranges.skip_ranges);

    // After any edit, old plan is immediately marked stale.
    let rev = session.revision();
    let tx = insert_text(&session, session.pane(pane).unwrap(), "X").unwrap();
    session
        .commit(Some(pane), &tx, Some(rev), Timestamp::from_millis(50))
        .unwrap();
    assert!(!plan.is_fresh(&session));

    // Edge windows: zero budget, out-of-range visible slice, background fill, and empty doc.
    let zero_plan =
        session.spell_check_plan(&SpellCheckWindow::new(0..5).with_max_blocks(0), &opts);
    assert!(zero_plan.blocks.is_empty());
    assert!(zero_plan.truncated);

    let bg_plan = session.spell_check_plan(
        &SpellCheckWindow::new(0..2)
            .with_overscan(2)
            .with_max_blocks(6)
            .with_include_background(true),
        &opts,
    );
    assert_eq!(bg_plan.blocks.len(), 6);
    assert_eq!(bg_plan.blocks[0].priority, BlockCheckPriority::Visible);
    assert_eq!(bg_plan.blocks[2].priority, BlockCheckPriority::Nearby);
    assert_eq!(bg_plan.blocks[4].priority, BlockCheckPriority::Background);

    let (empty_session, _) = session_with("");
    let empty_plan = empty_session.spell_check_plan(&SpellCheckWindow::new(0..10), &opts);
    assert_eq!(empty_plan.total_blocks, 0);
    assert!(empty_plan.blocks.is_empty());
    assert!(!empty_plan.truncated);
}
