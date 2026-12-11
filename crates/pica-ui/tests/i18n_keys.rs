//! Verifies bidirectional i18n key integrity between Rust sources (`crates/`)
//! and BOTH `en` and `zh-CN` inside `crates/pica-workbench/locales/ui.yml`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn is_test_only_source(path: &Path) -> bool {
    if path.components().any(|c| c.as_os_str() == "layout_audit") {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || matches!(
            name,
            "layout_audit.rs"
                | "full_parity_tests.rs"
                | "perf_tests.rs"
                | "input_runtime.rs"
                | "test_support.rs"
        )
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
            && !is_test_only_source(&path)
        {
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
/// `i18n::text("...", ...)`, `i18n_text("...", ...)`, `tr_fmt!("...", ...)`,
/// and `i18n::tr_fmt!("...", ...)` outside test blocks.
fn extract_keys_from_source(source: &str) -> Vec<String> {
    // Strip `#[cfg(test)]` tail so synthetic test fixtures aren't mistaken for UI keys.
    let prod = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    let patterns = [
        "i18n::tr(\"",
        "i18n::text(\"",
        "i18n::tr_fmt!(\"",
        "i18n_text(\"",
        "tr_fmt!(\"",
        "tr(\"",
    ];
    let mut found = Vec::new();
    for pat in patterns {
        let mut rest = prod;
        while let Some(idx) = rest.find(pat) {
            // Avoid matching `str("` or `attr("` for plain `tr("` or `tr_fmt!("`.
            if matches!(pat, "tr(\"" | "tr_fmt!(\"") && idx > 0 {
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
fn every_pica_ui_i18n_key_exists_in_en_and_zh_cn() {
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

    assert!(!checked.is_empty(), "expected to scan i18n keys in pica-ui");
    assert!(
        missing.is_empty(),
        "Found {} missing i18n keys in pica-ui:\n{}",
        missing.len(),
        missing.join("\n")
    );
}

/// Dynamic key prefixes constructed via `format!(...)` at runtime.
///
/// Only genuinely dynamic key prefixes belong here; every static key must
/// appear verbatim as a string literal in production Rust sources under `crates/`.
const DYNAMIC_KEY_PREFIXES: &[&str] = &[
    // `pica_workbench::i18n::diagnostic_message`: `format!("diagnostics.{code}[.{variant}]")`
    "diagnostics.",
    // `pica_workbench::i18n::fix_title`: `format!("fixes.{}", action.kind.as_str())`
    "fixes.",
    // `pica_workbench::export_model::format_label_key`: `format!("export.format_{}", format.name())`
    "export.format_",
];

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            let mut depth = 1_usize;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else {
            break;
        }
    }
    i
}

/// Consumes a string literal, raw string literal, char literal, or lifetime starting at `i`.
/// Returns `(next_index, Some(literal_contents))` for string literals.
fn read_string_or_char(src: &str, i: usize) -> (usize, Option<&str>) {
    let bytes = src.as_bytes();
    if bytes[i] == b'"' {
        let start = i + 1;
        let mut j = start;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j += 2;
            } else if bytes[j] == b'"' {
                return (j + 1, src.get(start..j));
            } else {
                j += 1;
            }
        }
        return (bytes.len(), None);
    }
    if bytes[i] == b'\'' {
        if i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\'' {
                j += 1;
            }
            return ((j + 1).min(bytes.len()), None);
        }
        if i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
            return (i + 3, None);
        }
        return (i + 1, None);
    }
    let is_raw_ident = bytes[i] == b'r'
        && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'));
    if is_raw_ident {
        let mut hashes = 0_usize;
        let mut j = i + 1;
        while j < bytes.len() && bytes[j] == b'#' {
            hashes += 1;
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'"' {
            let start = j + 1;
            let end_pat = format!("\"{}", "#".repeat(hashes));
            if let Some(rel_end) = src[start..].find(&end_pat) {
                let end = start + rel_end;
                return (end + end_pat.len(), src.get(start..end));
            }
            return (bytes.len(), None);
        }
    }
    (i + 1, None)
}

fn is_key_literal(s: &str) -> bool {
    let mut parts = s.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty()
        || !first
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return false;
    }
    let mut has_tail = false;
    for part in parts {
        has_tail = true;
        if part.is_empty()
            || !part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return false;
        }
    }
    has_tail
}

