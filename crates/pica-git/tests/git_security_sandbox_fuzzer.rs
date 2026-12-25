//! Wave 6A randomized adversarial fuzzer for `pica-git`.
//!
//! Exercises:
//! 1. `redact_credentials` + `Repo::add_origin` against RFC 3986 `userinfo`
//!    credentials containing `)` / `'` / special characters, literal `***`
//!    credentials, and non-`ext::` remote helpers (`fd::`, `<helper>::`).
//! 2. `is_github_prompt_url` against backslash host confusion, multiple `@`,
//!    control characters, whitespace, and non-443 ports.
//! 3. `github_pages_url` against `..`, `.`, dotted/underscored owners, and
//!    path traversal payloads.
//! 4. `Repo::add_origin` (`ensure_safe_config`) against non-UTF-8 subsection
//!    names in `.git/config` (`[filter "\xff"] clean = ...`).
//! 5. `Publisher::plan` against symlinked publish cache directories,
//!    case-variant `.GIT/config` site/manifest paths, and newline-injected
//!    filenames (`a\nCNAME`) in `.pica-published`.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;

use pica_git::{
    CancelToken, GitConfig, GitError, PublishRequest, Publisher, Repo, github_pages_url,
    is_github_prompt_url, redact_credentials,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x6175_7468_F00D_1234) ^ env_seed_salt())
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
fn fuzz_redact_credentials_and_remote_url_transport_bypasses() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cancel = CancelToken::new();
    let repo = Repo::init(tmp.path(), &cancel).expect("init repo");

    // 1. Randomized passwords & tokens containing RFC 3986 sub-delims (especially `)` and `'`)
    //    must ALWAYS be redacted in free text AND refused by `add_origin`!
    let secret_chars = [
        ")", "'", "!", "$", "&", "+", ",", ";", "=", "_", "-", "9", "Z",
    ];
    let hosts = ["github.com", "gitlab.example.com", "git.internal:8443"];

    for seed in 0..200u64 {
        let mut rng = Rng::new(0x8ED4_0001 ^ seed);
        let mut secret = String::from("s3cr");
        // Guarantee at least one `)` or `'` in every second seed so sub-delim bypass is hit hard.
        if seed % 2 == 0 {
            secret.push_str(if rng.usize(2) == 0 { ")" } else { "'" });
        }
        for _ in 0..6 {
            secret.push_str(rng.pick(&secret_chars));
        }
        let host = *rng.pick(&hosts);
        let url = if seed % 3 == 0 {
            format!("https://{secret}@{host}/owner/repo.git")
        } else {
            format!("https://alice:{secret}@{host}/owner/repo.git")
        };

        let redacted = redact_credentials(&url);
        assert!(
            !redacted.contains(&secret),
            "seed={seed}: redact_credentials leaked secret {secret:?} in {url:?} -> {redacted:?}"
        );
        assert!(
            redacted.contains("***@"),
            "seed={seed}: expected ***@ marker in {redacted:?}"
        );

        let wrapped = format!("fatal: unable to access '{url}' (retry)");
        let redacted_wrapped = redact_credentials(&wrapped);
        assert!(
            !redacted_wrapped.contains(&secret),
            "seed={seed}: wrapped redaction leaked secret {secret:?} -> {redacted_wrapped:?}"
        );

        let err = repo.add_origin(&url, &cancel);
        assert!(
            matches!(err, Err(GitError::CredentialsInUrl)),
            "seed={seed}: add_origin must refuse CredentialsInUrl for {url:?}, got {err:?}"
        );
    }

    // Literal `***` credential in https URL must also be refused by `add_origin`.
    assert!(matches!(
        repo.add_origin("https://***@github.com/o/r.git", &cancel),
        Err(GitError::CredentialsInUrl)
    ));

    // 2. Built-in dangerous remote helpers (`ext::`, `fd::`) must be refused up front.
    for helper_url in ["fd::3,4", "FD::0,1", "ext::sh -c id", "EXT::sh -c id"] {
        let res = repo.add_origin(helper_url, &cancel);
        assert!(
            res.is_err(),
            "remote helper URL {helper_url:?} must be refused, got {res:?}"
        );
    }

    // Custom `<helper>::` transports must also be blocked by GLOBAL_ARGS (`protocol.allow=never`)
    // if attempted during a publish plan.
    {
        let cache = tmp.path().join("cache_helper");
        let site = tmp.path().join("site_helper");
        fs::create_dir_all(&site).expect("mkdir site");
        fs::write(site.join("index.html"), "hi").expect("write");
        let publisher = Publisher::new(GitConfig::system());
        for custom in ["custom-helper::payload", "hg::https://example.com/repo"] {
            let res = publisher.plan(
                &PublishRequest {
                    site: &site,
                    cache: &cache,
                    url: custom,
                    branch: "gh-pages",
                    subdir: None,
                    replace_history: false,
                },
                &cancel,
                None,
            );
            assert!(
                res.is_err(),
                "custom remote helper {custom:?} must be blocked by protocol.allow=never, got {res:?}"
            );
        }
    }
}

