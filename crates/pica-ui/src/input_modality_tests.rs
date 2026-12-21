//! Unit and live Rune runtime tests for Pinyin inline preedit caret tracking
//! and caret input-method modality indicators (`En` / `中` / `A` / composing).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rune::{Clause, Ime, Key, KeyEvent, KeyModifierState};

use crate::input_modality::{
    BaseInputLanguage, InputModality, InputModalityTracker, OsInputSource, PreeditDisplay,
    clamp_preedit_cursor, classify_engine_id,
};
use crate::state::WorkbenchRead as _;
use crate::test_support::TestWorkbench;
use crate::view::{EDITOR_CARET, EDITOR_CARET_MODALITY, EDITOR_KEY};

#[test]
fn preedit_cursor_clamps_multibyte_cjk_emoji_and_defaults_to_tail() {
    let text = "拼音🙂测试";
    assert_eq!(PreeditDisplay::plain(text).caret_byte(), text.len());

    // Mid-scalar byte indices must floor safely to valid UTF-8 boundaries and order (start <= end).
    let clamped = clamp_preedit_cursor(text, Some((8, 1)));
    assert_eq!(clamped, Some((0, 6)));
    let pre = PreeditDisplay {
        text,
        cursor: clamped,
        clauses: &[],
    };
    assert_eq!(pre.caret_byte(), 6);
    assert!(text.is_char_boundary(pre.caret_byte()));
}

#[test]
fn modality_tracker_transitions_and_caps_lock_priority() {
    let mut tracker = InputModalityTracker::new();
    assert_eq!(tracker.modality(false), InputModality::Unknown);
    assert_eq!(tracker.modality(false).tag_label(), None);

    // Typing ASCII switches to English (`En`).
    assert!(tracker.on_key_text("a"));
    assert_eq!(tracker.modality(false), InputModality::English);
    assert_eq!(tracker.modality(false).tag_label(), Some("En"));

    // Spaces and digits are ambiguous and keep the previous language.
    assert!(!tracker.on_key_text(" "));
    assert!(!tracker.on_key_text("42"));
    assert_eq!(tracker.modality(false), InputModality::English);

    // Pinyin preedit enters Composing (hides tag) and latches Chinese mode.
    assert!(tracker.on_ime_preedit("nihao"));
    assert_eq!(tracker.modality(true), InputModality::Composing);
    assert_eq!(tracker.modality(true).tag_label(), None);

    // Committing CJK settles in Chinese (`中`).
    tracker.on_ime_commit("你好", true);
    assert_eq!(tracker.modality(false), InputModality::Chinese);
    assert_eq!(tracker.modality(false).tag_label(), Some("中"));

    // Committing raw Latin letters from an active Pinyin session keeps Chinese mode.
    tracker.on_ime_commit("pica", true);
    assert_eq!(tracker.modality(false), InputModality::Chinese);

    // Non-composing Linux ASCII commit flips to English.
    assert!(tracker.on_ime_commit("x", false));
    assert_eq!(tracker.modality(false), InputModality::English);

    // Caps Lock overrides both English and Chinese until toggled off.
    assert!(tracker.sync_modifier_state(KeyModifierState::default().with_caps_lock(true)));
    assert_eq!(tracker.modality(false), InputModality::CapsLock);
    assert_eq!(tracker.modality(true), InputModality::CapsLock);
    assert_eq!(tracker.modality(false).tag_label(), Some("A"));

    assert!(tracker.sync_modifier_state(KeyModifierState::default()));
    assert_eq!(tracker.modality(false), InputModality::English);

    // OS input-source classification covers macOS, Linux Fcitx5/IBus, and native sub-mode.
    assert_eq!(
        classify_engine_id("com.apple.inputmethod.SCIM.ITABC"),
        BaseInputLanguage::Chinese
    );
    assert_eq!(classify_engine_id("pinyin"), BaseInputLanguage::Chinese);
    assert_eq!(
        classify_engine_id("keyboard-us"),
        BaseInputLanguage::English
    );
    assert_eq!(
        classify_engine_id("xkb:us::eng"),
        BaseInputLanguage::English
    );
    assert!(tracker.apply_os_source(&OsInputSource {
        id: "rime".to_owned(),
        is_ime: true,
        native_mode: true,
    }));
    assert_eq!(tracker.modality(false), InputModality::Chinese);
    assert!(tracker.apply_os_source(&OsInputSource {
        id: "rime".to_owned(),
        is_ime: true,
        native_mode: false,
    }));
    assert_eq!(tracker.modality(false), InputModality::English);
}

