//! The interface language: which locale is active, and the helpers that turn
//! a stable key plus structured arguments into displayed text.
//!
//! The locale of `rust-i18n` is process-global and `gpui-component` links the
//! same crate, so one [`set_locale`] switches both Pica's strings and the
//! component library's (docs/adr/0002-i18n.zh-CN.md). The available locales
//! are exactly the ones in `locales/ui.yml`.

use gpui::{App, Global, SharedString};
use pica_markdown::{CodeAction, Diagnostic, DiagnosticCode};
use pica_settings::Language;

use crate::components;

use rust_i18n::t;

/// English, the fallback for every missing key.
pub const ENGLISH: &str = "en";
/// Simplified Chinese.
pub const SIMPLIFIED_CHINESE: &str = "zh-CN";

/// Every locale the interface ships.
pub const LOCALES: [&str; 2] = [ENGLISH, SIMPLIFIED_CHINESE];

/// The active locale, as installed by [`install`] or [`set_locale`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locale {
    /// The resolved `rust-i18n` locale, one of [`LOCALES`].
    pub tag: &'static str,
}

impl Global for Locale {}

impl Locale {
    /// The active locale; English before anything is installed.
    #[must_use]
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>()
            .copied()
            .unwrap_or(Self { tag: ENGLISH })
    }

    /// The active `rust-i18n` locale tag.
    #[must_use]
    pub fn tag(cx: &App) -> &'static str {
        Self::current(cx).tag
    }
}

/// Resolves `language` against the operating system's preferred languages.
///
/// [`Language::System`] takes the first preference this application ships:
/// every `zh` variant reads Simplified Chinese for now, and anything else
/// falls back to English. An explicit choice always wins.
#[must_use]
pub fn resolve(language: Language, preferred: &[String]) -> &'static str {
    match language {
        Language::English => ENGLISH,
        Language::SimplifiedChinese => SIMPLIFIED_CHINESE,
        Language::System => preferred
            .iter()
            .find_map(|tag| {
                let tag = tag.replace('_', "-").to_ascii_lowercase();
                if tag == "zh" || tag.starts_with("zh-") {
                    Some(SIMPLIFIED_CHINESE)
                } else if tag == "en" || tag.starts_with("en-") {
                    Some(ENGLISH)
                } else {
                    None
                }
            })
            .unwrap_or(ENGLISH),
    }
}

/// Applies the user's language choice, reading the system preferences when it
/// is [`Language::System`] (or the ones set by [`assume_system_languages`]).
/// Returns the locale tag that is now active.
pub fn install(language: Language, cx: &mut App) -> &'static str {
    let preferred: Vec<String> = match cx.try_global::<AssumedSystemLanguages>() {
        Some(assumed) => assumed.0.clone(),
        None => sys_locale::get_locales().collect(),
    };
    install_with(language, &preferred, cx)
}

/// Makes [`Language::System`] resolve against `languages` instead of the
/// operating system for the rest of this app's life, so tests and embedders
/// behave the same on every machine whatever language its user prefers.
pub fn assume_system_languages(languages: &[&str], cx: &mut App) {
    let languages = languages.iter().map(|tag| (*tag).to_owned()).collect();
    cx.set_global(AssumedSystemLanguages(languages));
}

/// The system preferences fixed by [`assume_system_languages`].
struct AssumedSystemLanguages(Vec<String>);

impl Global for AssumedSystemLanguages {}

/// [`install`] with the system preferences supplied, for tests and embedding.
pub fn install_with(language: Language, preferred: &[String], cx: &mut App) -> &'static str {
    set_locale(resolve(language, preferred), cx)
}

/// Switches every window, the component library and the menu bar to `tag`.
///
/// Views that hold text of their own (field placeholders, for example) observe
/// [`Locale`] and refresh themselves when this publishes a new one.
pub fn set_locale(tag: &'static str, cx: &mut App) -> &'static str {
    rust_i18n::set_locale(tag);
    components::set_locale(tag);
    components::UiStrings::refresh(cx);
    cx.set_global(Locale { tag });
    cx.set_menus(crate::keymap::menus());
    cx.refresh_windows();
    tag
}

/// The label of a [`Language`] option, written in its own language.
///
/// The menu offers each language by its own name so a reader who cannot read
/// the current interface language can still find theirs.
#[must_use]
pub fn language_label(language: Language) -> SharedString {
    match language {
        Language::System => t!("settings.language_system").to_string().into(),
        Language::English => t!("settings.language_english").to_string().into(),
        Language::SimplifiedChinese => t!("settings.language_chinese").to_string().into(),
    }
}

/// The stored value of a [`Language`] option, as it appears in settings.
#[must_use]
pub fn language_value(language: Language) -> &'static str {
    match language {
        Language::System => "system",
        Language::English => "en",
        Language::SimplifiedChinese => "zh-CN",
    }
}

/// Parses a stored language value; `None` for anything unknown.
#[must_use]
pub fn language_from_value(value: &str) -> Option<Language> {
    match value {
        "system" => Some(Language::System),
        "en" => Some(Language::English),
        "zh-CN" => Some(Language::SimplifiedChinese),
        _ => None,
    }
}

