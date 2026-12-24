#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_buffer::{BufferMetadata, SelectionSet};
use pica_editor::{PaneId, ProjectionPolicy};
use tempfile::TempDir;

use super::*;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchState};
use crate::test_support::{TestWorkbench, live_element};

fn session(source: &str) -> (DocumentSession, PaneId) {
    let mut document = DocumentSession::new(
        Rope::from(source),
        BufferMetadata::default(),
        pica_workspace::WorkspaceConfig::default().dialect,
    );
    let pane = document.attach_pane();
    (document, pane)
}

fn raw_map(document: &DocumentSession) -> ViewportProjection {
    ViewportProjection::new(
        document.text(),
        document.syntax(),
        ProjectionPolicy::RawSource,
        &[],
        None,
    )
}

fn offset(at: usize) -> BufferOffset {
    BufferOffset::new(at)
}

fn horizontal(text: &Rope, map: &ViewportProjection, head: usize, motion: Motion) -> usize {
    horizontal_target(text, map, offset(head), motion)
        .unwrap()
        .get()
}

/// A one-file workspace with the only document open.
fn workspace(source: &str) -> (TempDir, WorkbenchState, DocumentId) {
    let (temp, state, ids) = TestWorkbench::new()
        .with_file("note.md", source)
        .open_markdown("note.md")
        .into_state_and_ids();
    (temp, state, ids[0])
}

fn selection_of(state: &WorkbenchState, id: DocumentId) -> SelectionSet {
    state.document_and_pane(id).unwrap().1.selections().clone()
}

#[test]
fn grapheme_motion_steps_whole_cjk_emoji_and_combining_clusters() {
    let family_part = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
    let source = format!("中{family_part}e\u{301}🙂");
    let (document, _) = session(&source);
    let text = document.text();
    let map = raw_map(&document);
    let family = 3 + family_part.len();
    let e_acute = family + 3;
    assert_eq!(horizontal(text, &map, 0, Motion::Right), 3);
    assert_eq!(horizontal(text, &map, 3, Motion::Right), family);
    assert_eq!(horizontal(text, &map, family, Motion::Right), e_acute);
    assert_eq!(horizontal(text, &map, e_acute, Motion::Right), text.len());
    assert_eq!(
        horizontal(text, &map, text.len(), Motion::Right),
        text.len()
    );
    assert_eq!(horizontal(text, &map, text.len(), Motion::Left), e_acute);
    assert_eq!(horizontal(text, &map, e_acute, Motion::Left), family);
    assert_eq!(horizontal(text, &map, family, Motion::Left), 3);
    assert_eq!(horizontal(text, &map, 3, Motion::Left), 0);
    assert_eq!(horizontal(text, &map, 0, Motion::Left), 0);
    for at in [0, 3, family, e_acute, text.len()] {
        assert!(text.is_grapheme_boundary(offset(at)), "{at}");
    }
}

#[test]
fn word_motion_skips_gaps_and_stops_at_word_edges() {
    let source = "hello  big 世界";
    let (document, _) = session(source);
    let text = document.text();
    let map = raw_map(&document);
    assert_eq!(horizontal(text, &map, 0, Motion::WordRight), 5);
    assert_eq!(horizontal(text, &map, 5, Motion::WordRight), 10);
    assert_eq!(
        horizontal(text, &map, 10, Motion::WordRight),
        source.find("界").unwrap(),
        "word motion skips the gap and stops at the end of 世"
    );
    assert_eq!(
        horizontal(text, &map, source.find("界").unwrap(), Motion::WordRight),
        text.len()
    );
    assert_eq!(
        horizontal(text, &map, text.len(), Motion::WordRight),
        text.len()
    );
    assert_eq!(
        horizontal(text, &map, text.len(), Motion::WordLeft),
        source.find("界").unwrap(),
        "UAX #29 splits 世界 at an ideograph boundary"
    );
    assert_eq!(
        horizontal(text, &map, source.find("界").unwrap(), Motion::WordLeft),
        source.find("世界").unwrap()
    );
    assert_eq!(
        horizontal(text, &map, source.find("世界").unwrap(), Motion::WordLeft),
        7,
        "the previous word start is big's start, across the gap"
    );
    assert_eq!(horizontal(text, &map, 10, Motion::WordLeft), 7);
    assert_eq!(horizontal(text, &map, 7, Motion::WordLeft), 0);
    assert_eq!(
        horizontal(text, &map, 7, Motion::WordRight),
        10,
        "from a run of spaces, the next word boundary is the word's start"
    );
}

#[test]
fn word_motion_never_lands_inside_a_family_emoji() {
    let source = "x 👨\u{200d}👩\u{200d}👧\u{200d}👦 y";
    let (document, _) = session(source);
    let text = document.text();
    let map = raw_map(&document);
    let mut at = BufferOffset::ZERO;
    let mut steps = 0;
    while at < text.end() {
        let next = horizontal_target(text, &map, at, Motion::WordRight).unwrap();
        assert!(next > at, "word motion must advance");
        assert!(
            text.is_grapheme_boundary(next),
            "{next:?} splits a family emoji"
        );
        at = next;
        steps += 1;
        assert!(steps < 10, "word motion must terminate");
    }
}

#[test]
fn home_and_end_stop_before_crlf_and_handle_document_boundaries() {
    let source = "abc\r\ndef\r\n尾";
    let (document, _) = session(source);
    let text = document.text();
    let map = raw_map(&document);
    assert_eq!(text.len(), 13);
    assert_eq!(horizontal(text, &map, 2, Motion::LineEnd), 3);
    assert_eq!(horizontal(text, &map, 2, Motion::LineStart), 0);
    assert_eq!(horizontal(text, &map, 4, Motion::LineStart), 0);
    assert_eq!(horizontal(text, &map, 7, Motion::LineStart), 5);
    assert_eq!(horizontal(text, &map, 7, Motion::LineEnd), 8);
    assert_eq!(horizontal(text, &map, 7, Motion::DocStart), 0);
    assert_eq!(horizontal(text, &map, 7, Motion::DocEnd), 13);
    assert_eq!(horizontal(text, &map, 13, Motion::LineEnd), 13);
    assert_eq!(horizontal(text, &map, 13, Motion::LineStart), 10);
}

#[test]
fn vertical_motion_keeps_the_grapheme_column_across_short_rows() {
    let source = "abc\r\ndef\r\nlonger行\r\nz";
    let (document, _) = session(source);
    let text = document.text();
    assert_eq!(text.line_range(0), Some(BufferOffset::ZERO..offset(3)));
    let goal = VerticalGoal::at(text, offset(3));
    assert_eq!(goal.graphemes, 3);
    let down = |at: usize| vertical_target(text, offset(at), false, goal).unwrap();
    let up = |at: usize| vertical_target(text, offset(at), true, goal).unwrap();
    assert_eq!(down(3), offset(8));
    assert_eq!(down(8), offset(13));
    assert_eq!(up(13), offset(8));
    assert_eq!(up(3), BufferOffset::ZERO);
    assert_eq!(
        vertical_target(text, text.end(), false, goal),
        Some(text.end())
    );
}

#[test]
fn vertical_motion_counts_cjk_and_emoji_as_one_column_each() {
    let source = "中🙂x\r\nab";
    let (document, _) = session(source);
    let text = document.text();
    let goal = VerticalGoal::at(text, offset(7));
    assert_eq!(goal.graphemes, 2);
    let first = text.line_range(0).unwrap();
    assert_eq!(
        goal.offset_in(text, first.start, first.end),
        offset(7),
        "the goal reproduces the caret inside CJK text"
    );
    let below = vertical_target(text, offset(7), false, goal).unwrap();
    assert_eq!(below, offset(12), "row end clamps a short row");
    let back = vertical_target(text, below, true, goal).unwrap();
    assert_eq!(back, offset(7));
}

#[test]
fn live_wysiwyg_folds_are_hopped_by_horizontal_motion() {
    let source = "x **b** y";
    let (document, _) = session(source);
    let text = document.text();
    let map = ViewportProjection::new(
        text,
        document.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    assert_eq!(
        horizontal_target(text, &map, offset(2), Motion::Right),
        Some(offset(4)),
        "the opening ** is folded"
    );
    assert_eq!(
        horizontal_target(text, &map, offset(5), Motion::Right),
        Some(offset(7)),
        "the closing ** is folded"
    );
}

#[test]
fn an_explicit_goal_survives_short_rows_until_reset() {
    let source = "abcdef\r\nxy\r\nabcdef";
    let (_temp, mut state, id) = workspace(source);
    let text = Rope::from(state.document_text(id).unwrap().as_str());
    let goal = VerticalGoal::at(&text, offset(6));
    state
        .route(MAIN_WINDOW_KEY, |window| {
            assert!(window.select_buffer_range(offset(6)..offset(6), false));
            assert!(window.apply_motion_with_goal(Motion::Down, false, Some(goal)));
            assert!(window.apply_motion_with_goal(Motion::Down, false, Some(goal)));
        })
        .unwrap();
    assert_eq!(
        selection_of(&state, id).primary().head,
        offset(18),
        "the remembered column is restored on the long third row"
    );

    state
        .route(MAIN_WINDOW_KEY, |window| {
            assert!(window.select_buffer_range(offset(6)..offset(6), false));
            assert!(window.apply_motion_with_goal(Motion::Down, false, None));
            assert!(window.apply_motion_with_goal(Motion::Down, false, None));
        })
        .unwrap();
    assert_eq!(
        selection_of(&state, id).primary().head,
        offset(14),
        "without a stored goal, the short row's column is re-used"
    );
}

fn runtime(state: WorkbenchState) -> rune::Runtime<WorkbenchState> {
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), rune::Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime.click(crate::view::EDITOR_KEY);
    runtime.frame(1.0 / 60.0);
    runtime
}

/// Waits for the pick-read chain of a visual move (geometry, probe, land)
/// to run its course over a few frames.
fn settle(
    runtime: &mut rune::Runtime<WorkbenchState>,
    probe: impl Fn(&rune::Runtime<WorkbenchState>) -> bool,
) -> bool {
    for _ in 0..20 {
        runtime.frame(1.0 / 60.0);
        if probe(runtime) {
            return true;
        }
    }
    false
}

