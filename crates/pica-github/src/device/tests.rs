use super::*;
use crate::endpoints::Endpoints;
use crate::pause::Recorder;
use crate::testing::{ACCESS, Canned, REFRESH, Server, closed_port};

const USER: &str = r#"{"id":42,"login":"octo-cat","name":"Octo 猫 🙂"}"#;

fn code_reply() -> Canned {
    Canned::json(
        200,
        r#"{"device_code":"dev_canary_1","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
    )
}

fn token_reply() -> Canned {
    Canned::json(
        200,
        &format!(
            r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_in":28800,"refresh_token_expires_in":15811200}}"#
        ),
    )
}

fn pending() -> Canned {
    Canned::json(200, r#"{"error":"authorization_pending"}"#)
}

/// A client that has started a device flow against a server answering `replies`.
fn started(replies: Vec<Canned>) -> (Server, Client, DeviceCode) {
    let mut all = vec![code_reply()];
    all.extend(replies);
    let server = Server::start(all).expect("a loopback server");
    let client = Client::new(server.endpoints());
    let code = client.start_device_flow().unwrap();
    (server, client, code)
}

#[test]
fn starting_sends_the_client_id_and_scopes_and_reads_the_code() {
    let server = Server::start(vec![code_reply()]).expect("a loopback server");
    let code = Client::new(server.endpoints()).start_device_flow().unwrap();
    assert_eq!(code.user_code, "WDJB-MJHT");
    assert_eq!(code.verification_uri, "https://github.com/login/device");
    assert_eq!(code.expires_in, Duration::from_secs(900));
    assert_eq!(code.interval, Duration::from_secs(5));
    let seen = server.seen();
    assert_eq!(seen[0].path, "/login/device/code");
    assert!(
        seen[0].body.contains("client_id=Ov23liocQcpH3o674ptR"),
        "{}",
        seen[0].body
    );
    assert!(seen[0].body.contains("scope=repo"), "{}", seen[0].body);
    assert!(!seen[0].body.contains("public_repo"), "{}", seen[0].body);
    assert!(!format!("{code:?}").contains("dev_canary_1"));
}

#[test]
fn a_verification_page_off_github_is_refused() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"{"device_code":"d","user_code":"U","verification_uri":"https://evil.example/login","expires_in":900,"interval":5}"#,
    )]).expect("a loopback server");
    let error = Client::new(server.endpoints())
        .start_device_flow()
        .unwrap_err();
    assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
}

