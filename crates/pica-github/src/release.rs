//! Anonymous stable-release checks and native packages for Pica.
//!
//! Only the official latest-release endpoint determines the package size,
//! SHA-256 and URL. Downloading is a separate explicit operation.

mod download;
mod package;

pub use download::{DownloadControl, DownloadError};
use package::Asset;
pub use package::{PackageKind, ReleasePackage};

use std::time::Duration;

use semver::Version;
use serde::Deserialize;

use crate::transport;

/// The only metadata endpoint the built-in checker contacts.
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/cyber-fishing/pica/releases/latest";
/// The repository release page a result may link to.
pub const RELEASES_URL: &str = "https://github.com/cyber-fishing/pica/releases";
/// Official bilingual documentation website hosted on GitHub Pages.
pub const DOCS_URL: &str = "https://cyber-fishing.github.io/pica/";
/// Zero-cost macOS install and update command (HTTPS + SHA-256 verified, no browser quarantine).
pub const MACOS_INSTALL_COMMAND: &str =
    "curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash";
/// Homebrew Cask install command for macOS (`cyber-fishing/homebrew-tap`).
pub const MACOS_BREW_INSTALL_COMMAND: &str = "brew install --cask cyber-fishing/tap/pica";
/// Homebrew Cask upgrade command for macOS.
pub const MACOS_BREW_UPGRADE_COMMAND: &str = "brew upgrade --cask pica";

const MAX_RESPONSE_BYTES: u64 = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RELEASE_URL_PREFIX: &str = "https://github.com/cyber-fishing/pica/releases/tag/";
const RELEASE_USER_AGENT: &str = concat!("Pica/", env!("CARGO_PKG_VERSION"));

/// A checked release and its relationship to the running version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCheck {
    /// The running version.
    pub current: Version,
    /// The newest stable version returned by GitHub.
    pub latest: Version,
    /// A validated HTTPS GitHub Releases page.
    pub release_url: String,
    /// A complete, digest-pinned package for this installation, when newer.
    pub package: Option<ReleasePackage>,
}

impl UpdateCheck {
    /// Whether the stable release is newer than the running version.
    #[must_use]
    pub fn is_update_available(&self) -> bool {
        self.latest.cmp_precedence(&self.current).is_gt()
    }
}

/// Why a release check could not produce a trustworthy result.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// The machine is offline, the request timed out, or the transport failed.
    #[error("release transport unavailable: {0}")]
    Transport(String),
    /// GitHub returned an HTTP error status.
    #[error("release endpoint returned HTTP {0}")]
    HttpStatus(u16),
    /// The response was not a supported stable-release record.
    #[error("invalid release metadata: {0}")]
    InvalidMetadata(String),
    /// The response exceeded the fixed memory bound.
    #[error("release metadata exceeds the size limit")]
    ResponseTooLarge,
}

