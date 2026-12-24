#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::{ProjectionPolicy, ViewportProjection};
use pica_workspace::DocumentId;
use rune::{ElementInfo, Env, Runtime};
use tempfile::TempDir;

use super::resolve::{LeafHit, link_target_at, parse_leaf_key, resolve};
use crate::state::{MAIN_WINDOW_KEY, WindowHost as _, WorkbenchRead as _, WorkbenchState};
use crate::test_support::{TestWorkbench, write_workspace_file};

fn workspace() -> (TempDir, WorkbenchState) {
    TestWorkbench::new().into_state()
}

fn write(temp: &TempDir, relative: &str, contents: &str) {
    write_workspace_file(&temp.path().join("workspace"), relative, contents);
}

fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
    let mut runtime = Runtime::new(
        state,
        crate::view::view,
        (1200.0, 650.0),
        Env::new(true, 1.0),
    );
    runtime.frame(0.0);
    runtime
}

/// The presented leaf whose text contains `needle`, with its element rect.
fn leaf(runtime: &Runtime<WorkbenchState>, needle: &str) -> ElementInfo {
    runtime
        .elements()
        .into_iter()
        .find(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| parse_leaf_key(key).is_some())
                && element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains(needle))
        })
        .unwrap_or_else(|| panic!("no presented leaf contains {needle:?}"))
}

/// The buffer range a presented leaf corresponds to in `id`.
fn presented_range(
    runtime: &Runtime<WorkbenchState>,
    id: DocumentId,
    element: &ElementInfo,
) -> Range<usize> {
    let hit = parse_leaf_key(element.key.as_deref().unwrap()).unwrap();
    match hit {
        LeafHit::Range { range, .. } => range.start.get()..range.end.get(),
        LeafHit::Stable { stable_id, .. } => {
            let block = runtime
                .state
                .windows
                .get(crate::state::MAIN_WINDOW_KEY)
                .unwrap()
                .virtual_height_table
                .borrow()
                .block_index_of(id, stable_id)
                .unwrap();
            let r = runtime
                .state
                .workspace
                .document(id)
                .unwrap()
                .syntax()
                .top_level_range(block)
                .unwrap();
            r.start.get()..r.end.get()
        }
        LeafHit::Indexed { block, .. } => {
            let r = runtime
                .state
                .workspace
                .document(id)
                .unwrap()
                .syntax()
                .top_level_range(block)
                .unwrap();
            r.start.get()..r.end.get()
        }
        LeafHit::Trailing => {
            let end = runtime
                .state
                .workspace
                .document(id)
                .unwrap()
                .text()
                .end()
                .get();
            end..end
        }
    }
}

fn point(rect: [f32; 4], dx: f32, dy: f32) -> (f32, f32) {
    (rect[0] + dx, rect[1] + dy)
}

/// Waits for the two-frame pick-read chain to land.
fn settle(
    runtime: &mut Runtime<WorkbenchState>,
    probe: impl Fn(&Runtime<WorkbenchState>) -> bool,
) -> bool {
    for _ in 0..20 {
        runtime.frame(1.0 / 60.0);
        if probe(runtime) {
            return true;
        }
    }
    false
}

fn primary(runtime: &Runtime<WorkbenchState>, id: DocumentId) -> pica_buffer::Selection {
    runtime
        .state
        .document_and_pane(id)
        .unwrap()
        .1
        .selections()
        .primary()
}

#[test]
fn click_places_a_collapsed_caret_on_a_utf8_boundary_and_focuses_the_editor() {
    let (temp, mut state) = workspace();
    // CJK, emoji and a CRLF line ending exercise multi-byte boundaries.
    write(
        &temp,
        "note.md",
        "plain start\r\n\r\n你好世界 🙂 abc tail\n",
    );
    let id = state.open_markdown("note.md").unwrap();
    let mut runtime = runtime(state);
    let target = leaf(&runtime, "你好世界");
    let range = presented_range(&runtime, id, &target);
    let (x, y) = point(target.rect, 3.0, target.rect[3] / 2.0);
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    assert!(
        settle(&mut runtime, |runtime| {
            let selection = primary(runtime, id);
            selection.is_empty() && range.contains(&selection.head.get())
        }),
        "the click never landed a caret inside the leaf"
    );
    let selection = primary(&runtime, id);
    let text = runtime.state.document_text(id).unwrap();
    assert!(text.is_char_boundary(selection.head.get()));
    assert_eq!(selection.anchor, selection.head);
    assert!(element_focused(&runtime));
}

