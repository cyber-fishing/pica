//! Rune keyboard, clipboard and input-method routing for Pica commands.
//!
//! Rune owns event delivery and the system clipboard. `WindowViewMut<'_>` owns the
//! document, selections and transient composition; no Rune text widget is used
//! as a second editing buffer. Plain typing arrives as [`Key::Text`], while IME
//! text is inserted only by [`Ime::Commit`].

use pica_editor::{Direction, commands::InlineFormat};
use rune::{ClipboardContent, Ime, Key, KeyEvent, PhysicalKeyCode, Tx};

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

    if !state
        .route(&key, |window| window.editor_accepts_input(tx))
        .unwrap_or(false)
    {
        return false;
    }

    // Unmodified Up/Down navigate table cells when a lone caret is inside a Live 2D table,
    // otherwise move by the wrap layout's visual rows via Rune pick reads.
    if matches!(event.key, Key::Up | Key::Down) && !has_shortcut_modifier {
        if tx.text_focused() {
            return false;
        }
        let composing = state
            .route(&key, |window| window.is_composing())
            .unwrap_or(false);
        if composing {
            state.route(&key, |window| window.ime_cancel());
            return true;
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
                    state.route(&key, |window| reveal_after_edit(window, tx));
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
                state.route(&key, |window| reveal_after_edit(window, tx));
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
        if !state.editor_accepts_input(tx) || state.is_read_only() {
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
        reveal_after_edit(state, tx);
    });
}