#[derive(Deserialize)]
struct ReleaseRecord {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// Checks GitHub for the latest stable release, using the running crate version.
///
/// # Errors
///
/// Returns a transport, status, size-limit or metadata error. No error contains
/// response bodies, so a server cannot inject its content into logs.
pub fn check_latest() -> Result<UpdateCheck, UpdateError> {
    check_version(env!("CARGO_PKG_VERSION"))
}

/// Checks GitHub for a stable release newer than `current`.
///
/// # Errors
///
/// See [`check_latest`]. This function blocks and must run off the UI thread.
pub fn check_version(current: &str) -> Result<UpdateCheck, UpdateError> {
    let json = fetch_latest()?;
    evaluate(current, &json)
}

/// Evaluates an already bounded JSON response without performing network I/O.
///
/// # Errors
///
/// Rejects an invalid current version, malformed JSON, drafts, prereleases,
/// invalid SemVer tags and release URLs outside this repository.
pub fn evaluate(current: &str, json: &str) -> Result<UpdateCheck, UpdateError> {
    evaluate_for(current, json, package::native_target())
}

/// Simulates a portable or installed copy in cross-platform UI tests.
///
/// # Errors
/// Returns the same metadata validation errors as [`evaluate`].
#[cfg(feature = "test-support")]
pub fn evaluate_test_target(
    current: &str,
    json: &str,
    os: &str,
    arch: &str,
    installed: bool,
) -> Result<UpdateCheck, UpdateError> {
    evaluate_for(current, json, package::target_for(os, arch, installed))
}

fn evaluate_for(
    current: &str,
    json: &str,
    target: Option<package::Target>,
) -> Result<UpdateCheck, UpdateError> {
    let current = parse_version(current)?;
    let record: ReleaseRecord = serde_json::from_str(json).map_err(|_| {
        UpdateError::InvalidMetadata("release metadata response is not valid JSON".to_owned())
    })?;
    if record.draft || record.prerelease {
        return Err(UpdateError::InvalidMetadata(
            "the latest stable endpoint returned a draft or prerelease".to_owned(),
        ));
    }
    let latest = parse_version(&record.tag_name)?;
    if !latest.pre.is_empty() {
        return Err(UpdateError::InvalidMetadata(
            "the release tag is not a stable SemVer version".to_owned(),
        ));
    }
    let expected_url = format!("{RELEASE_URL_PREFIX}{}", record.tag_name);
    if record.html_url != expected_url {
        return Err(UpdateError::InvalidMetadata(
            "release URL does not match this repository and tag".to_owned(),
        ));
    }
    let package = target
        .filter(|_| latest.cmp_precedence(&current).is_gt())
        .and_then(|target| target.select(&latest, &record.tag_name, &record.assets));
    Ok(UpdateCheck {
        package,
        current,
        latest,
        release_url: record.html_url,
    })
}

fn parse_version(input: &str) -> Result<Version, UpdateError> {
    Version::parse(input.strip_prefix('v').unwrap_or(input))
        .map_err(|error| UpdateError::InvalidMetadata(error.to_string()))
}

fn fetch_latest() -> Result<String, UpdateError> {
    fetch_latest_from(LATEST_RELEASE_URL)
}

fn fetch_latest_from(endpoint: &str) -> Result<String, UpdateError> {
    // The release checker always makes a direct connection with a 5 s timeout.
    let agent = transport::agent_with(REQUEST_TIMEOUT, false, RELEASE_USER_AGENT);
    let mut response = agent
        .get(endpoint)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|error| UpdateError::Transport(error.to_string()))?;
    if response.status() != 200 {
        return Err(UpdateError::HttpStatus(response.status().as_u16()));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(|error| match error {
            ureq::Error::BodyExceedsLimit(_) => UpdateError::ResponseTooLarge,
            error => UpdateError::Transport(error.to_string()),
        })?;
    String::from_utf8(bytes).map_err(|error| UpdateError::InvalidMetadata(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Canned, Server, closed_port};

    fn release(tag: &str, url: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "html_url": url,
            "draft": false,
            "prerelease": false
        })
        .to_string()
    }

    #[test]
    fn only_a_newer_stable_release_is_an_update() {
        let newer = evaluate(
            "0.1.0",
            &release(
                "v0.2.0",
                "https://github.com/cyber-fishing/pica/releases/tag/v0.2.0",
            ),
        )
        .expect("newer release");
        assert!(newer.is_update_available());
        assert_eq!(newer.latest, Version::new(0, 2, 0));

        for current in ["0.2.0", "0.3.0"] {
            let check = evaluate(
                current,
                &release(
                    "v0.2.0",
                    "https://github.com/cyber-fishing/pica/releases/tag/v0.2.0",
                ),
            )
            .expect("same or older release");
            assert!(!check.is_update_available());
        }
    }