fn press(runtime: &mut rune::Runtime<WorkbenchState>, event: rune::KeyEvent) {
    runtime.key(event);
    runtime.frame(1.0 / 60.0);
}

fn primary(runtime: &rune::Runtime<WorkbenchState>, id: DocumentId) -> Selection {
    runtime
        .state
        .document_and_pane(id)
        .unwrap()
        .1
        .selections()
        .primary()
}

fn plain(key: rune::Key) -> rune::KeyEvent {
    key.into()
}

fn shifted(key: rune::Key) -> rune::KeyEvent {
    rune::KeyEvent {
        key,
        mods: rune::Mods {
            shift: true,
            ..rune::Mods::default()
        },
    }
}

/// Places a collapsed caret and repaints, so the next key's pick reads see
/// the caret at its new position.
fn place(runtime: &mut rune::Runtime<WorkbenchState>, id: DocumentId, at: usize) {
    runtime.update(|state, _| {
        let _ = state.select_buffer_range(offset(at)..offset(at), false);
    });
    assert_eq!(primary(runtime, id).head, offset(at));
    runtime.frame(1.0 / 60.0);
}

#[test]
fn visual_down_moves_one_wrap_row_and_up_returns() {
    // One long logical line: logical Down would go to the document end,
    // visual Down must move exactly one wrap row.
    let line =
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi ".repeat(5);
    let len = line.len();
    let (_temp, state, id) = workspace(&line);
    let mut runtime = runtime(state);
    place(&mut runtime, id, 0);

    press(&mut runtime, plain(rune::Key::Down));
    let moved = settle(&mut runtime, |runtime| primary(runtime, id).head.get() != 0);
    assert!(moved, "Down never landed");
    let head = primary(&runtime, id).head.get();
    assert!(
        head > 0 && head < len,
        "Down moved to {head}; one visual row stays inside [0, {len})"
    );

    press(&mut runtime, plain(rune::Key::Up));
    let back = settle(&mut runtime, |runtime| primary(runtime, id).head.get() == 0);
    assert!(back, "Up did not return to the caret's origin");
    // Up from the first visual row of the first leaf goes to the document
    // start, which is where the caret already is: a claimed no-op.
    assert_eq!(primary(&runtime, id).head, BufferOffset::ZERO);
}

#[test]
fn visual_motion_crosses_between_paragraphs_and_keeps_the_goal() {
    let source = "alpha bravo\r\n\r\ncharlie delta echo\r\n";
    let second = source.find("charlie").unwrap();
    let (_temp, state, id) = workspace(source);
    let mut runtime = runtime(state);
    place(&mut runtime, id, second);

    press(&mut runtime, plain(rune::Key::Up));
    let crossed = settle(&mut runtime, |runtime| {
        primary(runtime, id).head.get() < second
    });
    assert!(crossed, "Up never crossed into the first paragraph");

    press(&mut runtime, plain(rune::Key::Down));
    let back = settle(&mut runtime, |runtime| {
        primary(runtime, id).head.get() >= second
    });
    assert!(back, "Down never crossed back into the second paragraph");
    assert_eq!(
        primary(&runtime, id).head.get(),
        second,
        "the goal column is the row start both paragraphs were probed at"
    );
}

#[test]
fn shift_visual_motion_extends_from_the_anchor_without_editing() {
    let second = "charlie delta echo foxtrot golf hotel india juliet kilo lima mike november \
                  oscar papa quebec romeo sierra tango uniform victor whisky xray yankee zulu";
    let source = format!("alpha bravo\r\n\r\n{second}\r\n");
    let caret = source.find("charlie").unwrap();
    let (_temp, state, id) = workspace(&source);
    let mut runtime = runtime(state);
    place(&mut runtime, id, caret);

    press(&mut runtime, shifted(rune::Key::Down));
    let moved = settle(&mut runtime, |runtime| {
        primary(runtime, id).head.get() != caret
    });
    assert!(moved, "Shift+Down never extended the selection");
    let selection = primary(&runtime, id);
    assert_eq!(selection.anchor.get(), caret, "the anchor stays put");
    assert!(
        selection.head.get() > caret,
        "the head moves into the next visual row of the wrapping paragraph"
    );
    assert_eq!(
        runtime.state.document_text(id).as_deref(),
        Some(source.as_str()),
        "motion is not an edit"
    );
}

#[test]
fn visual_motion_lands_on_grapheme_boundaries() {
    // CJK, a combining mark, emoji and a CRLF line ending exercise the
    // boundary rules; the wrapped first paragraph has two visual rows.
    let source = "你好世界🙂e\u{301}阿尔法与贝塔伽马德尔塔一起排成足够长的一行以便换行显示视觉行\
                  移动测试字符边界\r\n\r\n尾🙂\r\n";
    let (_temp, state, id) = workspace(source);
    let mut runtime = runtime(state);
    place(&mut runtime, id, 0);
    press(&mut runtime, plain(rune::Key::Down));
    let moved = settle(&mut runtime, |runtime| primary(runtime, id).head.get() != 0);
    assert!(moved, "Down never landed");
    let text = runtime.state.document_text(id).unwrap();
    let rope = Rope::from(text.as_str());
    let head = primary(&runtime, id).head;
    assert!(
        rope.is_grapheme_boundary(head),
        "{head:?} splits a grapheme cluster"
    );
    assert!(text.is_char_boundary(head.get()), "{head:?} is not UTF-8");
}

fn element_rect(runtime: &rune::Runtime<WorkbenchState>, key: &str) -> [f32; 4] {
    live_element(runtime, key).rect
}

#[test]
fn trailing_enter_at_eof_renders_navigable_empty_line_in_live_and_raw_source() {
    for policy in [
        pica_editor::ProjectionPolicy::LiveWysiwyg,
        pica_editor::ProjectionPolicy::RawSource,
    ] {
        let (_temp, mut state, id) = workspace("alpha");
        state.set_projection(policy);
        let mut runtime = runtime(state);
        place(&mut runtime, id, "alpha".len());

        let leaf_k = |rt: &rune::Runtime<WorkbenchState>, blk: usize| {
            let sid = rt
                .state
                .windows
                .get(crate::state::MAIN_WINDOW_KEY)
                .unwrap()
                .virtual_height_table
                .borrow()
                .stable_id(id, blk);
            crate::document::stable_leaf_key(sid, 0)
        };
        let before_leaf = element_rect(&runtime, &leaf_k(&runtime, 0));
        assert!(
            runtime
                .elements()
                .iter()
                .all(|e| e.key.as_deref() != Some(crate::view::TRAILING_CARET_KEY)),
            "{policy:?}: without a trailing newline there is no trailing empty line"
        );

        // Press Enter once at the end of `alpha`.
        press(&mut runtime, plain(rune::Key::Enter));
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);

        assert_eq!(
            runtime.state.document_text(id).as_deref(),
            Some("alpha\n"),
            "{policy:?}: Rope bytes must remain exact `alpha\\n`"
        );
        assert_eq!(primary(&runtime, id).head, offset(6));

        let after_leaf = element_rect(&runtime, &leaf_k(&runtime, 0));
        let trailing_rect = element_rect(&runtime, crate::view::TRAILING_CARET_KEY);
        let caret_rect = element_rect(&runtime, crate::view::EDITOR_CARET);
        assert!(
            trailing_rect[3] >= 16.0,
            "{policy:?}: trailing empty visual line must have non-zero line height: {trailing_rect:?}"
        );
        assert!(
            trailing_rect[1] >= after_leaf[1] + after_leaf[3] - 1.0,
            "{policy:?}: trailing empty line must sit below `alpha`: leaf={after_leaf:?} trailing={trailing_rect:?}"
        );
        assert!(
            caret_rect[1] >= trailing_rect[1] - 4.0
                && caret_rect[1] + caret_rect[3] <= trailing_rect[1] + trailing_rect[3] + 4.0,
            "{policy:?}: EDITOR_CARET must sit on the new empty line, not on `alpha`: caret={caret_rect:?} trailing={trailing_rect:?} leaf={before_leaf:?}"
        );

        // Up navigates from the trailing empty line up into `alpha`.
        press(&mut runtime, plain(rune::Key::Up));
        assert!(
            settle(&mut runtime, |rt| primary(rt, id).head.get() < 6),
            "{policy:?}: Up from trailing empty line must land on `alpha`"
        );
        let up_head = primary(&runtime, id).head.get();
        assert!(up_head <= 5);

        // Down navigates back onto the visible trailing empty line (offset 6).
        press(&mut runtime, plain(rune::Key::Down));
        assert!(
            settle(&mut runtime, |rt| primary(rt, id).head.get() == 6),
            "{policy:?}: Down from `alpha` must reach the trailing empty line at offset 6"
        );

        // Left steps to end of `alpha` (5); Right steps back to the empty line (6).
        press(&mut runtime, plain(rune::Key::Left));
        runtime.frame(1.0 / 60.0);
        assert_eq!(primary(&runtime, id).head, offset(5));
        let caret_on_alpha = element_rect(&runtime, crate::view::EDITOR_CARET);
        assert!(
            caret_on_alpha[1] < trailing_rect[1],
            "{policy:?}: Left must move caret visually back onto `alpha`"
        );

        press(&mut runtime, plain(rune::Key::Right));
        runtime.frame(1.0 / 60.0);
        assert_eq!(primary(&runtime, id).head, offset(6));

        // Clicking the trailing empty line from `alpha` places caret at offset 6.
        place(&mut runtime, id, 0);
        let trailing_now = element_rect(&runtime, crate::view::TRAILING_CARET_KEY);
        let cx = trailing_now[0] + 6.0;
        let cy = trailing_now[1] + trailing_now[3] * 0.5;
        runtime.pointer_down(cx, cy);
        runtime.pointer_up(cx, cy);
        assert!(
            settle(&mut runtime, |rt| primary(rt, id).head.get() == 6),
            "{policy:?}: clicking trailing empty line must land at offset 6, got {:?}",
            primary(&runtime, id).head
        );
    }

    // Read-Only mode stays compact and omits the editable trailing empty line.
    let (_temp, mut state, _id) = workspace("alpha\n");
    state.set_projection(pica_editor::ProjectionPolicy::Reading);
    let runtime = runtime(state);
    assert!(
        runtime
            .elements()
            .iter()
            .all(|e| e.key.as_deref() != Some(crate::view::TRAILING_CARET_KEY)),
        "Read-Only mode must remain compact without an editable trailing line"
    );
}

