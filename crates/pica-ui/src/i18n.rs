//! Interface localization bridge for `pica-ui`.
//!
//! All translations live in the single shared language pack loaded by
//! [`pica_workbench::i18n`] (`crates/pica-workbench/locales/ui.yml`).

use pica_markdown::{CodeAction, Diagnostic};
use pica_settings::Language;

#[allow(unused_imports)]
pub(crate) use pica_workbench::i18n::{
    ENGLISH, LOCALES, SIMPLIFIED_CHINESE, diagnostic_message, fill, fix_title, language_from_value,
    language_label, language_value, resolve,
};
#[cfg(not(test))]
#[allow(unused_imports)]
pub(crate) use pica_workbench::i18n::{current_locale, text, tr};

#[cfg(test)]
std::thread_local! {
    static TEST_LOCALE_OVERRIDE: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// Thread-local locale override for unit tests so bilingual UI tests can render
/// real English and Simplified Chinese copy without racing concurrent tests on
/// `rust-i18n`'s process-global locale.
#[cfg(test)]
pub(crate) struct ScopedTestLocale(Option<&'static str>);

#[cfg(test)]
impl Drop for ScopedTestLocale {
    fn drop(&mut self) {
        TEST_LOCALE_OVERRIDE.with(|cell| cell.set(self.0));
    }
}

#[cfg(test)]
pub(crate) fn with_test_locale(locale: &'static str) -> ScopedTestLocale {
    let prev = TEST_LOCALE_OVERRIDE.with(|cell| cell.replace(Some(locale)));
    ScopedTestLocale(prev)
}

#[cfg(test)]
#[must_use]
pub(crate) fn current_locale() -> &'static str {
    if let Some(locale) = TEST_LOCALE_OVERRIDE.with(std::cell::Cell::get) {
        return locale;
    }
    pica_workbench::i18n::current_locale()
}

#[cfg(test)]
#[must_use]
pub(crate) fn tr(key: &str) -> String {
    if let Some(locale) = TEST_LOCALE_OVERRIDE.with(std::cell::Cell::get) {
        return pica_workbench::i18n::try_translate(locale, key)
            .unwrap_or_else(|| key.to_owned())
            .replace("%{mod}", pica_workbench::i18n::PRIMARY_MODIFIER_LABEL);
    }
    pica_workbench::i18n::tr(key)
}

#[cfg(test)]
#[must_use]
pub(crate) fn text(key: &str, args: &[(String, String)], fallback: &str) -> String {
    if let Some(locale) = TEST_LOCALE_OVERRIDE.with(std::cell::Cell::get) {
        return match pica_workbench::i18n::try_translate(locale, key) {
            Some(template) => fill(&template, args),
            None => fallback.to_owned(),
        };
    }
    pica_workbench::i18n::text(key, args, fallback)
}

/// Compact localized string interpolation backed by [`text`].
///
/// Replaces verbose multi-line `i18n::text(key, &[("k".to_owned(), val)], ...)`
/// boilerplate while keeping the static translation key verbatim for
/// `tests/i18n_keys.rs` bidirectional verification.
///
/// Accepts `ident => expr` or `"name" => expr` argument pairs, with an optional
/// `; fallback` suffix (defaulting to the key itself, which never triggers for
/// verified catalog keys).
macro_rules! tr_fmt {
    ($key:expr, $($name:ident => $val:expr),+ $(,)? ; $fallback:expr) => {
        $crate::i18n::text(
            $key,
            &[$((
                ::std::stringify!($name).to_owned(),
                ::std::string::ToString::to_string(&$val),
            )),+],
            $fallback,
        )
    };
    ($key:expr, $($name:ident => $val:expr),+ $(,)?) => {
        $crate::i18n::text(
            $key,
            &[$((
                ::std::stringify!($name).to_owned(),
                ::std::string::ToString::to_string(&$val),
            )),+],
            $key,
        )
    };
    ($key:expr, $($name:literal => $val:expr),+ $(,)? ; $fallback:expr) => {
        $crate::i18n::text(
            $key,
            &[$((
                ::std::string::ToString::to_string($name),
                ::std::string::ToString::to_string(&$val),
            )),+],
            $fallback,
        )
    };
    ($key:expr, $($name:literal => $val:expr),+ $(,)?) => {
        $crate::i18n::text(
            $key,
            &[$((
                ::std::string::ToString::to_string($name),
                ::std::string::ToString::to_string(&$val),
            )),+],
            $key,
        )
    };
}
pub(crate) use tr_fmt;

/// Active host locale state with an epoch counter so views/menus know when to refresh.
#[derive(Clone, Debug)]
pub(crate) struct LocaleHost {
    language: Language,
    preferred: Vec<String>,
    active_tag: &'static str,
    epoch: u64,
    isolated: bool,
}

impl Default for LocaleHost {
    fn default() -> Self {
        Self::new(Language::default())
    }
}

#[allow(dead_code)]
impl LocaleHost {
    /// Creates a locale host initialized from `language` and system preferences.
    #[must_use]
    pub(crate) fn new(language: Language) -> Self {
        let preferred = pica_workbench::i18n::system_locales();
        let tag = pica_workbench::i18n::install_with(language, &preferred);
        rune::text::set_language(Some(tag));
        Self {
            language,
            preferred,
            active_tag: tag,
            epoch: 1,
            isolated: false,
        }
    }

    /// Creates an isolated locale host without mutating process-global `rust_i18n`
    /// state (used by `WorkbenchState::open_for_tests` so parallel tests never race
    /// with tests that explicitly exercise locale switching).
    #[must_use]
    pub(crate) fn isolated(language: Language) -> Self {
        let preferred = vec!["en-US".to_owned()];
        let tag = pica_workbench::i18n::resolve(language, &preferred);
        Self {
            language,
            preferred,
            active_tag: tag,
            epoch: 1,
            isolated: true,
        }
    }

    /// Creates a deterministic locale host with explicit system preferences (for tests).
    #[must_use]
    pub(crate) fn with_system_languages(language: Language, preferred: Vec<String>) -> Self {
        let tag = pica_workbench::i18n::install_with(language, &preferred);
        rune::text::set_language(Some(tag));
        Self {
            language,
            preferred,
            active_tag: tag,
            epoch: 1,
            isolated: false,
        }
    }

    /// Applies a new [`Language`] preference; returns `true` if the resolved tag changed.
    pub(crate) fn apply(&mut self, language: Language) -> bool {
        if self.language == language {
            return false;
        }
        self.language = language;
        let resolved = pica_workbench::i18n::resolve(language, &self.preferred);
        if resolved != self.active_tag {
            if !self.isolated {
                pica_workbench::i18n::set_locale(resolved);
                rune::text::set_language(Some(resolved));
            }
            self.active_tag = resolved;
            self.epoch = self.epoch.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Currently active locale tag (`"en"` or `"zh-CN"`).
    #[must_use]
    pub(crate) fn tag(&self) -> &'static str {
        self.active_tag
    }

    /// Monotonic counter incremented on every effective locale change.
    #[must_use]
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Helper formatting a diagnostic in the current locale.
    #[must_use]
    pub(crate) fn format_diagnostic(&self, diagnostic: &Diagnostic) -> String {
        let _ = self.active_tag;
        diagnostic_message(diagnostic)
    }

    /// Helper formatting a QuickFix action in the current locale.
    #[must_use]
    pub(crate) fn format_fix(&self, diagnostic: &Diagnostic, action: &CodeAction) -> String {
        let _ = self.active_tag;
        fix_title(diagnostic, action)
    }
}

/// Serializes tests that intentionally mutate the process-global `rust_i18n` locale
/// and restores English when dropped.
#[cfg(test)]
pub(crate) struct TestLocaleGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

#[cfg(test)]
impl Drop for TestLocaleGuard {
    fn drop(&mut self) {
        pica_workbench::i18n::set_locale(ENGLISH);
        rune::text::set_language(Some(ENGLISH));
    }
}

#[cfg(test)]
pub(crate) fn lock_global_locale_for_test() -> TestLocaleGuard {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    pica_workbench::i18n::set_locale(ENGLISH);
    rune::text::set_language(Some(ENGLISH));
    TestLocaleGuard(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_language_updates_tag_and_epoch() {
        let _guard = lock_global_locale_for_test();
        let mut host = LocaleHost::with_system_languages(Language::English, vec!["en-US".into()]);
        assert_eq!(host.tag(), ENGLISH);
        let initial_epoch = host.epoch();
        assert!(!host.apply(Language::English));
        assert_eq!(host.epoch(), initial_epoch);
        assert!(host.apply(Language::SimplifiedChinese));
        assert_eq!(host.tag(), SIMPLIFIED_CHINESE);
        assert_eq!(host.epoch(), initial_epoch + 1);
        assert_eq!(current_locale(), SIMPLIFIED_CHINESE);
    }

    #[test]
    fn tr_fmt_interpolates_placeholders_and_cjk_values() {
        let _guard = lock_global_locale_for_test();
        pica_workbench::i18n::set_locale(ENGLISH);
        assert_eq!(
            tr_fmt!("command_palette.count_of", visible => 3, total => 52),
            "3 of 52"
        );
        assert_eq!(
            tr_fmt!("command_palette.no_match_for", "query" => "笔记 🙂"; "fallback"),
            "No commands match “笔记 🙂”"
        );
    }
}
