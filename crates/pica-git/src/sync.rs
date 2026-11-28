//! Pull and push. Pull only ever fast-forwards; push only ever runs the plan
//! the user was shown.

use std::path::PathBuf;

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::redact::redact_credentials;
use crate::repo::Repo;
use crate::run::Kind;
use crate::status::is_pica_internal;

/// What a pull did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullOutcome {
    /// The remote had nothing new.
    UpToDate,
    /// The branch moved forward.
    FastForwarded {
        /// Commits brought in.
        commits: u32,
        /// Files whose content changed, relative to the workspace folder and
        /// without Pica's own `.pica-*` files. Open documents among them go
        /// through the external-change flow.
        changed: Vec<PathBuf>,
    },
}

/// The exact push that will run, to show before the user confirms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushPlan {
    /// The remote's name.
    pub remote: String,
    /// The remote's push URL with any secret hidden.
    pub url: String,
    /// The local branch that is pushed.
    pub local_branch: String,
    /// The branch it updates on the remote.
    pub remote_branch: String,
    /// Commits that will be sent, when the branch has an upstream to count from.
    pub ahead: Option<u32>,
    /// Whether the push also records the remote branch as the upstream.
    pub sets_upstream: bool,
}

impl Repo {
    /// Fetches, then fast-forwards the current branch to its upstream. It
    /// never merges, rebases or overwrites local changes: when the branches
    /// diverged the answer is [`GitError::NotFastForward`] and nothing moves.
    ///
    /// # Errors
    ///
    /// [`GitError::DetachedHead`], [`GitError::NoUpstream`],
    /// [`GitError::NotFastForward`], [`GitError::AuthenticationNeeded`],
    /// [`GitError::Busy`], and any other [`GitError`] from running git
    /// (including git refusing because local changes would be overwritten).
    pub fn pull(&self, cancel: &CancelToken) -> Result<PullOutcome, GitError> {
        let _writer = self.begin_write()?;
        let status = self.status(cancel)?;
        if status.branch.head.is_none() {
            return Err(GitError::DetachedHead);
        }
        if status.branch.upstream.is_none() {
            return Err(GitError::NoUpstream);
        }
        let fetch = self.call(Kind::Network, ["fetch", "--quiet"]);
        self.config.run_ok("fetch", &fetch, cancel)?;
        let (ahead, behind) = self.divergence(cancel)?;
        if behind == 0 {
            return Ok(PullOutcome::UpToDate);
        }
        if ahead > 0 {
            return Err(GitError::NotFastForward { ahead, behind });
        }
        let before = self.rev_parse("HEAD", cancel)?;
        let merge = self.call(
            Kind::Write,
            ["merge", "--ff-only", "--quiet", "@{upstream}"],
        );
        self.config.run_ok("merge", &merge, cancel)?;
        let after = self.rev_parse("HEAD", cancel)?;
        Ok(PullOutcome::FastForwarded {
            commits: behind,
            changed: self.changed_between(&before, &after, cancel)?,
        })
    }

    /// `(ahead, behind)` of HEAD against its upstream.
    fn divergence(&self, cancel: &CancelToken) -> Result<(u32, u32), GitError> {
        let call = self.call(
            Kind::Read,
            ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        );
        let text = self.config.run_ok("rev-list", &call, cancel)?.text();
        let mut counts = text.split_whitespace().map(str::parse::<u32>);
        match (counts.next(), counts.next()) {
            (Some(Ok(ahead)), Some(Ok(behind))) => Ok((ahead, behind)),
            _ => Err(GitError::UnexpectedOutput(text)),
        }
    }

    fn rev_parse(&self, rev: &str, cancel: &CancelToken) -> Result<String, GitError> {
        let call = self.call(Kind::Read, ["rev-parse", "--verify", rev]);
        Ok(self
            .config
            .run_ok("rev-parse", &call, cancel)?
            .text()
            .trim()
            .to_owned())
    }

