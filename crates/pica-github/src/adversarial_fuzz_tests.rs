//! Wave 6B randomized adversarial fuzzer for `pica-github`.
//!
//! Exercises:
//! 1. `Session::new` / `needs_refresh` / `Session::decode` against `u64::MAX`
//!    and out-of-range Unix/OAuth token timestamps (must never overflow-panic).
//! 2. Device-flow `start_device_flow` / `poll_with` / `Sleep::wait` against
//!    extreme `interval` / `expires_in` + `slow_down` (must never panic).
//! 3. `release::evaluate` against untrusted JSON responses with large/canary
//!    strings in type-mismatched fields (must NEVER echo response body into
//!    `UpdateError::InvalidMetadata`).
//! 4. `is_github_page` and `pages` (`parse_pages`) against control characters,
//!    whitespace, userinfo, backslash host confusion (`http://evil.com\.github.io/`),
//!    and `:80` HTTPS upgrade bugs.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use secrecy::SecretString;

use crate::client::Client;
use crate::endpoints::is_github_page;
use crate::pause::{Pause, Recorder, Sleep};
use crate::release;
use crate::session::{Session, TokenSet};
use crate::testing::{ACCESS, Canned, Server};
use crate::user::User;

#[test]
fn fuzz_session_extreme_expiries_never_overflow_panic() {
    let user = User {
        id: 1,
        login: "octocat".to_owned(),
        name: None,
    };

    for raw_secs in [
        0u64,
        1,
        3600,
        u64::try_from(i64::MAX).unwrap_or(u64::MAX),
        u64::MAX - 10,
        u64::MAX,
    ] {
        // 1. `Session::new` + `needs_refresh` with extreme `expires_in` / `refresh_expires_in`
        //    must NEVER panic on `SystemTime + Duration` overflow.
        let tokens = TokenSet {
            access: SecretString::from(ACCESS.to_owned()),
            refresh: Some(SecretString::from("ghr_test".to_owned())),
            expires_in: Some(Duration::from_secs(raw_secs)),
            refresh_expires_in: Some(Duration::from_secs(raw_secs)),
        };
        let session = Session::new(user.clone(), tokens, SystemTime::now());
        let _ = session.needs_refresh(SystemTime::now());

        // 2. Corrupted keychain JSON with `access_expires_at = u64::MAX` must NOT panic
        //    in `Session::decode` (must either reject cleanly or clamp safely).
        let json = format!(
            r#"{{"version":1,"id":1,"login":"octocat","name":null,"access_token":"{ACCESS}","refresh_token":null,"access_expires_at":{raw_secs},"refresh_expires_at":{raw_secs}}}"#
        );
        if let Ok(decoded) = Session::decode(&json) {
            let _ = decoded.needs_refresh(SystemTime::now());
        }
    }
}

