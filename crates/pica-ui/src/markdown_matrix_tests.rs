//! Layer 2 & Layer 3 — End-to-end headless Rune runtime regression matrix for:
//! - Tab / Shift+Tab focus protection across lists, tables, code blocks, ordinary
//!   paragraphs, and Chinese IME composition;
//! - Full interactive keyboard flows (lists, tables, shortcuts, smart pairs,
//!   Left-arrow anti-trap, read-only blocking across ALL entrypoints);
//! - Three-mode rendering verification (Live Preview, Raw Source, Reading);
//! - Full `layout_audit` geometry assertions across Light/Dark, Wide/Narrow,
//!   and CJK + English + Emoji mixed fixtures (#493).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{ProjectionPolicy, RunStyle, TableView, ViewportProjection, present_block};
use pica_markdown::{CustomBlockRule, DialectFlags, SyntaxTree};
use pica_settings::ThemeSetting;
use rune::{Ime, Key, KeyEvent, Mods};

use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::rich_islands::{block_math_body_text, inline_math_spans};
use crate::state::{MAIN_WINDOW_KEY, WindowHost as _, WorkbenchRead as _};
use crate::test_support::{
    MINIMAL_PNG_BYTES, TestRuntime, TestWorkbench, cmd_key, cmd_shift_key, platform_primary_mods,
    shift_key, shortcut_shift_key,
};
use crate::view::{EDITOR_KEY, baseline_offset_for_style};

fn assert_editor_still_focused(rt: &TestRuntime, ctx: &str) {
    assert!(
        rt.element(EDITOR_KEY).focused,
        "{ctx}: Rune element `{EDITOR_KEY}` unexpectedly lost focus!"
    );
    assert!(
        rt.main_win().editor_focused,
        "{ctx}: WindowState.editor_focused unexpectedly became false!"
    );
}

fn has_exact_text(rt: &TestRuntime, needle: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(needle))
}

fn find_text_rect(rt: &TestRuntime, needle: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(needle)))
        .unwrap_or_else(|| panic!("missing rendered text containing {needle:?}"))
        .rect
}

// ---------------------------------------------------------------------------
// Layer 2 (Headless Rune Runtime): Focus Protection Matrix
// ---------------------------------------------------------------------------

#[test]
fn tab_and_shift_tab_never_steal_editor_focus_across_all_blocks_and_ime() {
    let md = concat!(
        "- first item\n",
        "- second item\n\n",
        "- parent\n",
        "  - \n\n",
        "- \n\n",
        "| ColA | ColB |\n",
        "| :--- | ---: |\n",
        "| cell1 | cell2 |\n\n",
        "```rust\n",
        "let x = 1;\n",
        "```\n\n",
        "    let indented = 2;\n\n",
        "普通中文与 English 段落内容。\n",
    );

    for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
        let mut rt = TestWorkbench::new()
            .with_file("focus.md", md)
            .open_markdown("focus.md")
            .projection(policy)
            .boot((1080.0, 760.0), true);
        let doc_id = rt.active_doc();
        rt.focus_editor();
        assert_editor_still_focused(&rt, &format!("{policy:?} initial"));

        // 1. First list item (`- first item`): Tab & Shift+Tab clamp without losing focus.
        let first_pos = rt.doc_text(doc_id).find("first item").unwrap();
        rt.place_caret(first_pos);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} first list item Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} first list item Shift+Tab"));

        // 2. Top-level non-first list item (`- second item`): Shift+Tab clamps without losing focus.
        let second_pos = rt.doc_text(doc_id).find("second item").unwrap();
        rt.place_caret(second_pos);
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} top-level item Shift+Tab"));

        // 3. Empty nested list item (`  - `) & standalone empty item (`- `).
        let empty_nested = rt.doc_text(doc_id).find("  - \n").unwrap() + 4;
        rt.place_caret(empty_nested);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} empty nested item Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} empty nested item Shift+Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} empty item top Shift+Tab"));

        let standalone_empty = rt.doc_text(doc_id).find("\n- \n").unwrap() + 3;
        rt.place_caret(standalone_empty);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} standalone empty Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} standalone empty Shift+Tab"));

        // 4. Table: (0,0) Shift+Tab, (0,0) Tab, delimiter row, bottom-right Tab, and table selection.
        let col_a = rt.doc_text(doc_id).find("ColA").unwrap();
        rt.place_caret(col_a);
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} table (0,0) Shift+Tab"));
        rt.place_caret(col_a);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} table (0,0) Tab"));
        let cell2 = rt.doc_text(doc_id).find("cell2").unwrap();
        rt.place_caret(cell2);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} table bottom-right Tab"));
        let delim = rt.doc_text(doc_id).find(":---").unwrap();
        rt.place_caret(delim);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} table delimiter Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} table delimiter Shift+Tab"));

        // 5. Fenced code block (body + fence line) and 4-space indented code block.
        let code_body = rt.doc_text(doc_id).find("let x = 1;").unwrap();
        rt.place_caret(code_body);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} code body Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} code body Shift+Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} code body clamped Shift+Tab"));

        let fence_line = rt.doc_text(doc_id).find("```rust").unwrap() + 3;
        rt.place_caret(fence_line);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} fence line Tab"));

        let indented_pos = rt.doc_text(doc_id).find("let indented").unwrap();
        rt.place_caret(indented_pos);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} indented code Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} indented code Shift+Tab"));

        // 6. Ordinary paragraph: Tab & Shift+Tab keep focus AND never mutate prose text!
        let before_para = rt.doc_text(doc_id);
        let para_pos = before_para.find("普通中文").unwrap();
        rt.place_caret(para_pos);
        rt.press_key(Key::Tab);
        assert_editor_still_focused(&rt, &format!("{policy:?} ordinary paragraph Tab"));
        rt.press(shift_key(Key::Tab));
        assert_editor_still_focused(&rt, &format!("{policy:?} ordinary paragraph Shift+Tab"));
        assert_eq!(
            rt.doc_text(doc_id),
            before_para,
            "{policy:?}: Tab/Shift+Tab in ordinary paragraph must not mutate text"
        );

        // 7. Chinese IME composition state across paragraph, list, table, and code block.
        for (site, needle) in [
            ("paragraph", "普通中文"),
            ("list", "first item"),
            ("table", "ColA"),
            ("code", "let x = 1;"),
        ] {
            let pos = rt.doc_text(doc_id).find(needle).unwrap();
            rt.place_caret(pos);
            rt.ime_frame(Ime::Enabled);
            rt.ime_frame(Ime::Preedit(
                "中文拼音".to_owned(),
                Some((0, "中文拼音".len())),
                Vec::new(),
            ));
            let locked_code = policy == ProjectionPolicy::LiveWysiwyg && site == "code";
            let expected_preedit = (!locked_code).then_some("中文拼音");
            rt.press_key(Key::Tab);
            assert_eq!(
                rt.state.composition_text(),
                expected_preedit,
                "{policy:?} IME Tab in {site} preedit state"
            );
            assert_editor_still_focused(&rt, &format!("{policy:?} IME Tab in {site}"));
            rt.press(shift_key(Key::Tab));
            assert_eq!(
                rt.state.composition_text(),
                expected_preedit,
                "{policy:?} IME Shift+Tab in {site} preedit state"
            );
            assert_editor_still_focused(&rt, &format!("{policy:?} IME Shift+Tab in {site}"));
            rt.ime_frame(Ime::Disabled);
        }
    }

    // Positive control: when a non-editor chrome button owns focus (`editor_focused == false`),
    // Tab traversal across non-editor controls still moves focus normally.
    let mut rt = TestWorkbench::new()
        .with_file("chrome.md", "plain paragraph\n")
        .open_markdown("chrome.md")
        .live()
        .boot((1080.0, 760.0), true);
    rt.focus_editor();
    assert!(rt.element(EDITOR_KEY).focused);
    rt.with_tx(|_, tx| tx.focus(crate::window::TITLEBAR_SIDEBAR_KEY, false));
    rt.step();
    assert!(rt.element(crate::window::TITLEBAR_SIDEBAR_KEY).focused);
    assert!(
        !rt.element(EDITOR_KEY).focused,
        "focusing titlebar button must blur EDITOR_KEY"
    );
    assert!(
        !rt.main_win().editor_focused,
        "blurring EDITOR_KEY must clear WindowState.editor_focused"
    );
    rt.press_key(Key::Tab);
    assert!(
        !rt.element(crate::window::TITLEBAR_SIDEBAR_KEY).focused,
        "Tab must still traverse away from focused non-editor chrome controls"
    );
}

