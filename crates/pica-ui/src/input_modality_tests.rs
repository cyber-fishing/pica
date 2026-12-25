//! Unit and live Rune runtime tests for Pinyin inline preedit caret tracking,
//! selection replacement during preedit, macOS/Linux OS input-source parsing,
//! and rendered caret modality + case indicators (`en` / `EN` / `CAPS` / `拼` /
//! `拼⇧` / `拼·A` / `五` / `双` / `Rime`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rune::{Clause, Ime, Key, KeyEvent, KeyModifierState, Mods, PhysicalInput};

use crate::input_modality::{
    CaseState, InputModalityTracker, PreeditDisplay, clamp_preedit_cursor, resolve_preedit_caret,
};
use crate::input_modality_probe::{
    ConversionMode, InputMethodKind, InputSourceSnapshot, classify_engine_id, linux_dbus,
    parse_macos_hitoolbox_sources,
};
use crate::state::WorkbenchRead as _;
use crate::test_support::TestWorkbench;
use crate::view::{EDITOR_CARET, EDITOR_CARET_MODALITY, EDITOR_IME_CORNER_KEY, EDITOR_KEY};

#[test]
fn preedit_caret_resolution_tracks_growing_pinyin_even_with_zero_cursor() {
    let text = "拼音🙂测试";
    assert_eq!(PreeditDisplay::plain(text).caret_byte(), text.len());

    // Mid-scalar byte indices must floor safely to valid UTF-8 boundaries and order (start <= end).
    let clamped = clamp_preedit_cursor(text, Some((8, 1)));
    assert_eq!(clamped, Some((0, 6)));
    let pre = PreeditDisplay {
        text,
        cursor: clamped,
        caret: resolve_preedit_caret(text, clamped, &[], None, None),
        clauses: &[],
    };
    assert_eq!(pre.caret_byte(), 6);
    assert!(text.is_char_boundary(pre.caret_byte()));

    // OS IME sending default `Some((0, 0))` while Pinyin grows must advance to tail, NOT stay at 0!
    let c1 = resolve_preedit_caret("n", Some((0, 0)), &[], None, None);
    assert_eq!(c1, 1);
    let c2 = resolve_preedit_caret("ni", Some((0, 0)), &[], Some("n"), Some(c1));
    assert_eq!(c2, 2);
    let c3 = resolve_preedit_caret("ni'hao", Some((0, 0)), &[], Some("ni"), Some(c2));
    assert_eq!(c3, 6);

    // Segmented Pinyin with target clause + `Some((0, 0))` places caret at target clause end.
    let seg = "你好shi'jie";
    let clauses = [Clause::new(0..6), Clause::new(6..seg.len()).target()];
    let c_seg = resolve_preedit_caret(seg, Some((0, 0)), &clauses, Some("ni'hao"), Some(c3));
    assert_eq!(c_seg, seg.len());

    // Explicit leftward arrow to byte 0 within the SAME unchanged text still honors byte 0.
    let c_back = resolve_preedit_caret("ni'hao", Some((0, 0)), &[], Some("ni'hao"), Some(6));
    assert_eq!(c_back, 0);
}