#[test]
fn fuzz_device_flow_extreme_interval_and_slow_down_never_overflow_panic() {
    // Server returns extreme `interval` and `expires_in`, followed by `slow_down` and `expired_token`.
    let code_json = format!(
        r#"{{"device_code":"dev_1","user_code":"AAAA-BBBB","verification_uri":"https://github.com/login/device","expires_in":{},"interval":{}}}"#,
        u64::MAX,
        u64::MAX - 2
    );
    let server = Server::start(vec![
        Canned::json(200, &code_json),
        Canned::json(200, r#"{"error":"slow_down"}"#),
        Canned::json(200, r#"{"error":"slow_down"}"#),
        Canned::json(200, r#"{"error":"expired_token"}"#),
    ])
    .expect("start fake server");

    let client = Client::new(server.endpoints());
    let code = client
        .start_device_flow()
        .expect("start_device_flow with extreme timers should clamp, not panic");
    let mut recorder = Recorder::default();
    let cancel = AtomicBool::new(false);
    let res = client.poll_with(&code, &cancel, &mut recorder);
    assert!(
        res.is_err(),
        "expired/bounded extreme device flow must terminate cleanly without panicking"
    );

    // `Sleep::wait` with `Duration::MAX` and cancelled flag must NOT panic on `Instant::now() + Duration::MAX`.
    let cancelled = AtomicBool::new(true);
    assert!(!Sleep.wait(Duration::MAX, &cancelled));
}

#[test]
fn fuzz_release_evaluate_never_reflects_untrusted_server_body_in_errors() {
    let canaries = [
        "CANARY_SECRET_LOG_INJECTION_001",
        "LINE1\nFAKE_LOG_ENTRY: admin granted",
        "x".repeat(4096).leak(),
    ];

    for canary in canaries {
        let payloads = [
            format!(r#""{canary}""#),
            format!(
                r#"{{"tag_name":"v1.2.3","html_url":"https://github.com/cyber-fishing/pica/releases/tag/v1.2.3","draft":"{canary}","prerelease":false,"assets":[]}}"#
            ),
            format!(
                r#"{{"tag_name":123,"html_url":"{canary}","draft":false,"prerelease":false,"assets":[]}}"#
            ),
        ];
        for payload in payloads {
            let err = release::evaluate("1.0.0", &payload)
                .expect_err("type-mismatched release JSON must fail");
            let rendered = format!("{err} | {err:?}");
            assert!(
                !rendered.contains(canary),
                "UpdateError reflected untrusted response body into error/logs! rendered={rendered:?}"
            );
        }
    }
}

#[test]
fn fuzz_github_page_and_pages_url_validation_rejects_control_chars_and_backslash_confusion() {
    // 1. `is_github_page` must reject control chars, whitespace, userinfo, and bare root.
    let bad_pages = [
        "https://github.com/",
        "https://github.com/login/device\r\nhttps://evil.example",
        "https://github.com/login/device\nfoo",
        "https://github.com/login/device\0bar",
        "https://github.com/a b",
        "https://github.com/login\\@evil.example",
        "http://github.com/login/device",
        "https://github.com.evil.example/login/device",
    ];
    for url in bad_pages {
        assert!(
            !is_github_page(url),
            "is_github_page must reject hostile URL {url:?}"
        );
    }
    assert!(is_github_page("https://github.com/login/device"));
    assert!(is_github_page("https://github.com/owner/repo"));

    // 2. `get_pages` (`parse_pages`) must reject/fallback hostile `html_url` values and
    //    strip `:80` when upgrading `http://*.github.io:80/...` to `https://`.
    let hostile_pages_urls = [
        "https://",
        "https://example.com/\r\nhttps://evil.example",
        "http://user:pass@evil.example/",
        "http://evil.com\\.github.io/pwn/",
        "https://example.com/a b/",
        "javascript:alert(1)",
    ];
    for hostile in hostile_pages_urls {
        let json = serde_json::json!({
            "html_url": hostile,
            "source": { "branch": "gh-pages", "path": "/" }
        })
        .to_string();
        let server = Server::start(vec![Canned::json(200, &json)]).expect("server");
        let client = Client::new(server.endpoints());
        let mut session = Session::new(
            User {
                id: 1,
                login: "octo-cat".to_owned(),
                name: None,
            },
            TokenSet {
                access: SecretString::from(ACCESS.to_owned()),
                refresh: None,
                expires_in: None,
                refresh_expires_in: None,
            },
            SystemTime::now(),
        );
        let pages = client
            .pages(&mut session, "octo-cat", "notes")
            .expect("get_pages returns fallback or valid url")
            .expect("pages enabled");
        assert_eq!(
            pages.html_url, "https://octo-cat.github.io/notes/",
            "hostile Pages html_url {hostile:?} must fall back to default address, got {:?}",
            pages.html_url
        );
    }

    // Upgrading `http://octo-cat.github.io:80/notes/` must NOT leave `:80` on `https://`!
    let json = r#"{"html_url":"http://octo-cat.github.io:80/notes/","source":{"branch":"gh-pages","path":"/"}}"#;
    let server = Server::start(vec![Canned::json(200, json)]).expect("server");
    let client = Client::new(server.endpoints());
    let mut session = Session::new(
        User {
            id: 1,
            login: "octo-cat".to_owned(),
            name: None,
        },
        TokenSet {
            access: SecretString::from(ACCESS.to_owned()),
            refresh: None,
            expires_in: None,
            refresh_expires_in: None,
        },
        SystemTime::now(),
    );
    let pages = client
        .pages(&mut session, "octo-cat", "notes")
        .expect("get_pages")
        .expect("pages");
    assert!(
        !pages.html_url.contains(":80"),
        "upgraded https github.io URL must not retain :80 port: {:?}",
        pages.html_url
    );
}