#[test]
fn drag_extends_forward_and_backward_from_the_press_anchor() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "first words here\n\nsecond words there\n");
    let id = state.open_markdown("note.md").unwrap();
    let mut runtime = runtime(state);
    let first = leaf(&runtime, "first words");
    let second = leaf(&runtime, "second words");
    let first_range = presented_range(&runtime, id, &first);
    let second_range = presented_range(&runtime, id, &second);

    // Forward: press near the first leaf's start, drag into the second.
    let (x1, y1) = point(first.rect, 3.0, first.rect[3] / 2.0);
    runtime.pointer_down(x1, y1);
    assert!(
        settle(&mut runtime, |runtime| {
            runtime.state.windows[MAIN_WINDOW_KEY]
                .pointer_anchor
                .is_some()
        }),
        "the press anchor never resolved"
    );
    let (x2, y2) = point(second.rect, second.rect[2] * 0.8, second.rect[3] / 2.0);
    runtime.pointer_move(x2, y2);
    assert!(
        settle(&mut runtime, |runtime| {
            let selection = primary(runtime, id);
            !selection.is_empty()
        }),
        "the drag never extended the selection"
    );
    runtime.pointer_up(x2, y2);
    runtime.frame(1.0 / 60.0);
    let forward = primary(&runtime, id);
    assert!(first_range.contains(&forward.anchor.get()));
    assert!(second_range.contains(&forward.head.get()));
    assert!(forward.anchor < forward.head);
    let text = runtime.state.document_text(id).unwrap();
    assert!(text.is_char_boundary(forward.anchor.get()));
    assert!(text.is_char_boundary(forward.head.get()));

    // Backward: press in the second leaf, drag back into the first.
    runtime.pointer_down(x2, y2);
    assert!(
        settle(&mut runtime, |runtime| { primary(runtime, id).is_empty() }),
        "the second press never collapsed the selection"
    );
    runtime.pointer_move(x1, y1);
    assert!(
        settle(&mut runtime, |runtime| {
            let selection = primary(runtime, id);
            !selection.is_empty()
        }),
        "the backward drag never extended the selection"
    );
    runtime.pointer_up(x1, y1);
    runtime.frame(1.0 / 60.0);
    let backward = primary(&runtime, id);
    assert!(second_range.contains(&backward.anchor.get()));
    assert!(first_range.contains(&backward.head.get()));
    assert!(backward.head < backward.anchor);
    let selected = runtime.state.selected_text().unwrap();
    assert!(selected.contains("first words") || selected.contains("second words"));
}

#[test]
fn empty_paper_and_gap_presses_snap_to_nearest_line_and_preserve_focus() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "note.md",
        "# Heading\n\nfirst paragraph\n\nsecond paragraph\n",
    );
    let id = state.open_markdown("note.md").unwrap();
    let mut runtime = runtime(state);
    runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);

    let heading = leaf(&runtime, "Heading");
    let first = leaf(&runtime, "first paragraph");
    let second = leaf(&runtime, "second paragraph");
    assert!(first.rect[1] > heading.rect[1] + heading.rect[3]);

    // 1. Clicking in the left paper margin beside `first paragraph` snaps to its line start.
    let left_x = (first.rect[0] - 24.0).max(8.0);
    let first_mid_y = first.rect[1] + first.rect[3] * 0.5;
    runtime.pointer_down(left_x, first_mid_y);
    runtime.pointer_up(left_x, first_mid_y);
    let first_start = runtime
        .state
        .document_text(id)
        .unwrap()
        .find("first paragraph")
        .unwrap();
    assert!(
        settle(&mut runtime, |rt| {
            primary(rt, id).head.get() == first_start
        }),
        "left-margin click beside paragraph should snap to start of that line, got {}",
        primary(&runtime, id).head.get()
    );
    assert!(
        element_focused(&runtime),
        "gap-snapped press must keep editor focused"
    );

    // 2. Clicking in the right paper margin beside `first paragraph` snaps to its line end.
    let right_x = first.rect[0] + first.rect[2] + 24.0;
    let first_end = first_start + "first paragraph".len();
    runtime.pointer_down(right_x, first_mid_y);
    runtime.pointer_up(right_x, first_mid_y);
    assert!(
        settle(&mut runtime, |rt| {
            primary(rt, id).head.get() == first_end
        }),
        "right-margin click beside paragraph should snap to end of that line, got {}",
        primary(&runtime, id).head.get()
    );

    // 3. Clicking in the vertical gap between `Heading` and `first paragraph` closer to
    //    `Heading` snaps into `Heading` rather than being a dead click.
    let gap_top = heading.rect[1] + heading.rect[3];
    let gap_y = gap_top + 1.5;
    let gap_x = heading.rect[0] + 20.0;
    runtime.pointer_down(gap_x, gap_y);
    runtime.pointer_up(gap_x, gap_y);
    assert!(
        settle(&mut runtime, |rt| {
            primary(rt, id).head.get() < first_start
        }),
        "vertical gap click closer to heading must snap into heading, got {}",
        primary(&runtime, id).head.get()
    );

    // 4. Clicking far below the last block on empty paper snaps to the document end.
    let editor = runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(crate::view::EDITOR_KEY))
        .unwrap();
    let bottom_x = second.rect[0] + 20.0;
    let bottom_y =
        (editor.rect[1] + editor.rect[3] - 12.0).max(second.rect[1] + second.rect[3] + 40.0);
    let doc_end = runtime.state.document_text(id).unwrap().len();
    runtime.pointer_down(bottom_x, bottom_y);
    runtime.pointer_up(bottom_x, bottom_y);
    assert!(
        settle(&mut runtime, |rt| { primary(rt, id).head.get() == doc_end }),
        "empty paper click below document must snap to document end ({doc_end}), got {}",
        primary(&runtime, id).head.get()
    );
    assert!(
        element_focused(&runtime),
        "empty paper click must keep editor focused"
    );
}