#[test]
fn modality_tracker_models_input_methods_shift_caps_lock_and_macos_plist() {
    let mut tracker = InputModalityTracker::new();
    // Defaults cleanly to English lowercase (`en`) on focus before first keystroke.
    assert_eq!(tracker.modality(None).tag_label(), Some("en"));
    assert_eq!(tracker.modality(None).case, CaseState::Lower);

    // Holding Shift switches immediately to `EN`.
    assert!(tracker.sync_shift(true));
    assert_eq!(tracker.modality(None).tag_label(), Some("EN"));
    assert!(tracker.sync_shift(false));
    assert_eq!(tracker.modality(None).tag_label(), Some("en"));

    // Pinyin preedit latches Pinyin; lowercase hides badge, uppercase shows `⇧A`.
    assert!(tracker.on_ime_preedit("nihao"));
    assert_eq!(tracker.modality(Some("nihao")).tag_label(), None);
    assert_eq!(tracker.modality(Some("Nihao")).tag_label(), Some("⇧A"));

    // Committing CJK settles in Pinyin (`拼`), and Shift / Caps Lock show `拼⇧` / `拼·A`.
    tracker.on_ime_commit("你好", true);
    assert_eq!(tracker.modality(None).tag_label(), Some("拼"));
    tracker.sync_shift(true);
    assert_eq!(tracker.modality(None).tag_label(), Some("拼⇧"));
    tracker.sync_modifier_state(KeyModifierState::default().with_caps_lock(true));
    assert_eq!(tracker.modality(None).tag_label(), Some("拼·A"));
    assert_eq!(tracker.modality(Some("nihao")).tag_label(), Some("A"));

    // Switching back to English with Caps Lock still on shows `CAPS`.
    tracker.on_key_text("A");
    assert_eq!(tracker.modality(None).tag_label(), Some("CAPS"));
    tracker.sync_modifiers(KeyModifierState::default(), Mods::default());
    assert_eq!(tracker.modality(None).tag_label(), Some("en"));

    // Engine ID classification across macOS / Linux / Windows IMEs.
    assert_eq!(
        classify_engine_id("com.apple.inputmethod.SCIM.ITABC"),
        InputMethodKind::Pinyin
    );
    assert_eq!(
        classify_engine_id("com.apple.inputmethod.SCIM.Shuangpin"),
        InputMethodKind::Shuangpin
    );
    assert_eq!(
        classify_engine_id("com.apple.inputmethod.SCIM.WBX"),
        InputMethodKind::Wubi
    );
    assert_eq!(
        classify_engine_id("im.rime.inputmethod.Squirrel"),
        InputMethodKind::Rime
    );
    assert_eq!(classify_engine_id("keyboard-us"), InputMethodKind::English);
    assert_eq!(classify_engine_id("xkb:us::eng"), InputMethodKind::English);
    assert_eq!(classify_engine_id("mozc"), InputMethodKind::Japanese);
    assert_eq!(classify_engine_id("hangul"), InputMethodKind::Korean);

    // Native-mode toggle on Rime/Fcitx5 flips cleanly between `Rime` and `en`.
    assert!(tracker.apply_os_source(&InputSourceSnapshot {
        source_id: "rime".to_owned(),
        language: None,
        ascii_capable: false,
        uses_ime: true,
        conversion_mode: ConversionMode::Native,
    }));
    assert_eq!(tracker.modality(None).tag_label(), Some("Rime"));
    assert!(tracker.apply_os_source(&InputSourceSnapshot {
        source_id: "rime".to_owned(),
        language: None,
        ascii_capable: true,
        uses_ime: true,
        conversion_mode: ConversionMode::Direct,
    }));
    assert_eq!(tracker.modality(None).tag_label(), Some("en"));

    // macOS `defaults read com.apple.HIToolbox AppleSelectedInputSources` parser
    // (including real macOS 2-entry array where underlying ABC layout precedes SCIM Input Mode).
    let mac_pinyin = r#"(
        {
            InputSourceKind = "Keyboard Layout";
            "KeyboardLayout ID" = 252;
            "KeyboardLayout Name" = ABC;
        },
        {
            "Bundle ID" = "com.apple.inputmethod.SCIM";
            "Input Mode" = "com.apple.inputmethod.SCIM.ITABC";
            InputSourceKind = "Input Mode";
        }
    )"#;
    let parsed_py = parse_macos_hitoolbox_sources(mac_pinyin).expect("macos pinyin");
    assert_eq!(parsed_py.kind(), InputMethodKind::Pinyin);

    let mac_abc = r#"(
        {
            InputSourceKind = "Keyboard Layout";
            "KeyboardLayout ID" = 252;
            "KeyboardLayout Name" = ABC;
        }
    )"#;
    let parsed_abc = parse_macos_hitoolbox_sources(mac_abc).expect("macos abc");
    assert_eq!(parsed_abc.kind(), InputMethodKind::English);

    let mac_rime = r#"(
        {
            "Bundle ID" = "im.rime.inputmethod.Squirrel";
            InputSourceKind = "Keyboard Input Method";
        }
    )"#;
    let parsed_rime = parse_macos_hitoolbox_sources(mac_rime).expect("macos rime");
    assert_eq!(parsed_rime.kind(), InputMethodKind::Rime);
}

