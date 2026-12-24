//! End-to-end regressions for the workbench's Rune runtime input wiring.
//!
//! These tests inject Rune's public headless events. They verify Rune's event
//! routing and Pica's handlers, not a platform's OS input-method implementation.
//! Secondary native windows opened through the production toolbar are driven by
//! [`Runtime::with_window`], so key, IME and paste events carry a real Rune
//! window key and must reach only the pane of the emitting window.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_workspace::DocumentId;
use rune::{Ime, Key, KeyEvent, Mods, clipboard};

use crate::input;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchRead};
use crate::test_support::{
    FRAME_DT, TestRuntime, TestWorkbench, cmd_key, cmd_shift_key, shift_key,
};
use crate::view::EDITOR_KEY;

fn boot_input_docs(documents: &[(&str, &str)], active: usize) -> (TestRuntime, Vec<DocumentId>) {
    let mut wb = TestWorkbench::new().with_files(documents);
    for (rel, _) in documents {
        wb = wb.open_markdown(rel);
    }
    let (temp, mut state, ids) = wb.into_state_and_ids();
    assert!(state.activate(ids[active]));
    let mut rt = TestRuntime::boot_ime_app_from(Some(temp), state, (900.0, 650.0), true);
    rt.use_clipboard(&clipboard::memory());
    // The app runtime must carry a real Rune window key; the fallback in
    // `WindowHost::event_key` is not what these tests exercise.
    assert_eq!(rt.window_key(), Some(MAIN_WINDOW_KEY));
    rt.update(|_, tx| assert_eq!(tx.window_key(), Some(MAIN_WINDOW_KEY)));
    rt.focus_editor();
    assert!(rt.element(EDITOR_KEY).focused);
    (rt, ids)
}

fn boot_single(source: &str) -> (TestRuntime, DocumentId) {
    let (rt, ids) = boot_input_docs(&[("note.md", source)], 0);
    (rt, ids[0])
}

fn open_second_window(rt: &mut TestRuntime, relative: &str) -> String {
    rt.open_navigation();
    rt.click_frame(crate::window::NEW_WINDOW_KEY);
    let keys = rt.shared_window_keys();
    assert_eq!(keys.len(), 1, "exactly one secondary window: {keys:?}");
    let key = keys[0].to_owned();
    assert_ne!(
        key, MAIN_WINDOW_KEY,
        "Rune reports the secondary window's own key"
    );
    let row_key = crate::files_panel::row_key(&rt.state.workspace.resolve(relative).unwrap());
    rt.with_window(&key, |window| {
        window.frame(FRAME_DT);
        if window.find(&row_key).is_none() {
            window.click("activity-files");
            window.frame(FRAME_DT);
        }
        window.click(&row_key);
    })
    .expect("secondary window stays open");
    key
}

fn window_view<'a>(rt: &'a TestRuntime, key: &str) -> crate::state::WindowView<'a> {
    rt.state
        .view(Some(key))
        .expect("the Rune window key maps to workbench state")
}

fn window_selection(rt: &TestRuntime, key: &str, id: DocumentId) -> (usize, usize) {
    let view = window_view(rt, key);
    let (_, pane) = view.document_and_pane(id).unwrap();
    let sel = pane.selections().primary();
    (sel.anchor.get(), sel.head.get())
}

fn window_composition(rt: &TestRuntime, key: &str) -> Option<String> {
    window_view(rt, key).composition_text().map(str::to_owned)
}

fn scroll_down_and_settle(rt: &mut TestRuntime, notches: usize, delta_per_notch: f32) -> f32 {
    rt.scroll_wheel("document-scroll", notches, -delta_per_notch);
    for _ in 0..50 {
        rt.frame(0.1);
    }
    rt.main_win().editor_scroll_y.get()
}

fn first_visible_non_blank_block(rt: &TestRuntime, doc_id: DocumentId) -> Option<(String, f32)> {
    let doc = rt.state.workspace.document(doc_id)?;
    let elements = rt.elements();
    let scroll_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("document-scroll"))?
        .rect;
    let (top, bottom) = (scroll_rect[1], scroll_rect[1] + scroll_rect[3]);
    let prefix = if doc.syntax().top_level_count() > 64 {
        format!("vrow-{doc_id:?}-")
    } else {
        format!("block-{doc_id:?}-")
    };
    let tbl = rt.main_win().virtual_height_table.borrow();
    let mut best: Option<(usize, String, f32)> = None;
    for el in &elements {
        let Some(key) = el.key.as_deref() else {
            continue;
        };
        let Some(tail) = key.strip_prefix(&prefix) else {
            continue;
        };
        let Some(idx) = (if let Some(sid_s) = tail.strip_prefix('s') {
            sid_s
                .parse::<u64>()
                .ok()
                .and_then(|sid| tbl.block_index_of(doc_id, sid))
        } else {
            tail.parse::<usize>().ok()
        }) else {
            continue;
        };
        if doc.syntax().top_level_kind(idx) == Some(pica_markdown::SyntaxKind::BlankLines) {
            continue;
        }
        let [_, y, w, h] = el.rect;
        if w <= 0.0 || h <= 0.0 || y + h <= top + 0.5 || y >= bottom {
            continue;
        }
        if best.as_ref().is_none_or(|(best_idx, _, _)| idx < *best_idx) {
            best = Some((idx, key.to_owned(), y - top));
        }
    }
    best.map(|(_, key, rel_y)| (key, rel_y))
}

fn block_rel_y(rt: &TestRuntime, key: &str) -> Option<f32> {
    let elements = rt.elements();
    let scroll_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("document-scroll"))?
        .rect;
    let el = elements.iter().find(|e| e.key.as_deref() == Some(key))?;
    Some(el.rect[1] - scroll_rect[1])
}