#[test]
fn clicking_editor_chrome_controls_preserves_editor_focus() {
    let (temp, mut state) = workspace();
    write(&temp, "code.md", "```rust\nlet x = 1;\n```\n");
    let _id = state.open_markdown("code.md").unwrap();
    let mut runtime = runtime(state);
    runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);

    // Focus the editor explicitly by clicking inside the code leaf.
    let code_leaf = leaf(&runtime, "let x = 1;");
    let (lx, ly) = point(code_leaf.rect, 10.0, code_leaf.rect[3] * 0.5);
    runtime.pointer_down(lx, ly);
    runtime.pointer_up(lx, ly);
    assert!(
        settle(&mut runtime, element_focused),
        "editor should be focused after clicking code leaf"
    );

    // Clicking the code-block copy button must preserve focus on EDITOR_KEY.
    assert!(
        runtime.find("code-copy-btn-b0").is_some(),
        "code-copy-btn-b0 should mount"
    );
    runtime.click("code-copy-btn-b0");
    runtime.frame(1.0 / 60.0);
    assert!(
        element_focused(&runtime),
        "clicking code copy button must preserve editor focus"
    );
}

fn element_focused(runtime: &Runtime<WorkbenchState>) -> bool {
    runtime
        .elements()
        .into_iter()
        .any(|element| element.key.as_deref() == Some(crate::view::EDITOR_KEY) && element.focused)
}

fn caret_rect(runtime: &Runtime<WorkbenchState>) -> [f32; 4] {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(crate::view::EDITOR_CARET))
        .expect("EDITOR_CARET should be mounted")
        .rect
}

#[test]
fn multi_run_leaf_click_places_buffer_and_visual_caret_past_run_zero() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "multi.md",
        "# Heading Title Here\n\nprefix `code_token` **bold_word** tail_suffix\n",
    );
    let id = state.open_markdown("multi.md").unwrap();
    let mut runtime = runtime(state);
    runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);

    // Click near the tail of the multi-run paragraph (run #3+: `tail_suffix`).
    let para = leaf(&runtime, "tail_suffix");
    let (x_tail, y_tail) = point(para.rect, para.rect[2] * 0.45, para.rect[3] / 2.0);
    runtime.pointer_down(x_tail, y_tail);
    runtime.pointer_up(x_tail, y_tail);
    let expected_tail_start = runtime
        .state
        .document_text(id)
        .unwrap()
        .find("tail_suffix")
        .unwrap();
    assert!(
        settle(&mut runtime, |rt| {
            primary(rt, id).head.get() >= expected_tail_start
        }),
        "click near tail_suffix should land inside tail_suffix, got {:?}",
        primary(&runtime, id).head
    );

    // Verify the VISUAL caret bar moved well past column 0 (regression for
    // leaf_display's old caret_leaf_start bug that pinned caret_at = 0!).
    let caret_at_tail = caret_rect(&runtime);
    let para_after = leaf(&runtime, "tail_suffix");
    assert!(
        caret_at_tail[0] > para_after.rect[0] + 60.0,
        "visual caret must NOT be pinned to column 0: caret={caret_at_tail:?} leaf={:?}",
        para_after.rect
    );

    // Also click near the end of the heading (`# Heading Title Here`).
    let heading = leaf(&runtime, "Heading Title");
    let (hx, hy) = point(heading.rect, heading.rect[2] * 0.35, heading.rect[3] / 2.0);
    runtime.pointer_down(hx, hy);
    runtime.pointer_up(hx, hy);
    assert!(
        settle(&mut runtime, |rt| {
            let h = primary(rt, id).head.get();
            h > 2 && h <= "# Heading Title Here".len()
        }),
        "click in heading should land past `# `, got {:?}",
        primary(&runtime, id).head
    );
    let heading_caret = caret_rect(&runtime);
    let heading_after = leaf(&runtime, "Heading Title");
    let heading_head = primary(&runtime, id).head;
    assert!(
        heading_caret[0] > heading_after.rect[0] + 100.0,
        "visual caret in multi-run heading must land directly at clicked glyph without spring lag: head={heading_head:?} text={:?} hx={hx} caret={heading_caret:?} leaf={:?}",
        heading_after.text,
        heading_after.rect
    );
}

