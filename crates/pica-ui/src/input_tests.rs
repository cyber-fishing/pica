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
    assert!(!key(&mut state, &KeyEvent::from(Key::Tab), &mut tx));
    assert!(!key(&mut state, &cmd_key('v'), &mut tx));
    assert!(!key(&mut state, &cmd_key('q'), &mut tx));
    assert_eq!(
        state
            .document_text(state.active_document().unwrap())
            .as_deref(),
        Some("same")
    );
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

    // Select all -> Mod+Shift+K wraps into Markdown link template.
    assert!(key(&mut state, &cmd_key('a'), &mut tx));
    assert!(key(&mut state, &shortcut_shift_key('k'), &mut tx));
    assert_eq!(state.document_text(id).as_deref(), Some("[## ~~hello~~]()"));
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