#[test]
fn focused_editor_routes_typing_arrows_selection_history_and_save() {
    let (mut rt, id) = boot_single("ac");

    rt.press_key(Key::Text("b".to_owned()));
    assert_eq!(rt.active_text(), "bac");
    assert_eq!(rt.selection(id), (1, 1));

    for _ in 0..3 {
        rt.press_key(Key::Right);
    }
    assert_eq!(rt.selection(id), (3, 3));
    rt.press(shift_key(Key::Left));
    assert_eq!(rt.selection(id), (3, 2));
    assert_eq!(rt.state.selected_text().as_deref(), Some("c"));
    assert_eq!(rt.active_text(), "bac", "selection is not an edit");

    rt.press_key(Key::Right);
    assert_eq!(rt.selection(id), (3, 3));
    assert_eq!(rt.state.selected_text(), None);
    rt.press_key(Key::Left);
    rt.press_key(Key::Left);
    assert_eq!(rt.selection(id), (1, 1));

    rt.press(shift_key(Key::Right));
    assert_eq!(rt.selection(id), (1, 2));
    assert_eq!(rt.state.selected_text().as_deref(), Some("a"));
    rt.press_key(Key::Left);
    assert_eq!(rt.selection(id), (1, 1));
    assert_eq!(rt.state.selected_text(), None);

    rt.press_cmd('z');
    assert_eq!(rt.active_text(), "ac");
    rt.press_cmd('y');
    assert_eq!(rt.active_text(), "bac");
    rt.press_cmd('z');
    rt.press(cmd_shift_key('z'));
    assert_eq!(rt.active_text(), "bac");
    assert!(rt.state.is_dirty());

    rt.press_cmd('s');
    rt.wait_for_saves();
    assert!(!rt.state.is_dirty());
    assert_eq!(
        fs::read_to_string(rt.root().join("note.md")).unwrap(),
        "bac"
    );
    assert_eq!(rt.state.status(), Some("Saved note.md"));
    assert_eq!(
        rt.element("status-message").text.as_deref(),
        Some("Saved note.md")
    );
    assert!(rt.element(EDITOR_KEY).focused);

    // Replace all with CJK/emoji, Enter, Backspace, undo/redo, and save UTF-8.
    rt.state.select_all();
    rt.press_key(Key::Text("你🙂".to_owned()));
    assert_eq!(rt.active_text(), "你🙂");
    rt.press_key(Key::Enter);
    rt.press_key(Key::Text("next".to_owned()));
    assert_eq!(rt.active_text(), "你🙂\nnext");
    rt.press_key(Key::Backspace);
    assert_eq!(rt.active_text(), "你🙂\nnex");
    rt.press_cmd('z');
    assert_eq!(rt.active_text(), "你🙂\nnext");
    rt.press(cmd_shift_key('z'));
    assert_eq!(rt.active_text(), "你🙂\nnex");
    assert!(rt.state.is_dirty());
    rt.press_cmd('s');
    rt.wait_for_saves();
    assert!(!rt.state.is_dirty());
    assert_eq!(
        fs::read_to_string(rt.root().join("note.md")).unwrap(),
        "你🙂\nnex"
    );
}