#[test]
fn list_item_and_blockquote_clicks_are_not_shifted_by_container_markers() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "containers.md",
        "- **BoldLead** list_tail_word\n\n> quoted_tail_word\n",
    );
    let id = state.open_markdown("containers.md").unwrap();
    let mut runtime = runtime(state);
    runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);

    // Click at the very left edge of the list item text (`BoldLead`).
    let list_leaf = leaf(&runtime, "BoldLead");
    let (lx, ly) = point(list_leaf.rect, 1.0, list_leaf.rect[3] / 2.0);
    runtime.pointer_down(lx, ly);
    runtime.pointer_up(lx, ly);
    let bold_start = runtime
        .state
        .document_text(id)
        .unwrap()
        .find("BoldLead")
        .unwrap();
    assert!(
        settle(&mut runtime, |rt| primary(rt, id).head.get() == bold_start),
        "clicking start of Live list item must land on 'B' ({bold_start}), not before '- ': got {:?}",
        primary(&runtime, id).head
    );

    // Click at the left edge of the blockquote (`quoted_tail_word`).
    let quote_leaf = leaf(&runtime, "quoted_tail_word");
    let (qx, qy) = point(quote_leaf.rect, 1.0, quote_leaf.rect[3] / 2.0);
    runtime.pointer_down(qx, qy);
    runtime.pointer_up(qx, qy);
    let quote_start = runtime
        .state
        .document_text(id)
        .unwrap()
        .find("quoted_tail_word")
        .unwrap();
    assert!(
        settle(&mut runtime, |rt| primary(rt, id).head.get() == quote_start),
        "clicking start of Live blockquote must land on 'q' ({quote_start}), not before '> ': got {:?}",
        primary(&runtime, id).head
    );
}

#[test]
fn split_pane_leaf_keys_parse_cleanly() {
    assert_eq!(
        parse_leaf_key("leaf-b7-2"),
        Some(LeafHit::Indexed { block: 7, leaf: 2 })
    );
    assert_eq!(
        parse_leaf_key("pane-1-leaf-b7-2"),
        Some(LeafHit::Indexed { block: 7, leaf: 2 })
    );
    assert_eq!(
        parse_leaf_key("leaf-12-34-2"),
        Some(LeafHit::Range {
            range: BufferOffset::new(12)..BufferOffset::new(34),
            index: 2,
        })
    );
    assert_eq!(
        parse_leaf_key("pane-1-leaf-12-34-2"),
        Some(LeafHit::Range {
            range: BufferOffset::new(12)..BufferOffset::new(34),
            index: 2,
        })
    );
    assert_eq!(parse_leaf_key("not-a-leaf"), None);
}

#[test]
fn inline_math_omission_does_not_shift_click_resolution_for_trailing_text() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "math.md",
        "intro line\n\n前缀 $x^2 + y^2 = z^2$ 后缀正文\n",
    );
    let id = state.open_markdown("math.md").unwrap();
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    // Move caret to line 1 so line 2 stays in Live unrevealed mode.
    state.route(MAIN_WINDOW_KEY, |w| {
        w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
    });
    let text = state.document_text(id).unwrap();
    let math_start = text.find("$x^2").unwrap();
    let math_end = text[math_start..].find(" 后缀").unwrap() + math_start;
    let suffix_start = text.find("后缀正文").unwrap();
    let line2_start = text.find("前缀").unwrap();
    let line2_end = text.len();

    // Simulate `resolve` when `$x^2 + y^2 = z^2$` was omitted from `text(content)`:
    // `content` is `"前缀  后缀正文"` (`"前缀 "` = 7 bytes, `" "` = 1 byte -> `'后'` is at local=8).
    let local_at_suffix = "前缀 ".len() + " ".len();
    let line2_block = state
        .workspace
        .document(id)
        .unwrap()
        .syntax()
        .top_level_index_at(BufferOffset::new(line2_start))
        .unwrap();
    for hit in [
        LeafHit::Range {
            range: BufferOffset::new(line2_start)..BufferOffset::new(line2_end),
            index: 0,
        },
        LeafHit::Indexed {
            block: line2_block,
            leaf: 0,
        },
    ] {
        let resolved = state
            .route(MAIN_WINDOW_KEY, |w| {
                resolve(
                    w,
                    &hit,
                    local_at_suffix,
                    &[BufferOffset::new(math_start)..BufferOffset::new(math_end)],
                )
            })
            .flatten()
            .expect("resolve should map offset past omitted inline math");
        assert_eq!(
            resolved.get(),
            suffix_start,
            "clicking '后' after rendered inline math ({hit:?}) must land on exact byte {suffix_start}, not inside TeX"
        );
    }
}