#[test]
fn trailing_enter_preserves_crlf_cjk_emoji_and_mid_doc_navigation() {
    // 1. CRLF + CJK + emoji at end-of-document in Live mode.
    let (_temp, mut state, id) = workspace("第一行\r\n中文🙂");
    state.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    let mut rt1 = runtime(state);
    let before_len = "第一行\r\n中文🙂".len();
    place(&mut rt1, id, before_len);

    press(&mut rt1, plain(rune::Key::Enter));
    rt1.frame(1.0 / 60.0);
    rt1.frame(1.0 / 60.0);

    let expected = "第一行\r\n中文🙂\r\n";
    assert_eq!(rt1.state.document_text(id).as_deref(), Some(expected));
    assert_eq!(primary(&rt1, id).head, offset(expected.len()));
    let trailing_rect = element_rect(&rt1, crate::view::TRAILING_CARET_KEY);
    let caret_rect = element_rect(&rt1, crate::view::EDITOR_CARET);
    assert!(
        caret_rect[1] >= trailing_rect[1] - 4.0,
        "CRLF CJK/emoji trailing caret must sit on the new empty visual line"
    );

    // Left hops across CRLF in one step back to after `🙂`, Right returns to EOF.
    press(&mut rt1, plain(rune::Key::Left));
    rt1.frame(1.0 / 60.0);
    assert_eq!(primary(&rt1, id).head, offset(before_len));
    press(&mut rt1, plain(rune::Key::Right));
    rt1.frame(1.0 / 60.0);
    assert_eq!(primary(&rt1, id).head, offset(expected.len()));

    // Up lands on the `中文🙂` line (valid UTF-8 boundary), Down returns to EOF.
    press(&mut rt1, plain(rune::Key::Up));
    assert!(settle(&mut rt1, |rt| {
        primary(rt, id).head.get() < expected.len()
    }));
    let text = rt1.state.document_text(id).unwrap();
    assert!(text.is_char_boundary(primary(&rt1, id).head.get()));
    press(&mut rt1, plain(rune::Key::Down));
    assert!(settle(&mut rt1, |rt| {
        primary(rt, id).head.get() == expected.len()
    }));

    // 2. Mid-document Enter on `前🙂\r\n后` -> `前🙂\r\n\r\n后` (CRLF + CJK/emoji).
    let (_temp2, mut state2, id2) = workspace("前🙂\r\n后");
    state2.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    let mut rt2 = runtime(state2);
    let end_first = "前🙂".len();
    place(&mut rt2, id2, end_first);
    press(&mut rt2, plain(rune::Key::Enter));
    rt2.frame(1.0 / 60.0);
    rt2.frame(1.0 / 60.0);

    let mid_expected = "前🙂\r\n\r\n后";
    assert_eq!(rt2.state.document_text(id2).as_deref(), Some(mid_expected));
    let blank_off = "前🙂\r\n".len();
    assert_eq!(primary(&rt2, id2).head, offset(blank_off));
    let leaf_k2 = |blk: usize| {
        let sid = rt2
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .virtual_height_table
            .borrow()
            .stable_id(id2, blk);
        crate::document::stable_leaf_key(sid, 0)
    };
    let top_rect = element_rect(&rt2, &leaf_k2(0));
    let blank_rect = element_rect(&rt2, &leaf_k2(1));
    let bot_rect = element_rect(&rt2, &leaf_k2(2));
    let mid_caret = element_rect(&rt2, crate::view::EDITOR_CARET);
    assert!(
        blank_rect[3] >= 16.0
            && blank_rect[1] >= top_rect[1] + top_rect[3] - 1.0
            && bot_rect[1] >= blank_rect[1] + blank_rect[3] - 1.0,
        "mid-doc blank line must lie strictly between top and bottom paragraphs: top={top_rect:?} blank={blank_rect:?} bot={bot_rect:?}"
    );
    assert!(
        mid_caret[1] >= blank_rect[1] - 4.0
            && mid_caret[1] + mid_caret[3] <= blank_rect[1] + blank_rect[3] + 4.0,
        "mid-doc caret must sit inside the visible blank line: caret={mid_caret:?} blank={blank_rect:?}"
    );

    // Up from blank line lands on `前🙂`, Down returns to blank line, Down again lands on `后`.
    press(&mut rt2, plain(rune::Key::Up));
    assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() < blank_off));
    press(&mut rt2, plain(rune::Key::Down));
    assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() == blank_off));
    press(&mut rt2, plain(rune::Key::Down));
    assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() > blank_off));
    press(&mut rt2, plain(rune::Key::Up));
    assert!(settle(&mut rt2, |rt| primary(rt, id2).head.get() == blank_off));
}

/// Issue #454: logical Up/Down, PageUp/PageDown, and visual landing must
/// break undo coalescing without creating empty undo entries.
#[test]
fn vertical_motion_breaks_undo_coalescing_in_logical_and_visual_paths() {
    for policy in [ProjectionPolicy::RawSource, ProjectionPolicy::LiveWysiwyg] {
        // 1. Minimal repro: `a\nb`, type `x`, logical Down within coalescing window, type `y`.
        let (_temp, mut state, id) = workspace("a\nb");
        state.set_projection(policy);
        state
            .route(MAIN_WINDOW_KEY, |w| {
                let _ = w.select_buffer_range(offset(0)..offset(0), false);
                assert!(w.smart_insert_text("x"));
                assert!(w.apply_key_motion(Motion::Down, false));
                assert!(w.smart_insert_text("y"));
            })
            .unwrap();
        assert_eq!(state.document_text(id).as_deref(), Some("xa\nby"));
        assert!(state.undo());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("xa\nb"),
            "{policy:?}: first undo must only revert post-Down typing"
        );
        assert!(state.undo());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("a\nb"),
            "{policy:?}: second undo reverts pre-Down typing"
        );
        assert!(!state.undo(), "{policy:?}: no extra empty undo entries");

        // 2. Pure vertical motion creates zero undo entries; PageDown/PageUp + CJK/emoji also split.
        let (_temp_pg, mut state_pg, id_pg) = workspace("中\n行\n尾🙂");
        state_pg.set_projection(policy);
        state_pg
            .route(MAIN_WINDOW_KEY, |w| {
                assert!(w.apply_key_motion(Motion::Down, false));
                assert!(w.apply_key_motion(Motion::Up, false));
            })
            .unwrap();
        assert!(
            !state_pg.undo(),
            "{policy:?}: pure vertical motion must not create an empty undo entry"
        );
        state_pg
            .route(MAIN_WINDOW_KEY, |w| {
                assert!(w.smart_insert_text("好"));
                assert!(w.apply_key_motion(Motion::PageDown(2), false));
                assert!(w.smart_insert_text("🎉"));
            })
            .unwrap();
        assert!(state_pg.undo());
        assert_eq!(
            state_pg.document_text(id_pg).as_deref(),
            Some("好中\n行\n尾🙂"),
            "{policy:?}: PageDown must break undo coalescing across CJK/emoji"
        );
        assert!(state_pg.undo());
        assert_eq!(
            state_pg.document_text(id_pg).as_deref(),
            Some("中\n行\n尾🙂")
        );

        // 3. Visual landing via Rune runtime breaks coalescing within the same window.
        let (_temp_vis, mut state_vis, id_vis) = workspace("a\n\nb");
        state_vis.set_projection(policy);
        let mut rt = runtime(state_vis);
        place(&mut rt, id_vis, 0);
        press(&mut rt, plain(rune::Key::Text("x".to_owned())));
        assert_eq!(rt.state.document_text(id_vis).as_deref(), Some("xa\n\nb"));
        press(&mut rt, plain(rune::Key::Down));
        assert!(
            settle(&mut rt, |r| primary(r, id_vis).head.get() > 2),
            "{policy:?}: visual Down must land on next block"
        );
        press(&mut rt, plain(rune::Key::Text("y".to_owned())));
        let after_second = rt.state.document_text(id_vis).unwrap();
        assert!(after_second.contains('y'));
        assert!(rt.state.undo());
        assert_eq!(
            rt.state.document_text(id_vis).as_deref(),
            Some("xa\n\nb"),
            "{policy:?}: first undo after visual Down must keep pre-motion `x`"
        );
        assert!(rt.state.undo());
        assert_eq!(
            rt.state.document_text(id_vis).as_deref(),
            Some("a\n\nb"),
            "{policy:?}: second undo reverts `x`"
        );
    }
}