/// Collects key-like string literals from production Rust code (skipping comments and `#[cfg(test)]` items).
fn collect_prod_key_literals(src: &str, out: &mut BTreeSet<String>) {
    let bytes = src.as_bytes();
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            i = skip_ws_and_comments(bytes, i);
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' || bytes[i] == b'r' {
            let (next, lit) = read_string_or_char(src, i);
            if let Some(s) = lit
                && is_key_literal(s)
            {
                out.insert(s.to_owned());
            }
            i = next;
            continue;
        }
        if bytes[i..].starts_with(b"#[cfg(test)]") {
            let mut j = i + b"#[cfg(test)]".len();
            let mut paren_depth = 0_usize;
            let mut brace_depth = 0_usize;
            while j < bytes.len() {
                if bytes[j..].starts_with(b"//") {
                    while j < bytes.len() && bytes[j] != b'\n' {
                        j += 1;
                    }
                } else if bytes[j..].starts_with(b"/*") {
                    j = skip_ws_and_comments(bytes, j);
                } else if bytes[j] == b'"' || bytes[j] == b'\'' || bytes[j] == b'r' {
                    let (next, _) = read_string_or_char(src, j);
                    j = next;
                } else if bytes[j] == b'(' {
                    paren_depth += 1;
                    j += 1;
                } else if bytes[j] == b')' {
                    paren_depth = paren_depth.saturating_sub(1);
                    j += 1;
                } else if bytes[j] == b'[' && brace_depth == 0 && paren_depth == 0 {
                    let mut bd = 1_usize;
                    j += 1;
                    while j < bytes.len() && bd > 0 {
                        if bytes[j] == b'[' {
                            bd += 1;
                            j += 1;
                        } else if bytes[j] == b']' {
                            bd -= 1;
                            j += 1;
                        } else if bytes[j] == b'"' || bytes[j] == b'\'' || bytes[j] == b'r' {
                            let (next, _) = read_string_or_char(src, j);
                            j = next;
                        } else {
                            j += 1;
                        }
                    }
                } else if bytes[j] == b'{' {
                    brace_depth += 1;
                    j += 1;
                } else if bytes[j] == b'}' {
                    brace_depth = brace_depth.saturating_sub(1);
                    j += 1;
                    if brace_depth == 0 && paren_depth == 0 {
                        let k = skip_ws_and_comments(bytes, j);
                        if k < bytes.len() && bytes[k] == b';' {
                            j = k + 1;
                        }
                        break;
                    }
                } else if (bytes[j] == b';' || bytes[j] == b',')
                    && brace_depth == 0
                    && paren_depth == 0
                {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
}

#[test]
fn no_orphaned_i18n_keys_in_ui_yml() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let crates_dir = manifest_dir
        .join("..")
        .canonicalize()
        .expect("locate crates directory");
    let ui_yml = crates_dir.join("pica-workbench/locales/ui.yml");
    let yaml_text = fs::read_to_string(&ui_yml).expect("read ui.yml");
    let catalog = parse_locale_yaml(&yaml_text);

    let mut referenced = BTreeSet::new();
    for entry in fs::read_dir(&crates_dir).expect("read crates dir") {
        let entry = entry.expect("crate dir entry");
        let src_dir = entry.path().join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        for file in files {
            let src = fs::read_to_string(&file).expect("read crate source file");
            collect_prod_key_literals(&src, &mut referenced);
        }
    }

    let orphans: Vec<String> = catalog
        .keys()
        .filter(|key| {
            !referenced.contains(key.as_str())
                && !DYNAMIC_KEY_PREFIXES
                    .iter()
                    .any(|prefix| key.starts_with(prefix))
        })
        .cloned()
        .collect();

    assert!(
        orphans.is_empty(),
        "Found {} orphaned i18n keys in crates/pica-workbench/locales/ui.yml (neither referenced in crates/*/src nor covered by DYNAMIC_KEY_PREFIXES):\n{}",
        orphans.len(),
        orphans.join("\n")
    );
}