// ---------------------------------------------------------------------------
// Layer 2 (Headless Rune Runtime): Interactive Editing Flows & Shortcuts
// ---------------------------------------------------------------------------

#[test]
fn runtime_keyboard_flows_lists_left_arrow_tables_shortcuts_and_cjk_smart_pairs() {
    // 0. End-to-end 3-level nested list typing flow in Live Rune runtime:
    //    Enter -> Tab -> type -> Enter -> Tab -> type CJK -> Backspace -> Shift+Tab x2 -> Enter exit.
    let mut lrt = TestWorkbench::new()
        .with_file("list_flow.md", "- item 1")
        .open_markdown("list_flow.md")
        .live()
        .boot((960.0, 680.0), true);
    let lid = lrt.active_doc();
    lrt.focus_editor();
    lrt.place_caret("- item 1".len());
    lrt.press_key(Key::Enter);
    assert_eq!(lrt.doc_text(lid), "- item 1\n- ");
    lrt.press_key(Key::Tab);
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - ");
    assert!(has_exact_text(&lrt, "•") && has_exact_text(&lrt, "◦"));
    lrt.press_key(Key::Text("sub 1".to_owned()));
    lrt.press_key(Key::Enter);
    lrt.press_key(Key::Tab);
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - sub 1\n    - ");
    assert!(has_exact_text(&lrt, "▪"));
    lrt.press_key(Key::Text("中".to_owned()));
    lrt.press_key(Key::Backspace);
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - sub 1\n    - ");
    lrt.press(shift_key(Key::Tab));
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - sub 1\n  - ");
    lrt.press(shift_key(Key::Tab));
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - sub 1\n- ");
    lrt.press_key(Key::Enter);
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - sub 1\n\n");
    lrt.press_key(Key::Text("正文".to_owned()));
    lrt.press_key(Key::Enter);
    assert_eq!(lrt.doc_text(lid), "- item 1\n  - sub 1\n\n正文\n");
    assert_editor_still_focused(&lrt, "3-level list full keyboard flow");

    // 1. Live list Left-arrow anti-trap across nested task list & nested blockquote.
    let motion_md = "- [ ] task one\n  - [x] task two\n\n> outer\n> > inner\n";
    let mut rt = TestWorkbench::new()
        .with_file("motion.md", motion_md)
        .open_markdown("motion.md")
        .live()
        .boot((960.0, 680.0), true);
    let doc_id = rt.active_doc();
    rt.focus_editor();

    let task1_start = motion_md.find("task one").unwrap();
    let task1_end = task1_start + "task one".len();
    let task2_start = motion_md.find("task two").unwrap();

    // Left at content start of first line stays at content start (never traps in `- [ ] `).
    rt.place_caret(task1_start);
    rt.press_key(Key::Left);
    assert_eq!(rt.caret_head(doc_id), task1_start);

    // Single Left at content start of nested line 2 jumps cleanly to end of line 1!
    rt.place_caret(task2_start);
    rt.press_key(Key::Left);
    assert_eq!(rt.caret_head(doc_id), task1_end);
    // Single Right from end of line 1 jumps cleanly back to content start of line 2!
    rt.press_key(Key::Right);
    assert_eq!(rt.caret_head(doc_id), task2_start);

    // Same for nested blockquote (`> outer\n> > inner`).
    let outer_end = motion_md.find("outer").unwrap() + "outer".len();
    let inner_start = motion_md.find("inner").unwrap();
    rt.place_caret(inner_start);
    rt.press_key(Key::Left);
    assert_eq!(rt.caret_head(doc_id), outer_end);
    rt.press_key(Key::Right);
    assert_eq!(rt.caret_head(doc_id), inner_start);

    // 2. 2D Table keyboard flow: Tab, Shift+Tab, Shift+Enter (<br>), Enter row nav/append/exit.
    let tbl_md = "| H1 | H2 |\n| --- | --- |\n| A1 | B1 |\n";
    let mut trt = TestWorkbench::new()
        .with_file("tbl.md", tbl_md)
        .open_markdown("tbl.md")
        .live()
        .boot((960.0, 680.0), true);
    let tid = trt.active_doc();
    trt.focus_editor();

    let cell_of = |rt: &TestRuntime| -> Option<(usize, usize)> {
        let doc = rt.state.workspace.document(tid).unwrap();
        let head = rt.caret_head(tid);
        TableView::at(doc.syntax(), BufferOffset::ZERO)?.cell_at(BufferOffset::new(head))
    };

    trt.place_caret(tbl_md.find("H1").unwrap());
    assert_eq!(cell_of(&trt), Some((0, 0)));
    trt.press_key(Key::Tab);
    assert_eq!(cell_of(&trt), Some((0, 1)));
    trt.press(shift_key(Key::Tab));
    assert_eq!(cell_of(&trt), Some((0, 0)));
    trt.press_key(Key::Tab);
    trt.press_key(Key::Tab);
    assert_eq!(cell_of(&trt), Some((1, 0)));

    // Shift+Enter inserts `<br>` inside active cell (1, 0).
    let a1_end = trt.doc_text(tid).find("A1").unwrap() + 2;
    trt.place_caret(a1_end);
    trt.press(shift_key(Key::Enter));
    assert!(trt.doc_text(tid).contains("A1<br>"));
    assert_editor_still_focused(&trt, "table Shift+Enter <br>");

    // Move to bottom-right (1, 1) -> Tab appends row 2 & enters (2, 0).
    trt.press_key(Key::Tab);
    assert_eq!(cell_of(&trt), Some((1, 1)));
    trt.press_key(Key::Tab);
    assert_eq!(cell_of(&trt), Some((2, 0)));
    assert_editor_still_focused(&trt, "table bottom-right Tab append row");

    // Enter on empty row 2 exits cleanly to the table's trailing end boundary.
    let table_end = {
        let doc = trt.state.workspace.document(tid).unwrap();
        TableView::at(doc.syntax(), BufferOffset::ZERO)
            .unwrap()
            .range()
            .end
            .get()
    };
    trt.press_key(Key::Enter);
    assert_eq!(trt.caret_head(tid), table_end);

    // 3. Formatting, heading, safe-link, task toggle, block insert, CJK smart pair & fence flow.
    let mut srt = TestWorkbench::new()
        .with_file("shortcuts.md", "alpha beta\n\n- [ ] task item\n")
        .open_markdown("shortcuts.md")
        .live()
        .boot((960.0, 680.0), true);
    let sid = srt.active_doc();
    srt.focus_editor();
    let primary = platform_primary_mods();

    // Mod+B / I / E / Shift+X / Shift+H wrap & unwrap cleanly.
    srt.select_range(0..5);
    srt.press_cmd('b');
    assert!(srt.doc_text(sid).starts_with("**alpha**"));
    srt.press_cmd('b');
    assert!(srt.doc_text(sid).starts_with("alpha"));

    srt.select_range(0..5);
    srt.press_cmd('i');
    assert!(srt.doc_text(sid).starts_with("*alpha*"));
    srt.press_cmd('i');

    srt.select_range(0..5);
    srt.press_cmd('e');
    assert!(srt.doc_text(sid).starts_with("`alpha`"));
    srt.press_cmd('e');

    srt.select_range(0..5);
    srt.press(shortcut_shift_key('x'));
    assert!(srt.doc_text(sid).starts_with("~~alpha~~"));
    srt.press(shortcut_shift_key('x'));

    srt.select_range(0..5);
    srt.press(shortcut_shift_key('h'));
    assert!(srt.doc_text(sid).starts_with("==alpha=="));
    srt.press(shortcut_shift_key('h'));

    // Mod+Alt+2 sets H2, Mod+Alt+0 demotes back to paragraph.
    srt.place_caret(0);
    srt.press(KeyEvent {
        key: Key::Text("2".to_owned()),
        mods: Mods {
            alt: true,
            ..primary
        },
    });
    assert!(srt.doc_text(sid).starts_with("## alpha beta"));
    srt.press(KeyEvent {
        key: Key::Text("0".to_owned()),
        mods: Mods {
            alt: true,
            ..primary
        },
    });
    assert!(srt.doc_text(sid).starts_with("alpha beta"));

    // Mod+Shift+K wraps selected prose into `[alpha]()` and rejects inside existing link.
    srt.select_range(0..5);
    srt.press(shortcut_shift_key('k'));
    assert!(srt.doc_text(sid).starts_with("[alpha]()"));
    let inside_link = srt.doc_text(sid).find("alpha").unwrap() + 1;
    let before_reject = srt.doc_text(sid);
    srt.place_caret(inside_link);
    srt.press(shortcut_shift_key('k'));
    assert_eq!(srt.doc_text(sid), before_reject);

    // Mod+Shift+8 / 7 / 9 / . toggle unordered, ordered, task list, and blockquote.
    srt.place_caret(0);
    srt.press(shortcut_shift_key('8'));
    assert!(srt.doc_text(sid).starts_with("- [alpha]()"));
    srt.press(shortcut_shift_key('7'));
    assert!(srt.doc_text(sid).starts_with("1. [alpha]()"));
    srt.press(shortcut_shift_key('9'));
    assert!(srt.doc_text(sid).starts_with("- [ ] [alpha]()"));
    srt.press(shortcut_shift_key('.'));
    assert!(srt.doc_text(sid).starts_with("> - [ ] [alpha]()"));

    // Mod+Enter toggles task item checkbox.
    let t_pos = srt.doc_text(sid).find("task item").unwrap();
    srt.place_caret(t_pos);
    srt.press(KeyEvent {
        key: Key::Enter,
        mods: primary,
    });
    assert!(srt.doc_text(sid).contains("- [x] task item"));

    // Table insert command inserts valid 2D GFM table.
    let end = srt.doc_text(sid).len();
    srt.place_caret(end);
    srt.with_tx(|s, _| {
        let inserted = s.route(MAIN_WINDOW_KEY, |w| w.insert_table(2, 2));
        assert_eq!(inserted, Some(true));
    });
    assert!(
        srt.elements()
            .iter()
            .any(|e| !e.exiting && e.role == "table"),
        "insert_table must mount a 2D table in Live mode"
    );

    // CJK smart pairing (`『』`, `〈〉`, `‘’`) + empty-pair backspace + fence pair & atomic backspace.
    let mut prt = TestWorkbench::new()
        .with_file("pair.md", "")
        .open_markdown("pair.md")
        .live()
        .boot((960.0, 680.0), true);
    let pid = prt.active_doc();
    prt.focus_editor();

    for (open, close) in [("『", "』"), ("〈", "〉"), ("‘", "’")] {
        prt.press_key(Key::Text(open.to_owned()));
        assert_eq!(prt.doc_text(pid), format!("{open}{close}"));
        prt.press_key(Key::Backspace);
        assert_eq!(prt.doc_text(pid), "");
    }

    // In LiveWysiwyg, typing ``` + Enter creates the paired fence and opens the Z-axis
    // floating draft editor so the user is never stuck inside a locked empty code card.
    prt.press_key(Key::Text("`".to_owned()));
    prt.press_key(Key::Text("`".to_owned()));
    prt.press_key(Key::Text("`".to_owned()));
    assert_eq!(prt.doc_text(pid), "```");
    prt.press_key(Key::Enter);
    assert_eq!(prt.doc_text(pid), "```\n\n```");
    assert!(
        prt.has_key("rich-editor-dialog"),
        "creating a fenced code block in LiveWysiwyg should open the floating draft editor"
    );
    prt.press_key(Key::Escape);
    assert!(!prt.has_key("rich-editor-dialog"));

    // In RawSource, fenced-code auto-pairing + backtick non-pairing + atomic backspace run directly.
    let mut rrt = TestWorkbench::new()
        .with_file("raw_pair.md", "")
        .open_markdown("raw_pair.md")
        .live()
        .boot((960.0, 680.0), true);
    rrt.set_projection(ProjectionPolicy::RawSource);
    let rpid = rrt.active_doc();
    rrt.focus_editor();
    rrt.press_key(Key::Text("`".to_owned()));
    rrt.press_key(Key::Text("`".to_owned()));
    rrt.press_key(Key::Text("`".to_owned()));
    assert_eq!(rrt.doc_text(rpid), "```");
    rrt.press_key(Key::Enter);
    assert_eq!(rrt.doc_text(rpid), "```\n\n```");
    // Backtick inside fenced code block is NOT auto-paired.
    rrt.press_key(Key::Text("`".to_owned()));
    assert_eq!(rrt.doc_text(rpid), "```\n`\n```");
    rrt.press_key(Key::Backspace);
    assert_eq!(rrt.doc_text(rpid), "```\n\n```");
    // Atomic backspace on empty paired fence removes closer cleanly.
    rrt.press_key(Key::Backspace);
    assert_eq!(rrt.doc_text(rpid), "```");
}

