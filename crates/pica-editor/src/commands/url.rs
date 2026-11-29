//! Link destination policy: the scheme allowlist and destination escaping.

use pica_markdown::{is_link_scheme_allowed, uri_scheme};

/// What a destination points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// An allowlisted absolute URL (`https://…`, `mailto:…`).
    Absolute,
    /// A relative reference or a `#fragment`.
    Relative,
}

/// Classifies `url`, or returns `None` when it must not become a link: it is
/// empty, holds a control character, or has a scheme outside the allowlist.
pub(crate) fn classify(url: &str) -> Option<Target> {
    if url.is_empty() || url.chars().any(char::is_control) {
        return None;
    }
    match uri_scheme(url) {
        Some(scheme) => is_link_scheme_allowed(scheme).then_some(Target::Absolute),
        None => Some(Target::Relative),
    }
}

/// Returns `true` when the parentheses in `text` balance, ignoring escaped
/// ones.
fn parens_balanced(text: &str) -> bool {
    let mut depth = 0_usize;
    let mut escaped = false;
    for c in text.chars() {
        match (escaped, c) {
            (true, _) => escaped = false,
            (false, '\\') => escaped = true,
            (false, '(') => depth += 1,
            (false, ')') => match depth.checked_sub(1) {
                Some(rest) => depth = rest,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}

/// Returns `url` written as a Markdown link destination: bare when it can be,
/// otherwise wrapped in `<…>` (spaces, `<`, `>` or unbalanced parentheses).
/// `url` is literal text, not Markdown: backslashes are escaped so they stay
/// literal, `&` is written `&amp;` so an entity-looking run such as `&#106;`
/// is not decoded into another character (and another scheme), and inside
/// `<…>` `<` and `>` are escaped too.
pub(crate) fn destination(url: &str) -> String {
    let angled = url
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '<' | '>'))
        || !parens_balanced(url);
    let mut out = String::with_capacity(url.len() + 2);
    if angled {
        out.push('<');
    }
    for c in url.chars() {
        if c == '&' {
            out.push_str("&amp;");
            continue;
        }
        if c == '\\' || (angled && matches!(c, '<' | '>')) {
            out.push('\\');
        }
        out.push(c);
    }
    if angled {
        out.push('>');
    }
    out
}