#[test]
fn live_drag_over_emphasis_link_and_cjk_keeps_glyph_geometry_stable_and_avoids_rebuilds() {
    let (temp, mut state) = workspace();
    let source = concat!(
        "intro paragraph\n\n",
        "before *emphasis* after\n\n",
        "before [link](https://example.com/very/long/url/that/wraps/narrow) after\n\n",
        "前缀 *中文强调🙂* 与 [链接说明](https://example.com/中文路径) 后缀\n\n",
        "tail paragraph one\n\n",
        "tail paragraph two\n\n",
        "tail paragraph three\n"
    );
    write(&temp, "drag_live.md", source);
    let id = state.open_markdown("drag_live.md").unwrap();
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    // Narrow viewport so expanding the link URL would force line wrapping.
    let mut rt = Runtime::new(
        state,
        crate::view::view,
        (520.0, 650.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    // Place collapsed caret in intro paragraph so target paragraphs start folded.
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        });
    });
    rt.frame(1.0 / 60.0);

    // 1. Forward drag over `*emphasis*`: zero text expansion, zero rect drift, zero snapshot rebuilds.
    let em_before = leaf(&rt, "before emphasis after");
    assert_eq!(em_before.text.as_deref(), Some("before emphasis after"));
    let rebuilds_before_em = rt.state.windows[MAIN_WINDOW_KEY]
        .snapshot_rebuild_count
        .get();

    let (ex1, ey) = point(em_before.rect, 40.0, em_before.rect[3] * 0.5);
    let (ex2, _) = point(em_before.rect, 130.0, em_before.rect[3] * 0.5);
    rt.pointer_down(ex1, ey);
    assert!(
        settle(&mut rt, |r| {
            r.state.windows[MAIN_WINDOW_KEY].pointer_anchor.is_some()
        }),
        "pointer_down on emphasis must arm drag anchor"
    );
    // Even while held on pointer_down, `*emphasis*` must NOT expand!
    let em_on_down = leaf(&rt, "before emphasis after");
    assert_eq!(em_on_down.text.as_deref(), Some("before emphasis after"));
    assert!((em_on_down.rect[2] - em_before.rect[2]).abs() < 0.01);
    assert!((em_on_down.rect[3] - em_before.rect[3]).abs() < 0.01);

    // Drag through multiple intermediate pointer_move steps.
    for frac in [0.25_f32, 0.5, 0.75, 1.0] {
        let x = ex1 + (ex2 - ex1) * frac;
        rt.pointer_move(x, ey);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let em_mid = leaf(&rt, "before emphasis after");
        assert_eq!(
            em_mid.text.as_deref(),
            Some("before emphasis after"),
            "drag must never expand `*emphasis*` mid-drag"
        );
        assert!(
            (em_mid.rect[2] - em_before.rect[2]).abs() < 0.01
                && (em_mid.rect[3] - em_before.rect[3]).abs() < 0.01,
            "emphasis leaf geometry drifted mid-drag: before={:?} mid={:?}",
            em_before.rect,
            em_mid.rect
        );
    }
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_rebuild_count
            .get()
            - rebuilds_before_em,
        0,
        "dragging across folded emphasis must trigger ZERO snapshot rebuilds mid-drag"
    );
    let blocks_before_em_up = rt.state.windows[MAIN_WINDOW_KEY]
        .snapshot_blocks_rebuilt
        .get();
    rt.pointer_up(ex2, ey);
    rt.frame(1.0 / 60.0);
    let em_after = leaf(&rt, "before emphasis after");
    assert_eq!(em_after.text.as_deref(), Some("before emphasis after"));
    assert!((em_after.rect[2] - em_before.rect[2]).abs() < 0.01);
    let em_sel = primary(&rt, id);
    assert!(
        em_sel.anchor < em_sel.head,
        "forward drag must keep anchor < head"
    );
    let em_src_start = source.find("before *emphasis*").unwrap();
    let em_src_end = em_src_start + "before *emphasis* after".len();
    assert!(em_sel.anchor.get() >= em_src_start && em_sel.head.get() <= em_src_end);
    // Unfreezing the prior collapsed caret in block 0 may update at most that 1 block.
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_blocks_rebuilt
            .get()
            - blocks_before_em_up
            <= 1,
        "unfreezing after drag release must only update the prior caret's block"
    );

    // 2. Backward drag across `[link](https://...)` in a narrow window: zero URL expansion or reflow.
    let link_before = leaf(&rt, "before link after");
    assert_eq!(link_before.text.as_deref(), Some("before link after"));
    let rebuilds_before_link = rt.state.windows[MAIN_WINDOW_KEY]
        .snapshot_rebuild_count
        .get();
    // Drag backward inside visible `link` (`before ` is ~50px, `link` is ~24px -> 54..70px).
    let (lx_right, ly) = point(link_before.rect, 70.0, link_before.rect[3] * 0.5);
    let (lx_left, _) = point(link_before.rect, 54.0, link_before.rect[3] * 0.5);
    rt.pointer_down(lx_right, ly);
    assert!(settle(&mut rt, |r| {
        r.state.windows[MAIN_WINDOW_KEY].pointer_anchor.is_some()
    }));
    for frac in [0.3_f32, 0.7, 1.0] {
        let x = lx_right + (lx_left - lx_right) * frac;
        rt.pointer_move(x, ly);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let link_mid = leaf(&rt, "before link after");
        assert_eq!(
            link_mid.text.as_deref(),
            Some("before link after"),
            "drag must never expand link URL mid-drag"
        );
        assert!(
            (link_mid.rect[2] - link_before.rect[2]).abs() < 0.01
                && (link_mid.rect[3] - link_before.rect[3]).abs() < 0.01,
            "narrow-window link paragraph must not reflow during drag: before={:?} mid={:?}",
            link_before.rect,
            link_mid.rect
        );
    }
    rt.pointer_up(lx_left, ly);
    rt.frame(1.0 / 60.0);
    let link_sel = primary(&rt, id);
    assert!(
        link_sel.head < link_sel.anchor,
        "backward drag must keep head < anchor: {link_sel:?}"
    );
    let link_node_start = source.find("[link](").unwrap();
    let link_url_start = source.find("](https://").unwrap();
    let selected_link_src = &source[link_sel.start().get()..link_sel.end().get()];
    assert!(
        link_sel.start().get() >= link_node_start
            && link_sel.end().get() <= link_url_start
            && selected_link_src.contains("li")
            && !selected_link_src.contains("https://"),
        "drag inside visible `link` must stay pinned strictly to link text, not URL: {selected_link_src:?}"
    );
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_rebuild_count
            .get()
            - rebuilds_before_link,
        0,
        "dragging over folded link must trigger ZERO snapshot rebuilds"
    );

    // 3. Drag over CJK + emoji syntax keeps geometry stable and lands on valid UTF-8 boundaries.
    let cjk_before = leaf(&rt, "中文强调🙂");
    let cjk_text_before = cjk_before.text.clone().unwrap();
    assert!(!cjk_text_before.contains('*') && !cjk_text_before.contains("https://"));
    let (cx1, cy) = point(cjk_before.rect, 20.0, cjk_before.rect[3] * 0.5);
    let (cx2, _) = point(cjk_before.rect, 140.0, cjk_before.rect[3] * 0.5);
    rt.pointer_down(cx1, cy);
    assert!(settle(&mut rt, |r| {
        r.state.windows[MAIN_WINDOW_KEY].pointer_anchor.is_some()
    }));
    rt.pointer_move(cx2, cy);
    assert!(settle(&mut rt, |r| !primary(r, id).is_empty()));
    let cjk_mid = leaf(&rt, "中文强调🙂");
    assert_eq!(cjk_mid.text.as_deref(), Some(cjk_text_before.as_str()));
    assert!((cjk_mid.rect[3] - cjk_before.rect[3]).abs() < 0.01);
    rt.pointer_up(cx2, cy);
    rt.frame(1.0 / 60.0);
    let cjk_sel = primary(&rt, id);
    assert!(source.is_char_boundary(cjk_sel.anchor.get()));
    assert!(source.is_char_boundary(cjk_sel.head.get()));
    assert!(cjk_sel.anchor < cjk_sel.head);

    // 4. Ordinary collapsed click inside `*emphasis*` still reveals syntax after release,
    //    and only re-projects the affected block(s) (NOT the whole document).
    let blocks_rebuilt_before_click = rt.state.windows[MAIN_WINDOW_KEY]
        .snapshot_blocks_rebuilt
        .get();
    let em_click_target = leaf(&rt, "before emphasis after");
    let (kx, ky) = point(em_click_target.rect, 72.0, em_click_target.rect[3] * 0.5);
    rt.pointer_down(kx, ky);
    rt.pointer_up(kx, ky);
    assert!(
        settle(&mut rt, |r| {
            r.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("before *emphasis* after"))
        }),
        "ordinary collapsed click into `*emphasis*` must reveal source delimiters on release"
    );
    let blocks_rebuilt_on_click = rt.state.windows[MAIN_WINDOW_KEY]
        .snapshot_blocks_rebuilt
        .get()
        - blocks_rebuilt_before_click;
    assert!(
        blocks_rebuilt_on_click <= 2,
        "reveal change must only re-project affected block(s), rebuilt {blocks_rebuilt_on_click}"
    );
}