#[test]
fn runtime_preserves_graphemes_and_crlf_across_editing_and_save() {
    let (mut rt, ids) = boot_input_docs(
        &[(
            "unicode.md",
            "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂",
        )],
        0,
    );
    let id = ids[0];
    let original_revision = rt.state.document_revision(id).unwrap();
    assert_eq!(original_revision.get(), 0);

    rt.select_range(3..28);
    assert_eq!(
        rt.state.selected_text().as_deref(),
        Some("👨\u{200d}👩\u{200d}👧\u{200d}👦")
    );
    rt.press_key(Key::Right);
    assert_eq!(rt.selection(id), (28, 28));

    // Next Right crosses e + COMBINING ACUTE ACCENT as one grapheme, then CRLF.
    rt.press_key(Key::Right);
    assert_eq!(rt.selection(id), (31, 31));
    rt.press_key(Key::Right);
    assert_eq!(rt.selection(id), (33, 33));
    rt.press_key(Key::Text("新🙂e\u{301}".to_owned()));
    assert_eq!(
        rt.active_text(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n新🙂e\u{301}尾🙂"
    );

    rt.press_cmd('z');
    assert_eq!(
        rt.active_text(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂"
    );
    assert_eq!(
        rt.state.document_revision(id),
        Some(original_revision),
        "undo restores the saved snapshot revision, not a newly allocated revision"
    );
    rt.press_cmd('y');
    rt.press_cmd('s');
    rt.wait_for_saves();
    assert_eq!(
        fs::read(rt.root().join("unicode.md")).unwrap(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n新🙂e\u{301}尾🙂".as_bytes()
    );

    // Exercise Enter on the unchanged CRLF buffer after undo restored its revision zero.
    rt.press_cmd('z');
    assert_eq!(rt.state.document_revision(id), Some(original_revision));
    assert_eq!(
        rt.active_text(),
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂"
    );
    rt.place_caret(3);
    rt.press_key(Key::Enter);
    assert_eq!(
        rt.active_text(),
        "中\r\n👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂"
    );
    rt.press_cmd('s');
    rt.wait_for_saves();
    assert_eq!(
        fs::read(rt.root().join("unicode.md")).unwrap(),
        "中\r\n👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}\r\n尾🙂".as_bytes()
    );
}

#[test]
fn app_runtime_ime_preedit_is_transient_commit_is_single_and_disabled_cancels() {
    let (mut rt, ids) = boot_input_docs(&[("ime.md", "原🙂")], 0);
    let id = ids[0];
    let revision = rt.state.document_revision(id).unwrap();

    rt.ime_frame(Ime::Enabled);
    rt.ime_frame(Ime::Preedit("にほ".to_owned(), Some((0, 6)), Vec::new()));
    assert_eq!(rt.state.composition_text(), Some("にほ"));
    assert_eq!(rt.active_text(), "原🙂");
    assert_eq!(rt.state.document_revision(id), Some(revision));
    assert!(!rt.state.is_dirty());
    assert_eq!(
        rt.state.document_and_pane(id).unwrap().1.marked_range(),
        Some(BufferOffset::ZERO..BufferOffset::ZERO)
    );
    assert!(rt.has_text("にほ"), "the real view draws transient preedit");

    // Rune owns the confirmation key while composing; it must not insert a newline.
    rt.press_key(Key::Enter);
    assert_eq!(rt.active_text(), "原🙂");
    rt.ime_frame(Ime::Preedit(String::new(), None, Vec::new()));
    rt.ime_frame(Ime::Commit(
        "日本👨\u{200d}👩\u{200d}👧\u{200d}👦".to_owned(),
    ));
    rt.ime_frame(Ime::Disabled);
    assert_eq!(rt.state.composition_text(), None);
    assert_eq!(rt.active_text(), "日本👨\u{200d}👩\u{200d}👧\u{200d}👦原🙂");
    let committed_revision = rt.state.document_revision(id).unwrap();
    assert_eq!(committed_revision.get(), revision.get() + 1);
    assert_eq!(
        rt.state.document_and_pane(id).unwrap().1.marked_range(),
        None
    );
    assert!(!rt.has_text("にほ"));

    rt.ime_frame(Ime::Preedit("草稿e\u{301}".to_owned(), None, Vec::new()));
    let before_disabled = rt.state.document_revision(id).unwrap();
    rt.ime_frame(Ime::Disabled);
    assert_eq!(rt.state.composition_text(), None);
    assert_eq!(rt.state.document_revision(id), Some(before_disabled));
    assert_eq!(rt.active_text(), "日本👨\u{200d}👩\u{200d}👧\u{200d}👦原🙂");
    rt.press_key(Key::Text("!".to_owned()));
    assert_eq!(
        rt.active_text(),
        "日本👨\u{200d}👩\u{200d}👧\u{200d}👦!原🙂",
        "Disabled must not swallow later ordinary typing"
    );
    assert_eq!(
        rt.state.document_revision(id).unwrap().get(),
        committed_revision.get() + 1
    );
}

#[test]
fn memory_clipboard_copy_cut_and_command_paste_reach_the_root_once() {
    let (mut rt, ids) = boot_input_docs(&[("clipboard.md", "copy 中文👨\u{200d}👩e\u{301}")], 0);
    let id = ids[0];
    let board = clipboard::memory();
    rt.use_clipboard(&board);
    for _ in 0..5 {
        rt.press_key(Key::Right);
    }
    assert_eq!(rt.selection(id), (5, 5));

    rt.select_range(5..11);
    assert_eq!(rt.state.selected_text().as_deref(), Some("中文"));
    rt.press_cmd('c');
    assert_eq!(board.text().as_deref().map(String::as_str), Some("中文"));
    assert_eq!(rt.active_text(), "copy 中文👨\u{200d}👩e\u{301}");

    rt.press_key(Key::Left);
    assert_eq!(rt.selection(id), (5, 5));
    assert_eq!(rt.state.selected_text(), None);
    rt.select_range(0..4);
    assert_eq!(rt.state.selected_text().as_deref(), Some("copy"));
    rt.press_cmd('x');
    assert_eq!(board.text().as_deref().map(String::as_str), Some("copy"));
    assert_eq!(rt.active_text(), " 中文👨\u{200d}👩e\u{301}");

    board.set_text("粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}");
    rt.press_cmd('v');
    rt.step();
    assert_eq!(
        rt.active_text(),
        "粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301} 中文👨\u{200d}👩e\u{301}"
    );
    rt.step();
    assert_eq!(
        rt.active_text(),
        "粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301} 中文👨\u{200d}👩e\u{301}"
    );
    assert_eq!(
        rt.selection(id).0,
        "粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}".len()
    );

    // Cmd+A -> Cmd+C -> Cmd+X -> direct root paste replaces full buffer cleanly.
    rt.press_cmd('a');
    rt.press_cmd('c');
    assert_eq!(
        board.text().as_deref().map(String::as_str),
        Some("粘贴👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301} 中文👨\u{200d}👩e\u{301}")
    );
    rt.press_cmd('x');
    assert_eq!(rt.active_text(), "");
    rt.paste("粘贴🙂");
    rt.step();
    assert_eq!(rt.active_text(), "粘贴🙂");
}

#[test]
fn modifier_chords_never_become_document_text() {
    let (mut rt, _) = boot_input_docs(&[("chords.md", "same")], 0);
    let modifiers = [
        Mods {
            cmd: true,
            ..Mods::default()
        },
        Mods {
            ctrl: true,
            ..Mods::default()
        },
        Mods {
            alt: true,
            ..Mods::default()
        },
        Mods {
            logo: true,
            ..Mods::default()
        },
        Mods {
            ctrl: true,
            alt: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            alt: true,
            ..Mods::default()
        },
    ];
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    for mods in modifiers {
        let active = rt.active_doc();
        if rt.selection(active) != (0, 0) {
            rt.place_caret(0);
        }
        for key in [
            Key::Text("LEAK".to_owned()),
            Key::Enter,
            Key::Backspace,
            Key::Delete,
        ] {
            rt.press(KeyEvent { key, mods });
            assert_eq!(rt.active_text(), "same", "leaked chord with {mods:?}");
            assert_eq!(rt.selection(active), (0, 0));
        }
        let horizontal_motion = mods.alt || (!mac && mods.ctrl) || (mac && mods.cmd);
        for (key, expected) in [
            (Key::Left, (0, 0)),
            (Key::Right, if horizontal_motion { (4, 4) } else { (0, 0) }),
        ] {
            rt.press(KeyEvent { key, mods });
            assert_eq!(rt.active_text(), "same", "leaked chord with {mods:?}");
            assert_eq!(rt.selection(active), expected);
        }
    }
    let active = rt.active_doc();
    if rt.selection(active) != (0, 0) {
        rt.place_caret(0);
    }
    for event in [
        cmd_key('q'),
        cmd_shift_key('u'),
        cmd_shift_key('v'),
        KeyEvent::from(Key::Tab),
    ] {
        rt.press(event);
        assert_eq!(rt.active_text(), "same");
        assert_eq!(rt.selection(active), (0, 0));
    }
    for (key, expected) in [
        (Key::Up, (0, 0)),
        (Key::Down, (4, 4)),
        (Key::Home, (0, 0)),
        (Key::End, (4, 4)),
    ] {
        rt.press_key(key);
        assert_eq!(rt.active_text(), "same");
        assert_eq!(rt.selection(active), expected);
    }
    assert!(!rt.state.is_dirty());
}

#[test]
fn pointer_tab_and_projection_clicks_keep_each_pane_independent() {
    let (mut rt, ids) = boot_input_docs(
        &[
            ("first.md", "first *强调🙂*"),
            ("second.md", "second *二层*"),
        ],
        0,
    );
    let [first, second] = ids[..] else {
        unreachable!()
    };
    let tab = |id: DocumentId| format!("tab-{id:?}");
    let close = |id: DocumentId| format!("close-{id:?}");

    rt.press_cmd('a');
    rt.click_frame("projection-control");
    rt.pointer_click("projection-live");
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(rt.state.selected_text().as_deref(), Some("first *强调🙂*"));

    rt.pointer_click(&tab(second));
    assert_eq!(rt.active_doc(), second);
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::RawSource));
    assert_eq!(rt.state.selected_text(), None);
    assert_eq!(rt.selection(second), (0, 0));
    assert_eq!(rt.selection(first).1, rt.doc_text(first).len());
    assert!(rt.element(EDITOR_KEY).focused);

    rt.press_key(Key::Text("二".to_owned()));
    assert_eq!(rt.doc_text(second), "二second *二层*");
    assert_eq!(rt.doc_text(first), "first *强调🙂*");

    rt.pointer_click(&tab(first));
    assert_eq!(rt.active_doc(), first);
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(rt.state.selected_text().as_deref(), Some("first *强调🙂*"));
    assert_eq!(rt.selection(second), (3, 3));
    assert_eq!(
        rt.element("projection-control").label.as_deref(),
        Some("Live preview, selected")
    );
    assert_eq!(
        rt.state
            .workspace()
            .document(first)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    assert_eq!(
        rt.state
            .workspace()
            .document(second)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );

    rt.pointer_click(&tab(second));
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::RawSource));
    assert_eq!(rt.selection(second), (3, 3));
    assert_eq!(rt.doc_text(second), "二second *二层*");
    assert_eq!(
        rt.element("projection-control").label.as_deref(),
        Some("Source, selected")
    );
    assert!(rt.has_key(&close(first)));
}

