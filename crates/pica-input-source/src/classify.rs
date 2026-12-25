//! Pure-safe-Rust OS input-source classification and snapshot normalization
//! aligned with `anomalyco/rune#11131` semantics.

/// Specific input method family shown on the editor caret and status bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InputMethodKind {
    /// No input method signal observed yet.
    #[default]
    Unknown,
    /// Direct Latin / ASCII keyboard layout.
    English,
    /// Chinese Pinyin IME (Apple SCIM Pinyin, Fcitx5/IBus Pinyin, Sogou, WeType, MS Pinyin).
    Pinyin,
    /// Chinese Shuangpin (Double Pinyin) IME.
    Shuangpin,
    /// Chinese Wubi IME.
    Wubi,
    /// Rime / Squirrel / Weasel IME engine.
    Rime,
    /// Traditional Chinese Zhuyin / Bopomofo IME.
    Zhuyin,
    /// Traditional Chinese Cangjie / Sucheng IME.
    Cangjie,
    /// Other Chinese IME engine.
    ChineseOther,
    /// Japanese IME (Kotoeri, Mozc, Anthy, KKC, SKK).
    Japanese,
    /// Korean Hangul IME.
    Korean,
}

impl InputMethodKind {
    /// Returns `true` when this input method is a CJK / IME layout rather than
    /// direct Latin keyboard input.
    #[must_use]
    pub const fn is_cjk(self) -> bool {
        !matches!(self, Self::Unknown | Self::English)
    }

    /// Compact typographic label for the caret badge in lowercase / normal mode.
    #[must_use]
    pub const fn lower_tag(self) -> &'static str {
        match self {
            Self::Unknown | Self::English => "en",
            Self::Pinyin => "拼",
            Self::Shuangpin => "双",
            Self::Wubi => "五",
            Self::Rime => "Rime",
            Self::Zhuyin => "注",
            Self::Cangjie => "仓",
            Self::ChineseOther => "中",
            Self::Japanese => "あ",
            Self::Korean => "한",
        }
    }

    /// Compact typographic label when Shift is held in this input method.
    #[must_use]
    pub const fn shift_tag(self) -> &'static str {
        match self {
            Self::Unknown | Self::English => "EN",
            Self::Pinyin => "拼⇧",
            Self::Shuangpin => "双⇧",
            Self::Wubi => "五⇧",
            Self::Rime => "Rime⇧",
            Self::Zhuyin => "注⇧",
            Self::Cangjie => "仓⇧",
            Self::ChineseOther => "中⇧",
            Self::Japanese => "あ⇧",
            Self::Korean => "한⇧",
        }
    }

    /// Compact typographic label when Caps Lock is toggled on.
    #[must_use]
    pub const fn caps_tag(self) -> &'static str {
        match self {
            Self::Unknown | Self::English => "CAPS",
            Self::Pinyin => "拼·A",
            Self::Shuangpin => "双·A",
            Self::Wubi => "五·A",
            Self::Rime => "Rime·A",
            Self::Zhuyin => "注·A",
            Self::Cangjie => "仓·A",
            Self::ChineseOther => "中·A",
            Self::Japanese => "あ·A",
            Self::Korean => "한·A",
        }
    }
}

/// Active conversion mode inside an input method engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConversionMode {
    /// Direct ASCII / Latin passthrough mode.
    Direct,
    /// Native script / CJK conversion mode.
    Native,
    /// Mode could not be determined from the OS API.
    #[default]
    Unknown,
}

/// Cross-platform OS input-source snapshot aligned with `anomalyco/rune#11131`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputSourceSnapshot {
    /// Platform source/engine identifier (e.g. `"pinyin"`, `"keyboard-us"`,
    /// `"com.apple.inputmethod.SCIM.ITABC"`, `"0x0804"`).
    pub source_id: String,
    /// Optional BCP-47 language tag reported by the OS (e.g. `"zh-Hans"`, `"en"`).
    pub language: Option<String>,
    /// Whether the OS marks this input source as ASCII-capable.
    pub ascii_capable: bool,
    /// Whether an IME engine is active (as opposed to a direct keyboard layout).
    pub uses_ime: bool,
    /// Active conversion mode of the IME engine.
    pub conversion_mode: ConversionMode,
}