    fn changed_between(
        &self,
        before: &str,
        after: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<PathBuf>, GitError> {
        let call = self.call(
            Kind::Read,
            ["diff", "--name-only", "--no-renames", "-z", before, after],
        );
        let output = self.config.run_ok("diff", &call, cancel)?;
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .filter_map(|name| {
                let name = String::from_utf8_lossy(name);
                let relative = std::path::Path::new(name.as_ref())
                    .strip_prefix(&self.prefix)
                    .ok()?
                    .to_path_buf();
                (!is_pica_internal(&relative)).then_some(relative)
            })
            .collect())
    }

    /// Works out what a push would do, without contacting the remote. The
    /// target is the branch's upstream; without one it is the only remote (or
    /// `origin`) and a branch of the same name, which the push then records as
    /// the upstream.
    ///
    /// # Errors
    ///
    /// [`GitError::DetachedHead`], [`GitError::NoRemote`],
    /// [`GitError::AmbiguousRemote`], and any [`GitError`] from running git.
    pub fn push_plan(&self, cancel: &CancelToken) -> Result<PushPlan, GitError> {
        let status = self.status(cancel)?;
        let local_branch = status.branch.head.clone().ok_or(GitError::DetachedHead)?;
        let configured = |key: &str| -> Result<Option<String>, GitError> {
            let call = self.call(
                Kind::Read,
                ["config", "--get", &format!("branch.{local_branch}.{key}")],
            );
            let output = self.config.run(&call, cancel)?;
            Ok(output
                .success()
                .then(|| output.text().trim().to_owned())
                .filter(|value| !value.is_empty()))
        };
        let (remote, remote_branch, sets_upstream) =
            match (configured("remote")?, configured("merge")?) {
                (Some(remote), Some(merge)) => {
                    let branch = merge
                        .strip_prefix("refs/heads/")
                        .unwrap_or(&merge)
                        .to_owned();
                    (remote, branch, false)
                }
                _ => {
                    let names: Vec<&str> = status
                        .remotes
                        .iter()
                        .map(|remote| remote.name.as_str())
                        .collect();
                    let remote = match names.as_slice() {
                        [] => return Err(GitError::NoRemote),
                        [only] => (*only).to_owned(),
                        many if many.contains(&"origin") => "origin".to_owned(),
                        many => {
                            return Err(GitError::AmbiguousRemote(
                                many.iter().map(|name| (*name).to_owned()).collect(),
                            ));
                        }
                    };
                    (remote, local_branch.clone(), true)
                }
            };
        let url_call = self.call(Kind::Read, ["remote", "get-url", "--push", &remote]);
        let url = self.config.run_ok("remote", &url_call, cancel)?.text();
        Ok(PushPlan {
            url: redact_credentials(url.trim()),
            remote,
            local_branch,
            remote_branch,
            ahead: status.branch.ahead,
            sets_upstream,
        })
    }

    /// Runs exactly `plan`: a plain, non-forced push. A remote that has
    /// commits the local branch lacks refuses it, which is
    /// [`GitError::PushRejected`].
    ///
    /// # Errors
    ///
    /// [`GitError::StalePlan`] when HEAD moved to another branch since the
    /// plan was made, [`GitError::PushRejected`],
    /// [`GitError::AuthenticationNeeded`], [`GitError::Busy`], and any other
    /// [`GitError`] from running git.
    pub fn push(&self, plan: &PushPlan, cancel: &CancelToken) -> Result<(), GitError> {
        let _writer = self.begin_write()?;
        let status = self.status(cancel)?;
        if status.branch.head.as_deref() != Some(plan.local_branch.as_str()) {
            return Err(GitError::StalePlan);
        }
        let mut args = vec!["push".to_owned(), "--quiet".to_owned()];
        if plan.sets_upstream {
            args.push("--set-upstream".to_owned());
        }
        args.push(plan.remote.clone());
        args.push(format!(
            "refs/heads/{}:refs/heads/{}",
            plan.local_branch, plan.remote_branch
        ));
        let call = self.call(Kind::Network, args);
        let output = self.config.run(&call, cancel)?;
        if output.success() {
            return Ok(());
        }
        if output.stderr.contains("[rejected]") || output.stderr.contains("non-fast-forward") {
            return Err(GitError::PushRejected {
                detail: redact_credentials(output.stderr.trim()),
            });
        }
        Err(GitError::from_failure("push", output.code, &output.stderr))
    }
}