#[test]
fn pinyin_preedit_advances_caret_with_zero_cursor_and_renders_visible_modality_badges() {
    let mut rt = TestWorkbench::new()
        .with_file("ime.md", "前缀🙂\r\n")
        .open_markdown("ime.md")
        .boot_ime_app((900.0, 650.0), true);
    rt.click(EDITOR_KEY);
    rt.key(KeyEvent::from(Key::End));
    rt.step();
    rt.settle();
    rt.ime(Ime::Enabled);
    rt.step();

    let caret_text_in =
        |rt: &crate::test_support::TestRuntime, container: &str| -> Option<String> {
            let needle = format!("/{container}/");
            rt.elements()
                .into_iter()
                .find(|e| !e.exiting && e.path.contains(&needle) && e.text.is_some())
                .and_then(|e| e.text)
        };

    let assert_above_and_centered = |rt: &crate::test_support::TestRuntime, stage: &str| {
        let caret = rt.element_rect(EDITOR_CARET);
        let badge = rt.element_rect(EDITOR_CARET_MODALITY);
        assert!(
            badge[1] < caret[1] && badge[1] + badge[3] <= caret[1] + 1.5,
            "{stage}: modality badge must sit strictly above caret (never below): caret={caret:?}, badge={badge:?}"
        );
        let caret_cx = caret[0] + caret[2] * 0.5;
        assert!(
            ((badge[0] + badge[2] * 0.5) - caret_cx).abs() < 0.5,
            "{stage}: modality badge must stay centered horizontally on caret shaft: caret={caret:?}, badge={badge:?}"
        );
        assert!(
            !rt.has_key("editor-caret-top-cap"),
            "{stage}: legacy separate top-cap element must not exist"
        );
    };

    // Initial state on focus renders thickened caret (2.6pt) with steady readable `en` badge
    // above the caret shaft and status-bar modality readout (zero horizontal reflow!).
    let init_caret = rt.element_rect(EDITOR_CARET);
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("en")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("en")
    );
    assert_eq!(
        rt.element("status-input-modality").text.as_deref(),
        Some("en")
    );
    assert!(
        (init_caret[2] - 2.6).abs() < 0.05,
        "en caret={init_caret:?}"
    );
    assert_above_and_centered(&rt, "initial-en");

    let x_before = init_caret[0];

    // Step 1: OS IME emits `Some((0, 0))` while Pinyin grows (`n` -> `ni'hao` -> `ni'hao'shi'jie`).
    // Caret MUST move forward on every keystroke instead of staying frozen on the left,
    // and the above-caret badge collapses to a sleek cap so it never crowds Pinyin text!
    rt.ime(Ime::Preedit("n".to_owned(), Some((0, 0)), Vec::new()));
    rt.step();
    let x_n = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x_n > x_before,
        "caret must advance on Pinyin 'n' even when OS reports (0, 0): before={x_before}, n={x_n}"
    );
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("拼·输入")
    );
    assert_eq!(caret_text_in(&rt, EDITOR_CARET_MODALITY), None);
    assert!(
        rt.element_rect(EDITOR_CARET_MODALITY)[3] < 5.0,
        "composing above-caret cap must collapse into slim non-crowding bar"
    );
    assert_above_and_centered(&rt, "composing-n");

    rt.ime(Ime::Preedit(
        "ni'hao".to_owned(),
        Some((0, 0)),
        vec![Clause::new(0..6).target()],
    ));
    rt.step();
    let x_nihao = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x_nihao > x_n,
        "caret must advance on segmented Pinyin 'ni'hao': n={x_n}, nihao={x_nihao}"
    );

    rt.ime(Ime::Preedit(
        "ni'hao'shi'jie".to_owned(),
        Some((0, 0)),
        vec![Clause::new(0..6), Clause::new(6..14).target()],
    ));
    rt.step();
    let x_long = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x_long > x_nihao,
        "caret must keep advancing as Pinyin segments grow: nihao={x_nihao}, long={x_long}"
    );

    // Step 2: Uppercase Pinyin shows readable `⇧A` above the caret.
    rt.ime(Ime::Preedit("Pica".to_owned(), Some((4, 4)), Vec::new()));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("⇧A")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("⇧A")
    );
    assert_above_and_centered(&rt, "composing-upper");

    // Step 3: Commit Chinese text -> replaces Pinyin cleanly and displays solid accent `拼` badge above caret.
    rt.ime(Ime::Commit("你好世界".to_owned()));
    rt.step();
    rt.settle();
    let active = rt.state.active_document().unwrap();
    assert_eq!(
        rt.state.document_text(active).as_deref(),
        Some("前缀🙂你好世界\r\n")
    );
    let caret_rect = rt.element_rect(EDITOR_CARET);
    assert!(caret_rect[0] > x_before);
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("拼")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("拼")
    );
    assert_eq!(
        rt.element("status-input-modality").text.as_deref(),
        Some("拼")
    );
    let py_badge = rt.element_rect(EDITOR_CARET_MODALITY);
    assert!(
        py_badge[2] >= 15.0 && py_badge[3] >= 11.0,
        "CJK above-caret badge must stay readable: py={py_badge:?}"
    );
    assert_above_and_centered(&rt, "pinyin");

    // Step 4: Physical Shift press shows readable `拼⇧` above the caret without leaf jitter.
    let leaf_key = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|k| k.starts_with("leaf-"))
        .expect("leaf key");
    let leaf_rect_before = rt.element_rect(&leaf_key);
    let shift_mods = Mods {
        shift: true,
        ..Mods::default()
    };
    rt.physical_input(PhysicalInput::Modifiers(shift_mods));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("拼⇧")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("拼⇧")
    );
    assert!(rt.element_rect(EDITOR_CARET_MODALITY)[2] > py_badge[2] + 5.0);
    assert_above_and_centered(&rt, "pinyin-shift");
    assert_eq!(rt.element_rect(&leaf_key), leaf_rect_before);
    rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("拼")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("拼")
    );

    // Step 5: Direct ASCII keystroke switches above-caret badge back to `en`; Caps Lock
    // expands to `CAPS` (`28.0x12.0pt`) and 3.0pt caret bar without shifting the leaf!
    rt.key(KeyEvent::from(Key::Text("a".to_owned())));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("en")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("en")
    );
    assert_eq!(rt.element_rect(&leaf_key)[1], leaf_rect_before[1]);

    rt.main_win_mut()
        .input_modality
        .sync_modifier_state(KeyModifierState::default().with_caps_lock(true));
    rt.invalidate();
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("CAPS")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("CAPS")
    );
    assert_eq!(
        rt.element("status-input-modality").text.as_deref(),
        Some("CAPS")
    );
    let caps_badge_rect = rt.element_rect(EDITOR_CARET_MODALITY);
    assert!(
        (caps_badge_rect[2] - 28.0).abs() < 0.05 && (caps_badge_rect[3] - 12.0).abs() < 0.05,
        "Caps Lock above-caret badge must expand to 28.0x12.0pt: {caps_badge_rect:?}"
    );
    assert_above_and_centered(&rt, "caps");
    assert!(
        (rt.element_rect(EDITOR_CARET)[2] - 3.0).abs() < 0.05,
        "Caps Lock caret width must expand to 3.0pt"
    );
    assert_eq!(rt.element_rect(&leaf_key), leaf_rect_before);
}