fn key_window(state: &mut WindowViewMut<'_>, event: &KeyEvent, tx: &mut Tx) -> bool {
    state
        .window
        .input_modality
        .on_key_event(tx.key_modifier_state(), &event.key);
    if !state.editor_accepts_input(tx) {
        return false;
    }
    if state.is_composing() {
        let has_mod = event.mods.cmd || event.mods.alt || event.mods.ctrl || event.mods.logo;
        return match &event.key {
            Key::Escape => {
                state.ime_cancel();
                true
            }
            // Direct punctuation bypasses during active preedit flow into `smart_insert_text`,
            // which observes `marked_range()` to suppress auto-pairing before clearing preedit.
            Key::Text(t) if !has_mod && !t.is_empty() => {
                state.window.input_modality.on_key_text(t);
                let handled = state.smart_insert_text(t);
                if handled {
                    reveal_after_edit(state, tx);
                }
                handled
            }
            _ => true,
        };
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
        // Copy, save and select-all must leave the current reading position intact.
        if handled && !matches!(command, 'a' | 'c' | 's') {
            reveal_after_edit(state, tx);
        }
        return handled;
    }

    // Primary-modifier chords with Shift or Alt, plus Mod+Enter task toggling.
    // Rune's `edit_command()` filters Shift/Alt on all keys except Shift+Z, so
    // route cross-platform heading, formatting, list, blockquote, and link chords here.
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    let primary = is_primary_shortcut(event, mac);
    let physical = tx.physical_key();
    let key_base = tx.key_base();

    if primary && !event.mods.alt && !event.mods.shift && matches!(event.key, Key::Enter) {
        let handled = if tx.key_repeat() {
            true
        } else {
            state.toggle_task_at_caret()
        };
        if handled {
            reveal_after_edit(state, tx);
            return true;
        }
    }

    if let Some(level) = resolve_heading_shortcut(event, physical, key_base, mac) {
        let handled = if tx.key_repeat() {
            true
        } else {
            state.set_heading_level(level)
        };
        if handled {
            reveal_after_edit(state, tx);
            return true;
        }
    }

    if primary && event.mods.shift && !event.mods.alt {
        let shift_action = resolve_primary_shift_action(event, physical, key_base);
        if let Some(action) = shift_action {
            let handled = if tx.key_repeat() {
                true
            } else {
                match action {
                    PrimaryShiftAction::Strikethrough => {
                        state.toggle_inline(InlineFormat::Strikethrough)
                    }
                    PrimaryShiftAction::Highlight => state.toggle_inline(InlineFormat::Highlight),
                    PrimaryShiftAction::InsertLink => state.insert_link_template(),
                    PrimaryShiftAction::OrderedList => state.toggle_ordered_list(),
                    PrimaryShiftAction::UnorderedList => state.toggle_unordered_list(),
                    PrimaryShiftAction::TaskList => state.toggle_task_list(),
                    PrimaryShiftAction::Blockquote => state.toggle_blockquote(),
                }
            };
            if handled {
                reveal_after_edit(state, tx);
                return true;
            }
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
                reveal_after_edit(state, tx);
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
        reveal_after_edit(state, tx);
        return true;
    } else {
        match &event.key {
            Key::Text(text) if !has_shortcut_modifier && !text.is_empty() => {
                state.window.input_modality.on_key_text(text);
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
            Key::Escape if state.window.sub.spell.close_popover() => true,
            Key::Escape if state.window.find.is_open() => {
                state.close_find();
                crate::window::shortcuts::restore_surface_focus(state.window, tx);
                true
            }
            Key::Escape if state.window.sub.table_menu.active_cell.is_some() => {
                let _ = state.window.step_and_apply_g3(
                    pica_workbench::state_graph::g3_runtime::G3Event::ExitTableOrToRaw,
                    false,
                    None,
                );
                true
            }
            _ => false,
        }
    };
    state.clear_vertical_goal();
    if handled && !matches!(event.key, Key::Escape) {
        reveal_after_edit(state, tx);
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
    let im = &mut state.window.input_modality;
    im.sync_modifier_state(tx.key_modifier_state());
    let composing = state.composition_text().is_some();
    if matches!(event, Ime::Disabled) {
        state.window.ime_cancelled_waiting_reset = false;
        state.ime_cancel();
        state.window.input_modality.request_os_probe();
        return composing;
    }
    if !state.editor_accepts_input(tx) || state.is_read_only() {
        return false;
    }
    let handled = match event {
        Ime::Preedit(text, cursor, clauses) => {
            state.window.ime_cancelled_waiting_reset = false;
            if !text.is_empty() {
                state.window.sub.spell.close_popover();
            }
            state.ime_preedit_with(text.clone(), *cursor, clauses.clone());
            state.window.caret_activity_at = tx.clock();
            if !text.is_empty() {
                reveal_caret(tx);
            }
            true
        }
        Ime::Commit(text) => {
            if state.window.ime_cancelled_waiting_reset && !composing {
                let _ = state.window.step_and_apply_g3(
                    pica_workbench::state_graph::g3_runtime::G3Event::ConsumeStaleCommit,
                    false,
                    None,
                );
                return true;
            }
            state.window.ime_cancelled_waiting_reset = false;
            let changed = state.ime_commit(text.clone());
            state.window.caret_activity_at = tx.clock();
            // A valid non-empty commit is consumed even if the core rejects
            // it: the state records that failure and it must not fall through
            // and be inserted a second time by another handler.
            changed || composing || !text.is_empty()
        }
        Ime::Enabled => {
            state.window.ime_cancelled_waiting_reset = false;
            state.window.input_modality.request_os_probe();
            true
        }
        Ime::Disabled | Ime::Select(_) => false,
    };
    if handled && matches!(event, Ime::Commit(_)) {
        reveal_after_edit(state, tx);
    }
    handled
}

/// Routes the root Rune paste hook's plain text through Pica's insert command.
#[cfg(test)]
fn paste_window(state: &mut WindowViewMut<'_>, text: &str, tx: &mut Tx) {
    if text.is_empty() || !state.editor_accepts_input(tx) || state.is_read_only() {
        return;
    }
    if state.insert_text(text) {
        reveal_after_edit(state, tx);
    }
}

fn reveal_after_edit(window: &WindowViewMut<'_>, tx: &mut Tx) {
    if let Some(row) = crate::editor_motion::offscreen_caret_vrow_key(window) {
        tx.scroll_into_view_in(window.window.active_scroll_key(), row);
    }
    reveal_caret(tx);
}

pub(crate) fn reveal_caret(tx: &mut Tx) {
    tx.scroll_into_view(crate::view::EDITOR_CARET);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrimaryShiftAction {
    Strikethrough,
    Highlight,
    InsertLink,
    OrderedList,
    UnorderedList,
    TaskList,
    Blockquote,
}

/// Returns `true` when the platform primary shortcut modifier (`Cmd` on macOS/iOS,
/// `Ctrl` on Windows/Linux) is held without the `logo` (Win/Super) modifier.
///
/// On Linux and Windows, Rune sets both `mods.ctrl` and `mods.cmd` on `Key::Command`
/// chords, so non-macOS detection accepts `ctrl` without rejecting `cmd`.
#[must_use]
pub(crate) fn is_primary_shortcut(event: &KeyEvent, is_mac: bool) -> bool {
    if event.mods.logo {
        return false;
    }
    if is_mac {
        event.mods.cmd && !event.mods.ctrl
    } else {
        event.mods.ctrl || (matches!(event.key, Key::Command(_)) && event.mods.cmd)
    }
}

/// Resolves cross-platform heading shortcuts (`Mod+Alt+0..=6`) across macOS, Windows,
/// and Linux while remaining immune to macOS Option-digit characters (`º¡™£¢∞§`),
/// Windows `Ctrl+Alt` (AltGr) `Key::Text` symbol remapping (`²`, `³`), and non-Latin layouts.
#[must_use]
pub(crate) fn resolve_heading_shortcut(
    event: &KeyEvent,
    physical: Option<PhysicalKeyCode>,
    key_base: Option<char>,
    is_mac: bool,
) -> Option<u8> {
    if !is_primary_shortcut(event, is_mac) || !event.mods.alt || event.mods.shift {
        return None;
    }
    if let Some(code) = physical {
        let level = match code {
            PhysicalKeyCode::Digit0 | PhysicalKeyCode::Numpad0 => Some(0),
            PhysicalKeyCode::Digit1 | PhysicalKeyCode::Numpad1 => Some(1),
            PhysicalKeyCode::Digit2 | PhysicalKeyCode::Numpad2 => Some(2),
            PhysicalKeyCode::Digit3 | PhysicalKeyCode::Numpad3 => Some(3),
            PhysicalKeyCode::Digit4 | PhysicalKeyCode::Numpad4 => Some(4),
            PhysicalKeyCode::Digit5 | PhysicalKeyCode::Numpad5 => Some(5),
            PhysicalKeyCode::Digit6 | PhysicalKeyCode::Numpad6 => Some(6),
            _ => None,
        };
        if level.is_some() {
            return level;
        }
    }
    if let Some(ch @ '0'..='6') = key_base {
        return Some((ch as u8) - b'0');
    }
    let ch = match &event.key {
        Key::Command(c) => Some(*c),
        Key::Text(s) if s.chars().count() == 1 => s.chars().next(),
        _ => None,
    }?;
    match ch {
        '0'..='6' => Some((ch as u8) - b'0'),
        // macOS US Option+0..=6 non-ASCII fallbacks when backend omits physical_key/key_base.
        'º' => Some(0),
        '¡' => Some(1),
        '™' | '²' => Some(2),
        '£' | '³' => Some(3),
        '¢' => Some(4),
        '∞' => Some(5),
        '§' => Some(6),
        _ => None,
    }
}

fn resolve_primary_shift_action(
    event: &KeyEvent,
    physical: Option<PhysicalKeyCode>,
    key_base: Option<char>,
) -> Option<PrimaryShiftAction> {
    if let Some(code) = physical {
        match code {
            PhysicalKeyCode::KeyX => return Some(PrimaryShiftAction::Strikethrough),
            PhysicalKeyCode::KeyH => return Some(PrimaryShiftAction::Highlight),
            PhysicalKeyCode::KeyK => return Some(PrimaryShiftAction::InsertLink),
            PhysicalKeyCode::Digit7 | PhysicalKeyCode::Numpad7 => {
                return Some(PrimaryShiftAction::OrderedList);
            }
            PhysicalKeyCode::Digit8 | PhysicalKeyCode::Numpad8 => {
                return Some(PrimaryShiftAction::UnorderedList);
            }
            PhysicalKeyCode::Digit9 | PhysicalKeyCode::Numpad9 => {
                return Some(PrimaryShiftAction::TaskList);
            }
            PhysicalKeyCode::Period => return Some(PrimaryShiftAction::Blockquote),
            _ => {}
        }
    }
    if let Some(base) = key_base {
        match base.to_ascii_lowercase() {
            'x' => return Some(PrimaryShiftAction::Strikethrough),
            'h' => return Some(PrimaryShiftAction::Highlight),
            'k' => return Some(PrimaryShiftAction::InsertLink),
            '7' => return Some(PrimaryShiftAction::OrderedList),
            '8' => return Some(PrimaryShiftAction::UnorderedList),
            '9' => return Some(PrimaryShiftAction::TaskList),
            '.' => return Some(PrimaryShiftAction::Blockquote),
            _ => {}
        }
    }
    let ch = match &event.key {
        Key::Command(c) => Some(c.to_ascii_lowercase()),
        Key::Text(s) if s.chars().count() == 1 => s.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    }?;
    match ch {
        'x' => Some(PrimaryShiftAction::Strikethrough),
        'h' => Some(PrimaryShiftAction::Highlight),
        'k' => Some(PrimaryShiftAction::InsertLink),
        '7' | '&' => Some(PrimaryShiftAction::OrderedList),
        '8' | '*' => Some(PrimaryShiftAction::UnorderedList),
        '9' | '(' => Some(PrimaryShiftAction::TaskList),
        '.' | '>' => Some(PrimaryShiftAction::Blockquote),
        _ => None,
    }
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
