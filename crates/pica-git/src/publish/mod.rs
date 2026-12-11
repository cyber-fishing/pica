//! Publishing a built static site to a Git branch.
//!
//! The site is committed through a private clone kept under a cache folder,
//! never through the workspace's repository: the workspace's HEAD, index and
//! work tree are not touched (the only call that reads it is
//! [`Repo::publish_remote_url`], a `git remote get-url`). One publish is
//! two steps: [`Publisher::plan`] fetches the target branch, stages the site
//! on top of it and reports what would change; [`Publisher::push`] makes one
//! commit from exactly that staged tree and pushes it, plainly unless the
//! caller asked to replace the remote history.
//!
//! Files that a previous publish did not put there (a `CNAME`, a README) are
//! never deleted: the files Pica published are listed in a `.pica-published`
//! manifest inside the branch (or inside the sub-folder, for `docs`). Remote
//! URLs with credentials are refused; authentication is the user's SSH agent
//! or credential helper, or for an HTTPS target the askpass bridge
//! ([`HttpsAuth`]), and nothing is stored.
//!
//! The push runs the configured command, `git push` or `git send-pack`
//! ([`PushCommand`]), and never falls back from one to the other. `send-pack`
//! reaches SSH, `git://` and local remotes only, so with it a remote it
//! cannot reach is refused when the publish is planned
//! ([`GitError::PushTransportUnsupported`]), or earlier by
//! [`Publisher::check_target`].

mod pages;
mod root;
mod tree;
mod validate;

use std::path::{Path, PathBuf};

use crate::auth::{Direction, HttpsAuth};
use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::push::{Lease, PushCommand, Target, push_failure};
use crate::redact::redact_credentials;
use crate::repo::{Repo, pinned_env};
use crate::run::{Call, GitConfig, Kind, Output};

pub use pages::github_pages_url;
pub use root::PlannedSite;
pub(crate) use validate::remote_url;

/// The ref the target branch is fetched into inside the private clone.
const FETCHED: &str = "refs/pica/remote";
/// A branch name that never exists: HEAD parks here when the target branch
/// does not exist yet.
const UNBORN: &str = "refs/heads/pica-unborn";
/// Author used when git has no identity configured.
const FALLBACK_NAME: &str = "Pica";
const FALLBACK_EMAIL: &str = "pica@localhost";

/// What to publish and where.
#[derive(Clone, Copy, Debug)]
pub struct PublishRequest<'a> {
    /// The built site: a folder of files (a site export's output).
    pub site: &'a Path,
    /// A private folder where the work clones live. It is created if needed.
    pub cache: &'a Path,
    /// The remote: a URL or a local path, without credentials.
    pub url: &'a str,
    /// The branch to update, such as `gh-pages`.
    pub branch: &'a str,
    /// A folder inside the branch to publish into, such as `docs`; `None`
    /// publishes at the top of the branch.
    pub subdir: Option<&'a str>,
    /// Replace the remote branch's history with one new commit (a leased
    /// force push). Off by default.
    pub replace_history: bool,
}

/// What a publish would do, to show before the user confirms. It stands for
/// the tree staged in the private clone; [`Publisher::push`] publishes exactly
/// that tree, or fails with [`GitError::StalePlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishPlan {
    /// The remote, with any secret hidden.
    pub remote: String,
    /// The branch that is updated.
    pub branch: String,
    /// The folder inside the branch, when not the top.
    pub subdir: Option<String>,
    /// The remote branch's commit the site is staged on; `None` when the
    /// branch does not exist yet.
    pub base: Option<String>,
    /// Paths (relative to the publish folder) the remote does not have.
    pub added: Vec<String>,
    /// Paths whose content changes.
    pub modified: Vec<String>,
    /// Paths Pica published earlier that the site no longer has.
    pub removed: Vec<String>,
    /// Whether the push replaces the remote history.
    pub replaces_history: bool,
    /// The commit message.
    pub message: String,
    tree: String,
    url: String,
    /// The address `git send-pack` pushes to, resolved when the plan was
    /// made; `None` when the push runs `git push`, which resolves `url` itself.
    address: Option<String>,
    clone: PathBuf,
}