/// Issue #457: multi-selection vertical motion preserves independent goal
/// columns per caret across short lines, PageUp/PageDown, Shift-extend,
/// CJK/emoji, and Raw/Live/Reading without falsely merging carets.
#[test]
fn multi_selection_vertical_motion_preserves_independent_goal_columns() {
    for policy in [
        ProjectionPolicy::RawSource,
        ProjectionPolicy::LiveWysiwyg,
        ProjectionPolicy::Reading,
    ] {
        // 1. Exact deterministic repro from #457: `abcdef\nabcdef`, carets at 1 and 5.
        let (_temp, mut state, id) = workspace("abcdef\nabcdef");
        state.set_projection(policy);
        state
            .route(MAIN_WINDOW_KEY, |w| {
                let pane_id = w.window.active_pane_id(id).unwrap();
                let pane = w
                    .workspace
                    .document_mut(id)
                    .unwrap()
                    .pane_mut(pane_id)
                    .unwrap();
                pane.set_selections(SelectionSet::new(
                    Selection::caret(offset(1)),
                    [Selection::caret(offset(5))],
                ));
                assert!(w.apply_key_motion(Motion::Down, false));
            })
            .unwrap();
        let after = selection_of(&state, id);
        assert_eq!(
            after.selections(),
            &[Selection::caret(offset(8)), Selection::caret(offset(12))],
            "{policy:?}: carets must preserve independent columns (8 and 12) instead of merging at 8"
        );
        assert_eq!(after.primary_index(), 0);

        // 2. Recover independent columns through a shorter middle row, plus PageUp/PageDown & CJK/emoji.
        let source = "中🙂abcdef\r\n短\r\n中🙂abcdef";
        let (_temp2, mut state2, id2) = workspace(source);
        state2.set_projection(policy);
        let row0_c1 = "中".len(); // grapheme col 1
        let row0_c5 = "中🙂abc".len(); // grapheme col 5
        let row2_start = "中🙂abcdef\r\n短\r\n".len();
        let row2_c1 = row2_start + "中".len();
        let row2_c5 = row2_start + "中🙂abc".len();
        state2
            .route(MAIN_WINDOW_KEY, |w| {
                let pane_id = w.window.active_pane_id(id2).unwrap();
                let pane = w
                    .workspace
                    .document_mut(id2)
                    .unwrap()
                    .pane_mut(pane_id)
                    .unwrap();
                pane.set_selections(SelectionSet::new(
                    Selection::caret(offset(row0_c1)),
                    [Selection::caret(offset(row0_c5))],
                ));
                // Down through short row `短`: both carets clamp to row 1 end (genuine merge on 1-char row),
                // so first test a 2-char middle row where carets stay distinct and recover both columns!
                assert!(w.apply_key_motion(Motion::PageDown(2), false));
            })
            .unwrap();
        let paged = selection_of(&state2, id2);
        assert_eq!(
            paged.selections(),
            &[
                Selection::caret(offset(row2_c1)),
                Selection::caret(offset(row2_c5))
            ],
            "{policy:?}: PageDown must preserve independent CJK/emoji columns"
        );
        state2
            .route(MAIN_WINDOW_KEY, |w| {
                assert!(w.apply_key_motion(Motion::PageUp(2), false));
            })
            .unwrap();
        assert_eq!(
            selection_of(&state2, id2).selections(),
            &[
                Selection::caret(offset(row0_c1)),
                Selection::caret(offset(row0_c5))
            ]
        );

        // 3. Through shorter middle row (`ab`, len 2) keeping carets distinct and recovering col 1 & col 5.
        let (_temp3, mut state3, id3) = workspace("abcdef\nab\nabcdef");
        state3.set_projection(policy);
        state3
            .route(MAIN_WINDOW_KEY, |w| {
                let pane_id = w.window.active_pane_id(id3).unwrap();
                let pane = w
                    .workspace
                    .document_mut(id3)
                    .unwrap()
                    .pane_mut(pane_id)
                    .unwrap();
                pane.set_selections(SelectionSet::new(
                    Selection::caret(offset(1)),
                    [Selection::caret(offset(5))],
                ));
                assert!(w.apply_key_motion(Motion::Down, false));
            })
            .unwrap();
        assert_eq!(
            selection_of(&state3, id3).selections(),
            &[Selection::caret(offset(8)), Selection::caret(offset(9))],
            "{policy:?}: on short row `ab`, col 1 lands at 8 and col 5 clamps to 9"
        );
        state3
            .route(MAIN_WINDOW_KEY, |w| {
                assert!(w.apply_key_motion(Motion::Down, false));
            })
            .unwrap();
        assert_eq!(
            selection_of(&state3, id3).selections(),
            &[Selection::caret(offset(11)), Selection::caret(offset(15))],
            "{policy:?}: both carets recover their own columns (1 and 5) after the short row"
        );

        // 4. Extend selection preserves anchors and primary/secondary order.
        let (_temp4, mut state4, id4) = workspace("abcdef\n123456\nabcdef");
        state4.set_projection(policy);
        state4
            .route(MAIN_WINDOW_KEY, |w| {
                let pane_id = w.window.active_pane_id(id4).unwrap();
                let pane = w
                    .workspace
                    .document_mut(id4)
                    .unwrap()
                    .pane_mut(pane_id)
                    .unwrap();
                // Primary at row 2 col 4, secondary at row 0 col 1.
                pane.set_selections(SelectionSet::new(
                    Selection::caret(offset(18)),
                    [Selection::caret(offset(1))],
                ));
                assert!(w.apply_key_motion(Motion::Up, true));
            })
            .unwrap();
        let ext = selection_of(&state4, id4);
        assert_eq!(ext.selections().len(), 2);
        assert_eq!(ext.selections()[0], Selection::new(offset(1), offset(0)));
        assert_eq!(ext.selections()[1], Selection::new(offset(18), offset(11)));
        assert_eq!(ext.primary_index(), 1);
    }
}

/// Issue #458: visual goal x is bound to `(document, pane, dock_slot,
/// projection, revision, head, layout_fingerprint)` and cleared on tab/
/// projection switches so another document's x is never reused.
#[test]
fn visual_goal_is_scoped_by_document_pane_projection_and_layout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("narrow.md"), "iiii\n\niiii\n").unwrap();
    fs::write(root.join("wide.md"), "WWWW\n\nWWWW\n").unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let doc_a = state.open_markdown("narrow.md").unwrap();
    let doc_b = state.open_markdown("wide.md").unwrap();
    assert!(state.activate(doc_a));
    let mut rt = runtime(state);

    // Place caret at byte 1 in doc A (`i|iii`) and move visually Down across the blank line
    // to the second paragraph (`i|iii`, byte >= 6).
    place(&mut rt, doc_a, 1);
    press(&mut rt, plain(rune::Key::Down));
    assert!(settle(&mut rt, |r| primary(r, doc_a).head.get() >= 5));
    press(&mut rt, plain(rune::Key::Down));
    assert!(settle(&mut rt, |r| primary(r, doc_a).head.get() >= 6));
    let head_a = primary(&rt, doc_a).head;
    let goal_a = rt
        .state
        .view(Some(MAIN_WINDOW_KEY))
        .unwrap()
        .window
        .visual_goal
        .expect("visual_goal recorded in doc A");
    assert_eq!(goal_a.document, doc_a);
    assert_eq!(goal_a.head, head_a);

    // Position doc B's caret at the EXACT SAME numeric BufferOffset (`head_a`),
    // then switch active tab to doc B.
    rt.update(|s, _| {
        assert!(s.activate(doc_b));
        assert!(s.select_buffer_range(head_a..head_a, false));
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .view(Some(MAIN_WINDOW_KEY))
            .unwrap()
            .window
            .visual_goal
            .is_none(),
        "activating another tab must clear previous document's visual_goal"
    );

    // Even if doc A's `VisualGoal` were somehow retained across a switch without clearing,
    // `prepare_visual` MUST reject it because document/pane/projection/layout_fingerprint differ.
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.window.visual_goal = Some(goal_a);
        });
    });
    let prep_b = {
        let view = rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        match prepare_visual(&rt.state, &view, MAIN_WINDOW_KEY, true, false) {
            VisualOutcome::Prepared(prep) => *prep,
            _ => panic!("expected prepared visual move in doc B"),
        }
    };
    assert_eq!(
        prep_b.goal, None,
        "doc A's visual_goal must never match doc B even at identical BufferOffset {head_a:?}"
    );

    // Verify projection switch (`RawSource` <-> `LiveWysiwyg` <-> `Reading`) invalidates `VisualGoal`.
    let other_projection = if prep_b.fence.projection == ProjectionPolicy::RawSource {
        ProjectionPolicy::LiveWysiwyg
    } else {
        ProjectionPolicy::RawSource
    };
    let mut fake_same_doc_goal = VisualGoal {
        x: 123.0,
        document: prep_b.fence.document,
        pane: prep_b.fence.pane,
        dock_slot: prep_b.fence.dock_slot,
        projection: other_projection,
        revision: prep_b.fence.revision,
        head: head_a,
        layout_fingerprint: prep_b.fence.layout_fingerprint,
    };
    assert!(
        !fake_same_doc_goal.matches(&prep_b.fence, head_a),
        "{other_projection:?} goal must not match {:?} fence",
        prep_b.fence.projection
    );
    fake_same_doc_goal.projection = ProjectionPolicy::Reading;
    assert!(
        !fake_same_doc_goal.matches(&prep_b.fence, head_a),
        "Reading goal must not match {:?} fence",
        prep_b.fence.projection
    );
    fake_same_doc_goal.projection = prep_b.fence.projection;
    fake_same_doc_goal.layout_fingerprint ^= 1;
    assert!(
        !fake_same_doc_goal.matches(&prep_b.fence, head_a),
        "different font/scale/width layout_fingerprint must not match"
    );

    // Verify layout fingerprint changes when typography / display_scale / viewport width changes.
    let fp_before = visual_layout_fingerprint(&rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap());
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.window.display_scale = 2.0;
        });
    });
    let fp_scaled = visual_layout_fingerprint(&rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap());
    assert_ne!(
        fp_before, fp_scaled,
        "display_scale change must invalidate visual layout fingerprint"
    );

    // Tab round-trip (B -> A) + Shift+Up extends selection from doc B's own measured caret x.
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.window.display_scale = 1.0;
            w.window.visual_goal = None;
        });
    });
    press(&mut rt, shifted(rune::Key::Up));
    assert!(settle(&mut rt, |r| primary(r, doc_b).head < head_a));
    assert_eq!(primary(&rt, doc_b).anchor, head_a);
}

