//! The explicit public address of a site (`baseURL`).

use crate::error::ExportError;
use pica_workspace::uri::encode_path;

/// An absolute `http(s)` address with a trailing slash, such as
/// `https://user.github.io/repository/`.
///
/// Pages link to each other relatively, so they work under any sub-path; the
/// address is only used where a URL must be absolute or rooted: the sitemap
/// and the 404 page, which is served from any depth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BaseUrl {
    full: String,
    path: String,
}

impl BaseUrl {
    /// # Errors
    ///
    /// An address that is not `http://` or `https://` with a host, or that
    /// holds whitespace, control characters, a query or a fragment.
    pub(super) fn parse(text: &str) -> Result<Self, ExportError> {
        let text = text.trim();
        let rest = text
            .strip_prefix("https://")
            .or_else(|| text.strip_prefix("http://"));
        let host_ok = rest.is_some_and(|rest| {
            !rest.starts_with('/') && !rest.is_empty() && rest.split('/').next() != Some("")
        });
        let clean = !text.chars().any(|c| c.is_whitespace() || c.is_control())
            && !text.contains(['?', '#']);
        let Some(rest) = rest.filter(|_| host_ok && clean) else {
            return Err(ExportError::invalid_argument(format!(
                "{text:?} is not a base URL such as https://example.org/repository/"
            )));
        };
        let mut full = text.to_owned();
        if !full.ends_with('/') {
            full.push('/');
        }
        let path = rest.find('/').map_or_else(
            || "/".to_owned(),
            |at| {
                let mut path = rest[at..].to_owned();
                if !path.ends_with('/') {
                    path.push('/');
                }
                path
            },
        );
        Ok(Self { full, path })
    }

    /// The rooted path prefix, `/` or `/repository/`.
    pub(super) fn path(&self) -> &str {
        &self.path
    }

    /// The absolute URL of a site-relative output path.
    pub(super) fn url_of(&self, output: &str) -> String {
        format!("{}{}", self.full, encode_path(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_pages_keep_their_sub_path() {
        let base = BaseUrl::parse("https://user.github.io/repository").expect("base");
        assert_eq!(base.path(), "/repository/");
        assert_eq!(
            base.url_of("笔记/a b.html"),
            "https://user.github.io/repository/%E7%AC%94%E8%AE%B0/a%20b.html"
        );
        let root = BaseUrl::parse("https://example.org/").expect("base");
        assert_eq!(root.path(), "/");
        assert_eq!(
            BaseUrl::parse("http://example.org").expect("base").path(),
            "/"
        );
    }

    #[test]
    fn other_addresses_are_refused() {
        for bad in [
            "example.org",
            "ftp://example.org/",
            "https://",
            "https:///x",
            "https://a.b/x?q=1",
            "https://a.b/#top",
            "https://a b/",
        ] {
            assert!(BaseUrl::parse(bad).is_err(), "{bad}");
        }
    }
}