impl PublishPlan {
    /// Whether the remote already holds exactly this site.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }
}

/// A finished publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    /// The new commit on the remote branch.
    pub commit: String,
    /// The branch that was updated.
    pub branch: String,
    /// The remote, with any secret hidden.
    pub remote: String,
    /// Files added, changed and removed.
    pub counts: (usize, usize, usize),
}

/// How a push ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    /// The remote already had this site; nothing was committed or pushed.
    NothingToPublish,
    /// One commit was pushed.
    Published(Published),
}

/// Plans and pushes publishes, running the system `git` as configured.
#[derive(Clone, Debug)]
pub struct Publisher {
    config: GitConfig,
}

impl Publisher {
    /// A publisher that runs git as `config` says.
    #[must_use]
    pub fn new(config: GitConfig) -> Self {
        Self { config }
    }

    /// Validates the destination fields without opening a repository or
    /// contacting the remote.
    ///
    /// # Errors
    /// Rejects credentials in the address and invalid remotes, branches or folders.
    pub fn validate_destination(
        url: &str,
        branch: &str,
        subdir: Option<&str>,
    ) -> Result<(), GitError> {
        validate::remote_url(url)?;
        validate::branch(branch)?;
        subdir.map(validate::subdir).transpose()?;
        Ok(())
    }

    /// Whether a publish to `request`'s remote could be pushed at all, to ask
    /// before anything is built, fetched or created. With `git push` the
    /// answer is always yes. With `git send-pack` a remote it cannot reach
    /// (HTTPS, FTP, a remote helper) is
    /// [`GitError::PushTransportUnsupported`]; the user's `insteadOf` and
    /// `pushInsteadOf` rules count, so an address rewritten to SSH is
    /// reachable.
    ///
    /// Nothing leaves the machine. In `send-pack` mode the private clone is
    /// created when it does not exist yet, because git resolves the rewrites
    /// for a repository: [`Publisher::plan`] uses that same clone.
    ///
    /// # Errors
    ///
    /// [`GitError::CredentialsInUrl`] and [`GitError::InvalidPublishTarget`]
    /// for a target that cannot be used, and
    /// [`GitError::PushTransportUnsupported`] as described above.
    pub fn check_target(
        &self,
        request: &PublishRequest<'_>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        validate::remote_url(request.url)?;
        if self.config.push() == PushCommand::Push {
            return Ok(());
        }
        validate::branch(request.branch)?;
        let repo = self.clone_repo(request, cancel)?;
        let address = repo.push_address(Target::Url(request.url), cancel)?;
        PushCommand::SendPack.check(&address)
    }

    /// The address the plan's push goes to, by push command: nothing to
    /// resolve for `git push`; for `git send-pack` the address git would push
    /// to, which it must be able to reach.
    fn push_address(
        &self,
        repo: &Repo,
        url: &str,
        cancel: &CancelToken,
    ) -> Result<Option<String>, GitError> {
        if self.config.push() == PushCommand::Push {
            return Ok(None);
        }
        let address = repo.push_address(Target::Url(url), cancel)?;
        PushCommand::SendPack.check(&address)?;
        Ok(Some(address))
    }

