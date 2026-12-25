//! Unit tests for pure-safe-Rust input-source classification and normalization.

use crate::{
    ConversionMode, InputMethodKind, InputSourceSnapshot, classify_engine_id,
    parse_macos_hitoolbox_sources, snapshot_from_macos, snapshot_from_windows,
};

#[test]
fn classifies_engine_ids_and_windows_langids() {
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
    assert_eq!(classify_engine_id("0x0804"), InputMethodKind::Pinyin);
    assert_eq!(classify_engine_id("0x0404"), InputMethodKind::Zhuyin);
    assert_eq!(classify_engine_id("0x0411"), InputMethodKind::Japanese);
    assert_eq!(classify_engine_id("0x0412"), InputMethodKind::Korean);
    assert_eq!(classify_engine_id("0x0409"), InputMethodKind::English);
}

#[test]
fn snapshot_kind_respects_direct_mode_and_language_fallback() {
    let direct_rime = InputSourceSnapshot {
        source_id: "rime".to_owned(),
        language: Some("zh-Hans".to_owned()),
        ascii_capable: true,
        uses_ime: true,
        conversion_mode: ConversionMode::Direct,
    };
    assert_eq!(direct_rime.kind(), InputMethodKind::English);

    let native_rime = InputSourceSnapshot {
        conversion_mode: ConversionMode::Native,
        ..direct_rime
    };
    assert_eq!(native_rime.kind(), InputMethodKind::Rime);

    let lang_fallback = InputSourceSnapshot {
        source_id: "vendor.custom.unknown".to_owned(),
        language: Some("ja-JP".to_owned()),
        ascii_capable: false,
        uses_ime: true,
        conversion_mode: ConversionMode::Native,
    };
    assert_eq!(lang_fallback.kind(), InputMethodKind::Japanese);

    let ascii_layout = InputSourceSnapshot {
        source_id: "custom.layout".to_owned(),
        language: None,
        ascii_capable: true,
        uses_ime: false,
        conversion_mode: ConversionMode::Direct,
    };
    assert_eq!(ascii_layout.kind(), InputMethodKind::English);
}

#[test]
fn macos_snapshot_keeps_ascii_capable_third_party_cjk_imes_native() {
    let squirrel = snapshot_from_macos(
        "im.rime.inputmethod.Squirrel.Hans".to_owned(),
        Some("zh-Hans".to_owned()),
        true,
        true,
    );
    assert!(squirrel.uses_ime);
    assert_eq!(squirrel.conversion_mode, ConversionMode::Native);
    assert_eq!(squirrel.kind(), InputMethodKind::Rime);

    let wetype = snapshot_from_macos(
        "com.tencent.inputmethod.wetype.pinyin".to_owned(),
        Some("zh-Hans".to_owned()),
        true,
        true,
    );
    assert!(wetype.uses_ime);
    assert_eq!(wetype.conversion_mode, ConversionMode::Native);
    assert_eq!(wetype.kind(), InputMethodKind::Pinyin);

    let roman = snapshot_from_macos(
        "com.apple.inputmethod.Kotoeri.Roman".to_owned(),
        Some("en".to_owned()),
        true,
        true,
    );
    assert_eq!(roman.conversion_mode, ConversionMode::Direct);
    assert_eq!(roman.kind(), InputMethodKind::English);

    let abc = snapshot_from_macos(
        "com.apple.keylayout.ABC".to_owned(),
        Some("en".to_owned()),
        true,
        false,
    );
    assert!(!abc.uses_ime);
    assert_eq!(abc.conversion_mode, ConversionMode::Direct);
    assert_eq!(abc.kind(), InputMethodKind::English);
}

#[test]
fn windows_snapshot_tracks_langid_open_status_and_native_bit() {
    let zh_native = snapshot_from_windows(0x0804, Some(true), Some(0x0001));
    assert!(zh_native.uses_ime);
    assert_eq!(zh_native.conversion_mode, ConversionMode::Native);
    assert_eq!(zh_native.kind(), InputMethodKind::Pinyin);

    let zh_ascii_bit_off = snapshot_from_windows(0x0804, Some(true), Some(0x0000));
    assert!(zh_ascii_bit_off.uses_ime);
    assert_eq!(zh_ascii_bit_off.conversion_mode, ConversionMode::Direct);
    assert_eq!(zh_ascii_bit_off.kind(), InputMethodKind::English);

    let zh_closed = snapshot_from_windows(0x0804, Some(false), Some(0x0001));
    assert_eq!(zh_closed.conversion_mode, ConversionMode::Direct);
    assert_eq!(zh_closed.kind(), InputMethodKind::English);

    let tw_unknown_imm = snapshot_from_windows(0x0404, None, None);
    assert_eq!(tw_unknown_imm.conversion_mode, ConversionMode::Unknown);
    assert_eq!(tw_unknown_imm.kind(), InputMethodKind::Zhuyin);

    let ja_native = snapshot_from_windows(0x0411, Some(true), Some(0x0001));
    assert_eq!(ja_native.kind(), InputMethodKind::Japanese);

    let ko_native = snapshot_from_windows(0x0412, Some(true), Some(0x0001));
    assert_eq!(ko_native.kind(), InputMethodKind::Korean);

    let en = snapshot_from_windows(0x0409, Some(false), None);
    assert!(!en.uses_ime);
    assert_eq!(en.conversion_mode, ConversionMode::Direct);
    assert_eq!(en.kind(), InputMethodKind::English);
}

#[test]
fn parses_macos_hitoolbox_plist_output() {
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
    assert_eq!(
        parse_macos_hitoolbox_sources(mac_pinyin).map(|s| s.kind()),
        Some(InputMethodKind::Pinyin)
    );

    let mac_abc = r#"(
        {
            InputSourceKind = "Keyboard Layout";
            "KeyboardLayout ID" = 252;
            "KeyboardLayout Name" = ABC;
        }
    )"#;
    assert_eq!(
        parse_macos_hitoolbox_sources(mac_abc).map(|s| s.kind()),
        Some(InputMethodKind::English)
    );

    let mac_rime = r#"(
        {
            "Bundle ID" = "im.rime.inputmethod.Squirrel";
            InputSourceKind = "Keyboard Input Method";
        }
    )"#;
    assert_eq!(
        parse_macos_hitoolbox_sources(mac_rime).map(|s| s.kind()),
        Some(InputMethodKind::Rime)
    );
}

#[test]
fn input_method_kind_tags_match_ui_contract() {
    assert!(!InputMethodKind::English.is_cjk());
    assert!(InputMethodKind::Pinyin.is_cjk());
    assert_eq!(InputMethodKind::English.lower_tag(), "en");
    assert_eq!(InputMethodKind::English.shift_tag(), "EN");
    assert_eq!(InputMethodKind::English.caps_tag(), "CAPS");
    assert_eq!(InputMethodKind::Pinyin.lower_tag(), "拼");
    assert_eq!(InputMethodKind::Pinyin.shift_tag(), "拼⇧");
    assert_eq!(InputMethodKind::Pinyin.caps_tag(), "拼·A");
    assert_eq!(InputMethodKind::Rime.lower_tag(), "Rime");
}
