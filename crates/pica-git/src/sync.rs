//! Pull and push. Pull only ever fast-forwards; push only ever runs the plan
//! the user was shown.

use std::path::PathBuf;

use crate::auth::HttpsAuth;
use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::push::{PushCommand, Target, push_failure};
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
    /// The commit that was HEAD when the plan was made, and the one that is
    /// pushed. A push after HEAD moved is [`GitError::StalePlan`].
    pub head: String,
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
    /// `auth` answers an HTTPS remote's prompts; other remotes ignore it.
    ///
    /// # Errors
    ///
    /// [`GitError::DetachedHead`], [`GitError::NoUpstream`],
    /// [`GitError::NotFastForward`], [`GitError::AuthenticationNeeded`],
    /// [`GitError::Busy`], and any other [`GitError`] from running git
    /// (including git refusing because local changes would be overwritten).
    pub fn pull(
        &self,
        cancel: &CancelToken,
        auth: Option<&HttpsAuth>,
    ) -> Result<PullOutcome, GitError> {
        let _writer = self.begin_write()?;
        let status = self.status(cancel)?;
        if status.branch.head.is_none() {
            return Err(GitError::DetachedHead);
        }
        if status.branch.upstream.is_none() {
            return Err(GitError::NoUpstream);
        }
        let fetch = self.call(Kind::Network, ["fetch", "--quiet"]);
        let fetch = self.apply_fetch_auth(fetch, auth, cancel)?;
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
    /// With [`PushCommand::SendPack`], [`GitError::PushTransportUnsupported`]
    /// for a remote `git send-pack` cannot reach, so that the plan never asks
    /// the user to confirm a push that cannot run.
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
        check_remote_name(&remote, &local_branch)?;
        let head = self.rev_parse("HEAD", cancel)?;
        let url = self.push_address(Target::Remote(&remote), cancel)?;
        self.config.push().check(&url)?;
        Ok(PushPlan {
            url: redact_credentials(&url),
            remote,
            local_branch,
            head,
            remote_branch,
            ahead: status.branch.ahead,
            sets_upstream,
        })
    }

    /// Runs exactly `plan`: a plain, non-forced push. A remote that has
    /// commits the local branch lacks refuses it, which is
    /// [`GitError::PushRejected`]. `auth` answers an HTTPS remote's prompts;
    /// other remotes ignore it.
    ///
    /// The command is the configured one ([`GitConfig::with_push`]) and no
    /// other: `git push`, or `git send-pack` to the address git would push to,
    /// which must still be the address the plan was shown with. `send-pack`
    /// leaves the bookkeeping of `git push` to this method: the upstream, and
    /// the remote-tracking ref, which it moves to the pushed commit.
    ///
    /// # Errors
    ///
    /// [`GitError::StalePlan`] when HEAD moved (another branch, or new
    /// commits) since the plan was made, or when the remote's push address
    /// changed since, [`GitError::PushRejected`],
    /// [`GitError::PushTransportUnsupported`] with `git send-pack` for a
    /// remote it cannot reach, [`GitError::AuthenticationNeeded`],
    /// [`GitError::Busy`], and any other [`GitError`] from running git.
    pub fn push(
        &self,
        plan: &PushPlan,
        cancel: &CancelToken,
        auth: Option<&HttpsAuth>,
    ) -> Result<(), GitError> {
        let _writer = self.begin_write()?;
        let status = self.status(cancel)?;
        if status.branch.head.as_deref() != Some(plan.local_branch.as_str()) {
            return Err(GitError::StalePlan);
        }
        if self.rev_parse("HEAD", cancel)? != plan.head {
            return Err(GitError::StalePlan);
        }
        check_remote_name(&plan.remote, &plan.local_branch)?;
        let refspec = format!("{}:refs/heads/{}", plan.head, plan.remote_branch);
        match self.config.push() {
            PushCommand::Push => {
                let mut call = self.call(Kind::Network, ["push", "--quiet", "--no-verify", "--"]);
                call.args.push(plan.remote.as_str().into());
                call.args.push(refspec.into());
                let call = self.apply_push_auth(call, &plan.remote, auth, cancel)?;
                let output = self.config.run(&call, cancel)?;
                if !output.success() {
                    return Err(push_failure("push", &output));
                }
            }
            PushCommand::SendPack => {
                // Resolved again, so the push goes where git would push now,
                // and only where the plan said it would.
                let address = self.push_address(Target::Remote(&plan.remote), cancel)?;
                self.config.push().check(&address)?;
                if redact_credentials(&address) != plan.url {
                    return Err(GitError::StalePlan);
                }
                self.send_pack(&address, &refspec, None, Some(&plan.remote), auth, cancel)?;
            }
        }
        if plan.sets_upstream {
            self.record_upstream(plan, cancel)?;
        }
        if self.config.push() == PushCommand::SendPack {
            self.track_pushed(plan, cancel);
        }
        Ok(())
    }

    /// What `push --set-upstream` would do, which git skips when the source
    /// is a commit id rather than a branch name.
    fn record_upstream(&self, plan: &PushPlan, cancel: &CancelToken) -> Result<(), GitError> {
        let branch = &plan.local_branch;
        for (key, value) in [
            (format!("branch.{branch}.remote"), plan.remote.clone()),
            (
                format!("branch.{branch}.merge"),
                format!("refs/heads/{}", plan.remote_branch),
            ),
        ] {
            let call = self.call(Kind::Write, ["config", "--local", "--", &key, &value]);
            self.config.run_ok("config", &call, cancel)?;
        }
        Ok(())
    }

    /// Moves the branch's remote-tracking ref to the commit just pushed,
    /// which `git push` does and `git send-pack` does not. Git names the
    /// tracking ref: there is none to move when no fetch refspec of the
    /// remote maps the branch. As in git, a tracking ref that cannot be moved
    /// does not make the push fail, since the push itself is done.
    fn track_pushed(&self, plan: &PushPlan, cancel: &CancelToken) {
        let branch = format!("refs/heads/{}", plan.local_branch);
        let call = self.call(
            Kind::Read,
            [
                "for-each-ref",
                "--format=%(upstream)",
                "--",
                branch.as_str(),
            ],
        );
        let Ok(output) = self.config.run(&call, cancel) else {
            return;
        };
        let Some(tracking) = output
            .success()
            .then(|| output.text())
            .and_then(|text| text.lines().next().map(str::to_owned))
            .filter(|tracking| tracking.starts_with("refs/"))
        else {
            return;
        };
        let call = self.call(
            Kind::Write,
            ["update-ref", "--", tracking.as_str(), &plan.head],
        );
        drop(self.config.run(&call, cancel));
    }
}

/// A remote name from the repository's config ends up on a command line: it
/// must not look like an option or hide control characters.
fn check_remote_name(remote: &str, branch: &str) -> Result<(), GitError> {
    let odd = remote.is_empty()
        || remote.starts_with('-')
        || remote.chars().any(|c| c.is_whitespace() || c.is_control());
    if odd {
        Err(GitError::UnsafeRepoConfig {
            key: format!("branch.{branch}.remote"),
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_names_that_look_like_options_or_hide_characters_are_refused() {
        for name in [
            "",
            "-x",
            "--upload-pack=touch",
            "a b",
            "a\nb",
            "a\tb",
            "é\u{7}",
        ] {
            assert!(check_remote_name(name, "main").is_err(), "{name:?}");
        }
        for name in [
            "origin",
            "上游 🙂".replace(' ', "-").as_str(),
            "my.remote_1",
        ] {
            assert!(check_remote_name(name, "main").is_ok(), "{name:?}");
        }
    }
}
