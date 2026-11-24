//! Link destination policy: the scheme allowlist and destination escaping.

/// The URI schemes a link may use (docs §7.4 link allowlist).
const ALLOWED_SCHEMES: [&str; 4] = ["http", "https", "mailto", "tel"];

/// What a destination points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// An allowlisted absolute URL (`https://…`, `mailto:…`).
    Absolute,
    /// A relative reference or a `#fragment`.
    Relative,
}

/// Returns the scheme of `url` when it starts with one: letters, digits, `+`,
/// `-` or `.` starting with a letter, then `:` before any `/`, `?` or `#`.
fn scheme(url: &str) -> Option<&str> {
    let (head, _) = url.split_once(':')?;
    let mut chars = head.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some(head)
}

/// Classifies `url`, or returns `None` when it must not become a link: it is
/// empty, holds a control character, or has a scheme outside the allowlist.
pub(crate) fn classify(url: &str) -> Option<Target> {
    if url.is_empty() || url.chars().any(char::is_control) {
        return None;
    }
    match scheme(url) {
        Some(scheme) => ALLOWED_SCHEMES
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(scheme))
            .then_some(Target::Absolute),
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
/// Backslashes are escaped so they stay literal, and inside `<…>` so are `<`
/// and `>`.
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

/// Returns `true` when `text` can be link text: its square brackets balance,
/// ignoring escaped ones.
pub(crate) fn brackets_balanced(text: &str) -> bool {
    let mut depth = 0_usize;
    let mut escaped = false;
    for c in text.chars() {
        match (escaped, c) {
            (true, _) => escaped = false,
            (false, '\\') => escaped = true,
            (false, '[') => depth += 1,
            (false, ']') => match depth.checked_sub(1) {
                Some(rest) => depth = rest,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}
