//! The signed-in session: an account and the tokens that act for it. Tokens are
//! never printed. The only serialisation is the record the keychain keeps, which
//! is a private type, so the public [`Session`] has no `Serialize`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::error::GitHubError;
use crate::user::User;

/// The access token is refreshed this long before it expires.
const REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);
/// Upper bound on token lifetime deltas (100 years) so `SystemTime::checked_add`
/// cannot overflow platform time limits on untrusted JSON values.
const MAX_EXPIRY_SPAN: Duration = Duration::from_secs(100 * 365 * 24 * 3600);
/// The version of the keychain record. Other versions are refused.
const RECORD_VERSION: u32 = 1;

/// Tokens as GitHub issued them, before they are tied to an account.
#[derive(Debug)]
pub(crate) struct TokenSet {
    pub(crate) access: SecretString,
    pub(crate) refresh: Option<SecretString>,
    pub(crate) expires_in: Option<Duration>,
    pub(crate) refresh_expires_in: Option<Duration>,
}

/// A signed-in GitHub account and the tokens that act for it.
#[derive(Clone, Debug)]
pub struct Session {
    /// The account the tokens belong to.
    pub user: User,
    access: SecretString,
    refresh: Option<SecretString>,
    access_expires_at: Option<SystemTime>,
    refresh_expires_at: Option<SystemTime>,
}

impl Session {
    /// A session for `user` whose `tokens` were issued at `now`.
    pub(crate) fn new(user: User, tokens: TokenSet, now: SystemTime) -> Self {
        Self {
            user,
            access: tokens.access,
            refresh: tokens.refresh,
            access_expires_at: tokens
                .expires_in
                .and_then(|span| now.checked_add(span.min(MAX_EXPIRY_SPAN))),
            refresh_expires_at: tokens
                .refresh_expires_in
                .and_then(|span| now.checked_add(span.min(MAX_EXPIRY_SPAN))),
        }
    }

    /// The access token. Only the HTTP layer may expose it, in a header.
    #[must_use]
    pub fn access_token(&self) -> &SecretString {
        &self.access
    }

    pub(crate) fn refresh_token(&self) -> Option<&SecretString> {
        self.refresh.as_ref()
    }

    /// The same account with newly issued tokens. GitHub rotates refresh tokens;
    /// when no new one comes back, the old one is kept.
    pub(crate) fn renewed(&self, tokens: TokenSet, now: SystemTime) -> Self {
        let mut next = Self::new(self.user.clone(), tokens, now);
        if next.refresh.is_none() {
            next.refresh = self.refresh.clone();
            next.refresh_expires_at = self.refresh_expires_at;
        }
        next
    }

    /// Whether the access token expires within [`REFRESH_MARGIN`] of `now`.
    pub(crate) fn needs_refresh(&self, now: SystemTime) -> bool {
        self.access_expires_at.is_some_and(|expiry| {
            now.checked_add(REFRESH_MARGIN)
                .is_none_or(|threshold| threshold >= expiry)
        })
    }

    /// The JSON the keychain stores for this session.
    pub(crate) fn encode(&self) -> Result<String, GitHubError> {
        let record = Record {
            version: RECORD_VERSION,
            id: self.user.id,
            login: self.user.login.clone(),
            name: self.user.name.clone(),
            // The keychain write is the one place where the tokens are serialised.
            access_token: self.access.expose_secret().to_owned(),
            refresh_token: self
                .refresh
                .as_ref()
                .map(|token| token.expose_secret().to_owned()),
            access_expires_at: self.access_expires_at.map(unix_seconds),
            refresh_expires_at: self.refresh_expires_at.map(unix_seconds),
        };
        serde_json::to_string(&record).map_err(|_| store_failure("the sign-in cannot be encoded"))
    }

    /// Reads a session back from the JSON [`Session::encode`] wrote.
    pub(crate) fn decode(text: &str) -> Result<Self, GitHubError> {
        let record: Record = serde_json::from_str(text)
            .map_err(|_| store_failure("the stored sign-in is unreadable"))?;
        if record.version != RECORD_VERSION {
            return Err(store_failure("the stored sign-in has an unknown format"));
        }
        Ok(Self {
            user: User {
                id: record.id,
                login: record.login,
                name: record.name,
            },
            access: SecretString::from(record.access_token),
            refresh: record.refresh_token.map(SecretString::from),
            access_expires_at: record
                .access_expires_at
                .map(from_unix_seconds)
                .transpose()?,
            refresh_expires_at: record
                .refresh_expires_at
                .map(from_unix_seconds)
                .transpose()?,
        })
    }
}