#[test]
fn dirty_close_click_keeps_the_real_view_until_save_then_closes() {
    let (mut rt, ids) = boot_input_docs(&[("first.md", "first"), ("dirty.md", "saved")], 1);
    let [first, dirty] = ids[..] else {
        unreachable!()
    };
    rt.main_win_mut()
        .settings_panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(rt.main_win_mut().settings_panel.save());
    let tab = format!("tab-{dirty:?}");
    let close = format!("close-{dirty:?}");

    rt.press_key(Key::Text("draft".to_owned()));
    assert!(rt.state.is_dirty());
    rt.pointer_click(&close);
    assert_eq!(rt.active_doc(), dirty);
    assert_eq!(rt.state.tabs().tabs(), &[first, dirty]);
    assert_eq!(rt.doc_text(dirty), "draftsaved");
    assert_eq!(
        fs::read_to_string(rt.root().join("dirty.md")).unwrap(),
        "saved"
    );
    assert_eq!(
        rt.element("status-message").text.as_deref(),
        Some("save changes before closing: dirty.md")
    );
    assert_eq!(rt.element("document-status").role, "status");
    assert!(rt.main_win().sub.unsaved_prompt.is_some());
    assert!(rt.has_key("unsaved-prompt-cancel"));
    rt.pointer_click("unsaved-prompt-cancel");
    assert!(rt.has_key(&tab));
    assert!(rt.has_key(EDITOR_KEY));

    rt.pointer_click(&tab);
    assert!(rt.element(EDITOR_KEY).focused);
    rt.press_cmd('s');
    rt.wait_for_saves();
    assert!(!rt.state.is_dirty());
    assert_eq!(
        fs::read_to_string(rt.root().join("dirty.md")).unwrap(),
        "draftsaved"
    );
    rt.pointer_click(&close);
    assert_eq!(rt.active_doc(), first);
    assert_eq!(rt.state.tabs().tabs(), &[first]);
    assert_eq!(rt.state.document_text(dirty), None);
    rt.settle();
    assert!(!rt.has_key(&tab));
    assert!(!rt.has_key(&close));
    assert_eq!(
        rt.element("document-title").text.as_deref(),
        Some("first.md")
    );
}

