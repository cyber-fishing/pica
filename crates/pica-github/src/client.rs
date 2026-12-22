//! The GitHub client: its endpoints and one shared HTTP agent. Each feature
//! adds its methods to [`Client`] from its own module.

use secrecy::{ExposeSecret, SecretString};

use crate::endpoints::Endpoints;
use crate::error::GitHubError;
use crate::reply::Reply;
use crate::transport;

/// The REST API version Pica asks for.
const API_VERSION: &str = "2022-11-28";

/// A GitHub client. It is cheap to share between threads and keeps no token:
/// tokens belong to the [`Session`](crate::Session) the caller holds.
pub struct Client {
    endpoints: Endpoints,
    agent: ureq::Agent,
}

impl Client {
    /// A client for `endpoints`. Proxies from the environment apply to the
    /// production addresses only.
    #[must_use]
    pub fn new(endpoints: Endpoints) -> Self {
        let agent = transport::agent(endpoints.is_production());
        Self { endpoints, agent }
    }

    /// `GET` on the REST API with `token`.
    pub(crate) fn api_get(&self, path: &str, token: &SecretString) -> Result<Reply, GitHubError> {
        let url = self.endpoints.api_url(path)?;
        transport::finish(authorized(self.agent.get(&url), token).call())
    }

    /// `POST` of the JSON `body` to the REST API with `token`.
    pub(crate) fn api_post(
        &self,
        path: &str,
        token: &SecretString,
        body: &str,
    ) -> Result<Reply, GitHubError> {
        let url = self.endpoints.api_url(path)?;
        let request =
            authorized(self.agent.post(&url), token).header("Content-Type", "application/json");
        transport::finish(request.send(body))
    }

    /// `PUT` of the JSON `body` to the REST API with `token`.
    pub(crate) fn api_put(
        &self,
        path: &str,
        token: &SecretString,
        body: &str,
    ) -> Result<Reply, GitHubError> {
        let url = self.endpoints.api_url(path)?;
        let request =
            authorized(self.agent.put(&url), token).header("Content-Type", "application/json");
        transport::finish(request.send(body))
    }

    /// `DELETE` on the REST API with `token` and an optional JSON `body`.
    pub(crate) fn api_delete(
        &self,
        path: &str,
        token: &SecretString,
        body: Option<&str>,
    ) -> Result<Reply, GitHubError> {
        let url = self.endpoints.api_url(path)?;
        let request = authorized(self.agent.delete(&url), token);
        match body {
            Some(body) => transport::finish(
                request
                    .force_send_body()
                    .header("Content-Type", "application/json")
                    .send(body),
            ),
            None => transport::finish(request.call()),
        }
    }

    /// `POST` of form fields to github.com. The sign-in endpoints answer
    /// form-encoded unless JSON is asked for, so `Accept` is set here.
    pub(crate) fn web_post_form(
        &self,
        path: &str,
        form: &[(&str, &str)],
    ) -> Result<Reply, GitHubError> {
        let url = self.endpoints.web_url(path)?;
        let request = self.agent.post(&url).header("Accept", "application/json");
        transport::finish(request.send_form(form.iter().copied()))
    }
}

