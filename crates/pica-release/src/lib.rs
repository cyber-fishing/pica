//! Bounded, user-triggered checks for a newer stable Pica release.
//!
//! The checker never downloads a package. It only reads the fixed GitHub
//! latest-release endpoint, compares SemVer and returns a validated release
//! page. Network errors are values, not panics, so a caller can stay offline.

use std::time::Duration;

use semver::Version;
use serde::Deserialize;

/// The only endpoint the built-in checker contacts.
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/shihuaidexianyu/pica/releases/latest";
/// The repository release page a result may link to.
pub const RELEASES_URL: &str = "https://github.com/shihuaidexianyu/pica/releases";

const MAX_RESPONSE_BYTES: u64 = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RELEASE_URL_PREFIX: &str = "https://github.com/shihuaidexianyu/pica/releases/tag/";

/// A checked release and its relationship to the running version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCheck {
    /// The running version.
    pub current: Version,
    /// The newest stable version returned by GitHub.
    pub latest: Version,
    /// A validated HTTPS GitHub Releases page.
    pub release_url: String,
}

impl UpdateCheck {
    /// Whether the stable release is newer than the running version.
    #[must_use]
    pub fn is_update_available(&self) -> bool {
        self.latest > self.current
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
    let current = parse_version(current)?;
    let record: ReleaseRecord = serde_json::from_str(json)
        .map_err(|error| UpdateError::InvalidMetadata(error.to_string()))?;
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
    Ok(UpdateCheck {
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
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        // The release checker has always made a direct connection.
        .proxy(None)
        .build()
        .into();
    let mut response = agent
        .get(endpoint)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", concat!("Pica/", env!("CARGO_PKG_VERSION")))
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|error| UpdateError::Transport(error.to_string()))?;
    if !response.status().is_success() {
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
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    fn release(tag: &str, url: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "html_url": url,
            "draft": false,
            "prerelease": false
        })
        .to_string()
    }

    fn serve_once(status: u16, body: Vec<u8>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let address = listener.local_addr().expect("local server address");
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept test request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("test read timeout");
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
                assert!(request.len() <= 16 * 1024, "request headers too large");
            }
            write!(stream, "HTTP/1.1 {status} Test\r\n").expect("write status");
            if status == 302 {
                stream
                    .write_all(b"Location: /redirected\r\n")
                    .expect("write redirect");
            }
            let header = format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
        });
        (format!("http://{address}/release"), handle)
    }

    #[test]
    fn only_a_newer_stable_release_is_an_update() {
        let newer = evaluate(
            "0.1.0",
            &release(
                "v0.2.0",
                "https://github.com/shihuaidexianyu/pica/releases/tag/v0.2.0",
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
                    "https://github.com/shihuaidexianyu/pica/releases/tag/v0.2.0",
                ),
            )
            .expect("same or older release");
            assert!(!check.is_update_available());
        }
    }

    #[test]
    fn drafts_prereleases_and_malformed_versions_are_not_stable_updates() {
        let url = "https://github.com/shihuaidexianyu/pica/releases/tag/v0.2.0";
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
            "https://github.com.example.com/shihuaidexianyu/pica/releases/tag/v2",
            "https://github.com/shihuaidexianyu/other/releases/tag/v2",
            "http://github.com/shihuaidexianyu/pica/releases/tag/v2",
            "https://github.com/shihuaidexianyu/pica/releases/",
            "https://github.com/shihuaidexianyu/pica/releases/tag/v2\nhttps://evil.example",
            "https://github.com/shihuaidexianyu/pica/releases/tag/v9.9.9",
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
        for status in [302, 429] {
            let (endpoint, server) = serve_once(status, b"not a release".to_vec());
            assert!(matches!(
                fetch_latest_from(&endpoint),
                Err(UpdateError::HttpStatus(returned)) if returned == status
            ));
            server.join().expect("local test server");
        }
    }

    #[test]
    fn responses_stop_at_the_fixed_size_limit() {
        let (endpoint, server) = serve_once(200, vec![b' '; MAX_RESPONSE_BYTES as usize]);
        assert_eq!(
            fetch_latest_from(&endpoint).unwrap().len() as u64,
            MAX_RESPONSE_BYTES
        );
        server.join().expect("local test server");

        let (endpoint, server) = serve_once(200, vec![b' '; MAX_RESPONSE_BYTES as usize + 1]);
        assert!(matches!(
            fetch_latest_from(&endpoint),
            Err(UpdateError::ResponseTooLarge)
        ));
        server.join().expect("local test server");
    }

    #[test]
    fn non_utf8_bodies_are_invalid_metadata() {
        let (endpoint, server) = serve_once(200, vec![0xff]);
        assert!(matches!(
            fetch_latest_from(&endpoint),
            Err(UpdateError::InvalidMetadata(_))
        ));
        server.join().expect("local test server");
    }

    #[test]
    fn an_offline_endpoint_is_a_transport_error() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("reserve local address");
        let endpoint = format!("http://{}/release", listener.local_addr().expect("address"));
        drop(listener);
        assert!(matches!(
            fetch_latest_from(&endpoint),
            Err(UpdateError::Transport(_))
        ));
    }
}