#[test]
fn secondary_window_keys_ime_and_paste_edit_only_the_emitting_window() {
    let (mut rt, ids) = boot_input_docs(&[("shared.md", "start")], 0);
    let id = ids[0];
    let key = open_second_window(&mut rt, "shared.md");
    assert_eq!(
        window_view(&rt, MAIN_WINDOW_KEY).active_document(),
        Some(id)
    );
    assert_eq!(window_view(&rt, &key).active_document(), Some(id));
    assert_eq!(
        rt.state
            .workspace()
            .document(id)
            .unwrap()
            .pane_ids()
            .count(),
        2,
        "both native windows attach their own pane to the shared session"
    );

    for _ in 0..5 {
        rt.press_key(Key::Right);
    }
    assert_eq!(rt.selection(id), (5, 5));
    assert_eq!(window_selection(&rt, &key, id), (0, 0));

    rt.with_window(&key, |window| {
        window.click(EDITOR_KEY);
        assert_eq!(window.window_key(), Some(key.as_str()));
        window.update(|_, tx| assert_eq!(tx.window_key(), Some(key.as_str())));
        window.key(Key::Text("副🙂".to_owned()).into());
        window.frame(FRAME_DT);
    })
    .expect("secondary window stays open");
    assert_eq!(rt.doc_text(id), "副🙂start");
    assert_eq!(window_selection(&rt, &key, id), (7, 7));
    assert_eq!(
        rt.selection(id),
        (12, 12),
        "the primary pane only maps through the peer edit; it does not become the committing pane"
    );
    assert_eq!(window_view(&rt, &key).document_is_dirty(id), Some(true));

    rt.with_window(&key, |window| {
        window.ime(Ime::Preedit("かな".to_owned(), None, Vec::new()));
        window.frame(FRAME_DT);
    })
    .expect("secondary window stays open");
    assert_eq!(window_composition(&rt, &key).as_deref(), Some("かな"));
    assert_eq!(window_composition(&rt, MAIN_WINDOW_KEY), None);
    assert_eq!(rt.doc_text(id), "副🙂start");
    rt.with_window(&key, |window| {
        window.ime(Ime::Commit("仮名e\u{301}".to_owned()));
        window.frame(FRAME_DT);
    })
    .expect("secondary window stays open");
    assert_eq!(window_composition(&rt, &key), None);
    assert_eq!(rt.doc_text(id), "副🙂仮名e\u{301}start");
    assert_eq!(window_selection(&rt, &key, id), (16, 16));
    assert_eq!(rt.selection(id), (21, 21));

    rt.with_window(&key, |window| {
        window.paste("贴🙂");
        window.frame(FRAME_DT);
        window.frame(FRAME_DT);
    })
    .expect("secondary window stays open");
    assert_eq!(rt.doc_text(id), "副🙂仮名e\u{301}贴🙂start");
    assert_eq!(window_selection(&rt, &key, id), (23, 23));
    assert_eq!(rt.selection(id), (28, 28));

    rt.click(EDITOR_KEY);
    assert!(rt.element(EDITOR_KEY).focused);
    rt.press_key(Key::Text("主".to_owned()));
    assert_eq!(rt.doc_text(id), "副🙂仮名e\u{301}贴🙂start主");
    assert_eq!(rt.selection(id), (31, 31));
    assert_eq!(
        window_selection(&rt, &key, id),
        (23, 23),
        "the secondary pane keeps its own caret"
    );
}

#[test]
fn unknown_window_keys_are_refused_instead_of_falling_back_to_main() {
    let (mut rt, ids) = boot_input_docs(&[("note.md", "safe")], 0);
    let id = ids[0];
    let key = open_second_window(&mut rt, "note.md");
    let before = rt.state.document_revision(id);
    assert_eq!(rt.selection(id), (0, 0));
    rt.state.route(&key, |window| {
        assert!(window.select_buffer_range(BufferOffset::new(4)..BufferOffset::new(4), false));
    });
    assert_eq!(window_selection(&rt, &key, id), (4, 4));
    assert_eq!(
        rt.state
            .workspace()
            .document(id)
            .unwrap()
            .pane_ids()
            .count(),
        2
    );

    rt.with_window(&key, |window| {
        window.set_window_key(Some("missing-window"));
        window.update(|state, tx| {
            assert_eq!(tx.window_key(), Some("missing-window"));
            assert!(!input::key(state, &Key::Text("泄漏".to_owned()).into(), tx));
            assert!(!input::ime(
                state,
                &Ime::Preedit("もれ".to_owned(), None, Vec::new()),
                tx
            ));
            assert!(!input::ime(state, &Ime::Commit("漏れ".to_owned()), tx));
            input::paste(state, "貼れ", tx);
        });
        window.frame(FRAME_DT);
        assert_eq!(window.state.document_revision(id), before);
        assert_eq!(window.state.document_text(id).as_deref(), Some("safe"));
        assert_eq!(window.state.composition_text(), None);

        window.set_window_key(Some(key.as_str()));
        window.update(|state, tx| {
            assert!(!tx.text_focused());
            assert!(input::key(state, &Key::Text("X".to_owned()).into(), tx));
        });
        window.frame(FRAME_DT);
    })
    .expect("secondary window stays open");
    assert_eq!(rt.doc_text(id), "safeX");
    assert_eq!(window_selection(&rt, &key, id), (5, 5));
    assert_eq!(
        rt.selection(id),
        (0, 0),
        "the primary pane is not the committing pane and its caret maps through only"
    );
    assert_eq!(window_composition(&rt, &key), None);
    assert_eq!(window_composition(&rt, MAIN_WINDOW_KEY), None);
    assert_ne!(rt.state.document_revision(id), before);
}