/// Adds the headers of a REST call.
fn authorized<B>(
    request: ureq::RequestBuilder<B>,
    token: &SecretString,
) -> ureq::RequestBuilder<B> {
    let mut bearer = String::from("Bearer ");
    // The Authorization header is the one place where an access token leaves the process.
    bearer.push_str(token.expose_secret());
    request
        .header("Authorization", bearer)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", API_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ACCESS, Canned, Server, closed_port};

    fn token() -> SecretString {
        SecretString::from(ACCESS.to_owned())
    }

    #[test]
    fn rest_calls_carry_the_token_only_in_the_authorization_header() {
        let server = Server::start(vec![Canned::json(200, "{}")]).expect("a loopback server");
        let client = Client::new(server.endpoints());
        client.api_get("/user", &token()).unwrap();
        let seen = server.seen();
        assert_eq!(
            seen[0].header("authorization"),
            Some(format!("Bearer {ACCESS}").as_str())
        );
        assert_eq!(seen[0].header("user-agent"), Some("Pica"));
        assert_eq!(
            seen[0].header("accept"),
            Some("application/vnd.github+json")
        );
        assert_eq!(seen[0].header("x-github-api-version"), Some("2022-11-28"));
        assert!(!seen[0].path.contains(ACCESS), "{}", seen[0].path);
        assert!(!seen[0].body.contains(ACCESS));
    }

    #[test]
    fn a_cookie_github_sets_is_not_sent_back() {
        let server = Server::start(vec![
            Canned::json(200, "{}").with_header("Set-Cookie", "session=abc; Path=/"),
            Canned::json(200, "{}"),
        ])
        .expect("a loopback server");
        let client = Client::new(server.endpoints());
        client.api_get("/first", &token()).unwrap();
        client.api_get("/second", &token()).unwrap();
        assert_eq!(server.seen()[1].header("cookie"), None);
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let server = Server::start(vec![
            Canned::json(302, "").with_header("Location", "https://evil.example/"),
        ])
        .expect("a loopback server");
        let error = Client::new(server.endpoints())
            .api_get("/user", &token())
            .unwrap_err();
        assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn an_answer_over_the_size_cap_is_a_protocol_error() {
        let big = "x".repeat(1024 * 1024 + 1);
        let server = Server::start(vec![Canned::json(200, &big)]).expect("a loopback server");
        let error = Client::new(server.endpoints())
            .api_get("/user", &token())
            .unwrap_err();
        assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
    }

    #[test]
    fn a_closed_port_is_a_network_error() {
        let base = format!(
            "http://127.0.0.1:{}",
            closed_port().expect("a loopback port")
        );
        let error = Client::new(Endpoints::local(&base, &base))
            .api_get("/user", &token())
            .unwrap_err();
        assert!(matches!(error, GitHubError::Network), "{error:?}");
    }

    #[test]
    fn form_posts_ask_for_json_answers() {
        let server = Server::start(vec![Canned::json(200, "{}")]).expect("a loopback server");
        Client::new(server.endpoints())
            .web_post_form(
                "/login/device/code",
                &[("client_id", "x"), ("scope", "a b")],
            )
            .unwrap();
        let seen = server.seen();
        assert_eq!(seen[0].header("accept"), Some("application/json"));
        assert!(seen[0].body.contains("client_id=x"), "{}", seen[0].body);
    }

    #[test]
    fn api_put_sends_json_with_bearer_and_api_headers() {
        let server = Server::start(vec![Canned::json(200, "{}")]).expect("a loopback server");
        Client::new(server.endpoints())
            .api_put("/repos/a/b/contents/c.md", &token(), r#"{"message":"hi"}"#)
            .unwrap();
        let seen = server.seen();
        assert_eq!(seen[0].method, "PUT");
        assert_eq!(seen[0].path, "/repos/a/b/contents/c.md");
        assert_eq!(
            seen[0].header("authorization"),
            Some(format!("Bearer {ACCESS}").as_str())
        );
        assert_eq!(seen[0].header("content-type"), Some("application/json"));
        assert_eq!(seen[0].header("x-github-api-version"), Some("2022-11-28"));
        assert_eq!(seen[0].body, r#"{"message":"hi"}"#);
    }

    #[test]
    fn api_delete_supports_without_body_and_with_json_body() {
        let server = Server::start(vec![
            Canned::bytes(204, Vec::new()),
            Canned::json(200, r#"{"commit":{"sha":"abc"}}"#),
        ])
        .expect("a loopback server");
        let client = Client::new(server.endpoints());
        let no_body = client
            .api_delete("/repos/a/b/pages", &token(), None)
            .unwrap();
        assert_eq!(no_body.status, 204);
        let with_body = client
            .api_delete(
                "/repos/a/b/contents/c.md",
                &token(),
                Some(r#"{"message":"rm","sha":"123"}"#),
            )
            .unwrap();
        assert_eq!(with_body.status, 200);
        let seen = server.seen();
        assert_eq!(seen[0].method, "DELETE");
        assert_eq!(seen[0].header("content-type"), None);
        assert!(seen[0].body.is_empty());
        assert_eq!(seen[1].method, "DELETE");
        assert_eq!(seen[1].header("content-type"), Some("application/json"));
        assert_eq!(seen[1].body, r#"{"message":"rm","sha":"123"}"#);
        assert_eq!(
            seen[1].header("authorization"),
            Some(format!("Bearer {ACCESS}").as_str())
        );
    }
}
