//! Scheme recognition shared by Markdown destinations and HTML URL policy.

/// Returns the ASCII URI scheme before `:` when the destination starts with one.
/// The first character must be a letter. Subsequent characters may also be
/// digits, `+`, `-` or `.`.
#[must_use]
pub fn uri_scheme(destination: &str) -> Option<&str> {
    let (scheme, _) = destination.split_once(':')?;
    let mut bytes = scheme.bytes();
    (bytes.next()?.is_ascii_alphabetic()
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')))
    .then_some(scheme)
}

/// Whether a scheme is allowed in ordinary Markdown and HTML hyperlinks.
#[must_use]
pub fn is_link_scheme_allowed(scheme: &str) -> bool {
    ["http", "https", "mailto", "tel"]
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(scheme))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_preserve_case_and_stop_at_the_first_path_delimiter() {
        assert_eq!(uri_scheme("HtTpS://host/?next=a:b"), Some("HtTpS"));
        assert_eq!(uri_scheme("s0+m-e.x:value"), Some("s0+m-e.x"));
        for relative in [
            "目录/notes.md",
            "a/b:c",
            "a?b:c",
            "a#b:c",
            "1a:b",
            "é:b",
            ":b",
        ] {
            assert_eq!(uri_scheme(relative), None, "{relative:?}");
        }
        assert!(is_link_scheme_allowed("mAiLto"));
        assert!(!is_link_scheme_allowed("file"));
    }
}