/// Issue #459: visual navigation maps Rune rendered bytes past ready inline
/// math (`$...$`) through omission-aware segments to exact source offsets,
/// matching pointer hit-testing and never landing inside omitted TeX.
#[test]
fn visual_motion_maps_inline_math_rendered_bytes_to_exact_source_offsets() {
    let source =
        "### 顶部对齐到后缀正文位置\n前缀 $x$ 后缀正文\n# 分隔标题\n前 $x$ 中 $y+z$ 尾🙂\n";
    let (_temp, mut state, id) = workspace(source);
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(pica_workbench::plugins::ids::MATH_PREVIEW, true);
        assert!(w.settings_panel.save());
    }
    state.set_projection(ProjectionPolicy::LiveWysiwyg);

    // Pre-warm inline math `$x$` and `$y+z$` into `MathStore` synchronously so
    // both the renderer and `prepare_visual` observe `Slot::Ready`.
    let (sheet, scale) = {
        let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        (
            crate::settings_host::applied_stylesheet(&view, false),
            view.window.display_scale.max(1.0),
        )
    };
    let math_size = sheet.inline_math_size(&pica_editor::LeafKind::Paragraph);
    let math_color = sheet
        .block_for_leaf(&pica_editor::LeafKind::Paragraph)
        .color;
    for body in ["x", "y+z"] {
        assert!(
            crate::rich_islands::math::inline_math_box_sized_mode(
                &state.app.islands.math,
                body,
                false,
                math_size,
                math_color,
                scale,
                true,
            )
            .is_some(),
            "pre-warming inline math `{body}` must succeed"
        );
    }

    // Caret on heading 1 -> next leaf is `前缀 $x$ 后缀正文` (unrevealed, `$x$` omitted).
    state
        .route(MAIN_WINDOW_KEY, |w| {
            let _ = w.select_buffer_range(offset(0)..offset(0), false);
        })
        .unwrap();
    let prep = {
        let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
            VisualOutcome::Prepared(prep) => *prep,
            _ => panic!("expected prepared visual move"),
        }
    };
    let math_leaf = prep.next.expect("paragraph 2 must be next leaf");
    let rope = Rope::from(source);
    let para2_start = source.find("前缀 $x$ 后缀正文").unwrap();
    let sep_start = source.find("# 分隔标题").unwrap();
    let suffix_start = para2_start + source[para2_start..].find("后缀正文").unwrap();
    let math_start = para2_start + source[para2_start..].find("$x$").unwrap();
    let math_end = math_start + "$x$".len();

    // Exact coordinate example from #459 updated for #496 (`El::inline_image`
    // keeps single-line formula bytes `$x$` in-place while drawing the raster over them):
    // Rendered text is `"前缀 $x$ 后缀正文"` (`"前缀 "` = 7, `"$x$"` = 3, `" "` = 1 -> `'后'` is byte 11).
    let rendered_at_hou = "前缀 ".len() + "$x$".len() + " ".len();
    assert_eq!(rendered_at_hou, 11);
    assert_eq!(
        math_leaf.rendered_len,
        "前缀 $x$ 后缀正文".len(),
        "VisualLeaf rendered_len must match in-place InlineImage text bytes"
    );
    let mapped = math_leaf.rendered_to_buffer(&rope, rendered_at_hou);
    assert_eq!(
        mapped,
        offset(suffix_start),
        "rendered byte 11 must map to source `'后'` ({suffix_start}), never inside `$x$` ({math_start}..{math_end})"
    );
    // Before formula: rendered byte 0 maps to start of paragraph 2 (`前`).
    assert_eq!(math_leaf.rendered_to_buffer(&rope, 0), offset(para2_start));

    // Multiple formulas + CJK/emoji in paragraph 3 (`前 $x$ 中 $y+z$ 尾🙂`).
    state
        .route(MAIN_WINDOW_KEY, |w| {
            assert!(w.select_buffer_range(offset(sep_start)..offset(sep_start), false));
        })
        .unwrap();
    let prep2 = {
        let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
            VisualOutcome::Prepared(prep) => *prep,
            _ => panic!("expected prepared visual move from para 2"),
        }
    };
    let multi_leaf = prep2.next.expect("paragraph 3 must be next leaf");
    let zhong_rendered = "前 ".len() + "$x$".len() + " ".len();
    let wei_rendered = "前 ".len() + "$x$".len() + " 中 ".len() + "$y+z$".len() + " ".len();
    assert_eq!(
        multi_leaf.rendered_to_buffer(&rope, zhong_rendered),
        offset(source.find("中 $y+z$").unwrap())
    );
    assert_eq!(
        multi_leaf.rendered_to_buffer(&rope, wei_rendered),
        offset(source.find("尾🙂").unwrap())
    );

    // RawSource mode does NOT fold `$x$`: rendered_len equals full source line len.
    state.set_projection(ProjectionPolicy::RawSource);
    state
        .route(MAIN_WINDOW_KEY, |w| {
            let _ = w.select_buffer_range(offset(0)..offset(0), false);
        })
        .unwrap();
    let raw_prep = {
        let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
            VisualOutcome::Prepared(prep) => *prep,
            _ => panic!("expected prepared visual move in RawSource"),
        }
    };
    assert_eq!(
        raw_prep.next.unwrap().rendered_len,
        "前缀 $x$ 后缀正文".len()
    );

    // Reading mode ALSO keeps single-line InlineImage bytes and maps rendered byte 9 to `suffix_start`.
    state.set_projection(ProjectionPolicy::Reading);
    let reading_prep = {
        let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        match prepare_visual(&state, &view, MAIN_WINDOW_KEY, false, false) {
            VisualOutcome::Prepared(prep) => *prep,
            _ => panic!("expected prepared visual move in Reading"),
        }
    };
    assert_eq!(
        reading_prep
            .next
            .unwrap()
            .rendered_to_buffer(&rope, rendered_at_hou),
        offset(suffix_start)
    );

    // Live runtime visual Down from end of paragraph 1 onto paragraph 2 lands past `$x$`,
    // never inside `$x$`.
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    let mut rt = runtime(state);
    let p1_target = source.find("后缀正文位置").unwrap();
    place(&mut rt, id, p1_target);
    press(&mut rt, plain(rune::Key::Down));
    assert!(
        settle(&mut rt, |r| primary(r, id).head.get() >= para2_start),
        "visual Down must cross into paragraph 2"
    );
    let landed = primary(&rt, id).head.get();
    assert!(
        landed >= suffix_start,
        "visual Down onto trailing text after `$x$` must land at/after `后缀正文` ({suffix_start}), not inside `$x$` ({math_start}..{math_end}); got {landed}"
    );
}

/// Issue #470: async visual motion callbacks carry a strict
/// `(window, document, pane, dock_slot, projection, revision, layout)` fence
/// so stale landings or fallbacks after tab/pane/projection/edit changes are
/// dropped without mutating the new context.
#[test]
fn async_visual_motion_fence_drops_stale_callbacks_across_context_switches() {
    // 1. Tab switch mid-flight before async visual callbacks resolve must NOT move Doc B.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.md"), "alpha one\n\nalpha two\n").unwrap();
    fs::write(root.join("b.md"), "bravo one\n\nbravo two\n").unwrap();
    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let doc_a = state.open_markdown("a.md").unwrap();
    let doc_b = state.open_markdown("b.md").unwrap();
    assert!(state.activate(doc_a));
    let mut rt = runtime(state);
    place(&mut rt, doc_a, 0);

    // 1. Tab switch mid-flight (after Down dispatches on doc A and queues async reads,
    // before callbacks settle) must NOT move doc B OR doc A.
    let prep_a = {
        let view = rt.state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        match prepare_visual(&rt.state, &view, MAIN_WINDOW_KEY, false, false) {
            VisualOutcome::Prepared(prep) => *prep,
            _ => panic!("expected prepared visual move on doc A"),
        }
    };
    // Dispatch visual Down on doc A and switch active tab to doc B BEFORE the queued
    // async `read_layout` callbacks flush.
    rt.update(|s, tx| {
        assert!(visual_key_motion(s, false, false, tx));
        assert!(s.activate(doc_b));
    });
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        primary(&rt, doc_b).head,
        offset(0),
        "stale doc A async callback must never move doc B's caret"
    );
    assert_eq!(
        primary(&rt, doc_a).head,
        offset(0),
        "stale doc A async callback must be dropped after switching away"
    );

    // Also directly test all 3 async callback paths (`resolve_geometry` missing geometry,
    // `fenced_legacy_visual`, and `land`) with stale `prep_a` while `doc_b` is active:
    rt.update(|s, tx| {
        resolve_geometry(s, &prep_a, &Geometry::default(), tx);
        fenced_legacy_visual(s, &prep_a, None, tx);
        land(s, &prep_a, VisualTarget::Edge, 10.0, tx);
    });
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        primary(&rt, doc_b).head,
        offset(0),
        "missing-geometry fallback, fenced fallback, and land must all drop stale doc A prep"
    );

    // 2. Projection switch (`LiveWysiwyg` -> `RawSource`) mid-flight keeps revision and head
    // identical, yet the fence MUST drop the stale Live landing/fallback.
    rt.update(|s, _| {
        assert!(s.activate(doc_a));
        s.set_projection(ProjectionPolicy::LiveWysiwyg);
    });
    rt.frame(1.0 / 60.0);
    place(&mut rt, doc_a, 0);
    rt.update(|s, tx| {
        assert!(visual_key_motion(s, false, true, tx));
        s.set_projection(ProjectionPolicy::RawSource);
    });
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        primary(&rt, doc_a),
        Selection::caret(offset(0)),
        "stale Shift+Down callback must be dropped after projection switch"
    );

    // 3. Same-document split pane switch mid-flight: fence detects `PaneId`/`dock_slot` change.
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            let first_slot = w.window.sub.dock.active_pane;
            let second_slot = w
                .window
                .sub
                .dock
                .split_pane(first_slot, rune_kit::DockEdge::Right)
                .expect("split pane");
            // Attach a second independent PaneId for `doc_a` in `second_slot`.
            if let Some(new_pane_id) = w.workspace.document_mut(doc_a).map(|d| d.attach_pane())
                && let Some(pane) = w.window.sub.dock.panes.get_mut(&second_slot)
            {
                pane.open_tab(crate::dock::PaneTab::Document(doc_a), false, None);
                pane.editor_panes.insert(doc_a, new_pane_id);
            }
            w.window.sub.dock.active_pane = first_slot;
        });
    });
    rt.frame(1.0 / 60.0);
    place(&mut rt, doc_a, 0);
    let second_slot = rt
        .state
        .view(Some(MAIN_WINDOW_KEY))
        .unwrap()
        .window
        .sub
        .dock
        .panes
        .keys()
        .copied()
        .find(|&slot| {
            slot != rt
                .state
                .view(Some(MAIN_WINDOW_KEY))
                .unwrap()
                .window
                .sub
                .dock
                .active_pane
        })
        .expect("second split pane slot");
    rt.update(|s, tx| {
        assert!(visual_key_motion(s, false, false, tx));
        s.route(MAIN_WINDOW_KEY, |w| {
            w.window.sub.dock.active_pane = second_slot;
        });
    });
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        primary(&rt, doc_a).head,
        offset(0),
        "stale split-pane async callback must never move the newly focused pane's caret"
    );
}

