//! Text-level helpers: word splitting, entity decoding, backslash unescaping
//! and URL scheme filtering.

use serde_json::Value;

use super::node;

/// Splits text into `Str` and `Space` inlines; every run of spaces or tabs is
/// one `Space`.
pub(super) fn words(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_space = false;
    for c in text.chars() {
        if c == ' ' || c == '\t' {
            if !word.is_empty() {
                out.push(node::str_(&std::mem::take(&mut word)));
            }
            if !in_space {
                out.push(node::space());
                in_space = true;
            }
        } else {
            in_space = false;
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(node::str_(&word));
    }
    out
}

/// Returns `url`, or an empty string when its scheme is `javascript`,
/// `vbscript`, `file` or `data` (`data:image/...` is allowed on images).
///
/// The scheme is read after removing ASCII whitespace and control
/// characters, so `java\tscript:` is caught as well.
pub(super) fn safe_url(url: &str, is_image: bool) -> String {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .collect();
    let scheme = cleaned
        .split_once(':')
        .map(|(scheme, _)| scheme)
        .filter(|s| {
            s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        });
    let blocked = match scheme.map(str::to_ascii_lowercase).as_deref() {
        Some("javascript" | "vbscript" | "file") => true,
        Some("data") => !(is_image && cleaned.to_ascii_lowercase().starts_with("data:image/")),
        _ => false,
    };
    if blocked {
        String::new()
    } else {
        url.to_owned()
    }
}
