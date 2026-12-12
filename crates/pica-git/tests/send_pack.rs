//! Pushing with `git send-pack`, the push command for a machine whose security
//! software stops `git push`: which command git is asked to run and with what
//! address, the bookkeeping `git push` would have done, the refusals, and
//! publishing on top of it. No network: every remote is a local bare
//! repository, and the push shim lets a `send-pack` reach nothing else.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::fs;
use std::path::Path;

use pica_git::{
    CancelToken, GitError, PublishOutcome, PublishPlan, PublishRequest, Publisher, PushCommand,
};
use support::{Sandbox, arguments, never_cancelled, subcommand, write};
use tempfile::TempDir;

/// What one branch of a remote points at; empty when the branch is absent.
fn tip(sandbox: &Sandbox, remote: &Path, branch: &str) -> String {
    sandbox.raw(
        remote,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/heads/{branch}"),
        ],
    )
}

/// What Pica asked git to do, as `subcommand argument…` lines without Pica's
/// global options, oldest first.
fn commands(sandbox: &Sandbox) -> Vec<String> {
    sandbox
        .calls()
        .iter()
        .map(|call| {
            std::iter::once(subcommand(call))
                .chain(arguments(call).iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// The logged calls of `subcommand`, in the form [`commands`] gives.
fn sent(commands: &[String], subcommand: &str) -> Vec<String> {
    commands
        .iter()
        .filter(|command| command.starts_with(&format!("{subcommand} ")))
        .cloned()
        .collect()
}

fn refused(scheme: &str) -> GitError {
    GitError::PushTransportUnsupported {
        scheme: scheme.to_owned(),
    }
}

/// A built site and a publish cache, with the sandbox's remote as the target.
struct Site {
    sandbox: Sandbox,
    site: TempDir,
    cache: TempDir,
}

impl Site {
    fn new() -> Self {
        let site = Self {
            sandbox: Sandbox::new(),
            site: tempfile::tempdir().unwrap(),
            cache: tempfile::tempdir().unwrap(),
        };
        write(site.site.path(), "index.html", "<h1>首页</h1>");
        write(site.site.path(), "笔记 🙂/a.html", "a");
        site
    }

    fn url(&self) -> String {
        self.sandbox.remote.to_str().unwrap().to_owned()
    }

    /// A publisher whose git logs every call and pushes with `push`.
    fn publisher(&self, push: PushCommand) -> Publisher {
        Publisher::new(
            self.sandbox
                .config_with(&self.sandbox.logging_program())
                .with_push(push),
        )
    }

    fn request<'a>(&'a self, url: &'a str, branch: &'a str) -> PublishRequest<'a> {
        PublishRequest {
            site: self.site.path(),
            cache: self.cache.path(),
            url,
            branch,
            subdir: None,
            replace_history: false,
        }
    }

    fn plan(&self, publisher: &Publisher, url: &str, branch: &str) -> PublishPlan {
        publisher
            .plan(&self.request(url, branch), &never_cancelled(), None)
            .unwrap()
    }

    fn files(&self, remote: &Path, rev: &str) -> Vec<String> {
        self.sandbox
            .raw(remote, &["ls-tree", "-r", "--name-only", "-z", rev])
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn published(outcome: PublishOutcome) -> pica_git::Published {
    match outcome {
        PublishOutcome::Published(done) => done,
        PublishOutcome::NothingToPublish => panic!("expected a publish"),
    }
}

#[test]
fn a_publish_with_send_pack_sends_its_commit_and_nothing_else() {
    let site = Site::new();
    let url = site.url();
    let publisher = site.publisher(PushCommand::SendPack);
    let remote = &site.sandbox.remote;

    let plan = site.plan(&publisher, &url, "gh-pages");
    assert_eq!(plan.base, None);
    let done = published(publisher.push(&plan, &never_cancelled(), None).unwrap());
    assert_eq!(done.counts, (2, 0, 0));
    assert_eq!(tip(&site.sandbox, remote, "gh-pages"), done.commit);
    assert_eq!(
        site.files(remote, "gh-pages"),
        [".pica-published", "index.html", "笔记 🙂/a.html"]
    );

    let ran = commands(&site.sandbox);
    assert_eq!(
        sent(&ran, "send-pack"),
        [format!(
            "send-pack --quiet -- {url} {}:refs/heads/gh-pages",
            done.commit
        )]
    );
    assert!(sent(&ran, "push").is_empty(), "{ran:?}");

    // The same site again has nothing to send.
    let again = site.plan(&publisher, &url, "gh-pages");
    assert!(again.is_empty());
    assert_eq!(
        publisher.push(&again, &never_cancelled(), None).unwrap(),
        PublishOutcome::NothingToPublish
    );
    assert_eq!(sent(&commands(&site.sandbox), "send-pack").len(), 1);
}

#[test]
fn a_send_pack_the_publish_remote_refuses_is_a_rejected_publish() {
    let site = Site::new();
    let url = site.url();
    let publisher = site.publisher(PushCommand::SendPack);
    let remote = &site.sandbox.remote;
    let first = published(
        publisher
            .push(
                &site.plan(&publisher, &url, "gh-pages"),
                &never_cancelled(),
                None,
            )
            .unwrap(),
    );

    // The branch moves on after a plan was made: nothing is forced.
    fs::write(site.site.path().join("index.html"), "<h1>首页 2</h1>").unwrap();
    let stale = site.plan(&publisher, &url, "gh-pages");
    let other = site.sandbox.clone_remote("other");
    site.sandbox.raw(
        &other,
        &["checkout", "-q", "-b", "gh-pages", "origin/gh-pages"],
    );
    write(&other, "outside.txt", "x");
    site.sandbox.raw(&other, &["add", "--all"]);
    site.sandbox.raw(&other, &["commit", "-q", "-m", "outside"]);
    site.sandbox.push(&other, &["-q", "origin", "gh-pages"]);
    let moved = tip(&site.sandbox, remote, "gh-pages");
    let error = publisher
        .push(&stale, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::PushRejected { .. }), "{error}");
    assert_eq!(tip(&site.sandbox, remote, "gh-pages"), moved);

    // Replacing history is allowed only while the branch is where the plan
    // found it.
    let replacing = PublishRequest {
        replace_history: true,
        ..site.request(&url, "gh-pages")
    };
    let plan = publisher
        .plan(&replacing, &never_cancelled(), None)
        .unwrap();
    assert_eq!(plan.base.as_deref(), Some(moved.as_str()));
    write(&other, "outside.txt", "moved again");
    site.sandbox
        .raw(&other, &["commit", "-q", "-am", "moved again"]);
    site.sandbox.push(&other, &["-q", "origin", "gh-pages"]);
    let error = publisher.push(&plan, &never_cancelled(), None).unwrap_err();
    assert!(matches!(error, GitError::PushRejected { .. }), "{error}");
    assert_ne!(tip(&site.sandbox, remote, "gh-pages"), plan.base.unwrap());

    let fresh = publisher
        .plan(&replacing, &never_cancelled(), None)
        .unwrap();
    let before = fresh.base.clone().unwrap();
    let done = published(publisher.push(&fresh, &never_cancelled(), None).unwrap());
    assert_eq!(tip(&site.sandbox, remote, "gh-pages"), done.commit);
    assert_eq!(
        site.sandbox
            .raw(remote, &["rev-list", "--count", "gh-pages"]),
        "1"
    );
    assert_eq!(
        // One commit holding the whole branch as it was staged, the foreign
        // file included.
        site.files(remote, "gh-pages"),
        [
            ".pica-published",
            "index.html",
            "outside.txt",
            "笔记 🙂/a.html",
        ]
    );
    assert!(sent(&commands(&site.sandbox), "send-pack").contains(&format!(
        "send-pack --quiet --force-with-lease=refs/heads/gh-pages:{before} -- {url} {done}:refs/heads/gh-pages",
        done = done.commit
    )));
    assert_ne!(done.commit, first.commit);
}

#[test]
fn a_publish_address_is_resolved_as_git_resolves_it_before_send_pack() {
    // Two local remotes, and rewrites in the user's global git config, which
    // `git push` applies and `git send-pack` does not. A rewrite is the base
    // followed by whatever comes after the prefix, so a whole address is
    // rewritten to a whole path.
    let site = Site::new();
    let sandbox = &site.sandbox;
    let first = sandbox.remote.to_str().unwrap().to_owned();
    let second = sandbox.dir.path().join("另一个 远端.git");
    sandbox.raw(
        sandbox.dir.path(),
        &["init", "--bare", "-q", "-b", "main", "另一个 远端.git"],
    );
    let second_text = second.to_str().unwrap().to_owned();
    for (key, value) in [
        // Both of these match `https://h/one.git`: the longer one wins, and
        // it sends the push elsewhere than `insteadOf` sends the fetch.
        ("url.{first}.pushInsteadOf", "https://h/one.gi"),
        ("url.{second}.pushInsteadOf", "https://h/one.git"),
        ("url.{first}.insteadOf", "https://h/one.git"),
        ("url.{first}.insteadOf", "https://h/two.git"),
    ] {
        // Added one by one: a second value must not replace the first.
        sandbox.raw(
            &sandbox.home,
            &[
                "config",
                "--global",
                "--add",
                &key.replace("{first}", &first)
                    .replace("{second}", &second_text),
                &value
                    .replace("{first}", &first)
                    .replace("{second}", &second_text),
            ],
        );
    }
    let instead_of = format!("url.{first}.insteadOf");
    assert_eq!(
        sandbox.raw(
            &sandbox.home,
            &["config", "--global", "--get-all", instead_of.as_str()]
        ),
        "https://h/one.git\nhttps://h/two.git"
    );
    // Where git itself says each address is pushed to.
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "probe"]);
    let probe = sandbox.dir.path().join("probe");

    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = never_cancelled();
    for (url, branch, lands_in) in [
        (first.as_str(), "plain", first.as_str()),
        ("https://h/one.git", "longest", second_text.as_str()),
        // No `pushInsteadOf` matches, so the `insteadOf` alias is used.
        ("https://h/two.git", "aliased", first.as_str()),
    ] {
        sandbox.raw(&probe, &["remote", "add", "probe", url]);
        assert_eq!(
            sandbox.raw(&probe, &["remote", "get-url", "--push", "--", "probe"]),
            lands_in,
            "{url}"
        );
        sandbox.raw(&probe, &["remote", "remove", "probe"]);

        let plan = publisher
            .plan(&site.request(url, branch), &cancel, None)
            .unwrap();
        let done = published(publisher.push(&plan, &cancel, None).unwrap());
        assert_eq!(
            tip(sandbox, Path::new(lands_in), branch),
            done.commit,
            "{url}"
        );
        let sends = sent(&commands(sandbox), "send-pack");
        assert!(
            sends.contains(&format!(
                "send-pack --quiet -- {lands_in} {done}:refs/heads/{branch}",
                done = done.commit
            )),
            "{url}: {sends:?}"
        );
    }
    // Each branch landed on the one remote its address names.
    assert_eq!(tip(sandbox, &second, "plain"), "");
    assert_eq!(tip(sandbox, &sandbox.remote, "longest"), "");
    assert_eq!(tip(sandbox, &second, "aliased"), "");
    assert!(sent(&commands(sandbox), "push").is_empty());
}

#[test]
fn send_pack_publishing_refuses_a_remote_it_cannot_reach_before_fetching() {
    let site = Site::new();
    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = never_cancelled();
    let mut last = String::new();

    for (url, scheme) in [
        ("ftp://example.com/o/r.git", "ftp"),
        ("ftps://example.com/o/r.git", "ftps"),
        ("gh::https://github.com/o/r.git", "gh"),
    ] {
        let error = publisher
            .check_target(&site.request(url, "gh-pages"), &cancel)
            .unwrap_err();
        assert_eq!(error.to_string(), refused(scheme).to_string(), "{url}");
        let error = publisher
            .plan(&site.request(url, "gh-pages"), &cancel, None)
            .unwrap_err();
        assert_eq!(error.to_string(), refused(scheme).to_string(), "{url}");
        last = error.to_string();
    }
    // Nothing was fetched from or sent to any of them: every clone the checks
    // created is still empty, and no push command ran.
    let clones = fs::read_dir(site.cache.path()).unwrap().count();
    assert_eq!(clones, 3);
    for entry in fs::read_dir(site.cache.path()).unwrap() {
        let clone = entry.unwrap().path();
        assert_eq!(
            site.sandbox
                .raw(&clone, &["for-each-ref", "--format=%(refname)"]),
            "",
            "{}",
            clone.display()
        );
    }
    let ran = commands(&site.sandbox);
    assert!(
        sent(&ran, "send-pack").is_empty() && sent(&ran, "push").is_empty(),
        "{ran:?}"
    );
    assert!(sent(&ran, "fetch").is_empty(), "{ran:?}");
    assert!(!last.contains("github.com"), "{last}");
}

#[test]
fn check_target_touches_nothing_while_pica_pushes_with_git_push() {
    let site = Site::new();
    let publisher = site.publisher(PushCommand::Push);
    publisher
        .check_target(
            &site.request("https://github.com/o/r.git", "gh-pages"),
            &never_cancelled(),
        )
        .unwrap();
    assert!(fs::read_dir(site.cache.path()).unwrap().next().is_none());
    assert!(site.sandbox.calls().is_empty());

    // A target no publish may use is still refused.
    let error = publisher
        .check_target(
            &site.request("https://alice:dummy-password@example.com/r.git", "gh-pages"),
            &never_cancelled(),
        )
        .unwrap_err();
    assert!(matches!(error, GitError::CredentialsInUrl), "{error}");
    assert!(fs::read_dir(site.cache.path()).unwrap().next().is_none());
}

#[test]
fn a_publish_pushed_with_send_pack_after_a_plan_made_for_git_push_still_lands() {
    let site = Site::new();
    let url = site.url();
    let plan = site
        .publisher(PushCommand::Push)
        .plan(&site.request(&url, "gh-pages"), &never_cancelled(), None)
        .unwrap();

    let done = published(
        site.publisher(PushCommand::SendPack)
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    assert_eq!(
        tip(&site.sandbox, &site.sandbox.remote, "gh-pages"),
        done.commit
    );
    assert_eq!(sent(&commands(&site.sandbox), "send-pack").len(), 1);
    assert!(sent(&commands(&site.sandbox), "push").is_empty());
}

#[test]
fn a_cancelled_publish_push_runs_no_send_pack() {
    let site = Site::new();
    let url = site.url();
    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = CancelToken::new();
    let plan = publisher
        .plan(&site.request(&url, "gh-pages"), &cancel, None)
        .unwrap();
    cancel.cancel();

    let error = publisher.push(&plan, &cancel, None).unwrap_err();
    assert!(matches!(error, GitError::Cancelled), "{error}");
    assert_eq!(tip(&site.sandbox, &site.sandbox.remote, "gh-pages"), "");
    assert!(
        sent(&commands(&site.sandbox), "send-pack").is_empty(),
        "{:?}",
        commands(&site.sandbox)
    );
}

#[test]
fn send_pack_mode_pushes_over_http_via_remote_http_without_running_git_push() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    // Start a tiny local Smart-HTTP server backed by `git-http-backend` on
    // loopback so `PushCommand::SendPack` exercises real `git remote-http`
    // without touching the network or running `git push`.
    let site = Site::new();
    let sandbox = &site.sandbox;
    sandbox.raw(&sandbox.remote, &["config", "http.receivepack", "true"]);

    let project_root = sandbox.remote.parent().unwrap();
    let http_remote = project_root.join("http-remote.git");
    std::os::unix::fs::symlink(&sandbox.remote, &http_remote).unwrap();
    let remote_name = "http-remote.git";
    let server_script = r#"
import http.server, os, subprocess, sys
root = sys.argv[1]
backend = os.path.join(subprocess.check_output(["git", "--exec-path"], text=True).strip(), "git-http-backend")
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def handle_git(self):
        path, _, query = self.path.partition("?")
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length else b""
        env = os.environ.copy()
        env.update({
            "GIT_PROJECT_ROOT": root,
            "GIT_HTTP_EXPORT_ALL": "1",
            "PATH_INFO": path,
            "QUERY_STRING": query,
            "REQUEST_METHOD": self.command,
            "CONTENT_TYPE": self.headers.get("Content-Type", ""),
            "CONTENT_LENGTH": str(len(body)),
        })
        p = subprocess.run([backend], input=body, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        hdrs, _, resp_body = p.stdout.partition(b"\r\n\r\n")
        status = 200
        out_hdrs = []
        for line in hdrs.decode().splitlines():
            k, _, v = line.partition(":")
            if k.lower() == "status":
                status = int(v.strip().split()[0])
            else:
                out_hdrs.append((k.strip(), v.strip()))
        self.send_response(status)
        for k, v in out_hdrs:
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(resp_body)))
        self.end_headers()
        self.wfile.write(resp_body)
    do_GET = handle_git
    do_POST = handle_git
srv = http.server.HTTPServer(("127.0.0.1", 0), H)
print(srv.server_address[1], flush=True)
srv.serve_forever()
"#;
    let mut server = Command::new("python3")
        .args(["-c", server_script, project_root.to_str().unwrap()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn local git http-backend server");
    let mut port_line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut port_line)
        .expect("read server port");
    let port: u16 = port_line.trim().parse().expect("valid port");
    let http_url = format!("http://127.0.0.1:{port}/{remote_name}");

    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = never_cancelled();
    let plan = publisher
        .plan(&site.request(&http_url, "gh-pages"), &cancel, None)
        .expect("plan over http");
    let done = published(
        publisher
            .push(&plan, &cancel, None)
            .expect("push over http via remote-http"),
    );
    assert_eq!(tip(sandbox, &sandbox.remote, "gh-pages"), done.commit);

    let ran = commands(sandbox);
    assert_eq!(sent(&ran, "remote-http").len(), 1, "{ran:?}");
    assert!(sent(&ran, "push").is_empty(), "{ran:?}");

    let _ = server.kill();
    let _ = server.wait();
}