#[test]
fn pinyin_preedit_visually_replaces_selected_text_and_commits_cleanly() {
    let mut rt = TestWorkbench::new()
        .with_file("replace.md", "前旧词后")
        .open_markdown("replace.md")
        .boot_ime_app((900.0, 650.0), true);
    rt.click(EDITOR_KEY);
    rt.step();
    // Select `"旧词"` (bytes 3..9).
    rt.with_tx(|s, _| {
        s.select_buffer_range(
            pica_buffer::BufferOffset::new(3)..pica_buffer::BufferOffset::new(9),
            false,
        );
    });
    rt.step();
    rt.ime(Ime::Enabled);
    rt.step();

    rt.ime(Ime::Preedit("xin".to_owned(), Some((0, 0)), Vec::new()));
    rt.step();
    let leaf_key = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|k| k.starts_with("leaf-"))
        .expect("leaf key");
    assert_eq!(
        rt.element(&leaf_key).text.as_deref(),
        Some("前xin后"),
        "preedit must visually replace selected text instead of leaving old selection trailing"
    );

    rt.ime(Ime::Commit("新".to_owned()));
    rt.step();
    let active = rt.state.active_document().unwrap();
    assert_eq!(rt.state.document_text(active).as_deref(), Some("前新后"));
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
    rt.ime(Ime::Preedit("shijie".to_owned(), Some((0, 0)), Vec::new()));
    rt.step();
    let x1 = rt.element_rect(EDITOR_CARET)[0];
    assert!(
        x1 > x0,
        "trailing blank line caret must advance with Pinyin preedit even on (0, 0): x0={x0}, x1={x1}"
    );
}