/// The keychain record. It is private so that the public type has no serialisation.
#[derive(Serialize, Deserialize)]
struct Record {
    version: u32,
    id: u64,
    login: String,
    name: Option<String>,
    access_token: String,
    refresh_token: Option<String>,
    access_expires_at: Option<u64>,
    refresh_expires_at: Option<u64>,
}

fn store_failure(detail: &str) -> GitHubError {
    GitHubError::Store {
        detail: detail.to_owned(),
    }
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |span| span.as_secs())
}

fn from_unix_seconds(seconds: u64) -> Result<SystemTime, GitHubError> {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or_else(|| store_failure("the stored sign-in has an out-of-range expiry"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ACCESS, REFRESH};

    fn user() -> User {
        User {
            id: 7,
            login: "用户🙂".to_owned(),
            name: Some("张 三".to_owned()),
        }
    }

    fn tokens(expires_in: Option<u64>) -> TokenSet {
        TokenSet {
            access: SecretString::from(ACCESS.to_owned()),
            refresh: Some(SecretString::from(REFRESH.to_owned())),
            expires_in: expires_in.map(Duration::from_secs),
            refresh_expires_in: Some(Duration::from_secs(15_811_200)),
        }
    }

    #[test]
    fn a_record_round_trips_with_names_in_any_script() {
        let now = SystemTime::now();
        let session = Session::new(user(), tokens(Some(28_800)), now);
        let decoded = Session::decode(&session.encode().unwrap()).unwrap();
        assert_eq!(decoded.user, user());
        assert_eq!(decoded.access_token().expose_secret(), ACCESS);
        assert_eq!(
            decoded.refresh_token().map(|token| token.expose_secret()),
            Some(REFRESH)
        );
        assert_eq!(
            unix_seconds(decoded.access_expires_at.unwrap()),
            unix_seconds(now + Duration::from_secs(28_800))
        );
    }

    #[test]
    fn a_record_that_is_not_ours_is_refused() {
        for text in [
            "",
            "not json",
            r#"{"version":2,"id":1,"login":"a","name":null,"access_token":"x","refresh_token":null,"access_expires_at":null,"refresh_expires_at":null}"#,
        ] {
            let error = Session::decode(text).unwrap_err();
            assert!(
                matches!(error, GitHubError::Store { .. }),
                "{text}: {error:?}"
            );
        }
    }

    #[test]
    fn a_refresh_is_due_only_inside_the_margin() {
        let now = SystemTime::now();
        let far = Session::new(user(), tokens(Some(600)), now);
        assert!(!far.needs_refresh(now));
        let near = Session::new(user(), tokens(Some(240)), now);
        assert!(near.needs_refresh(now));
        let never = Session::new(user(), tokens(None), now);
        assert!(!never.needs_refresh(now + Duration::from_secs(10 * 365 * 24 * 3600)));
    }

    #[test]
    fn a_renewal_keeps_the_account_and_an_absent_refresh_token() {
        let now = SystemTime::now();
        let session = Session::new(user(), tokens(Some(28_800)), now);
        let renewed = session.renewed(
            TokenSet {
                access: SecretString::from("gho_canary_new".to_owned()),
                refresh: None,
                expires_in: Some(Duration::from_secs(60)),
                refresh_expires_in: None,
            },
            now,
        );
        assert_eq!(renewed.user, user());
        assert_eq!(renewed.access_token().expose_secret(), "gho_canary_new");
        assert_eq!(
            renewed.refresh_token().map(|token| token.expose_secret()),
            Some(REFRESH)
        );
    }

    #[test]
    fn debug_output_shows_no_token() {
        let session = Session::new(user(), tokens(Some(60)), SystemTime::now());
        let text = format!("{session:?}");
        assert!(!text.contains(ACCESS) && !text.contains(REFRESH), "{text}");
        assert!(text.contains("用户🙂"), "{text}");
    }
}
