//! Guards the contract between the code and the language pack: every key the
//! interface asks for exists in `locales/ui.yml`, in every locale.
//!
//! Keys are found in two ways. Literals that look like keys (`settings.theme`)
//! are scanned directly, which also covers keys passed through a variable or a
//! helper such as `range_hint("settings.range_px", …)`. Keys assembled at run
//! time from an enum cannot be scanned, so the ones that exist today are listed
//! in [`DYNAMIC_KEYS`].

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The top-level groups of the language pack. A string literal that starts
/// with one of them and a dot is treated as a key.
const GROUPS: [&str; 25] = [
    "menu",
    "panels",
    "files",
    "search",
    "find",
    "outline",
    "problems",
    "review",
    "status",
    "pdf",
    "window",
    "shell",
    "documents",
    "disk",
    "recovery",
    "links",
    "settings",
    "components",
    "diagnostics",
    "fixes",
    "export",
    "git",
    "site_visibility",
    "frontmatter",
    "feishu_sync",
];

/// Keys built from a value at run time, so no literal contains them.
const DYNAMIC_KEYS: [&str; 27] = [
    "panels.files",
    "panels.outline",
    "panels.search",
    "panels.agent",
    "panels.problems",
    "diagnostics.VMD102.undefined",
    "diagnostics.VMD102.unused",
    "diagnostics.VMD103.link",
    "diagnostics.VMD103.footnote",
    "diagnostics.VMD203.missing",
    "diagnostics.VMD203.outside",
    "diagnostics.VMD203.percent_encoding",
    "diagnostics.VMD203.uninspectable",
    "diagnostics.VMD203.unresolvable",
    "diagnostics.VMD203.media_mismatch",
    "diagnostics.VMD204.forbidden_tag",
    "diagnostics.VMD204.event_handler_attribute",
    "diagnostics.VMD204.forbidden_attribute",
    "diagnostics.VMD204.unsafe_url",
    "diagnostics.VMD204.unsafe_style",
    "fixes.close_fence_at_break",
    "fixes.close_fence_at_end",
    "fixes.disable_opening_fence",
    "fixes.pad_table_row",
    "fixes.remove_trailing_whitespace",
    "diagnostics.VMD006",
    "fixes.pad_emphasis_delimiter",
];

/// A locale's keys, through the backend the `i18n!` invocation installed.
fn pack_keys(locale: &str) -> BTreeSet<String> {
    let messages = pica_ui::_rust_i18n_backend()
        .messages_for_locale(locale)
        .unwrap_or_default();
    assert!(!messages.is_empty(), "{locale} has no messages");
    messages
        .into_iter()
        .map(|(key, _)| key.into_owned())
        .collect()
}

fn rust_files(directory: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

/// Every `"…"` literal in `source`, in order.
fn literals(source: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'"' {
            index += 1;
            continue;
        }
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        if end < bytes.len()
            && let Some(literal) = source.get(start..end)
        {
            found.push(literal);
        }
        index = end + 1;
    }
    found
}

#[test]
fn every_key_the_ui_uses_exists_in_every_locale() {
    let english = pack_keys("en");
    let chinese = pack_keys("zh-CN");

    let mut files = Vec::new();
    rust_files(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(!files.is_empty(), "no source files found");

    let mut used = BTreeSet::new();
    for file in files {
        let source = fs::read_to_string(&file).expect("read source");
        for literal in literals(&source) {
            let Some((group, rest)) = literal.split_once('.') else {
                continue;
            };
            if GROUPS.contains(&group)
                && !rest.is_empty()
                && !rest.contains('{')
                && !rest.contains('}')
            {
                used.insert(literal.to_owned());
            }
        }
    }
    used.extend(DYNAMIC_KEYS.iter().map(|key| (*key).to_owned()));
    assert!(used.len() > 100, "only {} keys used", used.len());

    let missing: Vec<_> = used
        .iter()
        .filter(|key| !english.contains(*key) || !chinese.contains(*key))
        .collect();
    assert!(
        missing.is_empty(),
        "{} keys are used but not in locales/ui.yml: {missing:#?}",
        missing.len()
    );
}

#[test]
fn every_key_in_the_pack_has_a_non_empty_message() {
    let mut keys = pack_keys("en");
    keys.extend(pack_keys("zh-CN"));
    for key in keys {
        for locale in ["en", "zh-CN"] {
            let value = pica_ui::_rust_i18n_try_translate(locale, &key)
                .unwrap_or_else(|| panic!("{locale} is missing {key}"));
            assert!(!value.trim().is_empty(), "{locale} {key} is empty");
        }
    }
}