#[test]
fn custom_inline_pointer_click_drag_and_reading_link_map_accurately() {
    let (temp, mut state) = workspace();
    let source = concat!(
        "intro\n\n",
        "@@x@@ tail\n\n",
        "@@中文🙂@@ @@tag2@@\r\n尾部\n\n",
        "@@badge@@ [link](https://example.com/custom)\n"
    );
    write(&temp, "custom.md", source);
    let id = state.open_markdown("custom.md").unwrap();

    for icon in [None, Some("★ ")] {
        let rule = pica_markdown::CustomInlineRule {
            id: "at".to_owned(),
            name: "At".to_owned(),
            enabled: true,
            start: Some("@@".to_owned()),
            end: Some("@@".to_owned()),
            icon_prefix: icon.map(str::to_owned),
            ..pica_markdown::CustomInlineRule::default()
        };
        state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .workspace_custom_syntax = pica_markdown::CustomSyntaxRuleSet {
            inline: vec![rule],
            block: Vec::new(),
        };
        state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .snapshot_cache
            .borrow_mut()
            .clear();

        // Place caret in block 0 ("intro") so blocks 2, 4, 6 stay folded in Live mode.
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        state.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        });

        let icon_len = icon.map_or(0, str::len);
        // Block containing `@@x@@ tail`: rendered is `"[icon]x tail"`.
        let line1_src = source.find("@@x@@ tail").unwrap();
        let tail_src = source.find("tail").unwrap();
        let x_src = line1_src + "@@".len();
        let blk1 = state
            .workspace
            .document(id)
            .unwrap()
            .syntax()
            .top_level_index_at(BufferOffset::new(line1_src))
            .unwrap();
        let hit1 = LeafHit::Indexed {
            block: blk1,
            leaf: 0,
        };

        // Clicking 't' of `tail`: rendered offset = icon_len + "x ".len().
        let local_t = icon_len + "x ".len();
        let resolved_t = state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, local_t, &[]))
            .flatten()
            .expect("resolve 't' in tail");
        assert_eq!(
            resolved_t.get(),
            tail_src,
            "clicking 't' in `@@x@@ tail` (icon={icon:?}) must map to {tail_src}, not inside @@x@@"
        );

        // Clicking 'x': rendered offset = icon_len.
        let resolved_x = state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, icon_len, &[]))
            .flatten()
            .expect("resolve 'x'");
        assert_eq!(resolved_x.get(), x_src);

        // Clicking inside icon_prefix consumes zero source bytes and maps to `@@` start.
        if icon_len > 0 {
            let resolved_icon = state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, 0, &[]))
                .flatten()
                .expect("resolve icon");
            assert_eq!(resolved_icon.get(), line1_src);
        }

        // Multi-hit + CJK/emoji + CRLF paragraph: `@@中文🙂@@ @@tag2@@\r\n尾部`
        let multi_src = source.find("@@中文🙂@@").unwrap();
        let cjk_tail_src = source.find("尾部").unwrap();
        let blk2 = state
            .workspace
            .document(id)
            .unwrap()
            .syntax()
            .top_level_index_at(BufferOffset::new(multi_src))
            .unwrap();
        let hit2 = LeafHit::Indexed {
            block: blk2,
            leaf: 0,
        };
        let rendered_before_tail =
            icon_len + "中文🙂".len() + 1 + icon_len + "tag2".len() + "\r\n".len();
        let resolved_cjk = state
            .route(MAIN_WINDOW_KEY, |w| {
                resolve(w, &hit2, rendered_before_tail, &[])
            })
            .flatten()
            .expect("resolve CJK tail after multi-hit CRLF");
        assert_eq!(resolved_cjk.get(), cjk_tail_src);

        // Reading mode: no caret installed, link target after custom inline still resolves!
        state.set_projection(ProjectionPolicy::Reading);
        let link_line_src = source.find("@@badge@@").unwrap();
        let blk3 = state
            .workspace
            .document(id)
            .unwrap()
            .syntax()
            .top_level_index_at(BufferOffset::new(link_line_src))
            .unwrap();
        let hit3 = LeafHit::Indexed {
            block: blk3,
            leaf: 0,
        };
        let local_link = icon_len + "badge ".len() + 1;
        let resolved_link = state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit3, local_link, &[]))
            .flatten()
            .expect("resolve link in Reading mode");
        let target = state
            .route(MAIN_WINDOW_KEY, |w| link_target_at(w, resolved_link))
            .flatten();
        assert_eq!(
            target.as_deref(),
            Some("https://example.com/custom"),
            "Reading mode link hit after custom inline must resolve exact URL (icon={icon:?})"
        );

        // RawSource mode preserves raw 1:1 source bytes (delimiters remain visible).
        state.set_projection(ProjectionPolicy::RawSource);
        let raw_t = state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, "@@x@@ ".len(), &[]))
            .flatten()
            .expect("resolve RawSource 't'");
        assert_eq!(raw_t.get(), tail_src);
    }
}

