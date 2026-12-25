//! Wave 6A randomized adversarial fuzzer for `pica-publish`.
//!
//! Exercises:
//! 1. `ConfigSchema::check` URL validation against control chars (`\r`, `\n`,
//!    `\t`, `\0`), spaces, embedded credentials, and malformed hosts.
//! 2. `Registry::restore` + `GitRemoteTarget::describe` & `sign_in_command`
//!    against untrusted `.pica-publish/state.json` records carrying embedded
//!    credentials (`https://user:secret@host/r.git`) or `ext::`/`fd::` remotes.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use pica_publish::{
    ConfigError, ConfigValues, GIT_REMOTE_KIND, GitRemoteTarget, PublishTarget, Registry,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x90B1_1540_ABCD_EF01) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

#[test]
fn fuzz_publish_schema_url_rejects_control_chars_and_unnormalized_junk() {
    let target = GitRemoteTarget;
    let schema = target.schema();

    let hostile_urls = [
        "https://example.org/\r\nfoo",
        "https://example.org/\nbar",
        "https://example.org/\t/docs/",
        "https://example.org/a\0b",
        "https://example.org/\x07bell",
        "https://user:secret@example.org/",
        "https://token@example.org/",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://example.org/?q=1",
        "https://example.org/#frag",
        "HTTPS://example.org/",
    ];

    for url in hostile_urls {
        let mut raw = ConfigValues::new();
        raw.set_text("url", url);
        let res = schema.validate(&raw);
        assert!(
            matches!(res, Err(ConfigError::InvalidUrl { ref key }) if key == "url"),
            "schema.check must reject hostile/unnormalized URL {url:?}, got {res:?}"
        );
    }

    // Randomized valid lowercase http/https base URLs must still pass.
    let schemes = ["https", "http"];
    let hosts = ["example.org", "docs.pica.app", "owner.github.io"];
    let paths = ["", "/", "/notes/", "/docs/v2/"];
    for seed in 0..100u64 {
        let mut rng = Rng::new(seed);
        let url = format!(
            "{}://{}{}",
            rng.pick(&schemes),
            rng.pick(&hosts),
            rng.pick(&paths)
        );
        let mut raw = ConfigValues::new();
        raw.set_text("url", &url);
        assert!(
            schema.validate(&raw).is_ok(),
            "seed={seed}: valid URL rejected: {url:?}"
        );
    }
}

#[test]
fn fuzz_untrusted_state_restore_never_leaks_credentials_in_title_or_sign_in_command() {
    let mut registry = Registry::new();
    registry
        .register(Arc::new(GitRemoteTarget))
        .expect("register");

    let secret_tokens = [
        "ghp_super_secret_token_123",
        "p)w_secret'quote",
        "my:secret_pw",
        "topsecret999",
    ];
    let bad_remotes = [
        "ext::sh -c id",
        "fd::3,4",
        "-oProxyCommand=id",
        "https://github.com/o/r\nrm -rf /",
    ];

    for secret in secret_tokens {
        let remote = format!("https://alice:{secret}@github.com/owner/repo.git");
        let mut values = ConfigValues::new();
        values.set_text("remote", &remote);
        values.set_text("branch", "gh-pages");

        let restored = registry
            .restore(GIT_REMOTE_KIND, &values)
            .expect("restore record");
        assert!(
            !restored.title.contains(secret),
            "Restored.title leaked secret {secret:?}: {:?}",
            restored.title
        );

        if let Some(cmd) = GitRemoteTarget.sign_in_command(&restored.values) {
            assert!(
                !cmd.contains(secret),
                "sign_in_command leaked secret {secret:?}: {cmd:?}"
            );
        }
    }

    for hostile_remote in bad_remotes {
        let mut values = ConfigValues::new();
        values.set_text("remote", hostile_remote);
        values.set_text("branch", "gh-pages");
        assert_eq!(
            GitRemoteTarget.sign_in_command(&values),
            None,
            "sign_in_command must refuse unvalidated/hostile remote {hostile_remote:?}"
        );
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