    /// Fetches the target branch into the private clone, stages the site on
    /// top of it and reports the difference. Contacts the remote (a fetch);
    /// writes nothing to it. `auth` answers an HTTPS target's prompts; other
    /// targets ignore it.
    ///
    /// # Errors
    ///
    /// [`GitError::CredentialsInUrl`] and [`GitError::InvalidPublishTarget`]
    /// for a target that cannot be used, [`GitError::UnsafePublishPath`] for a
    /// site or branch that would write outside the clone,
    /// [`GitError::PushTransportUnsupported`] with `git send-pack` for a
    /// remote it cannot reach (nothing is fetched then),
    /// [`GitError::AuthenticationNeeded`] (run git in a terminal to sign in),
    /// [`GitError::Busy`], and any other [`GitError`] from running git.
    pub fn plan(
        &self,
        request: &PublishRequest<'_>,
        cancel: &CancelToken,
        auth: Option<&HttpsAuth>,
    ) -> Result<PublishPlan, GitError> {
        validate::remote_url(request.url)?;
        validate::branch(request.branch)?;
        let subdir = request.subdir.map(validate::subdir).transpose()?;
        let files = tree::site_files(request.site)?;
        let repo = self.clone_repo(request, cancel)?;
        let address = self.push_address(&repo, request.url, cancel)?;
        let _writer = repo.begin_write()?;
        let base = self.fetch(&repo, request, cancel, auth)?;
        self.reset(&repo, base.as_deref(), cancel)?;
        let root = match &subdir {
            Some(dir) => tree::contained(&repo.root, dir)?,
            None => repo.root.clone(),
        };
        tree::apply(&root, request.site, &files, cancel)?;
        self.git(
            &repo,
            Kind::Write,
            "add",
            ["add", "--all", "--force", "--", "."],
            cancel,
        )?;
        let diff = self.git(
            &repo,
            Kind::Read,
            "diff",
            [
                "diff",
                "--cached",
                "--name-status",
                "--no-renames",
                "--no-ext-diff",
                "-z",
            ],
            cancel,
        )?;
        let changes = parse_changes(&diff.stdout, subdir.as_deref())?;
        let tree_id = self
            .git(&repo, Kind::Read, "write-tree", ["write-tree"], cancel)?
            .text()
            .trim()
            .to_owned();
        let message = message_for(&tree_id, &changes);
        Ok(PublishPlan {
            remote: redact_credentials(request.url),
            branch: request.branch.to_owned(),
            subdir,
            base,
            added: changes.added,
            modified: changes.modified,
            removed: changes.removed,
            replaces_history: request.replace_history,
            message,
            tree: tree_id,
            url: request.url.to_owned(),
            address,
            clone: repo.root,
        })
    }

    /// Commits the planned tree once and pushes it, with the configured
    /// command: `git push`, or `git send-pack` to the address the plan
    /// resolved. The push is plain (fast-forward only) unless the plan
    /// replaces history, which is a force push that still fails when the
    /// remote moved after the plan. A failure leaves the local clone as it
    /// is. `auth` answers an HTTPS target's prompts, which only `git push`
    /// can have; other targets and `git send-pack` ignore it.
    ///
    /// # Errors
    ///
    /// [`GitError::StalePlan`] when the clone no longer holds the planned tree,
    /// [`GitError::PushRejected`] when the remote moved on (plan again),
    /// [`GitError::PushTransportUnsupported`] when the publisher pushes with
    /// `git send-pack` and cannot reach the plan's remote,
    /// [`GitError::AuthenticationNeeded`], [`GitError::Busy`], and any other
    /// [`GitError`] from running git.
    pub fn push(
        &self,
        plan: &PublishPlan,
        cancel: &CancelToken,
        auth: Option<&HttpsAuth>,
    ) -> Result<PublishOutcome, GitError> {
        validate::remote_url(&plan.url)?;
        validate::branch(&plan.branch)?;
        let repo = self.open_clone(&plan.clone, &ceiling_of_clone(&plan.clone), cancel)?;
        let _writer = repo.begin_write()?;
        let tree = self.git(&repo, Kind::Read, "write-tree", ["write-tree"], cancel)?;
        let head = self.head(&repo, cancel)?;
        if tree.text().trim() != plan.tree || head != plan.base {
            return Err(GitError::StalePlan);
        }
        if plan.is_empty() {
            return Ok(PublishOutcome::NothingToPublish);
        }
        let (name, email) = self.identity(&repo, cancel)?;
        let mut commit = vec![
            "-c".to_owned(),
            format!("user.name={name}"),
            "-c".to_owned(),
            format!("user.email={email}"),
            "commit-tree".to_owned(),
            plan.tree.clone(),
        ];
        if let (Some(base), false) = (&plan.base, plan.replaces_history) {
            commit.extend(["-p".to_owned(), base.clone()]);
        }
        commit.extend(["-m".to_owned(), plan.message.clone()]);
        let id = self
            .git(&repo, Kind::Write, "commit-tree", commit, cancel)?
            .text()
            .trim()
            .to_owned();
        let refspec = format!("{id}:refs/heads/{}", plan.branch);
        match self.config.push() {
            PushCommand::Push => {
                let mut push = repo.call(Kind::Network, ["push", "--quiet", "--no-verify"]);
                if let (Some(base), true) = (&plan.base, plan.replaces_history) {
                    push.args.push(
                        format!("--force-with-lease=refs/heads/{}:{base}", plan.branch).into(),
                    );
                }
                push.args.push("--".into());
                push.args.push(plan.url.as_str().into());
                push.args.push(refspec.into());
                let push =
                    repo.apply_direct_auth(push, &plan.url, Direction::Push, auth, cancel)?;
                let output = self.config.run(&push, cancel)?;
                if !output.success() {
                    return Err(push_failure("push", &output));
                }
            }
            PushCommand::SendPack => {
                // A plan made for `git push` names no address: it is
                // resolved here, as that push would resolve it.
                let address = match &plan.address {
                    Some(address) => address.clone(),
                    None => repo.push_address(Target::Url(&plan.url), cancel)?,
                };
                PushCommand::SendPack.check(&address)?;
                let lease = match (&plan.base, plan.replaces_history) {
                    (Some(base), true) => Some(Lease {
                        branch: &plan.branch,
                        base,
                    }),
                    _ => None,
                };
                repo.send_pack(&address, &refspec, lease, auth, cancel)?;
            }
        }
        Ok(PublishOutcome::Published(Published {
            commit: id,
            branch: plan.branch.clone(),
            remote: plan.remote.clone(),
            counts: (plan.added.len(), plan.modified.len(), plan.removed.len()),
        }))
    }