#[test]
fn pinyin_preedit_advances_visible_caret_and_replaces_cleanly_on_commit() {
    let mut rt = TestWorkbench::new()
        .with_file("ime.md", "前缀🙂\r\n")
        .open_markdown("ime.md")
        .boot_ime_app((900.0, 650.0), true);
    rt.click(EDITOR_KEY);
    // Move to end of line 1 (`前缀🙂|`).
    rt.key(KeyEvent::from(Key::End));
    rt.step();
    rt.settle();
    rt.ime(Ime::Enabled);
    rt.step();

    let x_before = rt.element_rect(EDITOR_CARET)[0];

    // Step 1: Pinyin `n` -> `ni` -> `nihao`: caret must advance monotonically with input,
    // and the modality flag hides during active composition so it never collides with candidates.
    rt.ime(Ime::Preedit("n".to_owned(), Some((1, 1)), Vec::new()));
    rt.step();
    let x_n = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x_n > x_before,
        "caret must move right after Pinyin 'n': before={x_before}, after={x_n}"
    );
    assert!(rt.find(EDITOR_CARET_MODALITY).is_none());

    rt.ime(Ime::Preedit(
        "nihao".to_owned(),
        Some((5, 5)),
        vec![Clause::new(0..5).target()],
    ));
    rt.step();
    let x_nihao = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x_nihao > x_n,
        "caret must track Pinyin growth 'n' -> 'nihao': n={x_n}, nihao={x_nihao}"
    );

    // Step 2: OS moves cursor inside preedit (`ni|hao`): caret follows back left.
    rt.ime(Ime::Preedit("nihao".to_owned(), Some((2, 2)), Vec::new()));
    rt.step();
    let x_mid = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x_mid > x_n && x_mid < x_nihao,
        "caret must track mid-preedit cursor: n={x_n}, mid={x_mid}, nihao={x_nihao}"
    );

    // Step 3: Commit Chinese text -> replaces Pinyin cleanly and exposes `中` caret indicator.
    rt.ime(Ime::Commit("你好".to_owned()));
    rt.step();
    rt.settle();
    let active = rt.state.active_document().unwrap();
    assert_eq!(
        rt.state.document_text(active).as_deref(),
        Some("前缀🙂你好\r\n")
    );
    assert!(rt.element_rect(EDITOR_CARET)[0] > x_before);
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).text.as_deref(),
        Some("中")
    );

    // Step 4: Direct ASCII keystroke switches caret indicator to `En` without leaf jitter.
    let leaf_key = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|k| k.starts_with("leaf-"))
        .expect("leaf key");
    let leaf_rect_before_en = rt.element_rect(&leaf_key);
    rt.key(KeyEvent::from(Key::Text("a".to_owned())));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).text.as_deref(),
        Some("En")
    );
    assert_eq!(rt.element_rect(&leaf_key)[1], leaf_rect_before_en[1]);

    // Step 5: Caps Lock shows `A` without shifting document leaf position.
    rt.main_win_mut()
        .input_modality
        .sync_modifier_state(KeyModifierState::default().with_caps_lock(true));
    rt.invalidate();
    rt.step();
    assert_eq!(rt.element(EDITOR_CARET_MODALITY).text.as_deref(), Some("A"));
    assert_eq!(rt.element_rect(&leaf_key), leaf_rect_before_en);
}

#[test]
fn trailing_empty_line_pinyin_preedit_advances_caret() {
    let mut rt = TestWorkbench::new()
        .with_file("trailing.md", "第一行\n")
        .open_markdown("trailing.md")
        .boot_ime_app((900.0, 650.0), true);
    rt.click(EDITOR_KEY);
    rt.key(KeyEvent::from(Key::Down));
    rt.step();
    rt.settle();
    rt.ime(Ime::Enabled);
    rt.step();

    let x0 = rt.element_rect(EDITOR_CARET)[0];
    rt.ime(Ime::Preedit("shijie".to_owned(), None, Vec::new()));
    rt.step();
    let x1 = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x1 > x0,
        "trailing blank line caret must advance with Pinyin preedit: x0={x0}, x1={x1}"
    );
}