#[test]
fn ime_indicator_preferences_control_off_on_switch_always_caret_corner_and_blur() {
    use pica_settings::{ImeIndicatorMode, ImeIndicatorPosition};

    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("ime.md", "# IME Test\n\nWrite here.\n")
        .open_markdown("ime.md")
        .live()
        .boot_strict((1280.0, 820.0), false);
    rt.click(EDITOR_KEY);
    rt.settle();

    // Default: Always + Caret shows unified above-caret badge and hides corner badge.
    assert!(rt.has_key(EDITOR_CARET));
    assert!(rt.has_key(EDITOR_CARET_MODALITY));
    assert!(!rt.has_key(EDITOR_IME_CORNER_KEY));
    crate::layout_audit::audit_runtime(&rt).assert_clean("ime-582-always-caret");

    // Mode::Off hides both caret badge and corner badge while keeping the caret itself.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_ime_indicator_mode(ImeIndicatorMode::Off);
    });
    rt.settle();
    assert!(rt.has_key(EDITOR_CARET));
    assert!(!rt.has_key(EDITOR_CARET_MODALITY));
    assert!(!rt.has_key(EDITOR_IME_CORNER_KEY));
    crate::layout_audit::audit_runtime(&rt).assert_clean("ime-582-off");

    // Mode::Always + Position::Corner renders calm corner badge (zero caret flags).
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_ime_indicator_mode(ImeIndicatorMode::Always);
        w.settings_panel
            .set_ime_indicator_position(ImeIndicatorPosition::Corner);
    });
    rt.settle();
    assert!(rt.has_key(EDITOR_CARET));
    assert!(!rt.has_key(EDITOR_CARET_MODALITY));
    assert!(rt.has_key(EDITOR_IME_CORNER_KEY));
    assert_eq!(
        rt.element(EDITOR_IME_CORNER_KEY).label.as_deref(),
        Some("en")
    );
    crate::layout_audit::audit_runtime(&rt).assert_clean("ime-582-always-corner");

    // Switching to Pinyin updates corner badge live; window blur hides it immediately.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.input_modality.on_ime_commit("你好", true);
    });
    rt.settle();
    assert_eq!(
        rt.element(EDITOR_IME_CORNER_KEY).label.as_deref(),
        Some("拼")
    );

    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.window_focused = false;
    });
    rt.settle();
    assert!(
        !rt.has_key(EDITOR_IME_CORNER_KEY),
        "corner IME indicator must hide immediately when window loses focus"
    );

    // Mode::OnSwitch stays hidden at rest, appears on switch, and auto-hides after 2.5s.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.window_focused = true;
        w.editor_focused = true;
        w.settings_panel
            .set_ime_indicator_mode(ImeIndicatorMode::OnSwitch);
        w.settings_panel
            .set_ime_indicator_position(ImeIndicatorPosition::Corner);
        w.sub.last_clock_secs = 10.0;
        w.ime_indicator_visible_until = None;
        w.sync_ime_indicator_transient(10.0, None);
    });
    rt.settle();
    assert!(
        !rt.has_key(EDITOR_IME_CORNER_KEY),
        "OnSwitch mode must remain hidden at rest before any modality change"
    );

    // Switch modality back to English (`拼` -> `en`) -> appears immediately for 2.5s.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.input_modality.on_key_text("a");
        w.sub.last_clock_secs = 10.5;
        assert!(w.sync_ime_indicator_transient(10.5, None));
    });
    rt.settle();
    assert!(rt.has_key(EDITOR_IME_CORNER_KEY));
    assert_eq!(
        rt.element(EDITOR_IME_CORNER_KEY).label.as_deref(),
        Some("en")
    );

    // Advancing clock beyond 2.5s hides it cleanly.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.sub.last_clock_secs = 13.5;
        assert!(w.sync_ime_indicator_transient(13.5, None));
    });
    rt.settle();
    assert!(
        !rt.has_key(EDITOR_IME_CORNER_KEY),
        "OnSwitch mode must auto-hide cleanly after transient window expires"
    );

    // Caps Lock transition also arms OnSwitch transient visibility cleanly.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.input_modality
            .sync_modifier_state(KeyModifierState::default().with_caps_lock(true));
        assert!(w.sync_ime_indicator_transient(20.0, None));
        assert!(w.ime_indicator_visible(20.5));
        assert!(!w.ime_indicator_visible(23.0));
        w.input_modality
            .sync_modifier_state(KeyModifierState::default());
    });

    // Settings -> Editor renders both IME segmented controls cleanly.
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_active_section(crate::settings_sections::SettingsSection::Editor);
        crate::workbench_host::dispatch_command_effect(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::Settings,
            tx,
        );
    });
    rt.settle();
    assert!(rt.has_key("settings-ime-indicator-mode-group"));
    assert!(rt.has_key("settings-ime-indicator-position-group"));
    crate::layout_audit::audit_runtime(&rt).assert_clean("ime-582-settings-editor");
}

