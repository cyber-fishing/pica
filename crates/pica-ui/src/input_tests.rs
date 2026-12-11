//! Pure callback unit tests for `crate::input` (key chords, formatting shortcuts, and direct IME).
//! End-to-end `rune::Runtime` input tests live in `crate::input_runtime`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rune::Mods;

use super::*;
use crate::test_support::{TestWorkbench, cmd_key, platform_primary_mods, shortcut_shift_key};

#[test]
fn tab_unknown_chords_and_paste_command_are_not_reported_as_edits() {
    let (_temp, mut state) = TestWorkbench::new()
        .with_file("note.md", "same")
        .open_markdown("note.md")
        .into_state();
    let mut tx = Tx::default();
    // Focused editor consumes Tab in a plain paragraph for focus protection
    // without mutating text; unfocused editor yields Tab for chrome traversal.
    assert!(key(&mut state, &KeyEvent::from(Key::Tab), &mut tx));
    state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .editor_focused = false;
    assert!(!key(&mut state, &KeyEvent::from(Key::Tab), &mut tx));
    assert!(!key(&mut state, &cmd_key('v'), &mut tx));
    assert!(!key(&mut state, &cmd_key('q'), &mut tx));
    assert_eq!(
        state
            .document_text(state.active_document().unwrap())
            .as_deref(),
        Some("same")
    );
    assert!(!state.is_dirty());
}

#[test]
fn formatting_and_link_chords_work_with_shift_and_alt_modifiers() {
    let (_temp, mut state) = TestWorkbench::new()
        .with_file("note.md", "hello")
        .open_markdown("note.md")
        .into_state();
    let id = state.active_document().unwrap();
    let mut tx = Tx::default();
    let primary = platform_primary_mods();

    // Select all -> Mod+Shift+X toggles strikethrough.
    assert!(key(&mut state, &cmd_key('a'), &mut tx));
    assert!(key(&mut state, &shortcut_shift_key('x'), &mut tx));
    assert_eq!(state.document_text(id).as_deref(), Some("~~hello~~"));

    // Mod+Alt+2 sets H2 heading prefix.
    assert!(key(
        &mut state,
        &KeyEvent {
            key: Key::Text("2".to_owned()),
            mods: Mods {
                alt: true,
                ..primary
            },
        },
        &mut tx
    ));
    assert_eq!(state.document_text(id).as_deref(), Some("## ~~hello~~"));

    // Select all (`## ~~hello~~`, crossing the heading marker): safe link insertion
    // rejects wrapping across block syntax markers rather than corrupting the heading.
    assert!(key(&mut state, &cmd_key('a'), &mut tx));
    assert!(!key(&mut state, &shortcut_shift_key('k'), &mut tx));
    assert_eq!(state.document_text(id).as_deref(), Some("## ~~hello~~"));

    // Selecting only the heading's inline text (`~~hello~~`) wraps cleanly into a link.
    let start = pica_buffer::BufferOffset::new(3);
    let end = pica_buffer::BufferOffset::new("## ~~hello~~".len());
    state.select_buffer_range(start..end, false);
    assert!(key(&mut state, &shortcut_shift_key('k'), &mut tx));
    assert_eq!(state.document_text(id).as_deref(), Some("## [~~hello~~]()"));
}

#[test]
fn cross_platform_heading_shortcuts_handle_macos_option_windows_altgr_and_linux_ctrl_cmd() {
    let mac_opt = Mods {
        cmd: true,
        alt: true,
        ..Mods::default()
    };
    let win_linux_ctrl_alt = Mods {
        ctrl: true,
        cmd: true, // Rune sets both `ctrl` and `cmd` for primary chords on Linux/Windows.
        alt: true,
        ..Mods::default()
    };
    let win_altgr_only_ctrl = Mods {
        ctrl: true,
        alt: true,
        ..Mods::default()
    };

    // 1. macOS Option+Digit non-ASCII text fallback (`º¡™£¢∞§`) when physical_key is absent.
    for (ch, expected) in [
        ('º', 0),
        ('¡', 1),
        ('™', 2),
        ('£', 3),
        ('¢', 4),
        ('∞', 5),
        ('§', 6),
    ] {
        let ev = KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: mac_opt,
        };
        assert_eq!(
            resolve_heading_shortcut(&ev, None, None, true),
            Some(expected),
            "macOS Option char {ch:?} should map to heading {expected}"
        );
    }

    // 2. Windows Ctrl+Alt (AltGr) `Key::Text` symbol + PhysicalKeyCode::Digit0..=6.
    for (phys, expected) in [
        (PhysicalKeyCode::Digit0, 0),
        (PhysicalKeyCode::Digit1, 1),
        (PhysicalKeyCode::Digit2, 2),
        (PhysicalKeyCode::Digit3, 3),
        (PhysicalKeyCode::Digit4, 4),
        (PhysicalKeyCode::Digit5, 5),
        (PhysicalKeyCode::Digit6, 6),
        (PhysicalKeyCode::Numpad3, 3),
    ] {
        let ev = KeyEvent {
            key: Key::Text("²".to_owned()),
            mods: win_altgr_only_ctrl,
        };
        assert_eq!(
            resolve_heading_shortcut(&ev, Some(phys), None, false),
            Some(expected)
        );
    }

    // 3. Linux/Windows when Rune sets BOTH `ctrl` and `cmd` + `key_base` fallback.
    let ev_linux = KeyEvent {
        key: Key::Command('4'),
        mods: win_linux_ctrl_alt,
    };
    assert_eq!(
        resolve_heading_shortcut(&ev_linux, None, None, false),
        Some(4)
    );

    let ev_base = KeyEvent {
        key: Key::Text("§".to_owned()),
        mods: win_linux_ctrl_alt,
    };
    assert_eq!(
        resolve_heading_shortcut(&ev_base, None, Some('5'), false),
        Some(5)
    );

    // 4. Logo (Super/Win) modifier must be rejected.
    let logo_ev = KeyEvent {
        key: Key::Text("1".to_owned()),
        mods: Mods {
            logo: true,
            ..win_altgr_only_ctrl
        },
    };
    assert_eq!(
        resolve_heading_shortcut(&logo_ev, Some(PhysicalKeyCode::Digit1), Some('1'), false),
        None
    );
}