#[test]
fn runtime_key_text_during_active_ime_preedit_freezes_smart_pair_and_commits_once() {
    for policy in [ProjectionPolicy::RawSource, ProjectionPolicy::LiveWysiwyg] {
        let (mut rt, ids) = boot_input_docs(&[("ime_pair.md", "()")], 0);
        let id = ids[0];
        rt.set_projection(policy);
        rt.place_caret(1);

        rt.ime_frame(Ime::Enabled);
        rt.ime_frame(Ime::Preedit("か🙂".to_owned(), Some((0, 7)), Vec::new()));
        assert_eq!(rt.state.composition_text(), Some("か🙂"));
        assert_eq!(
            rt.state.document_and_pane(id).unwrap().1.marked_range(),
            Some(BufferOffset::new(1)..BufferOffset::new(1))
        );

        rt.press_key(Key::Text("(".to_owned()));
        assert_eq!(
            rt.active_text(),
            "(()",
            "{policy:?}: Key::Text delimiter during active IME preedit must not auto-pair"
        );
        assert_eq!(rt.state.composition_text(), None);
        assert_eq!(
            rt.state.document_and_pane(id).unwrap().1.marked_range(),
            None
        );

        rt.ime_frame(Ime::Preedit("星".to_owned(), None, Vec::new()));
        rt.press_key(Key::Text("*".to_owned()));
        assert_eq!(
            rt.active_text(),
            "((*)",
            "{policy:?}: Markdown delimiter during active IME preedit must not auto-pair"
        );
        assert_eq!(rt.state.composition_text(), None);

        rt.ime_frame(Ime::Preedit("消".to_owned(), None, Vec::new()));
        rt.ime_frame(Ime::Disabled);
        assert_eq!(rt.state.composition_text(), None);
        assert_eq!(rt.active_text(), "((*)");
        rt.press_key(Key::Text("[".to_owned()));
        assert_eq!(
            rt.active_text(),
            "((*[])",
            "{policy:?}: after Disabled cancels IME, normal auto-pair resumes"
        );

        rt.ime_frame(Ime::Preedit("取".to_owned(), None, Vec::new()));
        assert_eq!(rt.state.composition_text(), Some("取"));
        rt.update(|state, tx| {
            assert!(input::key(state, &KeyEvent::from(Key::Escape), tx));
        });
        assert_eq!(rt.state.composition_text(), None);
        assert_eq!(rt.active_text(), "((*[])");
    }
}

#[test]
fn motion_keys_move_logical_rows_and_words_without_splitting_unicode() {
    let (mut rt, id) = boot_single("alpha🙂\n短\nlast");
    rt.press_key(Key::Text("尾".to_owned()));
    rt.press_key(Key::Down);
    assert_eq!(rt.state.selected_text(), None);
    assert!(
        rt.settle_pick(|r| r
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .selections()
            .primary()
            .head
            .get()
            == 16),
        "Down never landed at byte 16"
    );
    rt.press(KeyEvent {
        key: Key::Right,
        mods: Mods {
            ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
            alt: cfg!(any(target_os = "macos", target_os = "ios")),
            shift: true,
            ..Mods::default()
        },
    });
    assert_eq!(rt.state.selected_text().as_deref(), Some("\nlast"));
    rt.press_key(Key::Home);
    rt.press(shift_key(Key::End));
    assert_eq!(rt.state.selected_text().as_deref(), Some("last"));
    rt.press(KeyEvent {
        key: Key::Up,
        mods: Mods {
            cmd: cfg!(any(target_os = "macos", target_os = "ios")),
            ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
            ..Mods::default()
        },
    });
    rt.press_key(Key::Right);
    rt.press_key(Key::Backspace);
    assert_eq!(rt.active_text(), "alpha🙂\n短\nlast");
}

