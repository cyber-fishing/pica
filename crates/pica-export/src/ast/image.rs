//! The image policy: which image destinations may reach pandoc.
//!
//! Pandoc reads local files and fetches URLs for every `Image` node it is
//! given, so a destination must be vetted here, before it is emitted.

use super::ImagePolicy;

/// How often percent-decoding is repeated, so `%252e%252e` cannot hide `..`.
const DECODE_ROUNDS: usize = 4;

/// Returns `true` when an image with this destination may be emitted.
pub(super) fn is_allowed(destination: &str, policy: ImagePolicy) -> bool {
    if destination.is_empty() || destination.chars().any(char::is_control) {
        return false;
    }
    match scheme(destination) {
        Some(scheme) => {
            policy == ImagePolicy::AllowRemote
                && matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
                && pica_markdown::is_safe_url(destination, false)
        }
        None => is_relative_path(destination, policy == ImagePolicy::WorkspaceRelative),
    }
}

/// The URL scheme of `destination`, if it starts with one. A drive letter
/// (`C:`) counts as a scheme, which keeps Windows paths out.
fn scheme(destination: &str) -> Option<&str> {
    let (scheme, _) = destination.split_once(':')?;
    let mut chars = scheme.chars();
    (chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
    .then_some(scheme)
}

/// A relative path. Unless `may_climb`, it never climbs above its starting
/// directory; with it, `..` is left for the resource resolver to contain
/// against the workspace root.
fn is_relative_path(destination: &str, may_climb: bool) -> bool {
    let mut path = destination.to_owned();
    for _ in 0..DECODE_ROUNDS {
        let decoded = percent_decode(&path);
        if decoded == path {
            break;
        }
        path = decoded;
    }
    if path.chars().any(char::is_control)
        || path.starts_with(['/', '\\', '~'])
        // Drive letters, alternate data streams and encoded schemes.
        || path.contains(':')
    {
        return false;
    }
    let mut depth = 0_usize;
    for component in path.split(['/', '\\']) {
        match component {
            "" | "." => {}
            ".." => match depth.checked_sub(1) {
                Some(up) => depth = up,
                None if may_climb => {}
                None => return false,
            },
            _ => depth += 1,
        }
    }
    true
}

/// Decodes `%XX` escapes; invalid ones stay as written and bytes that are not
/// UTF-8 become U+FFFD.
pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let decoded = (byte == b'%')
            .then(|| bytes.get(at + 1..at + 3))
            .flatten()
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match decoded {
            Some(value) => {
                out.push(value);
                at += 3;
            }
            None => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{ImagePolicy, is_allowed};

    fn local(destination: &str) -> bool {
        is_allowed(destination, ImagePolicy::LocalOnly)
    }

    #[test]
    fn legitimate_relative_paths_are_kept() {
        for path in [
            "a.png",
            "img/a.png",
            "./a.png",
            "a/../b.png",
            "a/./b/../../c.png",
            "图片/封面 图.png",
            "emoji-😀.png",
            "a%20b.png",
            "dir/..hidden.png",
        ] {
            assert!(local(path), "{path}");
        }
    }

    #[test]
    fn hostile_paths_are_refused() {
        for path in [
            "",
            "/abs/secret.txt",
            "../x.png",
            "../../etc/hosts",
            "a/../../x.png",
            "..",
            "~/x.png",
            "~root/x.png",
            "C:\\x.png",
            "C:/x.png",
            "c:x.png",
            "\\\\server\\share\\x.png",
            "//server/share/x.png",
            "\\abs.png",
            "..\\x.png",
            "a\\..\\..\\x.png",
            "%2e%2e/x.png",
            "%2E%2E%2Fx.png",
            "a/%2e%2e/%2e%2e/x.png",
            "%252e%252e/x.png",
            "%2Fetc%2Fhosts",
            "%7Euser/x.png",
            "%68ttp://h/x.png",
            "a\nb.png",
            "a%00.png",
            "file:///etc/hosts",
            "data:image/png;base64,AAAA",
            "javascript:x",
            "ftp://h/x.png",
            "http://127.0.0.1:9/x.png",
            "https://h/x.png",
            "../中文.png",
        ] {
            assert!(!local(path), "{path}");
        }
    }

    #[test]
    fn remote_images_need_the_policy_and_http_schemes() {
        let remote = |url: &str| is_allowed(url, ImagePolicy::AllowRemote);
        assert!(remote("http://h/x.png"));
        assert!(remote("HTTPS://h/x.png"));
        assert!(remote("a/b.png"));
        for url in [
            "ftp://h/x.png",
            "file:///etc/hosts",
            "../x.png",
            "/x",
            "data:image/png;base64,AA",
        ] {
            assert!(!remote(url), "{url}");
        }
    }
}