#[test]
fn oversized_block_pointer_resolves_active_tail_and_middle_windows_across_modes() {
    // 1. Non-virtualized single oversized paragraph (>64 KiB) with CJK & emoji markers.
    let mut body = String::from("HEAD_START_中文🙂 ");
    while body.len() < 36 * 1024 {
        body.push_str("alpha beta gamma delta ");
    }
    let mid_marker_pos = body.len();
    body.push_str("MID_MARKER_中间🙂 ");
    while body.len() < 74 * 1024 {
        body.push_str("epsilon zeta eta theta ");
    }
    let tail_marker_pos = body.len();
    body.push_str("TAIL_MARKER_末尾🙂");
    assert!(body.len() > crate::document::OVERSIZED_BLOCK_BYTES);

    for policy in [
        ProjectionPolicy::LiveWysiwyg,
        ProjectionPolicy::RawSource,
        ProjectionPolicy::Reading,
    ] {
        let (temp, mut state) = workspace();
        write(&temp, "huge.md", &body);
        let _id = state.open_markdown("huge.md").unwrap();
        state.set_projection(policy);
        let mut rt = runtime(state);

        for (label, target_caret, expected_marker, expected_src_pos) in [
            ("start", 0_usize, "HEAD_START_中文🙂", 0_usize),
            (
                "middle",
                mid_marker_pos,
                "MID_MARKER_中间🙂",
                mid_marker_pos,
            ),
            ("tail", body.len(), "TAIL_MARKER_末尾🙂", tail_marker_pos),
        ] {
            rt.update(|s, _| {
                s.route(MAIN_WINDOW_KEY, |w| {
                    let off = BufferOffset::new(target_caret);
                    w.select_buffer_range(off..off, false);
                });
            });
            rt.frame(1.0 / 60.0);

            // The rendered leaf must display the active window around `target_caret`.
            let rendered_leaf = leaf(&rt, expected_marker);
            let rendered_text = rendered_leaf.text.as_deref().unwrap();
            let local_marker = rendered_text.find(expected_marker).unwrap();
            let hit = LeafHit::Indexed { block: 0, leaf: 0 };

            let resolved = rt
                .state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, local_marker, &[]))
                .flatten()
                .expect("resolve inside oversized window");
            assert_eq!(
                resolved.get(),
                expected_src_pos,
                "oversized {label} window in {policy:?} must resolve {expected_marker} to {expected_src_pos}, got {}",
                resolved.get()
            );
        }
    }

    // 2. Virtualized document (>64 top-level blocks) whose final block is >64 KiB.
    let mut virt_doc = String::new();
    for i in 0..70 {
        virt_doc.push_str(&format!("short paragraph {i}\n\n"));
    }
    let oversized_start = virt_doc.len();
    virt_doc.push_str(&body);
    let virt_tail_marker = oversized_start + tail_marker_pos;

    let (temp, mut state) = workspace();
    write(&temp, "virt_huge.md", &virt_doc);
    let id = state.open_markdown("virt_huge.md").unwrap();
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    let block_count = state
        .workspace
        .document(id)
        .unwrap()
        .syntax()
        .top_level_count();
    assert!(block_count > 64);
    let oversized_block_idx = state
        .workspace
        .document(id)
        .unwrap()
        .syntax()
        .top_level_index_at(BufferOffset::new(virt_tail_marker))
        .unwrap();

    let mut rt = runtime(state);
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            let end = BufferOffset::new(virt_doc.len());
            w.select_buffer_range(end..end, false);
        });
    });
    rt.frame(1.0 / 60.0);

    // Even when the virtualized oversized block is not in `block_cache` (or rendered
    // via `rendered_oversized`), pointer resolution must use the tail window!
    let tail_snap = {
        let doc = rt.state.workspace.document(id).unwrap();
        let vp = ViewportProjection::new(
            doc.text(),
            doc.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        crate::document::block_snapshot_projected_for_caret(
            doc,
            &vp,
            oversized_block_idx,
            Some(doc.text().end()),
        )
        .unwrap()
    };
    let local_tail = tail_snap.leaves[0]
        .visible_text()
        .find("TAIL_MARKER_末尾🙂")
        .unwrap();
    let hit = LeafHit::Indexed {
        block: oversized_block_idx,
        leaf: 0,
    };
    let resolved_virt = rt
        .state
        .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, local_tail, &[]))
        .flatten()
        .expect("resolve virtualized oversized tail");
    assert_eq!(
        resolved_virt.get(),
        virt_tail_marker,
        "virtualized oversized block tail click must resolve to {virt_tail_marker}, not block start"
    );
}