#[test]
fn event_driven_push_handles_rapid_switches_blur_and_post_idle_updates() {
    use pica_settings::{ImeIndicatorMode, ImeIndicatorPosition};

    let mut tracker = InputModalityTracker::new();
    tracker.mark_event_driven_for_test();
    assert!(tracker.has_event_driven_watcher());
    let push = tracker.test_push_handle();

    let snap = |id: &str, mode: ConversionMode| InputSourceSnapshot {
        source_id: id.to_owned(),
        language: None,
        ascii_capable: mode == ConversionMode::Direct,
        uses_ime: id != "keyboard-us",
        conversion_mode: mode,
    };

    // 5x consecutive rapid switches preserve the exact final edge without loss.
    for (id, mode) in [
        ("pinyin", ConversionMode::Native),
        ("rime", ConversionMode::Native),
        ("keyboard-us", ConversionMode::Direct),
        ("mozc", ConversionMode::Native),
        ("pinyin", ConversionMode::Native),
    ] {
        push.push(snap(id, mode));
    }
    assert!(tracker.poll_os_probe());
    assert_eq!(tracker.modality(None).tag_label(), Some("拼"));
    // Duplicate push is deduplicated and does not re-trigger `poll_os_probe`.
    push.push(snap("pinyin", ConversionMode::Native));
    assert!(!tracker.poll_os_probe());

    // While unfocused, pushes do not drain immediately; refocus reconciles latest state.
    assert!(!tracker.on_window_focus(false));
    push.push(snap("rime", ConversionMode::Native));
    assert!(tracker.on_window_focus(true));
    assert_eq!(tracker.modality(None).tag_label(), Some("Rime"));
    assert!(!tracker.poll_os_probe());

    // Live runtime check: sitting idle past BLINK_IDLE_LIMIT_SECS (>60s) still reflects
    // an OS push switch immediately across status bar and OnSwitch corner badge.
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("idle.md", "# Idle Test\n")
        .open_markdown("idle.md")
        .live()
        .boot_strict((1280.0, 820.0), false);
    rt.click(EDITOR_KEY);
    rt.settle();
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.input_modality.mark_event_driven_for_test();
        w.settings_panel
            .set_ime_indicator_mode(ImeIndicatorMode::OnSwitch);
        w.settings_panel
            .set_ime_indicator_position(ImeIndicatorPosition::Corner);
        w.caret_activity_at = 0.0;
        w.sub.last_clock_secs = 90.0;
        w.ime_indicator_visible_until = None;
        w.sync_ime_indicator_transient(90.0, None);
    });
    rt.settle();
    assert!(!rt.has_key(EDITOR_IME_CORNER_KEY));

    let rt_push = rt.main_win().input_modality.test_push_handle();
    rt_push.push(snap("pinyin", ConversionMode::Native));
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        assert!(w.input_modality.poll_os_probe());
        w.sub.last_clock_secs = 90.1;
        assert!(w.sync_ime_indicator_transient(90.1, None));
    });
    rt.settle();
    assert!(rt.has_key(EDITOR_IME_CORNER_KEY));
    assert_eq!(
        rt.element(EDITOR_IME_CORNER_KEY).label.as_deref(),
        Some("拼")
    );
    assert_eq!(
        rt.element("status-input-modality").text.as_deref(),
        Some("拼")
    );
}