impl InputSourceSnapshot {
    /// Classifies this OS input-source snapshot into an [`InputMethodKind`].
    #[must_use]
    pub fn kind(&self) -> InputMethodKind {
        if self.uses_ime && self.conversion_mode == ConversionMode::Direct {
            return InputMethodKind::English;
        }
        let detected = classify_engine_id(&self.source_id);
        if detected != InputMethodKind::Unknown {
            return detected;
        }
        if let Some(lang) = self.language.as_deref() {
            let lower = lang.trim().to_ascii_lowercase();
            if lower.starts_with("ja") {
                return InputMethodKind::Japanese;
            }
            if lower.starts_with("ko") {
                return InputMethodKind::Korean;
            }
            if lower.starts_with("zh") {
                return InputMethodKind::ChineseOther;
            }
            if lower.starts_with("en") {
                return InputMethodKind::English;
            }
        }
        if self.uses_ime && self.conversion_mode == ConversionMode::Native {
            InputMethodKind::ChineseOther
        } else if !self.uses_ime && self.ascii_capable {
            InputMethodKind::English
        } else {
            InputMethodKind::Unknown
        }
    }
}

/// Classifies a platform keyboard layout, IME engine identifier, or Windows
/// hex LANGID string into [`InputMethodKind`].
#[must_use]
pub fn classify_engine_id(raw: &str) -> InputMethodKind {
    let id = raw.trim().to_ascii_lowercase();
    if id.is_empty() {
        return InputMethodKind::Unknown;
    }
    match id.as_str() {
        "0x0804" => return InputMethodKind::Pinyin,
        "0x0404" | "0x0c04" | "0x1004" => return InputMethodKind::Zhuyin,
        "0x0411" => return InputMethodKind::Japanese,
        "0x0412" => return InputMethodKind::Korean,
        "0x0409" | "0x0809" | "0x0c09" | "0x1009" => return InputMethodKind::English,
        _ => {}
    }
    if id.starts_with("keyboard-")
        || id.starts_with("xkb:")
        || id.contains(".keylayout.")
        || id.ends_with(".roman")
        || matches!(
            id.as_str(),
            "abc"
                | "us"
                | "u.s."
                | "en"
                | "eng"
                | "english"
                | "british"
                | "roman"
                | "dvorak"
                | "colemak"
        )
    {
        return InputMethodKind::English;
    }
    if id.contains("shuangpin") {
        return InputMethodKind::Shuangpin;
    }
    if id.contains("wubi") || id.contains("wbx") || id.contains("wbpy") {
        return InputMethodKind::Wubi;
    }
    if id.contains("rime") || id.contains("squirrel") || id.contains("weasel") {
        return InputMethodKind::Rime;
    }
    if id.contains("zhuyin") || id.contains("bopomofo") || id.contains("chewing") {
        return InputMethodKind::Zhuyin;
    }
    if id.contains("cangjie") || id.contains("sucheng") {
        return InputMethodKind::Cangjie;
    }
    if id.contains("kotoeri")
        || id.contains("mozc")
        || id.contains("anthy")
        || id.contains("japanese")
        || id.contains(".kkc")
        || id.contains("skk")
    {
        return InputMethodKind::Japanese;
    }
    if id.contains("hangul") || id.contains("korean") {
        return InputMethodKind::Korean;
    }
    const PINYIN_MARKERS: [&str; 9] = [
        "pinyin", "itabc", "sogou", "wetype", "baidu", "scim", "mspy", "sunpy", "chinese",
    ];
    if PINYIN_MARKERS.iter().any(|marker| id.contains(marker)) {
        return InputMethodKind::Pinyin;
    }
    if id.contains("tcim") || id.contains("cjk") {
        return InputMethodKind::ChineseOther;
    }
    InputMethodKind::Unknown
}

