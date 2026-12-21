//! Cross-platform, pure-safe-Rust OS input-source classification and off-thread
//! probing (`Linux` Fcitx5/Fcitx4/IBus and `macOS` HIToolbox via `defaults`).
//!
//! Strictly `unsafe_code = "forbid"` and zero OS permissions required.

/// Specific input method family shown on the editor caret and status bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum InputMethodKind {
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
    pub(crate) const fn is_cjk(self) -> bool {
        !matches!(self, Self::Unknown | Self::English)
    }

    /// Compact typographic label for the caret badge in lowercase / normal mode.
    #[must_use]
    pub(crate) const fn lower_tag(self) -> &'static str {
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
    pub(crate) const fn shift_tag(self) -> &'static str {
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
    pub(crate) const fn caps_tag(self) -> &'static str {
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

/// Platform input-source snapshot (forward-compatible with Rune `#582`
/// `InputSourceState` and produced by off-thread Linux / macOS probes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OsInputSource {
    /// Platform source/engine ID (e.g. `"pinyin"`, `"keyboard-us"`, `"com.apple.inputmethod.SCIM.ITABC"`).
    pub(crate) id: String,
    /// Whether an IME engine is active (as opposed to a direct keyboard layout).
    pub(crate) is_ime: bool,
    /// Whether the active IME is currently in native CJK conversion mode.
    pub(crate) native_mode: bool,
}

impl OsInputSource {
    /// Classifies an OS input-source snapshot into an [`InputMethodKind`].
    #[must_use]
    pub(crate) fn kind(&self) -> InputMethodKind {
        if self.is_ime && !self.native_mode {
            return InputMethodKind::English;
        }
        let detected = classify_engine_id(&self.id);
        if detected != InputMethodKind::Unknown {
            return detected;
        }
        if self.is_ime && self.native_mode {
            InputMethodKind::ChineseOther
        } else {
            InputMethodKind::Unknown
        }
    }
}

/// Result of one background OS input-source probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeResult {
    /// Detected input source, when available.
    pub(crate) source: Option<OsInputSource>,
    /// `true` only when no OS probing CLI exists on this machine.
    pub(crate) backend_missing: bool,
}

/// Classifies a platform keyboard layout or IME engine identifier into
/// [`InputMethodKind`].
#[must_use]
pub(crate) fn classify_engine_id(raw: &str) -> InputMethodKind {
    let id = raw.trim().to_ascii_lowercase();
    if id.is_empty() {
        return InputMethodKind::Unknown;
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

/// Parses `defaults read com.apple.HIToolbox AppleSelectedInputSources` output
/// into an [`OsInputSource`] without requiring any permissions or `unsafe` FFI.
#[cfg(any(target_os = "macos", test))]
#[must_use]
pub(crate) fn parse_macos_hitoolbox_sources(raw: &str) -> Option<OsInputSource> {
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
        let kind = classify_engine_id(&mode);
        let is_cjk = kind.is_cjk();
        return Some(OsInputSource {
            id: mode,
            is_ime: is_cjk,
            native_mode: is_cjk,
        });
    }
    if let Some(bundle) = bundle_id {
        let kind = classify_engine_id(&bundle);
        let is_cjk = kind.is_cjk();
        return Some(OsInputSource {
            id: bundle,
            is_ime: is_cjk,
            native_mode: is_cjk,
        });
    }
    layout_name.map(|layout| {
        let kind = classify_engine_id(&layout);
        let is_cjk = kind.is_cjk();
        OsInputSource {
            id: layout,
            is_ime: is_cjk,
            native_mode: is_cjk,
        }
    })
}

/// Probes the current OS input source off-thread. Never panics and never blocks
/// the UI thread.
#[must_use]
pub(crate) fn probe_os_input_source() -> ProbeResult {
    #[cfg(target_os = "linux")]
    {
        probe_linux_input_source()
    }
    #[cfg(target_os = "macos")]
    {
        probe_macos_input_source()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        ProbeResult {
            source: None,
            backend_missing: true,
        }
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_input_source() -> ProbeResult {
    match std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.HIToolbox", "AppleSelectedInputSources"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            ProbeResult {
                source: parse_macos_hitoolbox_sources(&text),
                backend_missing: false,
            }
        }
        Ok(_) => ProbeResult {
            source: None,
            backend_missing: false,
        },
        Err(err) => ProbeResult {
            source: None,
            backend_missing: err.kind() == std::io::ErrorKind::NotFound,
        },
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_input_source() -> ProbeResult {
    let mut found_backend = false;
    for binary in ["fcitx5-remote", "fcitx-remote"] {
        match probe_fcitx_binary(binary) {
            FcitxAttempt::Detected(src) => {
                return ProbeResult {
                    source: Some(src),
                    backend_missing: false,
                };
            }
            FcitxAttempt::PresentNoAnswer => found_backend = true,
            FcitxAttempt::NotFound => {}
        }
    }
    match probe_ibus() {
        FcitxAttempt::Detected(src) => ProbeResult {
            source: Some(src),
            backend_missing: false,
        },
        FcitxAttempt::PresentNoAnswer => ProbeResult {
            source: None,
            backend_missing: false,
        },
        FcitxAttempt::NotFound => ProbeResult {
            source: None,
            backend_missing: !found_backend,
        },
    }
}

#[cfg(target_os = "linux")]
enum FcitxAttempt {
    Detected(OsInputSource),
    PresentNoAnswer,
    NotFound,
}

#[cfg(target_os = "linux")]
fn probe_fcitx_binary(binary: &str) -> FcitxAttempt {
    let name_out = match std::process::Command::new(binary).arg("-n").output() {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FcitxAttempt::NotFound,
        Err(_) => return FcitxAttempt::PresentNoAnswer,
    };
    if !name_out.status.success() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let id = String::from_utf8_lossy(&name_out.stdout).trim().to_owned();
    if id.is_empty() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let state_out = std::process::Command::new(binary).output().ok();
    let active_code = state_out
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let kind = classify_engine_id(&id);
    let is_ime = kind.is_cjk() || active_code.as_deref() == Some("2");
    let native_mode = active_code
        .as_deref()
        .map_or(kind.is_cjk(), |code| code == "2");
    FcitxAttempt::Detected(OsInputSource {
        id,
        is_ime,
        native_mode,
    })
}

#[cfg(target_os = "linux")]
fn probe_ibus() -> FcitxAttempt {
    let out = match std::process::Command::new("ibus").arg("engine").output() {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FcitxAttempt::NotFound,
        Err(_) => return FcitxAttempt::PresentNoAnswer,
    };
    if !out.status.success() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if id.is_empty() {
        return FcitxAttempt::PresentNoAnswer;
    }
    let is_cjk = classify_engine_id(&id).is_cjk();
    FcitxAttempt::Detected(OsInputSource {
        id,
        is_ime: is_cjk,
        native_mode: is_cjk,
    })
}