#[test]
fn linux_dbus_pure_parsers_decode_fcitx_ibus_and_address_file() {
    let fcitx_active = linux_dbus::fcitx_state_to_snapshot("pinyin".to_owned(), Some(2));
    assert!(fcitx_active.uses_ime);
    assert_eq!(fcitx_active.conversion_mode, ConversionMode::Native);
    assert_eq!(fcitx_active.kind(), InputMethodKind::Pinyin);

    let fcitx_inactive = linux_dbus::fcitx_state_to_snapshot("pinyin".to_owned(), Some(1));
    assert_eq!(fcitx_inactive.conversion_mode, ConversionMode::Direct);
    assert_eq!(fcitx_inactive.kind(), InputMethodKind::English);

    let ibus_py = linux_dbus::ibus_engine_to_snapshot("libpinyin".to_owned());
    assert!(ibus_py.uses_ime);
    assert_eq!(ibus_py.kind(), InputMethodKind::Pinyin);

    let ibus_en = linux_dbus::ibus_engine_to_snapshot("xkb:us::eng".to_owned());
    assert!(!ibus_en.uses_ime);
    assert_eq!(ibus_en.kind(), InputMethodKind::English);

    let sample_bus = "\
# This file is created by ibus-daemon
IBUS_ADDRESS=unix:path=/run/user/1000/ibus/socket
IBUS_DAEMON_PID=12345
";
    assert_eq!(
        linux_dbus::parse_ibus_address_file(sample_bus).as_deref(),
        Some("unix:path=/run/user/1000/ibus/socket")
    );
    assert_eq!(
        linux_dbus::parse_ibus_address_file("# empty\nFOO=bar\n"),
        None
    );
}