#[test]
fn raw_source_up_down_in_regular_and_ragged_table_moves_visually_without_mutating() {
    let source =
        "| A | B | C |\n| --- | --- | --- |\n| 1 |\n\n| X | Y |\n| --- | --- |\n| p | q |\n";
    let mut rt = TestWorkbench::new()
        .with_file("note.md", source)
        .open_markdown("note.md")
        .source()
        .boot_ime_app((900.0, 650.0), true);
    rt.focus_editor();
    let doc_id = rt.active_doc();
    let col_c = source.find('C').unwrap();
    rt.place_caret(col_c);
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::RawSource));

    let rev_before = rt.state.workspace.document(doc_id).unwrap().revision();
    let delim_start = source.find("| --- | --- | --- |").unwrap();
    let delim_end = delim_start + "| --- | --- | --- |".len();
    let body_start = source.find("| 1 |").unwrap();
    let body_end = body_start + "| 1 |".len();

    let assert_unchanged = |rt: &TestRuntime| {
        let doc = rt.state.workspace.document(doc_id).unwrap();
        assert_eq!(doc.text().to_string(), source);
        assert_eq!(doc.revision(), rev_before);
        assert!(!doc.can_undo());
    };

    rt.press_key(Key::Down);
    assert!(
        rt.settle_pick(|r| {
            let h = r
                .state
                .document_and_pane(doc_id)
                .unwrap()
                .1
                .selections()
                .primary()
                .head
                .get();
            (delim_start..=delim_end).contains(&h)
        }),
        "Down in Raw Source must move visually onto the delimiter line"
    );
    rt.step();
    assert_unchanged(&rt);
    assert!(!rt.state.is_dirty());

    rt.press_key(Key::Down);
    let landed_body = rt.settle_pick(|r| {
        let h = r
            .state
            .document_and_pane(doc_id)
            .unwrap()
            .1
            .selections()
            .primary()
            .head
            .get();
        (body_start..=body_end).contains(&h)
    });
    assert!(
        landed_body,
        "Second Down in Raw Source must move visually onto the body line ({body_start}..={body_end}), got {}",
        rt.caret_head(doc_id)
    );
    rt.step();
    assert_unchanged(&rt);

    rt.press_key(Key::Up);
    assert!(
        rt.settle_pick(|r| {
            let h = r
                .state
                .document_and_pane(doc_id)
                .unwrap()
                .1
                .selections()
                .primary()
                .head
                .get();
            (delim_start..=delim_end).contains(&h)
        }),
        "Up in Raw Source must move visually back onto the delimiter line"
    );
    rt.step();
    assert_eq!(
        rt.state.workspace.document(doc_id).unwrap().revision(),
        rev_before
    );

    // Regular complete table in Raw Source also moves visually onto delimiter line.
    let reg_delim_start = source.find("| --- | --- |\n| p").unwrap();
    let reg_delim_end = reg_delim_start + "| --- | --- |".len();
    rt.place_caret(source.find('Y').unwrap());
    rt.press_key(Key::Down);
    assert!(
        rt.settle_pick(|r| {
            let h = r
                .state
                .document_and_pane(doc_id)
                .unwrap()
                .1
                .selections()
                .primary()
                .head
                .get();
            (reg_delim_start..=reg_delim_end).contains(&h)
        }),
        "Down in Raw Source regular table must land on delimiter line"
    );
    assert_unchanged(&rt);

    // Reading mode remains strictly read-only on ragged tables.
    rt.set_projection(ProjectionPolicy::Reading);
    rt.place_caret(col_c);
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::Reading));
    rt.press_key(Key::Down);
    assert_unchanged(&rt);

    // Live Preview keeps other focused Rune text inputs (Command Palette) un-hijacked,
    // and retains explicit ragged-row Fill + single-step undo when editor is focused.
    rt.set_projection(ProjectionPolicy::LiveWysiwyg);
    rt.place_caret(col_c);
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));

    rt.with_tx(|s, tx| {
        s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().palette.open();
        tx.focus(crate::commands::QUERY_KEY, false);
    });
    assert!(rt.element(crate::commands::QUERY_KEY).focused);
    rt.press_key(Key::Down);
    assert_unchanged(&rt);
    rt.press_key(Key::Escape);
    rt.focus_editor();

    rt.press_key(Key::Down);
    assert_ne!(rt.doc_text(doc_id), source);
    assert!(rt.state.workspace.document(doc_id).unwrap().can_undo());
    rt.press_cmd('z');
    assert_eq!(rt.doc_text(doc_id), source);
    assert_eq!(
        rt.state.workspace.document(doc_id).unwrap().revision(),
        rev_before
    );
}

#[test]
fn format_document_all_four_entrypoints_do_not_jump_back_to_offscreen_caret() {
    let mut body = String::from("# Top Heading\n\n");
    for i in 0..35 {
        body.push_str(&format!(
            "Paragraph {i} with steady prose for scrolling far below the caret.\n\n"
        ));
    }
    body.push_str("|a|b|\n|-|-|\n|long cell|x|\n");

    #[derive(Clone, Copy)]
    enum Entrypoint {
        AltShiftF,
        Toolbar,
        MenuAction,
        CommandPalette,
    }

    for entry in [
        Entrypoint::AltShiftF,
        Entrypoint::Toolbar,
        Entrypoint::MenuAction,
        Entrypoint::CommandPalette,
    ] {
        let mut rt = TestWorkbench::new()
            .with_file("note.md", &body)
            .enable_plugin(pica_workbench::plugins::ids::FORMATTER)
            .open_markdown("note.md")
            .boot((900.0, 650.0), true);
        rt.focus_editor();
        let doc_id = rt.active_doc();
        rt.place_caret(0);
        let before_y = scroll_down_and_settle(&mut rt, 14, 160.0);
        assert!(
            before_y > 300.0,
            "viewport must be scrolled well below the top caret; got {before_y}"
        );
        let (anchor_key, anchor_rel_before) =
            first_visible_non_blank_block(&rt, doc_id).expect("visible non-blank anchor");

        match entry {
            Entrypoint::AltShiftF => rt.press(KeyEvent {
                key: Key::Text("f".to_owned()),
                mods: Mods {
                    alt: true,
                    shift: true,
                    ..Mods::default()
                },
            }),
            Entrypoint::Toolbar => {
                assert!(
                    rt.find("format-doc-btn").is_some(),
                    "format toolbar button must exist"
                );
                rt.click("format-doc-btn");
            }
            Entrypoint::MenuAction => rt.with_tx(|s, tx| {
                crate::workbench_host::dispatch_action_id(
                    s,
                    MAIN_WINDOW_KEY,
                    pica_workbench::actions::FORMAT_DOCUMENT_ID,
                    tx,
                );
            }),
            Entrypoint::CommandPalette => rt.with_tx(|s, tx| {
                let _ = crate::commands::execute(s, tx, crate::commands::CommandId::FormatDocument);
            }),
        }
        for _ in 0..30 {
            rt.frame(0.1);
        }

        let formatted = rt.doc_text(doc_id);
        assert!(
            formatted.contains("| a         | b   |")
                || formatted.contains("| a         |  b  |")
                || formatted.contains("| a         | b"),
            "table at bottom must have been formatted"
        );
        assert!(
            formatted.contains("| --------- |"),
            "delimiter row must have been formatted"
        );
        let after_y = rt.main_win().editor_scroll_y.get();
        assert!(
            (after_y - before_y).abs() < 40.0 && after_y > 250.0,
            "Format Document must not yank viewport back to offscreen top caret (before={before_y}, after={after_y})"
        );
        let anchor_rel_after = block_rel_y(&rt, &anchor_key).expect("anchor block still mounted");
        assert!(
            (anchor_rel_after - anchor_rel_before).abs() < 2.0,
            "visible anchor {anchor_key} drifted from {anchor_rel_before} to {anchor_rel_after}"
        );
    }
}

