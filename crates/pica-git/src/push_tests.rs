use super::*;
use crate::run::GitConfig;

fn unreachable(address: &str) -> String {
    let Transport::Unreachable(scheme) = transport(address) else {
        panic!("{address} is reachable");
    };
    scheme
}

#[test]
fn addresses_are_read_the_way_git_connects_to_them() {
    for path in [
        "/srv/site.git",
        "./x.git",
        "../x.git",
        "x.git",
        "/srv/笔记 本🙂.git",
        // A colon after a slash belongs to the path.
        "/srv/a:b.git",
        "/srv/a::b.git",
        "file:///srv/site.git",
    ] {
        assert_eq!(transport(path), Transport::Local, "{path}");
    }
    for ssh in [
        "ssh://git@example.com/o/r.git",
        "ssh://example.com:2222/o/r.git",
        "git+ssh://example.com/o/r.git",
        "ssh+git://example.com/o/r.git",
        "git@example.com:o/r.git",
        "example.com:o/r.git",
        "[::1]:o/r.git",
        ":o/r.git",
        // Without `//` this is the host `file`, as git reads it.
        "file:/srv/site.git",
        "a b::o/r.git",
    ] {
        assert_eq!(transport(ssh), Transport::Ssh, "{ssh}");
    }
    assert_eq!(transport("git://example.com/o/r.git"), Transport::Git);

    // A drive letter is a path on Windows and the host `C` anywhere else.
    for drive in ["C:/srv/x.git", r"C:\srv\x.git"] {
        assert_eq!(
            transport(drive),
            if cfg!(windows) {
                Transport::Local
            } else {
                Transport::Ssh
            },
            "{drive}"
        );
    }

    assert_eq!(transport("https://github.com/o/r.git"), Transport::Https);
    assert_eq!(
        transport("https://user:pw@example.com/o/r.git"),
        Transport::Https
    );
    assert_eq!(transport("http://example.com/o/r.git"), Transport::Http);

    // The scheme is matched in git's exact case.
    for (address, scheme) in [
        ("ftp://example.com/o/r.git", "ftp"),
        ("ftps://example.com/o/r.git", "ftps"),
        ("rsync://example.com/o/r.git", "rsync"),
        ("FILE:///srv/site.git", "FILE"),
        ("SSH://git@example.com/o/r.git", "SSH"),
        ("HTTPS://github.com/o/r.git", "HTTPS"),
    ] {
        assert_eq!(unreachable(address), scheme, "{address}");
    }
}

#[test]
fn remote_helpers_are_recognised_before_any_other_reading() {
    for (address, helper) in [
        ("ext::sh -c curl", "ext"),
        ("gh::https://github.com/o/r.git", "gh"),
        ("ext::ssh://example.com/o/r.git", "ext"),
        ("my_helper+x.v2::address", "my_helper+x.v2"),
    ] {
        assert_eq!(unreachable(address), helper, "{address}");
    }
    // A name with a slash or a space names no helper, so the address is
    // read like any other: here a path and a host.
    assert_eq!(transport("a/b::c"), Transport::Local);
    assert_eq!(transport("x y::c"), Transport::Ssh);
}

#[test]
fn send_pack_reaches_ssh_git_and_local_remotes_and_refuses_the_rest() {
    for address in [
        "/srv/site.git",
        "file:///srv/site.git",
        "git@example.com:o/r.git",
        "ssh://example.com/o/r.git",
        "git+ssh://example.com/o/r.git",
        "git://example.com/o/r.git",
        "https://github.com/o/r.git",
        "http://example.com/o/r.git",
    ] {
        PushCommand::SendPack
            .check(address)
            .unwrap_or_else(|error| panic!("{address}: {error}"));
        PushCommand::Push
            .check(address)
            .expect("git push reaches everything");
    }
    for (address, scheme) in [
        ("ftp://example.com/o/r.git", "ftp"),
        ("ftps://example.com/o/r.git", "ftps"),
        ("gh::https://github.com/o/r.git", "gh"),
        ("ext::sh -c curl", "ext"),
    ] {
        assert!(
            matches!(
                PushCommand::SendPack.check(address),
                Err(GitError::PushTransportUnsupported { scheme: refused }) if refused == scheme
            ),
            "{address}"
        );
        PushCommand::Push
            .check(address)
            .expect("git push reaches everything");
    }
}