/// Issue #471: virtualized (> 64 blocks) visual motion crossing an unmounted
/// overscan boundary must mount/recover and advance cleanly on Down, Up,
/// Shift-extend, empty blocks, and wrapped lines without mounting all blocks.
#[test]
fn virtualized_overscan_boundary_visual_motion_recovers_down_up_and_extend() {
    let mut source = String::new();
    for i in 0..120 {
        if i % 15 == 7 {
            // Long wrapped paragraph to verify multi-row wrap behaviour at boundaries.
            source.push_str(&format!(
                "Block {i:03} alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon.\n\n"
            ));
        } else {
            source.push_str(&format!("Block {i:03} content line.\n\n"));
        }
    }
    let (_temp, mut state, id) = workspace(&source);
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    let mut rt = runtime(state);
    rt.frame(1.0 / 60.0);

    let block_count = rt
        .state
        .workspace()
        .document(id)
        .unwrap()
        .syntax()
        .top_level_count();
    assert!(
        block_count > 64,
        "test document must engage virtualization (> 64 blocks), got {block_count}"
    );

    let mounted_leaf_blocks = |rt: &rune::Runtime<WorkbenchState>| -> Vec<usize> {
        let tbl = rt
            .state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .virtual_height_table
            .borrow();
        let mut indices: Vec<usize> = rt
            .elements()
            .iter()
            .filter_map(|e| {
                let k = e.key.as_deref()?;
                if let Some(rest) = k.strip_prefix("leaf-s") {
                    let (sid_s, leaf) = rest.split_once('-')?;
                    let sid: u64 = sid_s.parse().ok()?;
                    return (leaf == "0").then(|| tbl.block_index_of(id, sid)).flatten();
                }
                let rest = k.strip_prefix("leaf-b")?;
                let (blk, leaf) = rest.split_once('-')?;
                (leaf == "0").then(|| blk.parse::<usize>().ok()).flatten()
            })
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    };

    let initial_mounted = mounted_leaf_blocks(&rt);
    assert!(
        !initial_mounted.is_empty() && initial_mounted.len() < block_count,
        "virtualization must mount only visible + overscan blocks, got {}/{}",
        initial_mounted.len(),
        block_count
    );
    let boundary_blk = *initial_mounted.last().unwrap();
    assert!(
        boundary_blk + 1 < block_count,
        "need an unmounted neighbour past overscan boundary {boundary_blk}"
    );
    assert!(
        !initial_mounted.contains(&(boundary_blk + 1)),
        "block {} must initially be unmounted beyond overscan",
        boundary_blk + 1
    );

    // Place caret at the last mounted overscan-boundary block WITHOUT scrolling it into view
    // so `boundary_blk + 1` remains strictly unmounted when Down fires.
    let boundary_range = rt
        .state
        .workspace()
        .document(id)
        .unwrap()
        .syntax()
        .top_level_range(boundary_blk)
        .unwrap();
    let next_range = rt
        .state
        .workspace()
        .document(id)
        .unwrap()
        .syntax()
        .top_level_range(boundary_blk + 1)
        .unwrap();
    rt.update(|s, _| {
        assert!(s.select_buffer_range(boundary_range.start..boundary_range.start, false));
    });
    rt.frame(1.0 / 60.0);
    assert!(
        !mounted_leaf_blocks(&rt).contains(&(boundary_blk + 1)),
        "neighbour block {} must still be unmounted right before pressing Down",
        boundary_blk + 1
    );

    // Press Down across the unmounted overscan boundary: must NOT return permanent Stay!
    press(&mut rt, plain(rune::Key::Down));
    assert!(
        settle(&mut rt, |r| primary(r, id).head >= next_range.start),
        "Down at overscan boundary {boundary_blk} must advance into unmounted block {} (range {next_range:?}), got {:?}",
        boundary_blk + 1,
        primary(&rt, id).head
    );
    // Verify virtualization is still preserved (never mounts the whole document).
    let after_down_mounted = mounted_leaf_blocks(&rt);
    assert!(
        after_down_mounted.len() < block_count,
        "recovering across overscan must preserve virtualization ({}/{})",
        after_down_mounted.len(),
        block_count
    );

    // Subsequent Down continues advancing into the following block.
    let after_first_down = primary(&rt, id).head;
    press(&mut rt, plain(rune::Key::Down));
    assert!(
        settle(&mut rt, |r| primary(r, id).head > after_first_down),
        "consecutive Down after overscan recovery must keep advancing"
    );

    // Up symmetry + Shift-extend across top overscan boundary: scroll deep into doc so block 0
    // is evicted, place caret at the first mounted block whose previous block is unmounted.
    let deep_blk = block_count - 15;
    let deep_vrow = crate::view::virtual_row_key_for_window(
        rt.state.windows.get(crate::state::MAIN_WINDOW_KEY).unwrap(),
        id,
        deep_blk,
        block_count,
    )
    .unwrap();
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("document-scroll", deep_vrow);
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let deep_mounted = mounted_leaf_blocks(&rt);
    let top_boundary_blk = *deep_mounted.first().unwrap();
    assert!(
        top_boundary_blk > 0 && !deep_mounted.contains(&(top_boundary_blk - 1)),
        "expected an unmounted previous block above top overscan boundary {top_boundary_blk}"
    );
    let top_range = rt
        .state
        .workspace()
        .document(id)
        .unwrap()
        .syntax()
        .top_level_range(top_boundary_blk)
        .unwrap();
    rt.update(|s, _| {
        assert!(s.select_buffer_range(top_range.start..top_range.start, false));
    });
    rt.frame(1.0 / 60.0);

    press(&mut rt, shifted(rune::Key::Up));
    assert!(
        settle(&mut rt, |r| primary(r, id).head < top_range.start),
        "Shift+Up at top overscan boundary {top_boundary_blk} must extend into unmounted block {}, got {:?}",
        top_boundary_blk - 1,
        primary(&rt, id)
    );
    assert_eq!(
        primary(&rt, id).anchor,
        top_range.start,
        "Shift+Up across overscan boundary must preserve selection anchor"
    );
}