#[test]
fn oversized_giant_combining_grapheme_pointer_never_installs_mid_grapheme_caret() {
    let mut giant = String::with_capacity(80_010);
    giant.push('a');
    for _ in 0..40_000 {
        giant.push('\u{0301}');
    }
    let (temp, mut state) = workspace();
    write(&temp, "combining.md", &giant);
    let id = state.open_markdown("combining.md").unwrap();
    state.set_projection(ProjectionPolicy::LiveWysiwyg);
    let mut rt = runtime(state);

    // Move caret to end of the giant combining cluster and render frame.
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            let end = BufferOffset::new(giant.len());
            w.select_buffer_range(end..end, false);
        });
    });
    rt.frame(1.0 / 60.0);

    let hit = LeafHit::Indexed { block: 0, leaf: 0 };
    for local in [0_usize, 1, 2, 100, 4096, 8192] {
        let resolved = rt
            .state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, local, &[]))
            .flatten()
            .expect("resolve inside giant combining preview");
        let doc = rt.state.workspace.document(id).unwrap();
        assert!(
            doc.text().is_grapheme_boundary(resolved),
            "pointer hit at local={local} must snap to a legal grapheme boundary, got {resolved:?}"
        );
        assert!(
            resolved == BufferOffset::ZERO || resolved == doc.text().end(),
            "single-grapheme document only has boundaries 0 and end, got {resolved:?}"
        );
    }

    // Subsequent insert at resolved tail offset must succeed without rejecting or splitting.
    let resolved_end = rt
        .state
        .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, 8192, &[]))
        .flatten()
        .unwrap();
    rt.state.route(MAIN_WINDOW_KEY, |w| {
        w.select_buffer_range(resolved_end..resolved_end, false);
        w.insert_text("Z");
    });
    assert!(rt.state.document_text(id).unwrap().ends_with('Z'));
}