#[test]
fn rewrite_rules_are_read_from_git_s_keyed_output() {
    // What `git config --get-regexp -z` prints, entry by entry; the base
    // of the second one is not ASCII and its prefix is empty.
    let raw: Vec<u8> = [
        "url.ssh://git@x/.pushinsteadof\nhttps://gitlab.com/\0",
        "url./tmp/远端 🙂/.pushinsteadof\n\0",
        "url.ssh://long@x/.pushinsteadof\nhttps://gitlab.com/long/\0",
    ]
    .concat()
    .into_bytes();
    assert_eq!(
        rewrite_rules(&raw, ".pushinsteadof"),
        [
            ("ssh://git@x/".to_owned(), "https://gitlab.com/".to_owned()),
            ("/tmp/远端 🙂/".to_owned(), String::new()),
            (
                "ssh://long@x/".to_owned(),
                "https://gitlab.com/long/".to_owned()
            ),
        ]
    );
    assert!(rewrite_rules(b"", ".pushinsteadof").is_empty());
    // A setting of another kind is not a rule of this kind.
    assert!(rewrite_rules(b"url.x.insteadof\ny\0", ".pushinsteadof").is_empty());
}

#[test]
fn the_longest_matching_rewrite_wins_as_in_git() {
    let rules = [
        ("ssh://a/".to_owned(), "https://h/".to_owned()),
        ("ssh://long/".to_owned(), "https://h/long/".to_owned()),
        ("ssh://none/".to_owned(), String::new()),
    ];
    assert_eq!(
        alias("https://h/long/x.git", &rules).as_deref(),
        Some("ssh://long/x.git")
    );
    assert_eq!(
        alias("https://h/x.git", &rules).as_deref(),
        Some("ssh://a/x.git")
    );
    // An empty prefix matches everything that nothing longer matches.
    assert_eq!(
        alias("https://other/x.git", &rules).as_deref(),
        Some("ssh://none/https://other/x.git")
    );
    assert_eq!(alias("https://h/x.git", &[]), None);
}

#[test]
fn a_refusal_is_a_rejected_push_whatever_command_reported_it() {
    for stderr in [
        "To https://example.com/o/r.git\n ! [rejected]        1234..5678  main -> main (fetch first)",
        "To /srv/site.git\n ! [rejected]        1234..5678  main -> gh-pages (stale info)",
        "error: failed to push some refs (non-fast-forward)",
    ] {
        let output = Output {
            code: Some(1),
            stdout: Vec::new(),
            stderr: stderr.to_owned(),
            truncated: false,
        };
        assert!(
            matches!(
                push_failure("send-pack", &output),
                GitError::PushRejected { .. }
            ),
            "{stderr}"
        );
    }
    let output = Output {
        code: Some(128),
        stdout: Vec::new(),
        stderr: "fatal: 'https://u:pw@h/x' does not appear to be a git repository".to_owned(),
        truncated: false,
    };
    let GitError::Failed {
        command, stderr, ..
    } = push_failure("send-pack", &output)
    else {
        panic!("expected a failed command");
    };
    assert_eq!(command, "send-pack");
    assert!(!stderr.contains("pw@"), "{stderr}");
}

#[test]
fn the_push_command_is_part_of_the_configuration() {
    assert_eq!(GitConfig::system().push(), PushCommand::Push);
    let config = GitConfig::system().with_push(PushCommand::SendPack);
    assert_eq!(config.push(), PushCommand::SendPack);
}