/// The localised text for `key`, with `args` substituted into `%{name}`
/// placeholders. A key missing from the locale file falls back to `fallback`.
/// `%{mod}` always expands to the platform's primary modifier label (#37).
#[must_use]
pub fn text(key: &str, args: &[(String, String)], fallback: &str) -> SharedString {
    let template = t!(key).to_string();
    if template == key {
        return fallback.to_owned().into();
    }
    fill(&template, args).into()
}

/// The localised text for a fixed key, for call sites that have no arguments.
/// `%{mod}` expands to the platform's primary modifier label (#37).
#[must_use]
pub fn tr(key: &str) -> SharedString {
    t!(key)
        .to_string()
        .replace("%{mod}", crate::keymap::PRIMARY_MODIFIER_LABEL)
        .into()
}

pub(crate) fn fill(template: &str, args: &[(String, String)]) -> String {
    let patterns: Vec<&str> = args.iter().map(|(name, _)| name.as_str()).collect();
    let values: Vec<String> = args.iter().map(|(_, value)| value.clone()).collect();
    rust_i18n::replace_patterns(template, &patterns, &values)
        .replace("%{mod}", crate::keymap::PRIMARY_MODIFIER_LABEL)
}

fn arg<'a>(args: &'a [(String, String)], name: &str) -> Option<&'a str> {
    args.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// The localised message of `diagnostic`, built from its code and arguments.
/// A code or argument variant the locale file does not know falls back to the
/// English message the parser produced.
#[must_use]
pub fn diagnostic_message(diagnostic: &Diagnostic) -> SharedString {
    let code = diagnostic.code.as_str();
    let key = match diagnostic.code {
        DiagnosticCode::Vmd102
        | DiagnosticCode::Vmd103
        | DiagnosticCode::Vmd203
        | DiagnosticCode::Vmd204 => {
            let variant = arg(&diagnostic.args, "kind")
                .or_else(|| arg(&diagnostic.args, "issue"))
                .unwrap_or_default();
            format!("diagnostics.{code}.{variant}")
        }
        _ => format!("diagnostics.{code}"),
    };
    text(&key, &diagnostic.args, &diagnostic.fallback_message)
}

/// The localised title of a suggested fix, or the English one when the kind
/// has no translation yet.
#[must_use]
pub fn fix_title(diagnostic: &Diagnostic, action: &CodeAction) -> SharedString {
    let key = format!("fixes.{}", action.kind.as_str());
    text(&key, &diagnostic.args, &action.fallback_title)
}

/// Every key in the locale file, sorted, for the completeness tests.
#[cfg(test)]
pub(crate) fn locale_keys() -> Vec<String> {
    crate::_rust_i18n_backend()
        .messages_for_locale(ENGLISH)
        .unwrap_or_default()
        .into_iter()
        .map(|(key, _)| key.into_owned())
        .collect()
}

/// The `%{name}` placeholders a message uses, sorted.
#[cfg(test)]
fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("%{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        found.push(after[..end].to_owned());
        rest = &after[end + 1..];
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn an_explicit_choice_wins_over_the_system() {
        assert_eq!(resolve(Language::English, &system(&["zh-CN"])), ENGLISH);
        assert_eq!(
            resolve(Language::SimplifiedChinese, &system(&["en-US"])),
            SIMPLIFIED_CHINESE
        );
    }

    #[test]
    fn system_preferences_resolve_to_a_shipped_locale() {
        for (tags, expected) in [
            (system(&["zh-CN"]), SIMPLIFIED_CHINESE),
            (system(&["zh-Hans-CN"]), SIMPLIFIED_CHINESE),
            (system(&["zh_TW"]), SIMPLIFIED_CHINESE),
            (system(&["zh"]), SIMPLIFIED_CHINESE),
            (system(&["en-US"]), ENGLISH),
            (system(&["en"]), ENGLISH),
            (system(&["ja-JP", "zh-CN"]), SIMPLIFIED_CHINESE),
            (system(&["ja-JP", "de-DE"]), ENGLISH),
            (system(&[]), ENGLISH),
            (system(&[""]), ENGLISH),
        ] {
            assert_eq!(resolve(Language::System, &tags), expected, "{tags:?}");
        }
    }

    #[test]
    fn stored_language_values_round_trip() {
        for language in [
            Language::System,
            Language::English,
            Language::SimplifiedChinese,
        ] {
            assert_eq!(
                language_from_value(language_value(language)),
                Some(language)
            );
        }
        assert_eq!(language_from_value("fr"), None);
    }

    #[test]
    fn every_locale_has_the_same_keys_and_placeholders() {
        let keys = locale_keys();
        assert!(keys.len() > 100, "{} keys", keys.len());
        for key in keys {
            let mut per_locale = Vec::new();
            for locale in LOCALES {
                let value = crate::_rust_i18n_try_translate(locale, &key)
                    .unwrap_or_else(|| panic!("{locale} is missing {key}"));
                per_locale.push(placeholders(&value));
            }
            assert_eq!(per_locale[0], per_locale[1], "{key}");
        }
    }

    #[test]
    fn placeholders_are_replaced_including_cjk_values() {
        assert_eq!(
            placeholders("a %{x} and %{y}"),
            vec!["x".to_owned(), "y".to_owned()]
        );
        assert_eq!(
            fill(
                "%{name} — %{folder}",
                &[
                    ("name".to_owned(), "周记 🙂.md".to_owned()),
                    ("folder".to_owned(), "笔记".to_owned()),
                ]
            ),
            "周记 🙂.md — 笔记"
        );
    }
}