#[test]
fn safe_link_insertion_rejects_code_math_and_existing_links_and_block_shortcuts_work() {
    let md = "plain\n\n`inline code`\n\n$x^2$\n\n[existing](https://example.com)\n\n```rs\nlet a = 1;\n```\n\n- [ ] task item\n";
    let (_temp, mut state) = TestWorkbench::new()
        .with_file("safe.md", md)
        .open_markdown("safe.md")
        .into_state();
    let id = state.active_document().unwrap();
    let mut tx = Tx::default();
    let primary = platform_primary_mods();

    // Reject inside inline code, inline math, existing link, and fenced code block.
    for needle in ["inline", "x^2", "existing", "let a"] {
        let pos = md.find(needle).unwrap() + 1;
        let off = pica_buffer::BufferOffset::new(pos);
        state.select_buffer_range(off..off, false);
        assert!(
            !key(&mut state, &shortcut_shift_key('k'), &mut tx),
            "insert_link_template must reject inside {needle:?}"
        );
    }
    assert_eq!(state.document_text(id).as_deref(), Some(md));

    // Mod+Enter toggles task checkbox on caret line.
    let task_pos = pica_buffer::BufferOffset::new(md.find("task item").unwrap());
    state.select_buffer_range(task_pos..task_pos, false);
    assert!(key(
        &mut state,
        &KeyEvent {
            key: Key::Enter,
            mods: primary,
        },
        &mut tx,
    ));
    assert!(state.document_text(id).unwrap().contains("- [x] task item"));

    // Mod+Shift+8 / 7 / 9 / . toggle unordered list, ordered list, task list, and blockquote on prose.
    state.select_buffer_range(
        pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::ZERO,
        false,
    );
    assert!(key(&mut state, &shortcut_shift_key('8'), &mut tx));
    assert!(state.document_text(id).unwrap().starts_with("- plain\n"));
    assert!(key(&mut state, &shortcut_shift_key('7'), &mut tx));
    assert!(state.document_text(id).unwrap().starts_with("1. plain\n"));
    assert!(key(&mut state, &shortcut_shift_key('9'), &mut tx));
    assert!(
        state
            .document_text(id)
            .unwrap()
            .starts_with("- [ ] plain\n")
    );
    assert!(key(&mut state, &shortcut_shift_key('.'), &mut tx));
    assert!(
        state
            .document_text(id)
            .unwrap()
            .starts_with("> - [ ] plain\n")
    );
}

#[test]
fn direct_ime_callback_handles_preedit_commit_disabled_empty_and_select() {
    // Callback-only boundary check: Tx::default is not OS IME verification.
    // `input_runtime` covers the public App/Runtime injection path.
    let (_temp, mut state) = TestWorkbench::new()
        .with_file("ime.md", "safe")
        .open_markdown("ime.md")
        .into_state();
    let id = state.active_document().unwrap();
    let mut tx = Tx::default();
    let revision = state.document_revision(id).unwrap();

    assert!(ime(
        &mut state,
        &Ime::Preedit("かな".to_owned(), None, Vec::new()),
        &mut tx,
    ));
    assert_eq!(state.composition_text(), Some("かな"));
    assert_eq!(state.document_revision(id), Some(revision));
    assert_eq!(state.document_text(id).as_deref(), Some("safe"));

    assert!(ime(
        &mut state,
        &Ime::Commit("仮名e\u{301}🙂".to_owned()),
        &mut tx,
    ));
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("仮名e\u{301}🙂safe")
    );
    assert_eq!(state.composition_text(), None);

    // Disabled cancels preedit without inserting.
    assert!(ime(
        &mut state,
        &Ime::Preedit("draft".to_owned(), None, Vec::new()),
        &mut tx,
    ));
    assert!(ime(&mut state, &Ime::Disabled, &mut tx));
    assert_eq!(state.composition_text(), None);
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("仮名e\u{301}🙂safe")
    );

    // Empty preedit clears composition; Ime::Select is unhandled and leaves text intact.
    assert!(ime(
        &mut state,
        &Ime::Preedit("draft".to_owned(), None, Vec::new()),
        &mut tx,
    ));
    assert!(ime(
        &mut state,
        &Ime::Preedit(String::new(), None, Vec::new()),
        &mut tx,
    ));
    assert_eq!(state.composition_text(), None);
    assert!(!ime(&mut state, &Ime::Select(0..2), &mut tx));
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("仮名e\u{301}🙂safe")
    );
}
