//! What the Sync tab offers next, and which changed files it applies to.

use crate::i18n;

use super::super::SyncPrimary;
use super::GitHubManagerState;

impl GitHubManagerState {
    /// The one next step that makes sense for the current status.
    #[must_use]
    pub(in crate::github_panel) fn sync_primary(&self) -> SyncPrimary {
        let Some(status) = &self.git_status else {
            return SyncPrimary::UpToDate;
        };
        if status.has_conflicts {
            return SyncPrimary::ResolveConflicts;
        }
        let Some(branch) = status.branch.as_deref() else {
            return SyncPrimary::NoBranch;
        };
        if status.is_merging || self.included_files().next().is_some() {
            // GitHub refuses a push while it has newer commits, so pull comes first.
            return SyncPrimary::Commit {
                push: status.remote_name.is_some() && status.behind == 0,
            };
        }
        let Some(remote) = status.remote_name.as_deref() else {
            return SyncPrimary::NoRemote;
        };
        if status.behind > 0 {
            SyncPrimary::Pull
        } else if status.ahead > 0
            || (status.upstream.is_none() && !self.remote_matches(remote, branch))
        {
            SyncPrimary::Push
        } else {
            SyncPrimary::UpToDate
        }
    }

    /// Without an upstream git reports no ahead/behind counts; the
    /// remote-tracking branch still tells whether `branch` was published.
    fn remote_matches(&self, remote: &str, branch: &str) -> bool {
        let tip = |remote_ref: bool, name: &str| {
            self.git_branches
                .iter()
                .find(|b| b.is_remote == remote_ref && b.name == name)
                .map(|b| b.commit_short.as_str())
        };
        let local = tip(false, branch);
        // An unborn branch has nothing to push either.
        local.is_none() || local == tip(true, &format!("{remote}/{branch}"))
    }

    /// Changed files that go into the next commit.
    pub(in super::super) fn included_files(&self) -> impl Iterator<Item = &pica_git::FileChange> {
        self.git_status
            .iter()
            .flat_map(|s| s.files.iter())
            .filter(|f| !self.sync_excluded.contains(&f.path))
    }

    /// The changed file whose diff is open.
    pub(in super::super) fn selected_change(&self) -> Option<&pica_git::FileChange> {
        let path = self.selected_diff_file.as_deref()?;
        let status = self.git_status.as_ref()?;
        status.files.iter().find(|f| f.path == path)
    }

    pub(in crate::github_panel) fn toggle_included(&mut self, path: &str) {
        if !self.sync_excluded.remove(path) {
            self.sync_excluded.insert(path.to_owned());
        }
    }

    pub(in super::super) fn toggle_all_included(&mut self) {
        if self.sync_excluded.is_empty() {
            self.sync_excluded = self
                .git_status
                .iter()
                .flat_map(|s| s.files.iter())
                .map(|f| f.path.clone())
                .collect();
        } else {
            self.sync_excluded.clear();
        }
    }

    /// Message used when the user leaves the commit field empty.
    pub(in super::super) fn default_commit_message(&self) -> String {
        if self.git_status.as_ref().is_some_and(|s| s.is_merging) {
            i18n::tr("github_manager.sync_default_merge_message")
        } else {
            i18n::tr_fmt!(
                "github_manager.sync_default_message",
                count => self.included_files().count()
            )
        }
    }

    /// Re-aligns the file choice and the open diff with a fresh status.
    pub(super) fn settle_after_status(&mut self) {
        let Some(status) = &self.git_status else {
            return;
        };
        self.sync_excluded
            .retain(|path| status.files.iter().any(|f| &f.path == path));
        let shown = self
            .selected_diff_file
            .as_ref()
            .and_then(|path| status.files.iter().find(|f| &f.path == path))
            .or_else(|| status.files.first())
            .map(|f| (f.path.clone(), f.unstaged.is_none() && f.staged.is_some()));
        match shown {
            Some((path, staged_only)) => self.load_diff_for_file(path, staged_only),
            None => {
                self.selected_diff_file = None;
                self.diff_preview = None;
            }
        }
    }
}
