//! Rune keyboard, clipboard and input-method routing for Pica commands.
//!
//! Rune owns event delivery and the system clipboard. `WindowViewMut<'_>` owns the
//! document, selections and transient composition; no Rune text widget is used
//! as a second editing buffer. Plain typing arrives as [`Key::Text`], while IME
//! text is inserted only by [`Ime::Commit`].

use pica_editor::{Direction, commands::InlineFormat};
use rune::{ClipboardContent, Ime, Key, KeyEvent, Tx};

use crate::editor_motion::Motion;
use crate::state::{WindowHost, WindowViewMut, WorkbenchRead};

/// Routes a key from the focused editor into a Pica editing command.
///
/// The view installs this on the editor element, not as a window-wide capture.
/// Consequently Tab traversal and typing in other Rune controls are left alone.
/// `false` means that the key was not a supported editing action (or that the
/// action was a no-op at a document boundary), so Rune may continue routing it.
/// Routes a focused editor event through its originating Rune window.
pub fn key<S: WindowHost>(state: &mut S, event: &KeyEvent, tx: &mut Tx) -> bool {
    let key = S::event_key(tx).to_owned();
    let has_shortcut_modifier =
        event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo;

    // F6 / Shift+F6 cycles focus across embedded media players in the active document.
    if matches!(event.key, Key::Function(6)) && !has_shortcut_modifier {
        return state.cycle_media_player(event.mods.shift, tx);
    }

    // Unmodified Up/Down navigate table cells when a lone caret is inside a Live 2D table,
    // otherwise move by the wrap layout's visual rows via Rune pick reads.
    if matches!(event.key, Key::Up | Key::Down) && !has_shortcut_modifier {
        if tx.text_focused() {
            return false;
        }
        let up = matches!(event.key, Key::Up);
        if !event.mods.shift {
            if !up && !tx.key_repeat() {
                let clock = tx.clock();
                let escaped = state
                    .route(&key, |window| {
                        if window.leave_trailing_block(pica_editor::commands::TrailingEscape::Down)
                        {
                            window.window.cancel_pending_pointer_hits();
                            window.touch_caret(clock);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if escaped {
                    reveal_caret(tx);
                    return true;
                }
            }
            let table_handled = state
                .route(&key, |window| {
                    if window.projection() != Some(pica_editor::ProjectionPolicy::LiveWysiwyg) {
                        return None;
                    }
                    let id = window.active_document()?;
                    let pane_id = window.window.active_pane_id(id)?;
                    let document = window.workspace.document_mut(id)?;
                    let dir = if up {
                        pica_editor::TableNavigation::Above
                    } else {
                        pica_editor::TableNavigation::Below
                    };
                    if matches!(
                        crate::rich_islands::table::navigate_table(document, pane_id, dir),
                        Ok(true)
                    ) {
                        window.touch_caret(tx.clock());
                        window.note_document_mutated(id);
                        Some(true)
                    } else {
                        None
                    }
                })
                .flatten()
                .unwrap_or(false);
            if table_handled {
                reveal_caret(tx);
                return true;
            }
        }
        let clock = tx.clock();
        state.route(&key, |window| {
            window.window.cancel_pending_pointer_hits();
            window.touch_caret(clock);
        });
        return crate::editor_motion::visual_key_motion(state, up, event.mods.shift, tx);
    }
    // Visual wrapped-line Home/End (and Cmd+Left/Right on macOS) stay on the
    // current visual wrap row and track `CaretAffinity::Upstream` at soft-wrap
    // ends; short unwrapped lines resolve synchronously in 0 frames.
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    let visual_line_edge = match event.key {
        Key::Left
            if mac && event.mods.cmd && !event.mods.alt && !event.mods.ctrl && !event.mods.logo =>
        {
            Some(false)
        }
        Key::Right
            if mac && event.mods.cmd && !event.mods.alt && !event.mods.ctrl && !event.mods.logo =>
        {
            Some(true)
        }
        Key::Home if !has_shortcut_modifier => Some(false),
        Key::End if !has_shortcut_modifier => Some(true),
        _ => None,
    };
    if let Some(to_end) = visual_line_edge {
        if tx.text_focused() {
            return false;
        }
        let clock = tx.clock();
        state.route(&key, |window| {
            window.window.cancel_pending_pointer_hits();
            window.touch_caret(clock);
        });
        return crate::editor_motion::visual_line_edge_motion(state, to_end, event.mods.shift, tx);
    }

    let clock = tx.clock();
    state
        .route(&key, |state| {
            state.window.cancel_pending_pointer_hits();
            let handled = key_window(state, event, tx);
            if handled {
                state.touch_caret(clock);
            }
            handled
        })
        .unwrap_or(false)
}

/// Routes IME composition to the originating window's own Pica pane.
pub fn ime<S: WindowHost>(state: &mut S, event: &Ime, tx: &mut Tx) -> bool {
    let key = S::event_key(tx).to_owned();
    state
        .route(&key, |state| ime_window(state, event, tx))
        .unwrap_or(false)
}

/// Routes asynchronous native paste to the originating window's Pica pane.
#[cfg(test)]
pub fn paste<S: WindowHost>(state: &mut S, text: &str, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    state.route(&key, |state| paste_window(state, text, tx));
}

/// Routes Rune's rich [`ClipboardContent`] paste (image -> Live HTML -> plain text).
pub fn paste_content<S: WindowHost>(state: &mut S, content: &ClipboardContent, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    state.route(&key, |state| {
        if tx.text_focused() || state.active_document().is_none() || state.is_read_only() {
            return;
        }
        if let Some(png_bytes) = state.paste_clipboard(content)
            && let Some(doc_id) = state.active_document()
            && let Some(pane_id) = state.window.active_pane_id(doc_id)
            && let Some(doc_path) = state.workspace.document_path(doc_id).cloned()
        {
            if matches!(
                state.window.sub.session_mode,
                crate::workbench_host::WindowSessionMode::SingleFile { .. }
            ) {
                state.window.sub.toasts.push_info(
                    crate::i18n::tr("shell.single_file_paste_media_hint"),
                    tx.clock(),
                    Some(tx),
                );
                return;
            }
            let applied = state.window.settings_panel.applied_settings();
            if applied
                .plugins
                .enabled(pica_workbench::plugins::ids::NOTE_MEDIA)
                && let Some(track) = state.workspace.document_mut(doc_id).and_then(|doc| {
                    let sel = doc.pane(pane_id)?.selections().clone();
                    Some(doc.track(sel))
                })
                && let Err(err) = state.window.sub.media_import.import_png_bytes(
                    state.workspace,
                    doc_id,
                    pane_id,
                    doc_path,
                    pica_workspace::MANAGED_MEDIA_DIR,
                    track,
                    png_bytes,
                )
            {
                state
                    .window
                    .sub
                    .toasts
                    .push_error(err.to_string(), tx.clock(), Some(tx));
            }
        }
        reveal_caret(tx);
    });
}

fn key_window(state: &mut WindowViewMut<'_>, event: &KeyEvent, tx: &mut Tx) -> bool {
    if event.edit_command() == Some('f') {
        if !tx.key_repeat() {
            state.window.find.open();
            tx.focus(crate::find::QUERY_KEY, false);
        }
        return true;
    }
    if state.active_document().is_none() || tx.text_focused() {
        return false;
    }

    if let Some(command) = event.edit_command() {
        let handled = match command {
            'a' => state.select_all(),
            'c' => state.copy_clipboard(tx),
            'x' => state.cut_clipboard(tx),
            's' => {
                if tx.key_repeat() {
                    true
                } else {
                    state.start_save_active(tx)
                }
            }
            'z' if event.mods.shift => state.redo(),
            'z' => state.undo(),
            'y' => state.redo(),
            'b' if !event.mods.shift && !event.mods.alt => {
                if tx.key_repeat() {
                    true
                } else {
                    state.toggle_inline(InlineFormat::Strong)
                }
            }
            'i' if !event.mods.shift && !event.mods.alt => {
                if tx.key_repeat() {
                    true
                } else {
                    state.toggle_inline(InlineFormat::Emphasis)
                }
            }
            'e' if !event.mods.shift && !event.mods.alt => {
                if tx.key_repeat() {
                    true
                } else {
                    state.toggle_inline(InlineFormat::Code)
                }
            }
            // Native paste remains asynchronous and reaches on_paste / on_paste_content.
            'v' => false,
            _ => false,
        };
        if handled {
            reveal_caret(tx);
        }
        return handled;
    }

    // Primary-modifier chords with Shift or Alt (Rune's `edit_command()` filters
    // Shift/Alt on all keys except Shift+Z, so route formatting and link chords here).
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    let chord_char = match &event.key {
        Key::Command(ch) if !event.mods.logo => {
            let wrong_primary = if mac { event.mods.ctrl } else { event.mods.cmd };
            (!wrong_primary).then_some(ch.to_ascii_lowercase())
        }
        Key::Text(s)
            if s.chars().count() == 1
                && !event.mods.logo
                && (if mac {
                    event.mods.cmd && !event.mods.ctrl
                } else {
                    event.mods.ctrl && !event.mods.cmd
                }) =>
        {
            s.chars().next().map(|c| c.to_ascii_lowercase())
        }
        _ => None,
    };
    if let Some(command) = chord_char {
        let handled = match command {
            'x' if event.mods.shift && !event.mods.alt => {
                if tx.key_repeat() {
                    true
                } else {
                    state.toggle_inline(InlineFormat::Strikethrough)
                }
            }
            'h' if event.mods.shift && !event.mods.alt => {
                if tx.key_repeat() {
                    true
                } else {
                    state.toggle_inline(InlineFormat::Highlight)
                }
            }
            'k' if event.mods.shift && !event.mods.alt => {
                if tx.key_repeat() {
                    true
                } else {
                    state.insert_link_template()
                }
            }
            '0'..='6' if event.mods.alt && !event.mods.shift => {
                if tx.key_repeat() {
                    true
                } else {
                    let level = (command as u8).saturating_sub(b'0');
                    state.set_heading_level(level)
                }
            }
            _ => false,
        };
        if handled {
            reveal_caret(tx);
            return true;
        }
    }

    // Alt+Shift+F formats the active Markdown document when the formatter plugin is active.
    if event.mods.alt
        && event.mods.shift
        && !event.mods.cmd
        && !event.mods.ctrl
        && matches!(&event.key, Key::Text(t) if t.eq_ignore_ascii_case("f"))
    {
        if tx.key_repeat() {
            return true;
        }
        let _ = state.format_document();
        if let Some(flash) = state.window.sub.doc_flash.as_mut() {
            let until = tx.clock() + crate::workbench_host::DOC_FLASH_SECS;
            flash.expires_at = Some(until);
            tx.wake_at(until);
            return true;
        }
        return false;
    }

    // A Command variant with non-standard modifiers, Ctrl/Alt text chords and
    // application shortcuts must never leak into the document as plain text.
    if matches!(event.key, Key::Command(_)) || event.is_command_chord() {
        return false;
    }

    let has_shortcut_modifier =
        event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo;
    let page_lines = state.window.editor_scroll_rect.map_or(20_usize, |rect| {
        ((rect[3] / 24.0).floor() as usize).clamp(5, 40)
    });
    let motion = match event.key {
        Key::Left if event.mods.alt || !mac && event.mods.ctrl => Some(Motion::WordLeft),
        Key::Right if event.mods.alt || !mac && event.mods.ctrl => Some(Motion::WordRight),
        Key::Left if mac && event.mods.cmd => Some(Motion::LineStart),
        Key::Right if mac && event.mods.cmd => Some(Motion::LineEnd),
        Key::Left if !has_shortcut_modifier => Some(Motion::Left),
        Key::Right if !has_shortcut_modifier => {
            if !event.mods.shift
                && !tx.key_repeat()
                && state.leave_trailing_block(pica_editor::commands::TrailingEscape::Right)
            {
                reveal_caret(tx);
                return true;
            }
            Some(Motion::Right)
        }
        Key::Up if mac && event.mods.cmd || !mac && event.mods.ctrl => Some(Motion::DocStart),
        Key::Down if mac && event.mods.cmd || !mac && event.mods.ctrl => Some(Motion::DocEnd),
        // Unmodified Up/Down are claimed by `key` through visual-row motion
        // before this handler runs; only chorded variants arrive here.
        Key::Home if !mac && event.mods.ctrl => Some(Motion::DocStart),
        Key::End if !mac && event.mods.ctrl => Some(Motion::DocEnd),
        Key::Home if !has_shortcut_modifier => Some(Motion::LineStart),
        Key::End if !has_shortcut_modifier => Some(Motion::LineEnd),
        Key::PageUp if !has_shortcut_modifier => Some(Motion::PageUp(page_lines)),
        Key::PageDown if !has_shortcut_modifier => Some(Motion::PageDown(page_lines)),
        _ => None,
    };
    let handled = if let Some(motion) = motion {
        state.apply_key_motion(motion, event.mods.shift);
        reveal_caret(tx);
        return true;
    } else {
        match &event.key {
            Key::Text(text) if !has_shortcut_modifier && !text.is_empty() => {
                state.smart_insert_text(text)
            }
            Key::Enter | Key::Backspace | Key::Delete if has_shortcut_modifier => false,
            Key::Enter => state.enter_interactive(event.mods.shift),
            Key::Backspace => state.smart_backspace(),
            Key::Delete => state.delete_forward(),
            Key::Left | Key::Right
                if event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo =>
            {
                false
            }
            Key::Left => state.move_caret(Direction::Left, event.mods.shift),
            Key::Right => state.move_caret(Direction::Right, event.mods.shift),
            Key::Tab if !has_shortcut_modifier => state.structural_tab(event.mods.shift),
            Key::Tab => false,
            // Left/Right/PageUp/PageDown are claimed by the arms above; unmapped chords
            // still claim navigation keys so Rune's focus ring never reacts unexpectedly.
            Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown => true,
            Key::Escape if state.composition_text().is_some() => {
                state.ime_cancel();
                true
            }
            Key::Escape if state.window.sub.history_ui.open => {
                state.window.sub.history_ui.open = false;
                true
            }
            Key::Escape if state.window.sub.glossary_browser.open => {
                state.window.sub.glossary_browser.close();
                true
            }
            Key::Escape if state.window.sub.definition_popover.is_some() => {
                state.window.sub.definition_popover = None;
                true
            }
            _ => false,
        }
    };
    state.clear_vertical_goal();
    if handled {
        reveal_caret(tx);
    }
    handled
}

/// Handles Rune's app-owned IME stream for the focused Pica editor.
///
/// `App::on_ime` installs this function. Preedit remains transient in
/// `WindowViewMut<'_>` and never changes the Rope. Commit goes through the normal
/// Pica insertion command exactly once. Rune already clears preedit before a
/// mid-composition `Disabled`, and cancelling again is harmless.
///
/// Reconversion ([`Ime::Select`]) is not yet represented by the workbench API;
/// it returns `false` without changing the selection or composition.
fn ime_window(state: &mut WindowViewMut<'_>, event: &Ime, tx: &mut Tx) -> bool {
    let composing = state.composition_text().is_some();
    if tx.text_focused() && !composing {
        return false;
    }

    let handled = match event {
        Ime::Preedit(text, _, _) => {
            if state.active_document().is_none() {
                false
            } else {
                state.ime_preedit(text.clone());
                true
            }
        }
        Ime::Commit(text) => {
            if state.active_document().is_none() {
                false
            } else {
                let changed = state.ime_commit(text.clone());
                // A valid non-empty commit is consumed even if the core rejects
                // it: the state records that failure and it must not fall through
                // and be inserted a second time by another handler.
                changed || composing || !text.is_empty()
            }
        }
        Ime::Enabled => state.active_document().is_some(),
        Ime::Disabled => {
            state.ime_cancel();
            true
        }
        Ime::Select(_) => false,
    };
    if handled && matches!(event, Ime::Commit(_)) {
        reveal_caret(tx);
    }
    handled
}

/// Routes the root Rune paste hook's plain text through Pica's insert command.
#[cfg(test)]
fn paste_window(state: &mut WindowViewMut<'_>, text: &str, tx: &mut Tx) {
    if text.is_empty() || tx.text_focused() || state.active_document().is_none() {
        return;
    }
    if state.insert_text(text) {
        reveal_caret(tx);
    }
}

pub(crate) fn reveal_caret(tx: &mut Tx) {
    tx.scroll_into_view(crate::view::EDITOR_CARET);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use rune::clipboard;
    use rune::{Env, KeyEvent, Mods, Runtime};
    use tempfile::TempDir;

    use super::*;
    use crate::view::view;

    fn workspace(source: &str) -> (TempDir, crate::state::WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), source).unwrap();
        let mut state = crate::state::WorkbenchState::open_for_tests(&root).unwrap();
        state.open_markdown("note.md").unwrap();
        (temp, state)
    }

    fn runtime(state: crate::state::WorkbenchState) -> Runtime<crate::state::WorkbenchState> {
        let mut runtime = Runtime::new(state, view, (900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click("editor");
        runtime
    }

    fn press(runtime: &mut Runtime<crate::state::WorkbenchState>, event: KeyEvent) {
        runtime.key(event);
        runtime.frame(1.0 / 60.0);
    }

    /// Waits for the pick-read chain of a visual-row move to land over a few
    /// frames.
    fn settle(
        runtime: &mut Runtime<crate::state::WorkbenchState>,
        probe: impl Fn(&Runtime<crate::state::WorkbenchState>) -> bool,
    ) -> bool {
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
            if probe(runtime) {
                return true;
            }
        }
        false
    }

    fn primary() -> Mods {
        Mods {
            cmd: true,
            ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
            ..Mods::default()
        }
    }

    fn command(c: char) -> KeyEvent {
        KeyEvent {
            key: Key::Command(c),
            mods: primary(),
        }
    }

    #[test]
    fn runtime_text_enter_delete_and_undo_change_the_real_rope() {
        let (_temp, state) = workspace("start");
        let mut runtime = runtime(state);
        runtime.state.select_all();

        press(&mut runtime, Key::Text("你🙂".to_owned()).into());
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("你🙂")
        );

        press(&mut runtime, KeyEvent::from(Key::Enter));
        press(&mut runtime, Key::Text("next".to_owned()).into());
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("你🙂\nnext")
        );

        press(&mut runtime, KeyEvent::from(Key::Backspace));
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("你🙂\nnex")
        );
        press(&mut runtime, command('z'));
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("你🙂\nnext")
        );

        let mut redo = command('z');
        redo.mods.shift = true;
        press(&mut runtime, redo);
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("你🙂\nnex")
        );
    }

    #[test]
    fn primary_save_writes_the_edited_utf8_file() {
        let (temp, state) = workspace("before");
        let mut runtime = runtime(state);
        runtime.state.select_all();
        press(&mut runtime, Key::Text("保存🙂".to_owned()).into());
        assert!(runtime.state.is_dirty());

        press(&mut runtime, command('s'));
        // Primary Cmd/Ctrl+S now saves asynchronously via SaveFlow; drain its
        // worker completion through poll_all.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .has_in_flight()
            && std::time::Instant::now() < deadline
        {
            runtime.update(|s, tx| {
                crate::workbench_host::poll_all(s, crate::state::MAIN_WINDOW_KEY, tx.clock(), tx);
            });
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        runtime.update(|s, tx| {
            crate::workbench_host::poll_all(s, crate::state::MAIN_WINDOW_KEY, tx.clock(), tx);
        });
        assert!(!runtime.state.is_dirty());
        assert_eq!(
            fs::read_to_string(temp.path().join("workspace/note.md")).unwrap(),
            "保存🙂"
        );
        assert_eq!(runtime.state.status(), Some("Saved note.md"));
    }

    #[test]
    fn preedit_is_transient_and_cjk_emoji_commit_lands_once() {
        let (_temp, mut state) = workspace("original");
        let mut tx = Tx::default();
        assert!(ime(
            &mut state,
            &Ime::Preedit("にほ".to_owned(), None, Vec::new()),
            &mut tx
        ));
        assert_eq!(state.composition_text(), Some("にほ"));
        assert_eq!(
            state
                .document_text(state.active_document().unwrap())
                .as_deref(),
            Some("original")
        );

        assert!(ime(&mut state, &Ime::Commit("日本🙂".to_owned()), &mut tx));
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state
                .document_text(state.active_document().unwrap())
                .as_deref(),
            Some("日本🙂original")
        );
    }

    #[test]
    fn disabled_and_empty_preedit_cancel_without_inserting() {
        let (_temp, mut state) = workspace("safe");
        let mut tx = Tx::default();
        ime(
            &mut state,
            &Ime::Preedit("draft".to_owned(), None, Vec::new()),
            &mut tx,
        );
        assert!(ime(&mut state, &Ime::Disabled, &mut tx));
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state
                .document_text(state.active_document().unwrap())
                .as_deref(),
            Some("safe")
        );

        ime(
            &mut state,
            &Ime::Preedit("draft".to_owned(), None, Vec::new()),
            &mut tx,
        );
        assert!(ime(
            &mut state,
            &Ime::Preedit(String::new(), None, Vec::new()),
            &mut tx
        ));
        assert_eq!(state.composition_text(), None);
        assert!(!ime(&mut state, &Ime::Select(0..2), &mut tx));
        assert_eq!(
            state
                .document_text(state.active_document().unwrap())
                .as_deref(),
            Some("safe")
        );
    }

    #[test]
    fn runtime_copy_cut_and_root_paste_use_the_rune_clipboard() {
        let (_temp, state) = workspace("copy 中文🙂");
        let mut runtime = runtime(state);
        let board = clipboard::memory();
        runtime.use_clipboard(&board);

        press(&mut runtime, command('a'));
        press(&mut runtime, command('c'));
        assert_eq!(
            board.text().as_deref().map(String::as_str),
            Some("copy 中文🙂")
        );
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("copy 中文🙂")
        );

        press(&mut runtime, command('x'));
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("")
        );
        runtime.paste("粘贴🙂");
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("粘贴🙂")
        );
    }

    #[test]
    fn motion_keys_move_logical_rows_and_words_without_splitting_unicode() {
        // After typing, the caret sits right after 尾 on the first row
        // ("尾alpha🙂\n短\nlast": rows 0..12, 13..16, 17..21).
        let (_temp, state) = workspace("alpha🙂\n短\nlast");
        let mut runtime = runtime(state);
        press(&mut runtime, Key::Text("尾".to_owned()).into());
        // Down keeps the goal column 1 and clamps to the end of the short CJK
        // row 短 (byte 16), never splitting the cluster. Visual-row Down
        // resolves through pick reads over two frames, so wait for the
        // landing before the follow-up keys.
        press(&mut runtime, KeyEvent::from(Key::Down));
        assert_eq!(runtime.state.selected_text(), None);
        assert!(
            settle(&mut runtime, |runtime| {
                let id = runtime.state.active_document().unwrap();
                runtime
                    .state
                    .document_and_pane(id)
                    .unwrap()
                    .1
                    .selections()
                    .primary()
                    .head
                    .get()
                    == 16
            }),
            "Down never landed at byte 16"
        );
        // Word-Right extends across the newline to the end of "last": the
        // separator is skipped and the emoji stays whole on the left edge.
        press(
            &mut runtime,
            KeyEvent {
                key: Key::Right,
                mods: Mods {
                    ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
                    alt: cfg!(any(target_os = "macos", target_os = "ios")),
                    shift: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(runtime.state.selected_text().as_deref(), Some("\nlast"));
        press(&mut runtime, KeyEvent::from(Key::Home));
        press(
            &mut runtime,
            KeyEvent {
                key: Key::End,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(runtime.state.selected_text().as_deref(), Some("last"));
        press(
            &mut runtime,
            KeyEvent {
                key: Key::Up,
                mods: Mods {
                    cmd: cfg!(any(target_os = "macos", target_os = "ios")),
                    ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
                    ..Mods::default()
                },
            },
        );
        // DocStart lands on the document edge; one grapheme Right puts the
        // caret behind 尾, and Backspace removes exactly that cluster.
        press(&mut runtime, KeyEvent::from(Key::Right));
        press(&mut runtime, KeyEvent::from(Key::Backspace));
        assert_eq!(
            runtime
                .state
                .document_text(runtime.state.active_document().unwrap())
                .as_deref(),
            Some("alpha🙂\n短\nlast")
        );
    }

    #[test]
    fn tab_unknown_chords_and_paste_command_are_not_reported_as_edits() {
        let (_temp, mut state) = workspace("same");
        let mut tx = Tx::default();
        assert!(!key(&mut state, &KeyEvent::from(Key::Tab), &mut tx));
        assert!(!key(&mut state, &command('v'), &mut tx));
        assert!(!key(&mut state, &command('q'), &mut tx));
        assert_eq!(
            state
                .document_text(state.active_document().unwrap())
                .as_deref(),
            Some("same")
        );
    }

    #[test]
    fn formatting_and_link_chords_work_with_shift_and_alt_modifiers() {
        let (_temp, mut state) = workspace("hello");
        let id = state.active_document().unwrap();
        let mut tx = Tx::default();
        let mac = cfg!(any(target_os = "macos", target_os = "ios"));
        let primary = Mods {
            cmd: mac,
            ctrl: !mac,
            ..Mods::default()
        };

        // Select all -> Mod+Shift+X toggles strikethrough.
        assert!(key(&mut state, &command('a'), &mut tx));
        assert!(key(
            &mut state,
            &KeyEvent {
                key: Key::Command('x'),
                mods: Mods {
                    shift: true,
                    ..primary
                },
            },
            &mut tx
        ));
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
        assert!(key(&mut state, &command('a'), &mut tx));
        assert!(key(
            &mut state,
            &KeyEvent {
                key: Key::Command('k'),
                mods: Mods {
                    shift: true,
                    ..primary
                },
            },
            &mut tx
        ));
        assert_eq!(state.document_text(id).as_deref(), Some("[## ~~hello~~]()"));
    }

    #[test]
    fn raw_source_up_down_in_regular_and_ragged_table_moves_visually_without_mutating() {
        let source =
            "| A | B | C |\n| --- | --- | --- |\n| 1 |\n\n| X | Y |\n| --- | --- |\n| p | q |\n";
        let (_temp, state) = workspace(source);
        let mut rt = runtime(state);
        let doc_id = rt.state.active_document().unwrap();

        // Switch to Raw Source and place caret in column 2 (`C`) of the ragged table.
        let col_c = pica_buffer::BufferOffset::new(source.find('C').unwrap());
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::RawSource);
            s.select_buffer_range(col_c..col_c, false);
        });
        assert_eq!(
            rt.state.projection(),
            Some(pica_editor::ProjectionPolicy::RawSource)
        );
        rt.frame(1.0 / 60.0);

        let rev_before = rt.state.workspace.document(doc_id).unwrap().revision();
        let delim_start = source.find("| --- | --- | --- |").unwrap();
        let delim_end = delim_start + "| --- | --- | --- |".len();
        let body_start = source.find("| 1 |").unwrap();
        let body_end = body_start + "| 1 |".len();

        // Down in Raw Source moves to the delimiter source line without filling or mutating.
        press(&mut rt, KeyEvent::from(Key::Down));
        assert!(
            settle(&mut rt, |rt| {
                let head = rt
                    .state
                    .document_and_pane(doc_id)
                    .unwrap()
                    .1
                    .selections()
                    .primary()
                    .head
                    .get();
                head >= delim_start && head <= delim_end
            }),
            "Down in Raw Source must move visually onto the delimiter line"
        );
        // Paint one frame so `EDITOR_CARET` layout reflects row 1 before the next visual step.
        rt.frame(1.0 / 60.0);
        {
            let doc = rt.state.workspace.document(doc_id).unwrap();
            assert_eq!(doc.text().to_string(), source);
            assert_eq!(doc.revision(), rev_before);
            assert!(!doc.can_undo());
            assert!(!rt.state.is_dirty());
        }

        // Down again moves onto the short body row (`| 1 |`) without mutating.
        press(&mut rt, KeyEvent::from(Key::Down));
        let landed_body = settle(&mut rt, |rt| {
            let head = rt
                .state
                .document_and_pane(doc_id)
                .unwrap()
                .1
                .selections()
                .primary()
                .head
                .get();
            head >= body_start && head <= body_end
        });
        let actual_head = rt
            .state
            .document_and_pane(doc_id)
            .unwrap()
            .1
            .selections()
            .primary()
            .head
            .get();
        assert!(
            landed_body,
            "Second Down in Raw Source must move visually onto the body line ({body_start}..={body_end}), got {actual_head}; leaf={:?}, caret={:?}",
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some("leaf-b0-0"))
                .map(|e| e.rect),
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(crate::view::EDITOR_CARET))
                .map(|e| e.rect),
        );
        rt.frame(1.0 / 60.0);
        {
            let doc = rt.state.workspace.document(doc_id).unwrap();
            assert_eq!(doc.text().to_string(), source);
            assert_eq!(doc.revision(), rev_before);
            assert!(!doc.can_undo());
        }

        // Up returns to the delimiter source line without mutating.
        press(&mut rt, KeyEvent::from(Key::Up));
        assert!(
            settle(&mut rt, |rt| {
                let head = rt
                    .state
                    .document_and_pane(doc_id)
                    .unwrap()
                    .1
                    .selections()
                    .primary()
                    .head
                    .get();
                head >= delim_start && head <= delim_end
            }),
            "Up in Raw Source must move visually back onto the delimiter line"
        );
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.workspace.document(doc_id).unwrap().revision(),
            rev_before
        );

        // Regular complete table in Raw Source also moves by visual line (onto delimiter line).
        let reg_y = pica_buffer::BufferOffset::new(source.find('Y').unwrap());
        let reg_delim_start = source.find("| --- | --- |\n| p").unwrap();
        let reg_delim_end = reg_delim_start + "| --- | --- |".len();
        rt.state.select_buffer_range(reg_y..reg_y, false);
        rt.frame(1.0 / 60.0);
        press(&mut rt, KeyEvent::from(Key::Down));
        assert!(
            settle(&mut rt, |rt| {
                let head = rt
                    .state
                    .document_and_pane(doc_id)
                    .unwrap()
                    .1
                    .selections()
                    .primary()
                    .head
                    .get();
                head >= reg_delim_start && head <= reg_delim_end
            }),
            "Down in Raw Source regular table must land on delimiter line"
        );
        assert_eq!(
            rt.state.workspace.document(doc_id).unwrap().revision(),
            rev_before
        );
        assert!(!rt.state.workspace.document(doc_id).unwrap().can_undo());

        // Reading mode remains strictly read-only on ragged tables.
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::Reading);
            s.select_buffer_range(col_c..col_c, false);
        });
        assert_eq!(
            rt.state.projection(),
            Some(pica_editor::ProjectionPolicy::Reading)
        );
        rt.frame(1.0 / 60.0);
        press(&mut rt, KeyEvent::from(Key::Down));
        assert_eq!(
            rt.state
                .workspace
                .document(doc_id)
                .unwrap()
                .text()
                .to_string(),
            source
        );
        assert_eq!(
            rt.state.workspace.document(doc_id).unwrap().revision(),
            rev_before
        );
        assert!(!rt.state.workspace.document(doc_id).unwrap().can_undo());

        // Live Preview retains explicit ragged-row Fill + single-step undo, and
        // other focused Rune text inputs (e.g. Find query) are never hijacked.
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
            s.select_buffer_range(col_c..col_c, false);
        });
        assert_eq!(
            rt.state.projection(),
            Some(pica_editor::ProjectionPolicy::LiveWysiwyg)
        );
        rt.frame(1.0 / 60.0);

        // Open Command Palette so another Rune text input holds focus; Down must
        // navigate the palette without hijacking or mutating the ragged table.
        rt.update(|s, tx| {
            s.windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .unwrap()
                .palette
                .open();
            tx.focus(crate::commands::QUERY_KEY, false);
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(crate::commands::QUERY_KEY))
                .is_some_and(|e| e.focused),
            "Command palette textbox must hold focus"
        );
        press(&mut rt, KeyEvent::from(Key::Down));
        assert_eq!(
            rt.state
                .workspace
                .document(doc_id)
                .unwrap()
                .text()
                .to_string(),
            source
        );
        assert_eq!(
            rt.state.workspace.document(doc_id).unwrap().revision(),
            rev_before
        );
        press(&mut rt, KeyEvent::from(Key::Escape));
        rt.update(|_, tx| {
            tx.focus(crate::view::EDITOR_KEY, false);
        });
        rt.frame(1.0 / 60.0);

        press(&mut rt, KeyEvent::from(Key::Down));
        assert_ne!(
            rt.state
                .workspace
                .document(doc_id)
                .unwrap()
                .text()
                .to_string(),
            source
        );
        assert!(rt.state.workspace.document(doc_id).unwrap().can_undo());
        press(&mut rt, command('z'));
        assert_eq!(
            rt.state
                .workspace
                .document(doc_id)
                .unwrap()
                .text()
                .to_string(),
            source
        );
        assert_eq!(
            rt.state.workspace.document(doc_id).unwrap().revision(),
            rev_before
        );
    }

    fn scroll_down_and_settle(
        rt: &mut Runtime<crate::state::WorkbenchState>,
        notches: usize,
        delta_per_notch: f32,
    ) -> f32 {
        let (sx, sy) = rt.find("document-scroll").expect("document-scroll present");
        for _ in 0..notches {
            rt.wheel(sx, sy, -delta_per_notch);
            rt.frame(1.0 / 60.0);
        }
        // Let wheel glide and layout settle completely so scroll anchoring holds.
        for _ in 0..50 {
            rt.frame(0.1);
        }
        rt.state
            .windows
            .get(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .editor_scroll_y
            .get()
    }

    fn first_visible_non_blank_block(
        rt: &Runtime<crate::state::WorkbenchState>,
        doc_id: pica_workspace::DocumentId,
    ) -> Option<(String, f32)> {
        let doc = rt.state.workspace.document(doc_id)?;
        let elements = rt.elements();
        let scroll_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("document-scroll"))?
            .rect;
        let top = scroll_rect[1];
        let bottom = scroll_rect[1] + scroll_rect[3];
        let virtualized = doc.syntax().top_level_count() > 64;
        let doc_key = format!("{doc_id:?}");
        let prefix = if virtualized {
            format!("vrow-{doc_key}-")
        } else {
            format!("block-{doc_key}-")
        };
        let mut best: Option<(usize, String, f32)> = None;
        for el in &elements {
            let Some(key) = el.key.as_deref() else {
                continue;
            };
            let Some(idx_str) = key.strip_prefix(&prefix) else {
                continue;
            };
            let Ok(idx) = idx_str.parse::<usize>() else {
                continue;
            };
            if doc.syntax().top_level_kind(idx) == Some(pica_markdown::SyntaxKind::BlankLines) {
                continue;
            }
            let [_, y, w, h] = el.rect;
            if w <= 0.0 || h <= 0.0 || y + h <= top + 0.5 || y >= bottom {
                continue;
            }
            let rel_y = y - top;
            if best.as_ref().is_none_or(|(best_idx, _, _)| idx < *best_idx) {
                best = Some((idx, key.to_owned(), rel_y));
            }
        }
        best.map(|(_, key, rel_y)| (key, rel_y))
    }

    fn block_rel_y(rt: &Runtime<crate::state::WorkbenchState>, key: &str) -> Option<f32> {
        let elements = rt.elements();
        let scroll_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("document-scroll"))?
            .rect;
        let el = elements.iter().find(|e| e.key.as_deref() == Some(key))?;
        Some(el.rect[1] - scroll_rect[1])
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
            let (_temp, state) = workspace(&body);
            let mut rt = runtime(state);
            rt.update(|s, _| {
                s.windows
                    .get_mut(crate::state::MAIN_WINDOW_KEY)
                    .unwrap()
                    .settings_panel
                    .set_plugin_enabled(pica_workbench::plugins::ids::FORMATTER, true);
            });
            rt.frame(1.0 / 60.0);
            let doc_id = rt.state.active_document().unwrap();
            // Keep caret at byte 0 (top of document, offscreen once scrolled).
            rt.state.select_buffer_range(
                pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::ZERO,
                false,
            );
            let before_y = scroll_down_and_settle(&mut rt, 14, 160.0);
            assert!(
                before_y > 300.0,
                "viewport must be scrolled well below the top caret; got {before_y}"
            );
            let (anchor_key, anchor_rel_before) =
                first_visible_non_blank_block(&rt, doc_id).expect("visible non-blank anchor");

            match entry {
                Entrypoint::AltShiftF => {
                    press(
                        &mut rt,
                        KeyEvent {
                            key: Key::Text("f".to_owned()),
                            mods: Mods {
                                alt: true,
                                shift: true,
                                ..Mods::default()
                            },
                        },
                    );
                }
                Entrypoint::Toolbar => {
                    assert!(
                        rt.find("format-doc-btn").is_some(),
                        "format toolbar button must exist"
                    );
                    rt.click("format-doc-btn");
                }
                Entrypoint::MenuAction => {
                    rt.update(|s, tx| {
                        crate::workbench_host::dispatch_action_id(
                            s,
                            crate::state::MAIN_WINDOW_KEY,
                            pica_workbench::actions::FORMAT_DOCUMENT_ID,
                            tx,
                        );
                    });
                    rt.frame(1.0 / 60.0);
                }
                Entrypoint::CommandPalette => {
                    rt.update(|s, tx| {
                        let _ = crate::commands::execute(
                            s,
                            tx,
                            crate::commands::CommandId::FormatDocument,
                        );
                    });
                    rt.frame(1.0 / 60.0);
                }
            }
            for _ in 0..30 {
                rt.frame(0.1);
            }

            let formatted = rt.state.document_text(doc_id).unwrap();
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
            let after_y = rt
                .state
                .windows
                .get(crate::state::MAIN_WINDOW_KEY)
                .unwrap()
                .editor_scroll_y
                .get();
            assert!(
                (after_y - before_y).abs() < 40.0 && after_y > 250.0,
                "Format Document must not yank viewport back to offscreen top caret (before={before_y}, after={after_y})"
            );
            let anchor_rel_after =
                block_rel_y(&rt, &anchor_key).expect("anchor block still mounted");
            assert!(
                (anchor_rel_after - anchor_rel_before).abs() < 2.0,
                "visible anchor {anchor_key} drifted from {anchor_rel_before} to {anchor_rel_after}"
            );
        }
    }

    #[test]
    fn format_document_preserves_first_visible_non_blank_anchor_when_edits_occur_above_viewport() {
        for (virtualized, block_pairs) in [(false, 22usize), (true, 55usize)] {
            // Put large collapsible blank runs and unformatted spacing above the viewport.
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
            for policy in [
                pica_editor::ProjectionPolicy::RawSource,
                pica_editor::ProjectionPolicy::LiveWysiwyg,
            ] {
                let (_temp, state) = workspace(&body);
                let mut rt = runtime(state);
                rt.update(|s, _| {
                    s.windows
                        .get_mut(crate::state::MAIN_WINDOW_KEY)
                        .unwrap()
                        .settings_panel
                        .set_plugin_enabled(pica_workbench::plugins::ids::FORMATTER, true);
                });
                let doc_id = rt.state.active_document().unwrap();
                let _ = rt.state.set_projection(policy);
                assert_eq!(rt.state.projection(), Some(policy));
                rt.state.select_buffer_range(
                    pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::ZERO,
                    false,
                );
                rt.frame(1.0 / 60.0);

                let block_count = rt
                    .state
                    .workspace
                    .document(doc_id)
                    .unwrap()
                    .syntax()
                    .top_level_count();
                assert_eq!(
                    block_count > 64,
                    virtualized,
                    "expected virtualized={virtualized}, got block_count={block_count}"
                );

                // Scroll past the noisy top sections into the steady lower sections.
                let scroll_before =
                    scroll_down_and_settle(&mut rt, if virtualized { 20 } else { 12 }, 160.0);
                assert!(scroll_before > 300.0);
                let (anchor_key, anchor_rel_before) =
                    first_visible_non_blank_block(&rt, doc_id).expect("visible non-blank anchor");

                // Trigger Format Document via Alt+Shift+F (edits occur above viewport).
                press(
                    &mut rt,
                    KeyEvent {
                        key: Key::Text("f".to_owned()),
                        mods: Mods {
                            alt: true,
                            shift: true,
                            ..Mods::default()
                        },
                    },
                );
                for _ in 0..30 {
                    rt.frame(0.1);
                }

                let text_after = rt.state.document_text(doc_id).unwrap();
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
            let (_temp, state) = workspace(src);
            let mut rt = runtime(state);
            let doc_id = rt.state.active_document().unwrap();
            let end = pica_buffer::BufferOffset::new(src.len());
            rt.update(|s, _| {
                let _ = s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                s.select_buffer_range(end..end, false);
            });
            rt.frame(1.0 / 60.0);

            press(&mut rt, KeyEvent::from(arrow.clone()));
            let after_escape = rt.state.document_text(doc_id).unwrap();
            assert_eq!(
                after_escape,
                format!("{src}\n\n"),
                "pressing {arrow:?} at end of {src:?} must escape into a trailing paragraph"
            );

            // Typing immediately enters a standalone Paragraph outside the block.
            press(&mut rt, Key::Text("out".to_owned()).into());
            let after_type = rt.state.document_text(doc_id).unwrap();
            assert_eq!(after_type, format!("{src}\n\nout"));
            let doc = rt.state.workspace.document(doc_id).unwrap();
            let last_idx = doc.syntax().top_level_count() - 1;
            assert_eq!(
                doc.syntax().top_level_kind(last_idx),
                Some(pica_markdown::SyntaxKind::Paragraph)
            );

            // Undo typing + undo escape restores original source cleanly.
            press(&mut rt, command('z'));
            press(&mut rt, command('z'));
            assert_eq!(rt.state.document_text(doc_id).as_deref(), Some(src));
        }

        // Shift+Down at end of a trailing block must NEVER mutate.
        let src = "```rust\nlet x = 1;\n```";
        let (_temp, state) = workspace(src);
        let mut rt = runtime(state);
        let doc_id = rt.state.active_document().unwrap();
        let end = pica_buffer::BufferOffset::new(src.len());
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
            s.select_buffer_range(end..end, false);
        });
        rt.frame(1.0 / 60.0);
        press(
            &mut rt,
            KeyEvent {
                key: Key::Down,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            },
        );
        assert_eq!(rt.state.document_text(doc_id).as_deref(), Some(src));
    }

    #[test]
    fn issue_500_key_repeat_does_not_retrigger_one_shot_formatting_toggles() {
        let (_temp, state) = workspace("hello");
        let mut rt = runtime(state);
        let doc_id = rt.state.active_document().unwrap();
        rt.update(|s, _| {
            s.select_buffer_range(
                pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::new(5),
                false,
            );
        });
        rt.frame(1.0 / 60.0);

        // Initial Cmd/Ctrl+B toggles bold on.
        press(&mut rt, command('b'));
        assert_eq!(rt.state.document_text(doc_id).as_deref(), Some("**hello**"));

        // Key-repeat Cmd/Ctrl+B must be ignored rather than flickering bold off.
        rt.repeat_key(command('b'));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.document_text(doc_id).as_deref(),
            Some("**hello**"),
            "repeated Cmd/Ctrl+B must not toggle bold back off"
        );

        // A fresh non-repeat press toggles bold back off normally.
        press(&mut rt, command('b'));
        assert_eq!(rt.state.document_text(doc_id).as_deref(), Some("hello"));
    }
}
