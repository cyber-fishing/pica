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
    InputMethodKind, OsInputSource, classify_engine_id, parse_macos_hitoolbox_sources,
};
use crate::state::WorkbenchRead as _;
use crate::test_support::TestWorkbench;
use crate::view::{
    EDITOR_CARET, EDITOR_CARET_MODALITY, EDITOR_CARET_TOP_CAP, EDITOR_IME_CORNER_KEY, EDITOR_KEY,
};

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
    assert!(tracker.apply_os_source(&OsInputSource {
        id: "rime".to_owned(),
        is_ime: true,
        native_mode: true,
    }));
    assert_eq!(tracker.modality(None).tag_label(), Some("Rime"));
    assert!(tracker.apply_os_source(&OsInputSource {
        id: "rime".to_owned(),
        is_ime: true,
        native_mode: false,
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

    // Initial state on focus renders thickened caret (2.6pt) with steady readable `EN` bottom flag
    // and status-bar modality readout (zero horizontal reflow!).
    let init_caret = rt.element_rect(EDITOR_CARET);
    let init_top = rt.element_rect(EDITOR_CARET_TOP_CAP);
    let init_bot = rt.element_rect(EDITOR_CARET_MODALITY);
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("en")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("EN")
    );
    assert_eq!(caret_text_in(&rt, EDITOR_CARET_TOP_CAP), None);
    assert_eq!(
        rt.element("status-input-modality").text.as_deref(),
        Some("en")
    );
    assert!(
        (init_caret[2] - 2.6).abs() < 0.05,
        "en caret={init_caret:?}"
    );
    assert!(
        init_top[1] < init_caret[1] && init_bot[1] + init_bot[3] > init_caret[1] + init_caret[3],
        "top/bottom tabs must cap the top and bottom tips of the caret shaft: caret={init_caret:?}, top={init_top:?}, bot={init_bot:?}"
    );
    let caret_cx = init_caret[0] + init_caret[2] * 0.5;
    assert!(
        ((init_top[0] + init_top[2] * 0.5) - caret_cx).abs() < 0.5
            && ((init_bot[0] + init_bot[2] * 0.5) - caret_cx).abs() < 0.5,
        "top/bottom tabs must stay centered horizontally on the caret shaft"
    );

    let x_before = init_caret[0];

    // Step 1: OS IME emits `Some((0, 0))` while Pinyin grows (`n` -> `ni'hao` -> `ni'hao'shi'jie`).
    // Caret MUST move forward on every keystroke instead of staying frozen on the left,
    // and bottom badge collapses to a sleek anchor bar so it never crowds Pinyin text!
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
        "composing bottom tab must collapse into slim non-crowding anchor bar"
    );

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

    // Step 2: Uppercase Pinyin raises readable `⇧` top flag while keeping bottom anchor slim.
    rt.ime(Ime::Preedit("Pica".to_owned(), Some((4, 4)), Vec::new()));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("⇧A")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_TOP_CAP).as_deref(),
        Some("⇧")
    );
    assert!(
        rt.element_rect(EDITOR_CARET_TOP_CAP)[2] > init_top[2] + 5.0,
        "uppercase Pinyin must expand top indicator flag for visible `⇧`"
    );

    // Step 3: Commit Chinese text -> replaces Pinyin cleanly and displays solid accent `拼` flag.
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
    let py_top = rt.element_rect(EDITOR_CARET_TOP_CAP);
    let py_bot = rt.element_rect(EDITOR_CARET_MODALITY);
    assert!(
        py_bot[2] >= 14.0 && py_bot[3] >= 11.0,
        "CJK bottom flag must stay readable: py={py_bot:?}"
    );
    let py_cx = caret_rect[0] + caret_rect[2] * 0.5;
    assert!(
        ((py_top[0] + py_top[2] * 0.5) - py_cx).abs() < 0.5
            && ((py_bot[0] + py_bot[2] * 0.5) - py_cx).abs() < 0.5,
        "CJK top/bottom flags must stay horizontally centered on caret shaft"
    );

    // Step 4: Physical Shift press raises readable `⇧` top flag (`拼⇧`) without leaf jitter.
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
        caret_text_in(&rt, EDITOR_CARET_TOP_CAP).as_deref(),
        Some("⇧")
    );
    assert!(rt.element_rect(EDITOR_CARET_TOP_CAP)[2] > py_top[2] + 5.0);
    assert_eq!(rt.element_rect(&leaf_key), leaf_rect_before);
    rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("拼")
    );
    assert_eq!(caret_text_in(&rt, EDITOR_CARET_TOP_CAP), None);

    // Step 5: Direct ASCII keystroke switches bottom flag back to `EN`; Caps Lock
    // raises readable `A` top flag (`14.0x12.0pt`) and 3.0pt caret bar without shifting the leaf!
    rt.key(KeyEvent::from(Key::Text("a".to_owned())));
    rt.step();
    assert_eq!(
        rt.element(EDITOR_CARET_MODALITY).label.as_deref(),
        Some("en")
    );
    assert_eq!(
        caret_text_in(&rt, EDITOR_CARET_MODALITY).as_deref(),
        Some("EN")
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
        caret_text_in(&rt, EDITOR_CARET_TOP_CAP).as_deref(),
        Some("A")
    );
    assert_eq!(
        rt.element("status-input-modality").text.as_deref(),
        Some("CAPS")
    );
    let caps_top_rect = rt.element_rect(EDITOR_CARET_TOP_CAP);
    assert!(
        (caps_top_rect[2] - 14.0).abs() < 0.05 && (caps_top_rect[3] - 12.0).abs() < 0.05,
        "Caps Lock top flag must expand to 14.0x12.0pt: {caps_top_rect:?}"
    );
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

    // Default: Always + Caret shows caret flags and hides corner badge.
    assert!(rt.has_key(EDITOR_CARET));
    assert!(rt.has_key(EDITOR_CARET_MODALITY));
    assert!(rt.has_key(EDITOR_CARET_TOP_CAP));
    assert!(!rt.has_key(EDITOR_IME_CORNER_KEY));
    crate::layout_audit::audit_runtime(&rt).assert_clean("ime-582-always-caret");

    // Mode::Off hides both caret flags and corner badge while keeping the caret itself.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_ime_indicator_mode(ImeIndicatorMode::Off);
    });
    rt.settle();
    assert!(rt.has_key(EDITOR_CARET));
    assert!(!rt.has_key(EDITOR_CARET_MODALITY));
    assert!(!rt.has_key(EDITOR_CARET_TOP_CAP));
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