    fn git<I, S>(
        &self,
        repo: &Repo,
        kind: Kind,
        label: &str,
        args: I,
        cancel: &CancelToken,
    ) -> Result<Output, GitError>
    where
        I: IntoIterator<Item = S>,
        S: Into<std::ffi::OsString>,
    {
        self.config.run_ok(label, &repo.call(kind, args), cancel)
    }

    /// The private clone for this remote and branch, created on first use.
    fn clone_repo(
        &self,
        request: &PublishRequest<'_>,
        cancel: &CancelToken,
    ) -> Result<Repo, GitError> {
        let path = request.cache.join(clone_name(request.url, request.branch));
        create_private_dir(&path)?;
        let git_dir = path.join(".git");
        match std::fs::symlink_metadata(&git_dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let ceiling = ceiling_of(request.cache);
                let init = Call::new(&path, Kind::Write, ["init", "--quiet"])
                    .with_env(pinned_env(&git_dir, &path, &ceiling));
                self.config.run_ok("init", &init, cancel)?;
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        self.open_clone(&path, &ceiling_of(request.cache), cancel)
    }

    /// Opens the clone at `path` pinned to its own `.git`: git is told the
    /// repository and work tree explicitly, and before anything is written the
    /// `.git` must be a real directory that git itself reports as that
    /// directory.
    fn open_clone(
        &self,
        path: &Path,
        ceiling: &Path,
        cancel: &CancelToken,
    ) -> Result<Repo, GitError> {
        let git_dir = path.join(".git");
        let unsafe_cache = |reason| GitError::UnsafePublishCache {
            path: path.to_path_buf(),
            reason,
        };
        let plain = std::fs::symlink_metadata(&git_dir).is_ok_and(|entry| entry.is_dir());
        if !plain {
            return Err(unsafe_cache(".git is not a directory"));
        }
        let repo = Repo {
            config: self.config.clone(),
            root: path.to_path_buf(),
            git_dir: git_dir.clone(),
            workspace: path.to_path_buf(),
            prefix: String::new(),
            ceiling: Some(ceiling.to_path_buf()),
        };
        let call = repo.call(Kind::Read, ["rev-parse", "--absolute-git-dir"]);
        let output = self.config.run(&call, cancel)?;
        if !output.success() {
            return Err(unsafe_cache("git cannot open it"));
        }
        let reported = PathBuf::from(output.text().trim()).canonicalize();
        let expected = path.canonicalize().map(|real| real.join(".git"));
        match (reported, expected) {
            (Ok(reported), Ok(expected)) if reported == expected => {}
            _ => return Err(unsafe_cache("git resolves it elsewhere")),
        }
        repo.ensure_safe_config(cancel)?;
        Ok(repo)
    }

    /// Fetches the branch; `None` when the remote has no such branch.
    fn fetch(
        &self,
        repo: &Repo,
        request: &PublishRequest<'_>,
        cancel: &CancelToken,
        auth: Option<&HttpsAuth>,
    ) -> Result<Option<String>, GitError> {
        let mut call = repo.call(
            Kind::Network,
            ["fetch", "--quiet", "--no-tags", "--force", "--"],
        );
        call.args.push(request.url.into());
        call.args
            .push(format!("+refs/heads/{0}:{FETCHED}", request.branch).into());
        let call = repo.apply_direct_auth(call, request.url, Direction::Fetch, auth, cancel)?;
        let output = self.config.run(&call, cancel)?;
        if !output.success() {
            if output.stderr.contains("couldn't find remote ref") {
                self.git(
                    repo,
                    Kind::Write,
                    "update-ref",
                    ["update-ref", "-d", FETCHED],
                    cancel,
                )?;
                return Ok(None);
            }
            return Err(GitError::from_failure("fetch", output.code, &output.stderr));
        }
        let tip = self.git(
            repo,
            Kind::Read,
            "rev-parse",
            ["rev-parse", "--verify", FETCHED],
            cancel,
        )?;
        Ok(Some(tip.text().trim().to_owned()))
    }

    /// Makes the clone's work tree and index the fetched tip, or empty when
    /// the branch does not exist yet; leftovers of an earlier plan go.
    fn reset(&self, repo: &Repo, base: Option<&str>, cancel: &CancelToken) -> Result<(), GitError> {
        match base {
            Some(_) => {
                self.git(
                    repo,
                    Kind::Write,
                    "checkout",
                    ["checkout", "--force", "--detach", "--quiet", FETCHED, "--"],
                    cancel,
                )?;
            }
            None => {
                self.git(
                    repo,
                    Kind::Write,
                    "symbolic-ref",
                    ["symbolic-ref", "HEAD", UNBORN],
                    cancel,
                )?;
                match std::fs::remove_file(repo.git_dir.join("index")) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
        }
        self.git(repo, Kind::Write, "clean", ["clean", "-ffdxq"], cancel)?;
        Ok(())
    }

    /// The commit HEAD points at; `None` while the branch is unborn.
    fn head(&self, repo: &Repo, cancel: &CancelToken) -> Result<Option<String>, GitError> {
        let call = repo.call(Kind::Read, ["rev-parse", "--verify", "--quiet", "HEAD"]);
        let output = self.config.run(&call, cancel)?;
        Ok(output
            .success()
            .then(|| output.text().trim().to_owned())
            .filter(|id| !id.is_empty()))
    }

    /// The configured author, or a fixed fallback: publishing must not fail
    /// on a machine that has never committed.
    fn identity(&self, repo: &Repo, cancel: &CancelToken) -> Result<(String, String), GitError> {
        let read = |key: &str, fallback: &str| -> Result<String, GitError> {
            let call = repo.call(Kind::Read, ["config", "--get", key]);
            let output = self.config.run(&call, cancel)?;
            let value = output.text().trim().to_owned();
            Ok(if output.success() && !value.is_empty() {
                value
            } else {
                fallback.to_owned()
            })
        };
        Ok((
            read("user.name", FALLBACK_NAME)?,
            read("user.email", FALLBACK_EMAIL)?,
        ))
    }
}

impl Repo {
    /// The remote a site would be published to by default: `origin`, or the
    /// only remote. This reads the workspace's repository and changes
    /// nothing in it.
    ///
    /// # Errors
    ///
    /// [`GitError::NoRemote`], [`GitError::AmbiguousRemote`],
    /// [`GitError::CredentialsInUrl`] when the stored URL holds a secret, and
    /// any [`GitError`] from running git.
    pub fn publish_remote_url(&self, cancel: &CancelToken) -> Result<String, GitError> {
        self.ensure_safe_config(cancel)?;
        let remotes = self.remotes(cancel)?;
        let names: Vec<&str> = remotes.iter().map(|r| r.name.as_str()).collect();
        let name = match names.as_slice() {
            [] => return Err(GitError::NoRemote),
            [only] => (*only).to_owned(),
            many if many.contains(&"origin") => "origin".to_owned(),
            many => {
                return Err(GitError::AmbiguousRemote(
                    many.iter().map(|name| (*name).to_owned()).collect(),
                ));
            }
        };
        let mut call = self.call(Kind::Read, ["remote", "get-url", "--"]);
        call.args.push(name.into());
        let url = self.config.run_ok("remote", &call, cancel)?.text();
        let url = url.trim().to_owned();
        validate::remote_url(&url)?;
        Ok(url)
    }
}

/// The folder name of the clone for a remote and branch: stable, and free of
/// anything that is a path separator.
/// The folder above which git must not look for a repository: the parent of
/// the cache folder.
fn ceiling_of(cache: &Path) -> PathBuf {
    cache.parent().unwrap_or(cache).to_path_buf()
}

/// [`ceiling_of`] for a clone folder inside the cache.
fn ceiling_of_clone(clone: &Path) -> PathBuf {
    clone
        .parent()
        .map_or_else(|| clone.to_path_buf(), ceiling_of)
}

/// Creates `path` and the folders above it that are missing; the ones this
/// creates are private to the user.
fn create_private_dir(path: &Path) -> Result<(), GitError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    Ok(())
}

fn clone_name(url: &str, branch: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.bytes().chain([0]).chain(branch.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("publish-{hash:016x}")
}

/// The staged changes of a publish, relative to the publish folder.
#[derive(Debug, Default)]
struct Changes {
    added: Vec<String>,
    modified: Vec<String>,
    removed: Vec<String>,
}

/// Reads `git diff --name-status -z` output. The manifest is bookkeeping and
/// is not counted.
fn parse_changes(raw: &[u8], subdir: Option<&str>) -> Result<Changes, GitError> {
    let strip = subdir.map(|dir| format!("{dir}/")).unwrap_or_default();
    let mut changes = Changes::default();
    let mut fields = raw
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    while let Some(status) = fields.next() {
        let path = fields
            .next()
            .map(|field| String::from_utf8_lossy(field).into_owned())
            .ok_or_else(|| GitError::UnexpectedOutput("diff ended after a status".to_owned()))?;
        let relative = path.strip_prefix(&strip).unwrap_or(&path).to_owned();
        if relative == tree::MANIFEST || relative == root::MANIFEST {
            continue;
        }
        match status.first() {
            Some(b'A') => changes.added.push(relative),
            Some(b'D') => changes.removed.push(relative),
            Some(_) => changes.modified.push(relative),
            None => {}
        }
    }
    for list in [
        &mut changes.added,
        &mut changes.modified,
        &mut changes.removed,
    ] {
        list.sort();
    }
    Ok(changes)
}

/// The same site on the same branch always gets the same message.
fn message_for(tree: &str, changes: &Changes) -> String {
    format!(
        "Publish site {} (+{} ~{} -{})",
        &tree[..tree.len().min(12)],
        changes.added.len(),
        changes.modified.len(),
        changes.removed.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_output_is_split_by_status_and_the_manifest_is_not_counted() {
        let raw = b"A\0docs/a.html\0M\0docs/b c.html\0D\0docs/old.html\0M\0docs/.pica-published\0T\0docs/t\0";
        let changes = parse_changes(raw, Some("docs")).expect("parse");
        assert_eq!(changes.added, ["a.html"]);
        assert_eq!(changes.modified, ["b c.html", "t"]);
        assert_eq!(changes.removed, ["old.html"]);
        assert!(parse_changes(b"A\0", None).is_err());
    }

    #[test]
    fn the_message_depends_only_on_the_tree_and_the_counts() {
        let changes = Changes {
            added: vec!["a".into(); 2],
            ..Changes::default()
        };
        assert_eq!(
            message_for("0123456789abcdef", &changes),
            "Publish site 0123456789ab (+2 ~0 -0)"
        );
    }

    #[test]
    fn the_clone_folder_is_stable_per_remote_and_branch() {
        let a = clone_name("/r.git", "gh-pages");
        assert_eq!(a, clone_name("/r.git", "gh-pages"));
        assert_ne!(a, clone_name("/r.git", "main"));
        assert_ne!(a, clone_name("/s.git", "gh-pages"));
        assert!(!a.contains('/'));
    }
}