#[test]
fn read_only_reading_mode_blocks_every_editing_entrypoint() {
    let md = concat!(
        "# Read Only Guard\n\n",
        "Editable prose with **bold**.\n\n",
        "- [ ] Unchecked task\n\n",
        "| A | B |\n",
        "| --- | --- |\n",
        "| 1 | 2 |\n\n",
        "```rust\n",
        "let x = 1;\n",
        "```\n",
    );
    let mut rt = TestWorkbench::new()
        .with_file("ro.md", md)
        .enable_all_plugins()
        .open_markdown("ro.md")
        .live()
        .boot((1080.0, 760.0), true);
    let doc_id = rt.active_doc();
    rt.focus_editor();

    // Create one undo step first in Live mode, then lock into Reading mode so Undo/Redo are also tested!
    rt.place_caret(0);
    rt.press_key(Key::Text("X".to_owned()));
    rt.press_key(Key::Backspace);
    assert_eq!(rt.doc_text(doc_id), md);

    rt.set_projection(ProjectionPolicy::Reading);
    rt.settle();
    let rev_before = rt.state.workspace.document(doc_id).unwrap().revision();
    let primary = platform_primary_mods();

    let assert_untouched = |rt: &TestRuntime, action: &str| {
        assert_eq!(
            rt.doc_text(doc_id),
            md,
            "Reading mode leaked mutation on {action}"
        );
        assert_eq!(
            rt.state.workspace.document(doc_id).unwrap().revision(),
            rev_before,
            "Reading mode advanced document revision on {action}"
        );
    };

    // Keyboard typing, deletion, enter, tab, formatting, heading, list, quote, link, task, format, cut, undo/redo.
    rt.place_caret(md.find("Editable").unwrap());
    rt.select_range(md.find("Editable").unwrap()..md.find("Editable").unwrap() + 8);

    let events: Vec<(&str, KeyEvent)> = vec![
        ("Key::Text", KeyEvent::from(Key::Text("NOPE".to_owned()))),
        ("Key::Enter", KeyEvent::from(Key::Enter)),
        ("Shift+Enter", shift_key(Key::Enter)),
        ("Key::Backspace", KeyEvent::from(Key::Backspace)),
        ("Key::Delete", KeyEvent::from(Key::Delete)),
        ("Key::Tab", KeyEvent::from(Key::Tab)),
        ("Shift+Tab", shift_key(Key::Tab)),
        ("Mod+B", cmd_key('b')),
        ("Mod+I", cmd_key('i')),
        ("Mod+E", cmd_key('e')),
        ("Mod+X", cmd_key('x')),
        ("Mod+Z", cmd_key('z')),
        ("Mod+Y", cmd_key('y')),
        ("Mod+Shift+Z", cmd_shift_key('z')),
        ("Mod+Shift+X", shortcut_shift_key('x')),
        ("Mod+Shift+H", shortcut_shift_key('h')),
        ("Mod+Shift+K", shortcut_shift_key('k')),
        ("Mod+Shift+7", shortcut_shift_key('7')),
        ("Mod+Shift+8", shortcut_shift_key('8')),
        ("Mod+Shift+9", shortcut_shift_key('9')),
        ("Mod+Shift+.", shortcut_shift_key('.')),
        (
            "Mod+Alt+1",
            KeyEvent {
                key: Key::Text("1".to_owned()),
                mods: Mods {
                    alt: true,
                    ..primary
                },
            },
        ),
        (
            "Mod+Enter",
            KeyEvent {
                key: Key::Enter,
                mods: primary,
            },
        ),
        (
            "Alt+Shift+F",
            KeyEvent {
                key: Key::Text("f".to_owned()),
                mods: Mods {
                    alt: true,
                    shift: true,
                    ..Mods::default()
                },
            },
        ),
    ];
    for (name, ev) in events {
        rt.press(ev);
        assert_untouched(&rt, name);
    }

    // IME preedit & commit blocked.
    rt.ime_frame(Ime::Enabled);
    rt.ime_frame(Ime::Preedit("禁止输入".to_owned(), None, Vec::new()));
    assert_eq!(rt.state.composition_text(), None);
    rt.ime_frame(Ime::Commit("禁止提交".to_owned()));
    assert_untouched(&rt, "IME Preedit+Commit");

    // Clipboard paste blocked.
    rt.paste("PASTED_TEXT");
    rt.step();
    assert_untouched(&rt, "paste");

    // Clicking task checkbox blocked.
    if let Some(cb) = rt.find_key_prefix("task-checkbox-") {
        rt.click_frame(&cb);
    }
    assert_untouched(&rt, "task-checkbox click");

    // Table corner ops hidden in Reading mode.
    assert!(rt.find_key_suffix("-corner-ops").is_none());

    // Direct WindowViewMut editing APIs blocked in Reading mode.
    rt.with_tx(|s, _| {
        let _ = s.route(MAIN_WINDOW_KEY, |w| {
            assert!(!w.insert_text("nope"));
            assert!(!w.smart_insert_text("nope"));
            assert!(!w.enter_interactive(false));
            assert!(!w.enter_interactive(true));
            assert!(!w.smart_backspace());
            assert!(!w.delete_forward());
            assert!(!w.insert_table(2, 2));
            assert!(!w.insert_code_block("rust"));
            assert!(!w.insert_math_block());
            assert!(!w.insert_horizontal_rule());
            assert!(!w.set_code_block_language("python"));
            assert!(!w.toggle_task_at_caret());
            assert!(!w.format_document());
        });
    });
    assert_untouched(&rt, "direct WindowViewMut mutators");
}