/// Normalizes a macOS HIToolbox TIS snapshot without misclassifying third-party
/// CJK IMEs (Squirrel/Rime, Sogou, WeType) that declare `IsASCIICapable = true`.
#[must_use]
pub fn snapshot_from_macos(
    source_id: String,
    language: Option<String>,
    ascii_capable: bool,
    is_ime_type: bool,
) -> InputSourceSnapshot {
    let classified = classify_engine_id(&source_id);
    let uses_ime = is_ime_type || classified.is_cjk();
    let conversion_mode = if uses_ime {
        if classified == InputMethodKind::English {
            ConversionMode::Direct
        } else {
            ConversionMode::Native
        }
    } else {
        ConversionMode::Direct
    };
    InputSourceSnapshot {
        source_id,
        language,
        ascii_capable,
        uses_ime,
        conversion_mode,
    }
}

/// Normalizes a Windows keyboard layout LANGID plus optional IMM32 open status
/// and conversion mode bitfield (`IME_CMODE_NATIVE = 0x0001`).
#[must_use]
pub fn snapshot_from_windows(
    lang_id: u16,
    imm_open: Option<bool>,
    imm_conversion: Option<u32>,
) -> InputSourceSnapshot {
    const IME_CMODE_NATIVE: u32 = 0x0001;
    let primary = lang_id & 0x03FF;
    let source_id = format!("0x{lang_id:04x}");
    let language = match lang_id {
        0x0804 | 0x1004 => Some("zh-Hans".to_owned()),
        0x0404 | 0x0C04 => Some("zh-Hant".to_owned()),
        0x0411 => Some("ja".to_owned()),
        0x0412 => Some("ko".to_owned()),
        _ if primary == 0x09 => Some("en".to_owned()),
        _ => None,
    };
    let is_cjk_lang = matches!(primary, 0x04 | 0x11 | 0x12);
    let uses_ime = is_cjk_lang || imm_open == Some(true);
    let conversion_mode = if !uses_ime {
        ConversionMode::Direct
    } else if let Some(open) = imm_open {
        if !open {
            ConversionMode::Direct
        } else if let Some(conv) = imm_conversion {
            if (conv & IME_CMODE_NATIVE) != 0 {
                ConversionMode::Native
            } else {
                ConversionMode::Direct
            }
        } else {
            ConversionMode::Native
        }
    } else {
        ConversionMode::Unknown
    };
    let ascii_capable = conversion_mode == ConversionMode::Direct || !is_cjk_lang;
    InputSourceSnapshot {
        source_id,
        language,
        ascii_capable,
        uses_ime,
        conversion_mode,
    }
}

/// Parses `defaults read com.apple.HIToolbox AppleSelectedInputSources` output
/// into an [`InputSourceSnapshot`] (fallback and unit-test helper).
#[must_use]
pub fn parse_macos_hitoolbox_sources(raw: &str) -> Option<InputSourceSnapshot> {
    let mut input_mode: Option<String> = None;
    let mut bundle_id: Option<String> = None;
    let mut layout_name: Option<String> = None;
    for line in raw.lines() {
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs.trim().trim_matches('"');
        let val = rhs.trim().trim_end_matches(';').trim().trim_matches('"');
        if val.is_empty() {
            continue;
        }
        match key {
            "Input Mode" => input_mode = Some(val.to_owned()),
            "Bundle ID" => bundle_id = Some(val.to_owned()),
            "KeyboardLayout Name" => layout_name = Some(val.to_owned()),
            _ => {}
        }
    }
    if let Some(mode) = input_mode {
        let is_cjk = classify_engine_id(&mode).is_cjk();
        return Some(snapshot_from_macos(mode, None, !is_cjk, is_cjk));
    }
    if let Some(bundle) = bundle_id {
        let is_cjk = classify_engine_id(&bundle).is_cjk();
        return Some(snapshot_from_macos(bundle, None, !is_cjk, is_cjk));
    }
    layout_name.map(|layout| {
        let is_cjk = classify_engine_id(&layout).is_cjk();
        snapshot_from_macos(layout, None, !is_cjk, is_cjk)
    })
}