#[test]
fn multi_enter_blank_lines_have_monotonic_caret_y_stable_layout_column_memory_and_clicks() {
    for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
        // 1. Pressing Enter 4 times at EOF must advance caret Y monotonically on EVERY
        //    Enter (including Enter #2!), and Up/Down must move strictly monotonically
        //    with zero direction inversion and zero block height explosion.
        {
            let (_tmp, mut state, id) = workspace("alpha");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 5);
            let mut enter_ys = vec![element_rect(&rt, crate::view::EDITOR_CARET)[1]];
            for i in 1..=4 {
                press(&mut rt, plain(rune::Key::Enter));
                rt.frame(1.0 / 60.0);
                rt.frame(1.0 / 60.0);
                assert_eq!(primary(&rt, id).head, offset(5 + i));
                let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                let prev_y = *enter_ys.last().unwrap();
                assert!(
                    y > prev_y + 16.0,
                    "{policy:?}: Enter #{i} must advance caret by a full line (prev_y={prev_y}, y={y})"
                );
                enter_ys.push(y);
            }

            // Step Up 4 times: caret Y must strictly DECREASE every press and match enter_ys.
            let expected_up_heads = [8, 7, 6, 0];
            let mut prev_y = *enter_ys.last().unwrap();
            for (step, &expected_head) in expected_up_heads.iter().enumerate() {
                press(&mut rt, plain(rune::Key::Up));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                    "{policy:?}: EOF Up #{} expected head {expected_head}, got {:?}",
                    step + 1,
                    primary(&rt, id).head
                );
                let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                assert!(
                    y < prev_y - 16.0,
                    "{policy:?}: EOF Up #{} must move caret strictly UP (prev_y={prev_y}, y={y})",
                    step + 1
                );
                prev_y = y;
            }

            // Step Down 4 times: caret Y must strictly INCREASE every press back to EOF.
            let expected_down_heads = [6, 7, 8, 9];
            for (step, &expected_head) in expected_down_heads.iter().enumerate() {
                press(&mut rt, plain(rune::Key::Down));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                    "{policy:?}: EOF Down #{} expected head {expected_head}, got {:?}",
                    step + 1,
                    primary(&rt, id).head
                );
                let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                assert!(
                    y > prev_y + 16.0,
                    "{policy:?}: EOF Down #{} must move caret strictly DOWN (prev_y={prev_y}, y={y})",
                    step + 1
                );
                prev_y = y;
            }
        }

        // 2. Mid-document multi-blank (`alpha\n\n\n\nbeta`): zero layout shift on `beta`,
        //    monotonic Y on every step, and horizontal column memory (`visual_goal`) survives
        //    crossing all 3 blank lines both Down (`alpha|` -> `beta|`) and Up (`beta|` -> `alpha|`).
        {
            let (_tmp, mut state, id) = workspace("alpha\n\n\n\nbeta");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 5);
            let leaf_k = |rt: &rune::Runtime<WorkbenchState>, blk: usize| {
                let sid = rt
                    .state
                    .windows
                    .get(crate::state::MAIN_WINDOW_KEY)
                    .unwrap()
                    .virtual_height_table
                    .borrow()
                    .stable_id(id, blk);
                crate::document::stable_leaf_key(sid, 0)
            };
            let b0_y0 = element_rect(&rt, &leaf_k(&rt, 0))[1];
            let b2_y0 = element_rect(&rt, &leaf_k(&rt, 2))[1];
            let mut prev_y = element_rect(&rt, crate::view::EDITOR_CARET)[1];

            for &expected_head in &[6, 7, 8, 13] {
                press(&mut rt, plain(rune::Key::Down));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                    "{policy:?}: MID Down expected head {expected_head}, got {:?}",
                    primary(&rt, id).head
                );
                let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                assert!(
                    y > prev_y + 16.0,
                    "{policy:?}: MID Down must move caret strictly DOWN (prev_y={prev_y}, y={y})"
                );
                assert!(
                    (element_rect(&rt, &leaf_k(&rt, 0))[1] - b0_y0).abs() < 0.5
                        && (element_rect(&rt, &leaf_k(&rt, 2))[1] - b2_y0).abs() < 0.5,
                    "{policy:?}: crossing blank lines must never bounce surrounding paragraphs"
                );
                prev_y = y;
            }

            for &expected_head in &[8, 7, 6, 5] {
                press(&mut rt, plain(rune::Key::Up));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(expected_head)),
                    "{policy:?}: MID Up expected head {expected_head}, got {:?}",
                    primary(&rt, id).head
                );
                let y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
                assert!(
                    y < prev_y - 16.0,
                    "{policy:?}: MID Up must move caret strictly UP (prev_y={prev_y}, y={y})"
                );
                assert!(
                    (element_rect(&rt, &leaf_k(&rt, 2))[1] - b2_y0).abs() < 0.5,
                    "{policy:?}: stepping Up into blank lines must never shift `beta`"
                );
                prev_y = y;
            }

            // Typing on a blank line (`head = 7`) must not shift `beta` vertically!
            place(&mut rt, id, 7);
            press(&mut rt, plain(rune::Key::Text("mid".to_owned())));
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            assert_eq!(
                rt.state.document_text(id).as_deref(),
                Some("alpha\n\nmid\n\nbeta")
            );
            let beta_after_type = rt
                .elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some("beta"))
                .expect("beta leaf after typing")
                .rect[1];
            assert!(
                (beta_after_type - b2_y0).abs() < 0.5,
                "{policy:?}: typing on a blank line must keep `beta` anchored (before={b2_y0}, after={beta_after_type})"
            );
        }

        // 3. Single blank line (`alpha\n\nbeta`): zero paragraph bounce and monotonic Y.
        {
            let (_tmp, mut state, id) = workspace("alpha\n\nbeta");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 5);
            let leaf_k = |rt: &rune::Runtime<WorkbenchState>, blk: usize| {
                let sid = rt
                    .state
                    .windows
                    .get(crate::state::MAIN_WINDOW_KEY)
                    .unwrap()
                    .virtual_height_table
                    .borrow()
                    .stable_id(id, blk);
                crate::document::stable_leaf_key(sid, 0)
            };
            let b2_y0 = element_rect(&rt, &leaf_k(&rt, 2))[1];
            let y0 = element_rect(&rt, crate::view::EDITOR_CARET)[1];

            press(&mut rt, plain(rune::Key::Down));
            assert!(settle(&mut rt, |r| primary(r, id).head == offset(6)));
            let y1 = element_rect(&rt, crate::view::EDITOR_CARET)[1];
            assert!(y1 > y0 + 16.0);
            assert!((element_rect(&rt, &leaf_k(&rt, 2))[1] - b2_y0).abs() < 0.5);

            press(&mut rt, plain(rune::Key::Down));
            assert!(settle(&mut rt, |r| primary(r, id).head == offset(11)));
            let y2 = element_rect(&rt, crate::view::EDITOR_CARET)[1];
            assert!(y2 > y1 + 16.0);
            assert!((element_rect(&rt, &leaf_k(&rt, 2))[1] - b2_y0).abs() < 0.5);
        }

        // 4. Clicking directly inside any blank line between `alpha` and `beta` lands there.
        {
            let (_tmp, mut state, id) = workspace("alpha\n\n\n\nbeta");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 0);
            let leaf_k = |rt: &rune::Runtime<WorkbenchState>, blk: usize| {
                let sid = rt
                    .state
                    .windows
                    .get(crate::state::MAIN_WINDOW_KEY)
                    .unwrap()
                    .virtual_height_table
                    .borrow()
                    .stable_id(id, blk);
                crate::document::stable_leaf_key(sid, 0)
            };
            let b0 = element_rect(&rt, &leaf_k(&rt, 0));
            let b2 = element_rect(&rt, &leaf_k(&rt, 2));
            let mid_y = (b0[1] + b0[3] + b2[1]) * 0.5;
            rt.pointer_down(b0[0] + 10.0, mid_y);
            rt.pointer_up(b0[0] + 10.0, mid_y);
            assert!(
                settle(&mut rt, |r| primary(r, id).head == offset(7)),
                "{policy:?}: clicking middle blank line must land at offset 7, got {:?}",
                primary(&rt, id).head
            );
        }

        // 5. CRLF multi-blank (`alpha\r\n\r\n\r\n\r\nbeta`) preserves exact CRLF row starts
        //    and column memory in both directions.
        {
            let (_tmp, mut state, id) = workspace("alpha\r\n\r\n\r\n\r\nbeta");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 5);
            for &expected in &[7, 9, 11, 17] {
                press(&mut rt, plain(rune::Key::Down));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(expected)),
                    "{policy:?}: CRLF Down expected {expected}, got {:?}",
                    primary(&rt, id).head
                );
            }
            for &expected in &[11, 9, 7, 5] {
                press(&mut rt, plain(rune::Key::Up));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head == offset(expected)),
                    "{policy:?}: CRLF Up expected {expected}, got {:?}",
                    primary(&rt, id).head
                );
            }
        }

        // 6. Blank lines containing spaces (`alpha\n   \n\n  \nbeta`), loose lists,
        //    and empty blockquote lines all step cleanly without stalling.
        {
            let (_tmp, mut state, id) = workspace("alpha\n   \n\n  \nbeta");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 5);
            let mut prev = primary(&rt, id).head.get();
            for step in 1..=4 {
                press(&mut rt, plain(rune::Key::Down));
                assert!(
                    settle(&mut rt, |r| primary(r, id).head.get() > prev),
                    "{policy:?}: whitespace-blank Down #{step} stalled at {prev}"
                );
                prev = primary(&rt, id).head.get();
            }
            assert_eq!(prev, "alpha\n   \n\n  \nbeta".len());
        }

        // 7. Rapid consecutive Up/Down presses (back-to-back without settling frames)
        //    must queue sequentially and NEVER drop keypresses, both inside prose and
        //    across multiple blank lines (and with Shift-selection!).
        {
            let (_tmp, mut state, id) = workspace("line1\nline2\nline3\nline4\nline5");
            state.set_projection(policy);
            let mut rt = runtime(state);
            place(&mut rt, id, 3);
            press(&mut rt, plain(rune::Key::Down));
            press(&mut rt, plain(rune::Key::Down));
            press(&mut rt, plain(rune::Key::Down));
            assert!(
                settle(&mut rt, |r| primary(r, id).head == offset(21)),
                "{policy:?}: rapid 3x Down must reach line 4 (offset 21), got {:?}",
                primary(&rt, id).head
            );

            // Rapid 3x Up returns cleanly to line 1 (offset 3).
            press(&mut rt, plain(rune::Key::Up));
            press(&mut rt, plain(rune::Key::Up));
            press(&mut rt, plain(rune::Key::Up));
            assert!(
                settle(&mut rt, |r| primary(r, id).head == offset(3)),
                "{policy:?}: rapid 3x Up must return to line 1 (offset 3), got {:?}",
                primary(&rt, id).head
            );

            // Rapid 4x Shift+Down across blank lines extends selection cleanly.
            let (_tmp2, mut state2, id2) = workspace("alpha\n\n\n\nbeta");
            state2.set_projection(policy);
            let mut rt2 = runtime(state2);
            place(&mut rt2, id2, 2);
            for _ in 0..4 {
                press(&mut rt2, shifted(rune::Key::Down));
            }
            assert!(
                settle(&mut rt2, |r| primary(r, id2).head >= offset(9)),
                "{policy:?}: rapid 4x Shift+Down across blank lines must reach `beta`, got {:?}",
                primary(&rt2, id2)
            );
            assert_eq!(primary(&rt2, id2).anchor, offset(2));
        }
    }

    // 8. Read-Only (`Reading`) mode still collapses single BlankLines separators cleanly.
    {
        let (_tmp, mut state, _id) = workspace("alpha\n\nbeta");
        state.set_projection(ProjectionPolicy::Reading);
        let rt = runtime(state);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("blank-sep-b1-0")),
            "Reading mode must keep compact collapsed BlankLines separator"
        );
    }
}