// ---------------------------------------------------------------------------
// Layer 3: Three-Mode Rendering Matrix (Live Preview, Raw Source, Reading)
// ---------------------------------------------------------------------------

#[test]
fn three_mode_rendering_verifies_all_block_and_inline_syntaxes() {
    // 1. Distinct superscript (+) vs subscript (-) vertical baseline offsets.
    let sup_off = baseline_offset_for_style(RunStyle::SUPERSCRIPT, 15.0, 24.0).unwrap();
    let sub_off = baseline_offset_for_style(RunStyle::SUBSCRIPT, 15.0, 24.0).unwrap();
    assert!(sup_off > 0.0 && sub_off < 0.0 && (sup_off - sub_off) > 4.0);

    // 2. Inline vs Display math mode & container prefix stripping.
    let math_probe = "Inline $a + b$ and \\(c + d\\) and display $$ E = mc^2 $$\n";
    let rope = Rope::from(math_probe);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let proj = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let blk = present_block(&rope, &tree, &proj, 0).unwrap();
    let spans = inline_math_spans(&rope, &blk.leaves[0].runs);
    assert_eq!(spans.len(), 3);
    assert!(!spans[0].display && !spans[1].display && spans[2].display);

    for nested_math in [
        "> $$\n> x^2 + y^2\n> = z^2\n> $$\n",
        "> \\[\n> a + b\n> = c\n> \\]\n",
        "- $$\n  \\alpha + \\beta\n  $$\n",
    ] {
        let r = Rope::from(nested_math);
        let t = SyntaxTree::parse(&r, DialectFlags::pica());
        let p = ViewportProjection::new(&r, &t, ProjectionPolicy::LiveWysiwyg, &[], None);
        let b = present_block(&r, &t, &p, 0).unwrap();
        let body = block_math_body_text(&r, &b.leaves[0].runs).expect("math body");
        assert!(
            !body.contains('>') && !body.starts_with("- "),
            "nested math container prefix leaked into body: {body:?}"
        );
    }

    // 3. Full document verified across Live Preview, Reading, and Raw Source modes!
    let md = concat!(
        "Setext Heading Title\n",
        "===\n\n",
        "[hidden-ref]: https://pica.dev\n\n",
        "<!-- hidden html comment -->\n\n",
        "- Bullet L1\n",
        "  - Bullet L2\n",
        "    - Bullet L3\n\n",
        "> Quote L1\n",
        "> > Quote L2\n",
        "> > > Quote L3\n\n",
        "> [!NOTE]- Folded Callout Title\n",
        "> SECRET_FOLDED_CALLOUT_BODY\n\n",
        "> [!TIP]+ Expanded Callout Title\n",
        "> VISIBLE_EXPANDED_CALLOUT_BODY\n\n",
        "Scripts x^2^ H~2~O, Entities &amp; &mdash; &copy; &#35; &#x1F600; and `&amp;`.\n\n",
        "SafeHTML <kbd>Ctrl</kbd>+<kbd>K</kbd> <u>under</u> <mark>hi</mark> <sup>2</sup> <sub>i</sub> a<br>b.\n\n",
        "    let indented_code = 42;\n\n",
        "| Col1 | Col2 |\n",
        "| :--- | ---: |\n",
        "| LineA<br>LineB<br />LineC | $x^2$ &mdash; [[term:Pica]] |\n",
        "| SingleLine | ![](thumb.png) |\n\n",
        ":::card Card Header\n",
        "Card **Bold** and *Italic* and `code` &mdash; text\n\n",
        "- Card list bullet\n",
        ":::\n\n",
        "*[Pica]: Markdown workbench.\n",
    );

    let (temp, mut state, ids) = TestWorkbench::new()
        .enable_all_plugins()
        .with_binary_files(&[("thumb.png", MINIMAL_PNG_BYTES)])
        .with_file("modes_matrix.md", md)
        .open_markdown("modes_matrix.md")
        .live()
        .into_state_and_ids();
    let doc_id = ids[0];
    state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .workspace_custom_syntax
        .block
        .push(CustomBlockRule::preset_card());

    let mut rt = TestRuntime::boot_app(Some(temp), state, (1120.0, 2200.0), true, false);
    settle_math_and_layout(&mut rt);

    // Park caret at the end (on glossary def) so Setext, refs, comments, entities, safe HTML,
    // and card are all unrevealed in Live mode.
    rt.place_caret(md.len());

    // --- A. LIVE PREVIEW MODE ---
    // Setext underline hidden in non-edit Live mode, revealed when caret enters Setext block.
    assert!(
        !rt.has_text("==="),
        "Live non-edit must hide Setext underline"
    );
    let setext_inside = md.find("Setext Heading").unwrap() + 3;
    rt.place_caret(setext_inside);
    assert!(
        rt.has_text("==="),
        "Live edit must reveal Setext underline when caret is inside heading"
    );
    rt.place_caret(md.len());

    // Hidden LinkRefDef & HTML comment collapse to 0px height (no ghost gaps).
    assert_eq!(
        rt.element_rect(&crate::view::block_key_for_window(rt.main_win(), doc_id, 2))[3],
        0.0,
        "LinkRefDef must collapse to 0px height in Live mode"
    );
    assert_eq!(
        rt.element_rect(&crate::view::block_key_for_window(rt.main_win(), doc_id, 4))[3],
        0.0,
        "HTML comment must collapse to 0px height in Live mode"
    );

    // Multi-level list bullet hierarchy (`•`, `◦`, `▪`) & strictly increasing indentation.
    assert!(has_exact_text(&rt, "•") && has_exact_text(&rt, "◦") && has_exact_text(&rt, "▪"));
    let b1 = find_text_rect(&rt, "Bullet L1");
    let b2 = find_text_rect(&rt, "Bullet L2");
    let b3 = find_text_rect(&rt, "Bullet L3");
    assert!(
        b2[0] > b1[0] + 10.0 && b3[0] > b2[0] + 10.0,
        "3-level bullets must indent monotonically: b1={b1:?}, b2={b2:?}, b3={b3:?}"
    );

    // Nested blockquote 3-level vertical indentation & left rail borders.
    let q1 = find_text_rect(&rt, "Quote L1");
    let q2 = find_text_rect(&rt, "Quote L2");
    let q3 = find_text_rect(&rt, "Quote L3");
    assert!(
        q2[0] > q1[0] + 10.0 && q3[0] > q2[0] + 10.0,
        "3-level blockquotes must indent monotonically: q1={q1:?}, q2={q2:?}, q3={q3:?}"
    );
    let bordered_quotes = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.border_color.is_some() && e.path.contains("document-scroll"))
        .count();
    assert!(
        bordered_quotes >= 3,
        "nested blockquotes & callouts must render left vertical bars"
    );

    // Callout folded (`[!NOTE]-`) vs expanded (`[!TIP]+`), plus interactive click toggle.
    assert!(!rt.has_text("SECRET_FOLDED_CALLOUT_BODY"));
    assert!(rt.has_text("VISIBLE_EXPANDED_CALLOUT_BODY"));
    let fold_key = rt
        .find_key_prefix("callout-fold-")
        .expect("callout fold toggle button");
    rt.click_frame(&fold_key);
    assert!(rt.has_text("SECRET_FOLDED_CALLOUT_BODY"));
    rt.click_frame(&fold_key);
    assert!(!rt.has_text("SECRET_FOLDED_CALLOUT_BODY"));

    // Scripts (`^`/`~` folded), HTML entities decoded (inline code stays literal `&amp;`).
    let scripts_text = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("Scripts ")))
        .and_then(|e| e.text)
        .expect("scripts & entities leaf");
    assert!(scripts_text.contains("x2 H2O"));
    assert!(scripts_text.contains("Entities & — © # 😀"));
    assert!(scripts_text.contains("and &amp;."));
    assert!(!scripts_text.contains("&mdash;"));

    // Safe inline HTML rendered natively without raw tags.
    let safe_text = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("SafeHTML ")))
        .and_then(|e| e.text)
        .expect("safe html leaf");
    assert!(safe_text.contains("Ctrl+K under hi 2 i a\nb."));
    assert!(!safe_text.contains("<kbd>") && !safe_text.contains("<br>"));

    // 4-space indented code hides 4 leading spaces.
    assert!(has_exact_text(&rt, "let indented_code = 42;"));

    // 2D table renders multiline `<br>` taller than single-line, glossary chip, and Cmd+A selection.
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.role == "table")
    );
    let multi_cell_key = rt.find_key_suffix("-r1-c0").expect("table r1-c0");
    let single_cell_key = rt.find_key_suffix("-r2-c0").expect("table r2-c0");
    let multi_rect = rt.element_rect(&multi_cell_key);
    let single_rect = rt.element_rect(&single_cell_key);
    assert!(
        multi_rect[3] > single_rect[3] + 12.0,
        "multiline <br> cell ({}) must be taller than single-line cell ({})",
        multi_rect[3],
        single_rect[3]
    );
    assert!(rt.has_key_prefix("glossary-term-"));

    rt.with_tx(|s, _| {
        s.select_all();
    });
    assert!(
        rt.elements()
            .iter()
            .filter(|e| !e.exiting
                && (e.role == "cell" || e.role == "columnheader")
                && e.item_selected)
            .count()
            >= 6,
        "cross-table Cmd+A selection must keep 2D table rendered with selected cells"
    );
    rt.place_caret(md.len());

    // Custom `:::card` body renders standard Markdown (no raw `**` or `&mdash;`) + list item.
    assert!(rt.elements().iter().any(|e| !e.exiting
        && e.text.as_deref().is_some_and(
            |t| t.contains("Card Bold and Italic and code — text") && !t.contains("**")
        )));
    assert!(rt.has_text("Card list bullet"));

    // --- B. READING MODE ---
    rt.set_projection(ProjectionPolicy::Reading);
    rt.place_caret(setext_inside); // Even with caret inside Setext, Reading keeps `===` hidden!
    settle_math_and_layout(&mut rt);

    assert!(
        !rt.has_text("==="),
        "Reading mode must keep Setext underline hidden"
    );
    assert_eq!(
        rt.element_rect(&crate::view::block_key_for_window(rt.main_win(), doc_id, 2))[3],
        0.0
    );
    assert_eq!(
        rt.element_rect(&crate::view::block_key_for_window(rt.main_win(), doc_id, 4))[3],
        0.0
    );
    assert!(has_exact_text(&rt, "•") && has_exact_text(&rt, "◦") && has_exact_text(&rt, "▪"));
    assert!(!rt.has_text("SECRET_FOLDED_CALLOUT_BODY"));
    assert!(rt.has_text("VISIBLE_EXPANDED_CALLOUT_BODY"));
    assert!(has_exact_text(&rt, "let indented_code = 42;"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.role == "table")
    );
    assert!(rt.has_text("Card Bold and Italic and code — text"));

    // --- C. RAW SOURCE MODE ---
    rt.set_projection(ProjectionPolicy::RawSource);
    rt.settle();

    assert!(rt.has_text("==="), "Raw Source must show Setext underline");
    assert!(rt.has_text("[hidden-ref]: https://pica.dev"));
    assert!(rt.has_text("<!-- hidden html comment -->"));
    assert!(rt.has_text("> [!NOTE]- Folded Callout Title"));
    assert!(rt.has_text("SECRET_FOLDED_CALLOUT_BODY"));
    assert!(rt.has_text("x^2^ H~2~O"));
    assert!(rt.has_text("&mdash;"));
    assert!(rt.has_text("<kbd>Ctrl</kbd>"));
    assert!(rt.has_text("    let indented_code = 42;"));
    assert!(rt.has_text("LineA<br>LineB<br />LineC"));
    assert!(rt.has_text(":::card Card Header"));
}