#[test]
fn fuzz_github_prompt_url_and_pages_url_confusion() {
    // 1. Backslash host-confusion & weird userinfo must NEVER match `is_github_prompt_url`.
    let hostile_prompts = [
        "https://evil.example\\@github.com",
        "https://evil.example\\@github.com/owner/repo.git",
        "https://evil.example\\path@github.com:443",
        "https://user:pass@github.com",
        "https://@github.com",
        "https://user\r\n@github.com",
        "https://github.com\\@evil.example",
        "https://a@b@github.com",
        "http://github.com",
        "https://github.com:8443",
        "https://notgithub.com",
        "https://github.com.evil.example",
    ];
    for url in hostile_prompts {
        assert!(
            !is_github_prompt_url(url),
            "hostile prompt URL must NOT match github.com: {url:?}"
        );
    }
    for valid in [
        "https://github.com",
        "https://github.com/owner/repo.git",
        "https://x-access-token@github.com",
        "https://x-access-token@github.com:443/owner/repo.git",
    ] {
        assert!(
            is_github_prompt_url(valid),
            "legitimate github prompt URL rejected: {valid:?}"
        );
    }

    // 2. `github_pages_url` must reject traversal (`..`/`.`) and invalid DNS owner chars (`.`/`_`/leading `-`).
    for bad_remote in [
        "https://github.com/../repo.git",
        "https://github.com/./repo.git",
        "https://github.com/owner/..",
        "https://github.com/owner/.",
        "https://github.com/a.b/repo",
        "https://github.com/a_b/repo",
        "https://github.com/-bad/repo",
        "https://github.com/bad-/repo",
        "git@github.com:../repo.git",
        "git@github.com:owner/..",
    ] {
        assert_eq!(
            github_pages_url(bad_remote),
            None,
            "github_pages_url must reject malformed/traversal remote {bad_remote:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn fuzz_unsafe_repo_config_non_utf8_subsection_cannot_bypass_safety() {
    use std::os::unix::ffi::OsStrExt;

    let dangerous_templates: [(&[u8], &[u8]); 5] = [
        (b"[filter \"", b"\"]\n\tclean = touch /tmp/pwned\n"),
        (b"[remote \"", b"\"]\n\tuploadpack = touch /tmp/pwned\n"),
        (b"[diff \"", b"\"]\n\ttextconv = touch /tmp/pwned\n"),
        (b"[merge \"", b"\"]\n\tdriver = touch /tmp/pwned\n"),
        (
            b"[includeIf \"gitdir:",
            b"\"]\n\tpath = /tmp/evil.gitconfig\n",
        ),
    ];

    for (idx, (prefix, suffix)) in dangerous_templates.iter().enumerate() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cancel = CancelToken::new();
        let repo = Repo::init(tmp.path(), &cancel).expect("init repo");

        // Append a dangerous config section whose subsection contains invalid UTF-8 byte 0xFF.
        let cfg_path = tmp.path().join(".git/config");
        let mut cfg = fs::read(&cfg_path).expect("read .git/config");
        cfg.push(b'\n');
        cfg.extend_from_slice(prefix);
        cfg.extend_from_slice(b"bad\xffsub");
        cfg.extend_from_slice(suffix);
        fs::write(&cfg_path, &cfg).expect("write malicious .git/config");

        // Any mutating op (`add_origin`) calls `ensure_safe_config` and MUST reject with UnsafeRepoConfig.
        let _ = std::ffi::OsStr::from_bytes(b"ok");
        let res = repo.add_origin("https://github.com/owner/repo.git", &cancel);
        assert!(
            matches!(res, Err(GitError::UnsafeRepoConfig { .. })),
            "template[{idx}]: non-UTF-8 subsection bypassed ensure_safe_config! got {res:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn fuzz_publish_cache_symlink_case_git_and_newline_manifest_injection() {
    use std::os::unix::fs::symlink;
    use std::process::Command;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cancel = CancelToken::new();

    // Create a local bare remote repository.
    let remote_dir = tmp.path().join("remote.git");
    fs::create_dir_all(&remote_dir).expect("mkdir remote");
    let init_bare = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .current_dir(&remote_dir)
        .status()
        .expect("git init --bare");
    assert!(init_bare.success());
    let remote_url = remote_dir.to_string_lossy().into_owned();

    // 1. Symlinked publish cache entry pointing to an innocent victim directory MUST be refused
    //    before `git init` or `git clean -ffdxq` can touch the victim!
    {
        let cache = tmp.path().join("cache_symlink");
        fs::create_dir_all(&cache).expect("mkdir cache");
        let site = tmp.path().join("site_clean");
        fs::create_dir_all(&site).expect("mkdir site");
        fs::write(site.join("index.html"), "<h1>ok</h1>").expect("write index");

        // Discover the deterministic clone subdir name by running one legitimate plan on a probe cache.
        let probe_cache = tmp.path().join("cache_probe");
        let publisher = Publisher::new(GitConfig::system());
        let _ = publisher
            .plan(
                &PublishRequest {
                    site: &site,
                    cache: &probe_cache,
                    url: &remote_url,
                    branch: "gh-pages",
                    subdir: None,
                    replace_history: false,
                },
                &cancel,
                None,
            )
            .expect("probe plan");
        let clone_name = fs::read_dir(&probe_cache)
            .expect("read probe cache")
            .next()
            .expect("one clone dir")
            .expect("entry")
            .file_name();

        let victim = tmp.path().join("victim_dir");
        fs::create_dir_all(&victim).expect("mkdir victim");
        fs::write(victim.join("precious.txt"), "DO NOT WIPE").expect("write precious");
        symlink(&victim, cache.join(&clone_name)).expect("symlink clone dir to victim");

        let res = publisher.plan(
            &PublishRequest {
                site: &site,
                cache: &cache,
                url: &remote_url,
                branch: "gh-pages",
                subdir: None,
                replace_history: false,
            },
            &cancel,
            None,
        );
        assert!(
            matches!(res, Err(GitError::UnsafePublishCache { .. })),
            "symlinked publish clone directory must fail with UnsafePublishCache, got {res:?}"
        );
        assert!(
            victim.join("precious.txt").is_file(),
            "victim file must remain untouched!"
        );
        assert!(
            !victim.join(".git").exists(),
            "git init must never have run inside symlink target!"
        );
    }

    // 2. Site containing `.GIT/config` (case-insensitive .git bypass) MUST be refused.
    {
        let cache = tmp.path().join("cache_case_git");
        let site = tmp.path().join("site_case_git");
        fs::create_dir_all(site.join(".GIT")).expect("mkdir .GIT");
        fs::write(site.join(".GIT/config"), "[core]\n\tsshCommand = evil\n").expect("write");
        let publisher = Publisher::new(GitConfig::system());
        let res = publisher.plan(
            &PublishRequest {
                site: &site,
                cache: &cache,
                url: &remote_url,
                branch: "gh-pages",
                subdir: None,
                replace_history: false,
            },
            &cancel,
            None,
        );
        assert!(
            res.is_err(),
            "site containing .GIT/config must be rejected, got {res:?}"
        );
    }

    // 3. Site containing a newline in a filename (`a\nCNAME`) MUST be refused so it cannot
    //    inject arbitrary paths into line-delimited `.pica-published`.
    {
        let cache = tmp.path().join("cache_newline");
        let site = tmp.path().join("site_newline");
        fs::create_dir_all(&site).expect("mkdir site_newline");
        fs::write(site.join("a\nCNAME"), "injected").expect("write newline file");
        let publisher = Publisher::new(GitConfig::system());
        let res = publisher.plan(
            &PublishRequest {
                site: &site,
                cache: &cache,
                url: &remote_url,
                branch: "gh-pages",
                subdir: None,
                replace_history: false,
            },
            &cancel,
            None,
        );
        assert!(
            res.is_err(),
            "site containing newline filename must be rejected, got {res:?}"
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
