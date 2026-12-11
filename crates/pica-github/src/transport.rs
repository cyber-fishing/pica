//! The HTTPS transport: one blocking ureq agent with Pica's limits, and the
//! mapping of its failures to [`GitHubError`]. Answers are read in full, up to
//! [`BODY_LIMIT`] bytes.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ureq::Body;
use ureq::http::{HeaderMap, Response};

use crate::error::{GitHubError, protocol};
use crate::reply::Reply;

/// How long one request may take, from its start to the end of its body.
const TIMEOUT: Duration = Duration::from_secs(30);
/// The largest answer body that is read, in bytes.
pub(crate) const BODY_LIMIT: u64 = 1024 * 1024;
/// The User-Agent every request carries.
const USER_AGENT: &str = "Pica";

/// An agent with Pica's limits: 30 seconds per request, no redirects, HTTP
/// error statuses come back as answers, and no cookie store (the feature is
/// not compiled in). Proxies come from the environment only when `proxies`
/// is set.
pub(crate) fn agent(proxies: bool) -> ureq::Agent {
    agent_with(TIMEOUT, proxies, USER_AGENT)
}

/// An agent with a caller-chosen timeout, proxy setting, and User-Agent.
pub(crate) fn agent_with(timeout: Duration, proxies: bool, user_agent: &str) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(user_agent);
    if !proxies {
        builder = builder.proxy(None);
    }
    ureq::Agent::new_with_config(builder.build())
}

/// Reads a finished request into a [`Reply`], mapping transport failures.
pub(crate) fn finish(result: Result<Response<Body>, ureq::Error>) -> Result<Reply, GitHubError> {
    let mut response = result.map_err(transport_error)?;
    let status = response.status().as_u16();
    if (300..400).contains(&status) {
        return Err(protocol(
            "GitHub redirected the request, which Pica does not follow",
        ));
    }
    let (limited, retry_after) = limits(response.headers());
    let body = response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .read_to_string()
        .map_err(transport_error)?;
    Ok(Reply {
        status,
        limited,
        retry_after,
        body,
    })
}

/// Whether GitHub is rate limiting, and how long it asks to wait.
fn limits(headers: &HeaderMap) -> (bool, Option<Duration>) {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let seconds = |name: &str| text(name).and_then(|value| value.parse::<u64>().ok());
    let retry_after = seconds("retry-after").map(Duration::from_secs);
    let exhausted = text("x-ratelimit-remaining") == Some("0");
    let reset = if exhausted {
        seconds("x-ratelimit-reset").and_then(until)
    } else {
        None
    };
    (retry_after.is_some() || exhausted, retry_after.or(reset))
}

/// The time from now until the Unix time `epoch`, when that is in the future.
fn until(epoch: u64) -> Option<Duration> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    epoch.checked_sub(now).map(Duration::from_secs)
}

/// The Pica error for a failed transport step. Nothing of the request is kept.
fn transport_error(error: ureq::Error) -> GitHubError {
    match error {
        ureq::Error::Timeout(_) => GitHubError::Timeout,
        ureq::Error::BodyExceedsLimit(_) => protocol("the answer is larger than 1 MiB"),
        ureq::Error::TooManyRedirects => {
            protocol("GitHub redirected the request, which Pica does not follow")
        }
        ureq::Error::Protocol(_) => protocol("the HTTP answer is malformed"),
        ureq::Error::BadUri(_) => GitHubError::InsecureEndpoint,
        _ => GitHubError::Network,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn retry_after_marks_a_rate_limit_and_gives_its_wait() {
        let (limited, wait) = limits(&headers(&[("retry-after", "60")]));
        assert!(limited);
        assert_eq!(wait, Some(Duration::from_secs(60)));
    }

    #[test]
    fn an_exhausted_quota_waits_until_its_reset() {
        let reset = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 120;
        let (limited, wait) = limits(&headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset.to_string()),
        ]));
        assert!(limited);
        let wait = wait.expect("a wait");
        assert!(wait <= Duration::from_secs(120) && wait > Duration::from_secs(100));
    }

    #[test]
    fn an_ordinary_answer_is_not_a_rate_limit() {
        let (limited, wait) = limits(&headers(&[("x-ratelimit-remaining", "4999")]));
        assert!(!limited);
        assert_eq!(wait, None);
    }

    #[test]
    fn a_past_reset_is_no_wait() {
        assert_eq!(until(1), None);
    }

    #[test]
    fn every_transport_failure_has_one_pica_error() {
        assert!(matches!(
            transport_error(ureq::Error::Timeout(ureq::Timeout::Global)),
            GitHubError::Timeout
        ));
        assert!(matches!(
            transport_error(ureq::Error::BodyExceedsLimit(1)),
            GitHubError::Protocol { .. }
        ));
        assert!(matches!(
            transport_error(ureq::Error::TooManyRedirects),
            GitHubError::Protocol { .. }
        ));
        assert!(matches!(
            transport_error(ureq::Error::BadUri("x".into())),
            GitHubError::InsecureEndpoint
        ));
        assert!(matches!(
            transport_error(ureq::Error::ConnectionFailed),
            GitHubError::Network
        ));
    }
}