// ---------------------------------------------------------------------------
// Layer 3: Full `layout_audit` Matrix (Light/Dark x Wide/Narrow x CJK/En/Emoji)
// ---------------------------------------------------------------------------

#[test]
fn full_layout_audit_matrix_light_dark_wide_narrow_cjk_english_emoji_zero_violations() {
    let kitchen_sink = concat!(
        "---\n",
        "title: 全语法排版零违规审计 🦀\n",
        "tags: [markdown, cjk, emoji]\n",
        "---\n\n",
        "# 一级标题 Heading One 🦀\n\n",
        "Setext 二级标题 Title\n",
        "---\n\n",
        "[ref-link]: https://pica.dev\n\n",
        "<!-- 隐藏注释不应产生占位空隙 -->\n\n",
        "中英混排正文 **加粗重点**、*斜体*、~~删除线~~、==高亮==、`inline_code()`、",
        "x^2^ 与 H~2~O、&mdash; &copy; &#35; &#x1F600;、<kbd>Cmd</kbd>+<kbd>K</kbd> ",
        "<u>下划线</u> <mark>标记</mark>、家庭表情 👨‍👩‍👧‍👦、[[term:Pica]]、",
        "行内公式 $\\alpha + \\beta$ 与 \\(\\gamma^2\\)、单行公式 $$ E = mc^2 $$ 及脚注[^1][^2]。\n\n",
        "- 一级无序列表 🌲\n",
        "  - 二级嵌套无序列表 🌿\n",
        "    - 三级嵌套无序列表 🍃\n",
        "    - \n",
        "  1) 嵌套右括号有序一\n",
        "  2) 嵌套右括号有序二\n",
        "- [x] 已完成任务条目 ✅\n",
        "- [ ] 未完成任务条目 ⬜\n\n",
        "> 外层引用块 Quote L1\n",
        "> > 二层嵌套引用块 Quote L2\n",
        "> > > 三层嵌套引用块 Quote L3\n\n",
        "> [!WARNING] 外层警示 Callout\n",
        "> > [!NOTE]- 内层默认折叠 Callout\n",
        "> > 折叠正文内容\n\n",
        "> [!TIP]+ 默认展开 Callout 含公式\n",
        "> $$\n",
        "> \\sum_{k=1}^{n} k = \\frac{n(n+1)}{2} \\tag{1}\n",
        "> $$\n\n",
        "> ---\n\n",
        "\\[\n",
        "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n",
        "\\]\n\n",
        "| 模块 Module | 多行与富文本 | 公式与状态 |\n",
        "| :--- | :---: | ---: |\n",
        "| 表格 2D 🦀 | 第一行<br>第二行<br />第三行 | $O(n\\log n)$ |\n",
        "| 转义管道 | a\\|b 与 x^2^ H~2~O | \\(a^2 + b^2\\) |\n",
        "| 媒体与术语 | ![](thumb.png) [[term:Pica]] | [Docs](https://pica.dev) |\n\n",
        "<details open>\n",
        "<summary>展开详情 Summary &mdash; 详情</summary>\n",
        "**粗体** 与 `code` 及 <kbd>Esc</kbd>。\n",
        "</details>\n\n",
        "```rust\n",
        "fn audit_zero_violations() -> &'static str {\n",
        "    \"你好 Pica 🦀\"\n",
        "}\n",
        "```\n\n",
        "    let four_space_indented = 2026;\n\n",
        ":::card 自定义卡片 Card 🎴\n",
        "卡片内 **加粗**、*斜体*、`code` &mdash; 标准 Markdown。\n\n",
        "- 卡片列表项\n",
        ":::\n\n",
        ":::fold 自定义折叠块\n",
        "折叠隐藏正文。\n",
        ":::\n\n",
        ":::columns\n",
        "左列 **内容** 🦀\n\n",
        "---\n\n",
        "右列 *内容* 🙂\n",
        ":::\n\n",
        "[^1]: 第一条中文脚注 🙂。\n",
        "[^2]: Second English footnote.\n\n",
        "*[Pica]: Native Markdown workbench.\n",
    );

    for (label, dark, viewport) in [
        ("light-wide-1440x900", false, (1440.0, 900.0)),
        ("dark-wide-1440x900", true, (1440.0, 900.0)),
        ("light-narrow-640x760", false, (640.0, 760.0)),
        ("dark-narrow-640x760", true, (640.0, 760.0)),
    ] {
        let (temp, mut state, _) = TestWorkbench::new()
            .enable_all_plugins()
            .with_binary_files(&[("thumb.png", MINIMAL_PNG_BYTES)])
            .with_file("matrix_audit.md", kitchen_sink)
            .with_settings(move |s| {
                s.appearance.theme = if dark {
                    ThemeSetting::Dark
                } else {
                    ThemeSetting::Light
                };
            })
            .open_markdown("matrix_audit.md")
            .live()
            .into_state_and_ids();
        let rules = &mut state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .workspace_custom_syntax
            .block;
        rules.push(CustomBlockRule::preset_card());
        rules.push(CustomBlockRule::preset_fold());
        rules.push(CustomBlockRule::preset_columns());

        let mut rt = TestRuntime::boot_app(Some(temp), state, viewport, dark, true);
        settle_math_and_layout(&mut rt);

        let live_report = audit_runtime(&rt);
        live_report.assert_clean(&format!("matrix-audit-{label}-live"));
        assert!(live_report.checked_blocks >= 8);
        assert!(live_report.checked_tables >= 1);

        rt.set_projection(ProjectionPolicy::Reading);
        settle_math_and_layout(&mut rt);
        audit_runtime(&rt).assert_clean(&format!("matrix-audit-{label}-reading"));

        rt.set_projection(ProjectionPolicy::RawSource);
        settle_math_and_layout(&mut rt);
        audit_runtime(&rt).assert_clean(&format!("matrix-audit-{label}-raw"));
    }
}