    #[test]
    fn drafts_prereleases_and_malformed_versions_are_not_stable_updates() {
        let url = "https://github.com/cyber-fishing/pica/releases/tag/v0.2.0";
        for flag in ["draft", "prerelease"] {
            let json =
                format!("{{\"tag_name\":\"v0.2.0\",\"html_url\":\"{url}\",\"{flag}\":true}}");
            assert!(matches!(
                evaluate("0.1.0", &json),
                Err(UpdateError::InvalidMetadata(_))
            ));
        }
        for (current, tag) in [
            ("not-a-version", "v0.2.0"),
            ("0.1.0", "latest"),
            ("0.1.0", "v0.2.0-beta.1"),
        ] {
            assert!(matches!(
                evaluate(current, &release(tag, url)),
                Err(UpdateError::InvalidMetadata(_))
            ));
        }
    }

    #[test]
    fn release_links_cannot_leave_the_repository_or_inject_controls() {
        for url in [
            "https://github.com.example.com/cyber-fishing/pica/releases/tag/v2",
            "https://github.com/cyber-fishing/other/releases/tag/v2",
            "http://github.com/cyber-fishing/pica/releases/tag/v2",
            "https://github.com/cyber-fishing/pica/releases/",
            "https://github.com/cyber-fishing/pica/releases/tag/v2\nhttps://evil.example",
            "https://github.com/cyber-fishing/pica/releases/tag/v9.9.9",
        ] {
            assert!(
                matches!(
                    evaluate("0.1.0", &release("v0.2.0", url)),
                    Err(UpdateError::InvalidMetadata(_))
                ),
                "{url}"
            );
        }
    }

    #[test]
    fn malformed_json_is_an_error_without_echoing_its_contents() {
        let error = evaluate("0.1.0", "secret response body").expect_err("invalid JSON");
        assert!(matches!(error, UpdateError::InvalidMetadata(_)));
        assert!(!error.to_string().contains("secret response body"));
    }

    #[test]
    fn http_rate_limits_and_redirects_are_not_followed() {
        let server = Server::start(vec![
            Canned::bytes(302, b"not a release".to_vec()).with_header("Location", "/redirected"),
            Canned::bytes(429, b"not a release".to_vec()),
        ])
        .expect("start loopback server");
        let endpoint = format!("{}/release", server.base());
        for status in [302, 429] {
            assert!(matches!(
                fetch_latest_from(&endpoint),
                Err(UpdateError::HttpStatus(returned)) if returned == status
            ));
        }
        assert_eq!(server.seen().len(), 2);
        assert_eq!(
            server.seen()[0].header("user-agent"),
            Some(RELEASE_USER_AGENT)
        );
    }

    #[test]
    fn responses_stop_at_the_fixed_size_limit() {
        let server = Server::start(vec![
            Canned::bytes(200, vec![b' '; MAX_RESPONSE_BYTES as usize]),
            Canned::bytes(200, vec![b' '; MAX_RESPONSE_BYTES as usize + 1]),
        ])
        .expect("start loopback server");
        let endpoint = format!("{}/release", server.base());
        assert_eq!(
            fetch_latest_from(&endpoint).unwrap().len() as u64,
            MAX_RESPONSE_BYTES
        );
        assert!(matches!(
            fetch_latest_from(&endpoint),
            Err(UpdateError::ResponseTooLarge)
        ));
    }

    #[test]
    fn non_utf8_bodies_are_invalid_metadata() {
        let server =
            Server::start(vec![Canned::bytes(200, vec![0xff])]).expect("start loopback server");
        let endpoint = format!("{}/release", server.base());
        assert!(matches!(
            fetch_latest_from(&endpoint),
            Err(UpdateError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn an_offline_endpoint_is_a_transport_error() {
        let port = closed_port().expect("reserve local address");
        let endpoint = format!("http://127.0.0.1:{port}/release");
        assert!(matches!(
            fetch_latest_from(&endpoint),
            Err(UpdateError::Transport(_))
        ));
    }
}