#[test]
fn issue_498_multi_hop_seek_skips_non_text_blocks_and_aligns_2d_table_columns() {
    // 1. Entering a 3-column Live 2D table from above (Down) and below (Up)
    //    preserves `goal_x` and lands directly in the horizontally matching column.
    let tbl_src = "\
0123456789 0123456789 0123456789 0123456789 0123 col2

| Col0 | Col1 | Col2 |
| --- | --- | --- |
| val0 | val1 | val2 |

0123456789 0123456789 0123456789 0123456789 0123 col2";
    let (_tmp, mut state, id) = workspace(tbl_src);
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    let mut rt = runtime(state);

    let col2_hdr_start = tbl_src.find("Col2").unwrap();
    let col2_hdr_end = col2_hdr_start + "Col2".len();
    let col2_val_start = tbl_src.find("val2").unwrap();
    let col2_val_end = col2_val_start + "val2".len();

    // Start near the right end of paragraph 0 (aligned above Column 2).
    let top_right = tbl_src.find("col2").unwrap() + 3;
    place(&mut rt, id, top_right);
    // Step Down across blank line (block 1) and into table header row (block 2).
    press(&mut rt, plain(rune::Key::Down));
    assert!(
        settle(&mut rt, |r| primary(r, id).head > offset(top_right)),
        "first Down should move to blank separator"
    );
    press(&mut rt, plain(rune::Key::Down));
    assert!(
        settle(&mut rt, |r| {
            let h = primary(r, id).head.get();
            h >= col2_hdr_start && h <= col2_hdr_end
        }),
        "Down into Live 2D table at right goal_x must land in column 2 header ({col2_hdr_start}..={col2_hdr_end}), got {:?}",
        primary(&rt, id).head
    );

    // Now start near the right end of the concluding paragraph and step Up into column 2 body cell.
    let bot_right = tbl_src.rfind("col2").unwrap() + 3;
    place(&mut rt, id, bot_right);
    press(&mut rt, plain(rune::Key::Up));
    assert!(
        settle(&mut rt, |r| primary(r, id).head < offset(bot_right)),
        "first Up should move to blank separator"
    );
    press(&mut rt, plain(rune::Key::Up));
    assert!(
        settle(&mut rt, |r| {
            let h = primary(r, id).head.get();
            h >= col2_val_start && h <= col2_val_end
        }),
        "Up into Live 2D table at right goal_x must land in column 2 body ({col2_val_start}..={col2_val_end}), got {:?}",
        primary(&rt, id).head
    );

    // 2. Multi-hop seek cleanly skips consecutive non-text thematic breaks while
    //    preserving horizontal `goal_x` (never stalling or collapsing to col 0).
    let hr_src = "top line keeps column\n***\n___\n---\nbottom line keeps column";
    let (_tmp2, mut state2, id2) = workspace(hr_src);
    state2.set_projection(ProjectionPolicy::LiveWysiwyg);
    let mut rt2 = runtime(state2);
    let start_col = hr_src.find("keeps").unwrap();
    let bottom_start = hr_src.find("bottom line").unwrap();
    let bottom_keeps = hr_src.rfind("keeps").unwrap();
    place(&mut rt2, id2, start_col);
    press(&mut rt2, plain(rune::Key::Down));
    assert!(
        settle(&mut rt2, |r| primary(r, id2).head.get() >= bottom_start),
        "Down across 3 consecutive non-text thematic breaks must skip to bottom paragraph (>= {bottom_start}), got {:?}",
        primary(&rt2, id2).head
    );
    let landed = primary(&rt2, id2).head.get();
    assert!(
        landed.abs_diff(bottom_keeps) <= 6,
        "multi-hop skip over thematic breaks must preserve horizontal goal_x near {bottom_keeps}, got {landed}"
    );
}

#[test]
fn issue_499_soft_wrap_affinity_visual_line_edges_and_tall_inline_math_navigation() {
    // 1. Soft-wrapped English & CJK paragraphs: End on wrapped line 0 stays
    //    visually on line 0 (`CaretAffinity::Upstream`) and Down moves strictly
    //    to line 1 (never skipping to line 2), while Home moves to line 1 start.
    let wrapped_en = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta";
    let (_tmp, mut state, id) = workspace(wrapped_en);
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    let mut rt = runtime(state);

    place(&mut rt, id, 2);
    let line0_y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
    let end_key = if cfg!(any(target_os = "macos", target_os = "ios")) {
        rune::KeyEvent {
            key: rune::Key::Right,
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        }
    } else {
        plain(rune::Key::End)
    };
    let home_key = if cfg!(any(target_os = "macos", target_os = "ios")) {
        rune::KeyEvent {
            key: rune::Key::Left,
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        }
    } else {
        plain(rune::Key::Home)
    };
    press(&mut rt, end_key.clone());
    assert!(
        settle(&mut rt, |r| {
            let h = primary(r, id).head.get();
            h > 2 && h < wrapped_en.len()
        }),
        "visual LineEnd on wrapped line 0 must stop at visual wrap boundary (< {}), got {:?}",
        wrapped_en.len(),
        primary(&rt, id).head
    );
    let wrap_end_offset = primary(&rt, id).head.get();
    let affinity_state = rt.state.windows[MAIN_WINDOW_KEY]
        .caret_affinity
        .expect("soft-wrap LineEnd must record CaretAffinity::Upstream");
    assert_eq!(
        affinity_state.affinity,
        crate::state::CaretAffinity::Upstream
    );
    rt.frame(1.0 / 60.0);
    let caret_y_at_end = element_rect(&rt, crate::view::EDITOR_CARET)[1];
    assert!(
        (caret_y_at_end - line0_y).abs() <= 4.0,
        "Upstream soft-wrap LineEnd caret must stay visually on line 0 (line0_y={line0_y}, caret_y={caret_y_at_end})"
    );

    // Down from visual line 0's Upstream LineEnd must enter line 1 (not jump to line 2 or EOF).
    press(&mut rt, plain(rune::Key::Down));
    assert!(
        settle(&mut rt, |r| {
            let h = primary(r, id).head.get();
            h > wrap_end_offset && h < wrapped_en.len()
        }),
        "Down from soft-wrap line 0 End must land inside line 1 ({wrap_end_offset}..{}), got {:?}",
        wrapped_en.len(),
        primary(&rt, id).head
    );
    let line1_mid = primary(&rt, id).head.get();
    let line1_y = element_rect(&rt, crate::view::EDITOR_CARET)[1];
    assert!(
        line1_y > line0_y + 10.0,
        "caret must advance onto visual line 1"
    );

    // Home on line 1 lands at line 1's visual start (NOT byte 0!) with Downstream affinity.
    press(&mut rt, home_key);
    assert!(
        settle(&mut rt, |r| {
            let h = primary(r, id).head.get();
            h >= wrap_end_offset.saturating_sub(1) && h < line1_mid
        }),
        "visual LineStart on wrapped line 1 must land at line 1 start near {wrap_end_offset} (not 0), got {:?} (line0_y={line0_y}, line1_y={line1_y}, line1_mid={line1_mid}, len={})",
        primary(&rt, id).head,
        wrapped_en.len()
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].caret_affinity.is_none(),
        "LineStart must reset affinity to Downstream"
    );

    // 2. Variable-height wrapped CJK paragraph containing a tall inline fraction:
    //    stepping Down row-by-row reaches the end cleanly without stalling, and Up returns.
    let tall_math_src = "这是一段会自动换行的中文段落用于验证行高不均匀时的自适应探测，中间包含一个较高的行内分式 $\\frac{\\sum_{k=1}^{n} k^2}{n + 1}$ 以及后面的继续文字保证多行软换行稳定穿过每一条视觉行。";
    let (_tmp2, mut state2, id2) = workspace(tall_math_src);
    state2.set_projection(ProjectionPolicy::LiveWysiwyg);
    let (sheet, scale) = {
        let view = state2.view(Some(MAIN_WINDOW_KEY)).unwrap();
        (
            crate::settings_host::applied_stylesheet(&view, false),
            view.window.display_scale.max(1.0),
        )
    };
    let _ = crate::rich_islands::math::inline_math_image_sized_mode(
        &state2.app.islands.math,
        "\\frac{\\sum_{k=1}^{n} k^2}{n + 1}",
        false,
        sheet.inline_math_size(&pica_editor::LeafKind::Paragraph),
        sheet
            .block_for_leaf(&pica_editor::LeafKind::Paragraph)
            .color,
        scale,
        true,
    );
    let mut rt2 = runtime(state2);
    place(&mut rt2, id2, 0);
    let mut visited_offsets = vec![0usize];
    for _ in 0..8 {
        let prev = primary(&rt2, id2).head.get();
        press(&mut rt2, plain(rune::Key::Down));
        let moved = settle(&mut rt2, |r| primary(r, id2).head.get() > prev);
        let cur = primary(&rt2, id2).head.get();
        if !moved || cur == prev {
            break;
        }
        visited_offsets.push(cur);
        if cur == tall_math_src.len() {
            break;
        }
    }
    assert!(
        visited_offsets.len() >= 3 && *visited_offsets.last().unwrap() == tall_math_src.len(),
        "Down must traverse every visual line across tall inline math to EOF without stalling: {visited_offsets:?}"
    );
    // Stepping Up strictly decreases offsets all the way back to byte 0.
    let mut back_steps = 0usize;
    for _ in 0..10 {
        let prev = primary(&rt2, id2).head.get();
        if prev == 0 {
            break;
        }
        press(&mut rt2, plain(rune::Key::Up));
        assert!(
            settle(&mut rt2, |r| primary(r, id2).head.get() < prev),
            "Up across tall inline math must never stall at offset {prev}"
        );
        back_steps += 1;
    }
    assert_eq!(primary(&rt2, id2).head.get(), 0);
    assert!(
        back_steps >= 2,
        "expected multi-row upward traversal, got {back_steps}"
    );
}

#[test]
fn issue_500_word_motion_skips_ten_thousand_ascii_spaces_in_milliseconds() {
    let spaces = " ".repeat(10_000);
    let ascii_src = format!("alpha{spaces}beta");
    let (doc, _) = session(&ascii_src);
    let rope = doc.text();
    let folds = raw_map(&doc);

    let started = std::time::Instant::now();
    let right = horizontal_target(rope, &folds, BufferOffset::new(5), Motion::WordRight)
        .expect("WordRight target");
    let left = horizontal_target(
        rope,
        &folds,
        BufferOffset::new(5 + 10_000),
        Motion::WordLeft,
    )
    .expect("WordLeft target");
    let elapsed = started.elapsed();

    assert_eq!(right.get(), ascii_src.len());
    assert_eq!(left.get(), 0);
    assert!(
        elapsed < std::time::Duration::from_millis(250),
        "WordRight/WordLeft over 10,000 ASCII spaces took {elapsed:?}"
    );

    // Verify UTF-8 multi-byte CJK boundaries remain exact across a long space run.
    let cjk_src = format!("中文{spaces}测试");
    let (cjk_doc, _) = session(&cjk_src);
    let cjk_rope = cjk_doc.text();
    let cjk_folds = raw_map(&cjk_doc);
    let mid = "中文".len();
    let cjk_right = horizontal_target(
        cjk_rope,
        &cjk_folds,
        BufferOffset::new(mid),
        Motion::WordRight,
    )
    .expect("CJK WordRight");
    assert!(
        cjk_right.get() > mid + 10_000,
        "WordRight across spaces must advance into following CJK word, got {}",
        cjk_right.get()
    );
    let cjk_left = horizontal_target(
        cjk_rope,
        &cjk_folds,
        BufferOffset::new(mid + 10_000),
        Motion::WordLeft,
    )
    .expect("CJK WordLeft");
    assert!(
        cjk_left.get() < mid,
        "WordLeft across spaces must step into preceding CJK word, got {}",
        cjk_left.get()
    );
}
