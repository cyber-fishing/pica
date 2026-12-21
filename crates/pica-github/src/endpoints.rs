//! Where requests go. Production talks only to `https://github.com` and
//! `https://api.github.com`; test builds may point at a loopback server.

use crate::error::GitHubError;

const WEB: &str = "https://github.com";
const API: &str = "https://api.github.com";

/// The base addresses every request is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    web: String,
    api: String,
}

impl Endpoints {
    /// The production addresses: `https://github.com` for sign-in and
    /// `https://api.github.com` for the REST API.
    #[must_use]
    pub fn github() -> Self {
        Self {
            web: WEB.to_owned(),
            api: API.to_owned(),
        }
    }

    /// Addresses of a test server. Only `http://127.0.0.1:<port>` is accepted;
    /// any other address makes every request fail with
    /// [`GitHubError::InsecureEndpoint`].
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn local(web: &str, api: &str) -> Self {
        Self {
            web: web.to_owned(),
            api: api.to_owned(),
        }
    }

    /// The URL of `path` on the sign-in host.
    pub(crate) fn web_url(&self, path: &str) -> Result<String, GitHubError> {
        checked(&self.web, WEB, path)
    }

    /// The URL of `path` on the REST API host.
    pub(crate) fn api_url(&self, path: &str) -> Result<String, GitHubError> {
        checked(&self.api, API, path)
    }

    /// Whether these are the production addresses, which are the only ones
    /// that may use proxies from the environment.
    pub(crate) fn is_production(&self) -> bool {
        self.web == WEB && self.api == API
    }
}

/// Whether `url` is a page on github.com that Pica may show or open.
pub(crate) fn is_github_page(url: &str) -> bool {
    if url.contains('\\') || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Ok(uri) = ureq::http::Uri::try_from(url) else {
        return false;
    };
    uri.scheme_str() == Some("https")
        && uri
            .authority()
            .is_some_and(|auth| auth.as_str().eq_ignore_ascii_case("github.com"))
        && uri.path().starts_with('/')
        && uri.path().len() > 1
}

fn checked(base: &str, production: &str, path: &str) -> Result<String, GitHubError> {
    if base == production || is_loopback(base) {
        Ok(format!("{base}{path}"))
    } else {
        Err(GitHubError::InsecureEndpoint)
    }
}

/// `http://127.0.0.1:<port>` and nothing else.
#[cfg(any(test, feature = "test-support"))]
fn is_loopback(base: &str) -> bool {
    base.strip_prefix("http://127.0.0.1:")
        .is_some_and(|port| port.parse::<u16>().is_ok())
}

#[cfg(not(any(test, feature = "test-support")))]
fn is_loopback(_base: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_endpoints_are_the_two_github_hosts() {
        let endpoints = Endpoints::github();
        assert_eq!(
            endpoints.web_url("/login/device/code").unwrap(),
            "https://github.com/login/device/code"
        );
        assert_eq!(
            endpoints.api_url("/user").unwrap(),
            "https://api.github.com/user"
        );
        assert!(endpoints.is_production());
    }

    #[test]
    fn only_the_https_github_host_passes_the_production_check() {
        for base in [
            "http://github.com",
            "https://github.com.evil.example",
            "https://github.com:444",
            "https://github.com/",
            "https://user@github.com",
            "https://api.github.com",
        ] {
            assert!(
                matches!(checked(base, WEB, "/x"), Err(GitHubError::InsecureEndpoint)),
                "{base}"
            );
        }
        assert_eq!(checked(WEB, WEB, "/x").unwrap(), "https://github.com/x");
    }

    #[test]
    fn loopback_addresses_must_be_http_and_name_a_port() {
        for base in ["http://127.0.0.1:8080", "http://127.0.0.1:1"] {
            assert!(is_loopback(base), "{base}");
        }
        for base in [
            "http://127.0.0.1",
            "http://127.0.0.1:8080/x",
            "https://127.0.0.1:8080",
            "http://localhost:8080",
            "http://127.0.0.1:99999",
            "http://127.0.0.1:8080@evil.example",
        ] {
            assert!(!is_loopback(base), "{base}");
        }
    }

    #[test]
    fn a_local_endpoint_outside_loopback_fails_per_request() {
        let endpoints = Endpoints::local("http://example.com", "http://127.0.0.1:9");
        assert!(matches!(
            endpoints.web_url("/x"),
            Err(GitHubError::InsecureEndpoint)
        ));
        assert_eq!(endpoints.api_url("/x").unwrap(), "http://127.0.0.1:9/x");
        assert!(!endpoints.is_production());
    }

    #[test]
    fn a_github_page_must_be_https_on_github_com() {
        assert!(is_github_page("https://github.com/login/device"));
        for url in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://github.co/x",
            "https://github.com",
        ] {
            assert!(!is_github_page(url), "{url}");
        }
    }
}