#[test]
fn format_document_preserves_first_visible_non_blank_anchor_when_edits_occur_above_viewport() {
    for (virtualized, block_pairs) in [(false, 22usize), (true, 55usize)] {
        let mut body = String::from("#  Heading  \n\n\n\n\n\n\n");
        for i in 0..block_pairs {
            if i < 12 {
                body.push_str(&format!(
                    "Top section {i} with extra trailing spaces   \n\n\n\n\n\n"
                ));
            } else {
                body.push_str(&format!(
                    "Lower section {i} paragraph content staying steady in view.\n\n"
                ));
            }
        }
        for policy in [ProjectionPolicy::RawSource, ProjectionPolicy::LiveWysiwyg] {
            let mut rt = TestWorkbench::new()
                .with_file("note.md", &body)
                .enable_plugin(pica_workbench::plugins::ids::FORMATTER)
                .open_markdown("note.md")
                .projection(policy)
                .boot((900.0, 650.0), true);
            rt.focus_editor();
            let doc_id = rt.active_doc();
            assert_eq!(rt.state.projection(), Some(policy));
            rt.place_caret(0);

            let block_count = rt
                .state
                .workspace
                .document(doc_id)
                .unwrap()
                .syntax()
                .top_level_count();
            assert_eq!(block_count > 64, virtualized);

            let scroll_before =
                scroll_down_and_settle(&mut rt, if virtualized { 20 } else { 12 }, 160.0);
            assert!(scroll_before > 300.0);
            let (anchor_key, anchor_rel_before) =
                first_visible_non_blank_block(&rt, doc_id).expect("visible non-blank anchor");

            rt.press(KeyEvent {
                key: Key::Text("f".to_owned()),
                mods: Mods {
                    alt: true,
                    shift: true,
                    ..Mods::default()
                },
            });
            for _ in 0..30 {
                rt.frame(0.1);
            }

            let text_after = rt.doc_text(doc_id);
            assert!(
                text_after.starts_with("# Heading\n\nTop section 0"),
                "format edits above viewport must have collapsed blank runs and heading spacing"
            );
            let anchor_rel_after = block_rel_y(&rt, &anchor_key)
                .expect("first visible non-blank anchor must remain visible after format");
            assert!(
                (anchor_rel_after - anchor_rel_before).abs() < 2.0,
                "virtualized={virtualized}, policy={policy:?}: anchor {anchor_key} shifted from {anchor_rel_before} to {anchor_rel_after}"
            );
        }
    }
}

#[test]
fn live_preview_arrow_keys_escape_trailing_blocks_and_undo_cleanly() {
    let cases = [
        ("```rust\nlet x = 1;\n```", Key::Down),
        ("```rust\nlet x = 1;\n```", Key::Right),
        ("> quote tail", Key::Down),
        ("$$\nx^2 + y^2\n$$", Key::Down),
        ("| A | B |\n| - | - |\n| 1 | 2 |", Key::Down),
        ("intro\n\n---", Key::Right),
    ];
    for (src, arrow) in cases {
        let (mut rt, doc_id) = boot_single(src);
        rt.set_projection(ProjectionPolicy::LiveWysiwyg);
        rt.place_caret(src.len());

        rt.press_key(arrow.clone());
        assert_eq!(
            rt.doc_text(doc_id),
            format!("{src}\n\n"),
            "pressing {arrow:?} at end of {src:?} must escape into a trailing paragraph"
        );

        rt.press_key(Key::Text("out".to_owned()));
        assert_eq!(rt.doc_text(doc_id), format!("{src}\n\nout"));
        let doc = rt.state.workspace.document(doc_id).unwrap();
        let last_idx = doc.syntax().top_level_count() - 1;
        assert_eq!(
            doc.syntax().top_level_kind(last_idx),
            Some(pica_markdown::SyntaxKind::Paragraph)
        );

        rt.press_cmd('z');
        rt.press_cmd('z');
        assert_eq!(rt.doc_text(doc_id), src);
    }

    // Shift+Down at end of a trailing block must NEVER mutate.
    let src = "```rust\nlet x = 1;\n```";
    let (mut rt, doc_id) = boot_single(src);
    rt.set_projection(ProjectionPolicy::LiveWysiwyg);
    rt.place_caret(src.len());
    rt.press(shift_key(Key::Down));
    assert_eq!(rt.doc_text(doc_id), src);
}

#[test]
fn issue_500_key_repeat_does_not_retrigger_one_shot_formatting_toggles() {
    let (mut rt, doc_id) = boot_single("hello");
    rt.select_range(0..5);

    rt.press_cmd('b');
    assert_eq!(rt.doc_text(doc_id), "**hello**");

    rt.repeat_key(cmd_key('b'));
    rt.step();
    assert_eq!(
        rt.doc_text(doc_id),
        "**hello**",
        "repeated Cmd/Ctrl+B must not toggle bold back off"
    );

    rt.press_cmd('b');
    assert_eq!(rt.doc_text(doc_id), "hello");
}