#[test]
fn github_refusing_the_start_is_a_protocol_error() {
    let server = Server::start(vec![Canned::json(400, r#"{"message":"bad client"}"#)])
        .expect("a loopback server");
    let error = Client::new(server.endpoints())
        .start_device_flow()
        .unwrap_err();
    assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
}

#[test]
fn a_start_without_a_network_is_a_network_error() {
    let base = format!(
        "http://127.0.0.1:{}",
        closed_port().expect("a loopback port")
    );
    let error = Client::new(Endpoints::local(&base, &base))
        .start_device_flow()
        .unwrap_err();
    assert!(matches!(error, GitHubError::Network), "{error:?}");
}

#[test]
fn pending_then_authorised_waits_one_interval_and_returns_the_session() {
    let (server, client, code) = started(vec![pending(), token_reply(), Canned::json(200, USER)]);
    let mut recorder = Recorder::default();
    let session = client
        .poll_with(&code, &AtomicBool::new(false), &mut recorder)
        .unwrap();
    assert_eq!(session.user.login, "octo-cat");
    assert_eq!(session.user.name.as_deref(), Some("Octo 猫 🙂"));
    assert_eq!(session.access_token().expose_secret(), ACCESS);
    assert_eq!(recorder.waits, [Duration::from_secs(5)]);
    let seen = server.seen();
    assert_eq!(seen.len(), 4, "code, pending poll, successful poll, user");
    assert!(
        seen[1].body.contains("grant_type=urn%3Aietf"),
        "{}",
        seen[1].body
    );
    assert!(
        seen[1].body.contains("device_code=dev_canary_1"),
        "{}",
        seen[1].body
    );
    assert_eq!(seen[3].path, "/user");
    assert_eq!(
        seen[3].header("authorization"),
        Some(format!("Bearer {ACCESS}").as_str())
    );
}

#[test]
fn slow_down_adds_five_seconds_to_the_interval() {
    let (_server, client, code) = started(vec![
        pending(),
        Canned::json(200, r#"{"error":"slow_down"}"#),
        token_reply(),
        Canned::json(200, USER),
    ]);
    let mut recorder = Recorder::default();
    client
        .poll_with(&code, &AtomicBool::new(false), &mut recorder)
        .unwrap();
    assert_eq!(
        recorder.waits,
        [Duration::from_secs(5), Duration::from_secs(10)]
    );
}

#[test]
fn an_expired_code_ends_the_flow() {
    let (_server, client, code) = started(vec![Canned::json(200, r#"{"error":"expired_token"}"#)]);
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut Recorder::default())
        .unwrap_err();
    assert!(matches!(error, GitHubError::CodeExpired), "{error:?}");
}

#[test]
fn a_refusal_ends_the_flow() {
    let (_server, client, code) = started(vec![Canned::json(200, r#"{"error":"access_denied"}"#)]);
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut Recorder::default())
        .unwrap_err();
    assert!(matches!(error, GitHubError::AccessDenied), "{error:?}");
}

#[test]
fn any_other_error_code_is_a_protocol_error_naming_it() {
    let (_server, client, code) = started(vec![Canned::json(
        200,
        r#"{"error":"incorrect_device_code"}"#,
    )]);
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut Recorder::default())
        .unwrap_err();
    assert!(
        error.to_string().contains("incorrect_device_code"),
        "{error}"
    );
}

#[test]
fn a_cancel_before_the_first_poll_sends_nothing() {
    let (server, client, code) = started(vec![]);
    let error = client
        .poll_with(&code, &AtomicBool::new(true), &mut Recorder::default())
        .unwrap_err();
    assert!(matches!(error, GitHubError::Cancelled), "{error:?}");
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn a_cancel_during_the_wait_ends_the_flow() {
    struct Stop;
    impl Pause for Stop {
        fn wait(&mut self, _: Duration, _: &AtomicBool) -> bool {
            false
        }
    }
    let (_server, client, code) = started(vec![pending()]);
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut Stop)
        .unwrap_err();
    assert!(matches!(error, GitHubError::Cancelled), "{error:?}");
}

#[test]
fn the_code_expires_locally_once_its_lifetime_has_been_waited_out() {
    let (server, client, mut code) = started(vec![pending(), pending()]);
    code.expires_in = Duration::from_secs(10);
    let mut recorder = Recorder::default();
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut recorder)
        .unwrap_err();
    assert!(matches!(error, GitHubError::CodeExpired), "{error:?}");
    assert_eq!(
        recorder.waits,
        [Duration::from_secs(5), Duration::from_secs(5)]
    );
    assert_eq!(server.seen().len(), 3, "no poll after the lifetime ran out");
}

#[test]
fn transient_network_failures_while_polling_wait_and_then_succeed() {
    let (_server, client, code) = started(vec![
        Canned::dropped(),
        Canned::dropped(),
        token_reply(),
        Canned::json(200, USER),
    ]);
    let mut recorder = Recorder::default();
    let session = client
        .poll_with(&code, &AtomicBool::new(false), &mut recorder)
        .expect("signed in after the failures");
    assert_eq!(session.user.login, "octo-cat");
    assert_eq!(
        recorder.waits,
        [Duration::from_secs(5), Duration::from_secs(5)],
        "each failed poll waits one interval"
    );
}

#[test]
fn six_consecutive_transient_failures_end_the_flow_as_a_network_error() {
    let (server, client, code) = started(vec![Canned::dropped(); 6]);
    let mut recorder = Recorder::default();
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut recorder)
        .unwrap_err();
    assert!(matches!(error, GitHubError::Network), "{error:?}");
    assert_eq!(
        recorder.waits.len(),
        5,
        "the first five failures were waited out"
    );
    assert_eq!(server.seen().len(), 7, "the code, then six polls");
}

#[test]
fn a_user_lookup_refused_after_authorisation_needs_a_new_sign_in() {
    let (_server, client, code) = started(vec![
        token_reply(),
        Canned::json(401, r#"{"message":"Bad credentials"}"#),
    ]);
    let error = client
        .poll_with(&code, &AtomicBool::new(false), &mut Recorder::default())
        .unwrap_err();
    assert!(matches!(error, GitHubError::NeedsSignIn), "{error:?}");
}

#[test]
fn the_public_poll_returns_at_once_when_already_cancelled() {
    let (server, client, code) = started(vec![]);
    let error = client
        .poll_device_flow(&code, &AtomicBool::new(true))
        .unwrap_err();
    assert!(matches!(error, GitHubError::Cancelled), "{error:?}");
    assert_eq!(server.seen().len(), 1);
}
