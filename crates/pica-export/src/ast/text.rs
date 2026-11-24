//! Text-level helpers: word splitting and URL filtering.

use pica_markdown::is_safe_url;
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

/// Returns `url`, or an empty string when `pica_markdown::is_safe_url`
/// refuses it.
pub(super) fn safe_url(url: &str) -> String {
    if is_safe_url(url, false) {
        url.to_owned()
    } else {
        String::new()
    }
}
