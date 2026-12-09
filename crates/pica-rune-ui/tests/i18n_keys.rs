//! Verifies that every static i18n lookup key used in `crates/pica-rune-ui/src/`
//! exists in BOTH `en` and `zh-CN` inside `crates/pica-workbench/locales/ui.yml`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Parses the nested indentation-based YAML layout of `ui.yml` (`section:\n  key:\n    en: ...\n    zh-CN: ...`).
fn parse_locale_yaml(contents: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("_version") {
            continue;
        }
        let indent = raw_line.bytes().take_while(|&b| b == b' ').count();
        let Some(colon) = trimmed.find(':') else {
            continue;
        };
        let label = trimmed[..colon].trim().trim_matches('"');
        if label.is_empty() {
            continue;
        }
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            stack.pop();
        }
        if matches!(label, "en" | "zh-CN") && !stack.is_empty() {
            let full_key = stack
                .iter()
                .map(|(_, s)| s.as_str())
                .collect::<Vec<_>>()
                .join(".");
            keys.entry(full_key).or_default().insert(label.to_owned());
        } else {
            stack.push((indent, label.to_owned()));
        }
    }
    keys
}

/// Extracts literal string arguments to `tr("...")`, `i18n::tr("...")`,
/// `i18n::text("...", ...)`, and `i18n_text("...", ...)` outside test blocks.
fn extract_keys_from_source(source: &str) -> Vec<String> {
    // Strip `#[cfg(test)]` tail so synthetic test fixtures aren't mistaken for UI keys.
    let prod = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    let patterns = ["i18n::tr(\"", "i18n::text(\"", "i18n_text(\"", "tr(\""];
    let mut found = Vec::new();
    for pat in patterns {
        let mut rest = prod;
        while let Some(idx) = rest.find(pat) {
            // Avoid matching `str("` or `attr("` for plain `tr("`.
            if pat == "tr(\"" && idx > 0 {
                let prev = rest.as_bytes()[idx - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' {
                    rest = &rest[idx + pat.len()..];
                    continue;
                }
            }
            let after = &rest[idx + pat.len()..];
            if let Some(end) = after.find('"') {
                let key = &after[..end];
                if key.contains('.') && !key.contains('{') && !key.contains(' ') {
                    found.push(key.to_owned());
                }
            }
            rest = &rest[idx + pat.len()..];
        }
    }
    found
}

#[test]
fn every_rune_ui_i18n_key_exists_in_en_and_zh_cn() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ui_yml = manifest_dir
        .join("../pica-workbench/locales/ui.yml")
        .canonicalize()
        .expect("locate crates/pica-workbench/locales/ui.yml");
    let yaml_text = fs::read_to_string(&ui_yml).expect("read ui.yml");
    let catalog = parse_locale_yaml(&yaml_text);
    assert!(
        catalog.len() > 200,
        "expected full Pica locale catalog, parsed only {}",
        catalog.len()
    );

    let mut files = Vec::new();
    collect_rs_files(&manifest_dir.join("src"), &mut files);
    files.sort();

    let mut missing = Vec::new();
    let mut checked = BTreeSet::new();
    for file in files {
        let src = fs::read_to_string(&file).expect("read source file");
        let rel = file.strip_prefix(&manifest_dir).unwrap_or(&file);
        for key in extract_keys_from_source(&src) {
            checked.insert(key.clone());
            match catalog.get(&key) {
                None => missing.push(format!("{}: missing key {:?}", rel.display(), key)),
                Some(langs) => {
                    if !langs.contains("en") {
                        missing.push(format!("{}: key {:?} missing `en`", rel.display(), key));
                    }
                    if !langs.contains("zh-CN") {
                        missing.push(format!("{}: key {:?} missing `zh-CN`", rel.display(), key));
                    }
                }
            }
        }
    }

    assert!(
        !checked.is_empty(),
        "expected to scan i18n keys in pica-rune-ui"
    );
    assert!(
        missing.is_empty(),
        "Found {} missing i18n keys in pica-rune-ui:\n{}",
        missing.len(),
        missing.join("\n")
    );
}
