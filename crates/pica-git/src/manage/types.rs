//! Public data types and enums for workspace Git management operations.

/// Kind of change on a single tracked or untracked file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChangeKind {
    /// File content or mode was modified.
    Modified,
    /// File was newly added.
    Added,
    /// File was deleted.
    Deleted,
    /// File was renamed or copied.
    Renamed,
    /// File is not tracked by Git.
    Untracked,
    /// File has unresolved merge conflicts.
    Conflicted,
}

/// Status of one file in the workspace repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Repository-relative file path.
    pub path: String,
    /// Previous path when git reports the change as a rename or copy.
    pub orig_path: Option<String>,
    /// Change in the index (staged), if any.
    pub staged: Option<FileChangeKind>,
    /// Change in the working tree (unstaged), if any.
    pub unstaged: Option<FileChangeKind>,
    /// Whether the file has unresolved merge conflicts.
    pub conflicted: bool,
}

/// Snapshot of the workspace Git repository status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGitStatus {
    /// Current local branch name, or `None` if HEAD is detached.
    pub branch: Option<String>,
    /// Whether HEAD is detached (not pointing at a branch).
    pub detached_head: bool,
    /// Upstream tracking branch name (e.g. `origin/main`), if configured.
    pub upstream: Option<String>,
    /// Tracking remote name (or `origin` / sole remote), if present.
    pub remote_name: Option<String>,
    /// Redacted URL of `remote_name`, if present.
    pub remote_url: Option<String>,
    /// Number of local commits ahead of upstream.
    pub ahead: usize,
    /// Number of upstream commits behind locally.
    pub behind: usize,
    /// Changed, untracked, and conflicted files, sorted by path.
    pub files: Vec<FileChange>,
    /// Whether any file has unresolved merge conflicts.
    pub has_conflicts: bool,
    /// Whether a merge is currently in progress (`.git/MERGE_HEAD` exists).
    pub is_merging: bool,
}

/// Summary metadata for a single Git commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitSummary {
    /// Full commit SHA.
    pub sha: String,
    /// Abbreviated commit SHA.
    pub short_sha: String,
    /// First line (subject) of the commit message.
    pub summary: String,
    /// Author name.
    pub author: String,
    /// Author date in strict ISO 8601 format.
    pub date_iso: String,
}

/// Metadata for a local or remote-tracking branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchInfo {
    /// Branch name (local short name or `<remote>/<branch>` for remote refs).
    pub name: String,
    /// Whether this branch is currently checked out.
    pub is_current: bool,
    /// Whether this is a remote-tracking branch under `refs/remotes/`.
    pub is_remote: bool,
    /// Configured upstream branch name, if any.
    pub upstream: Option<String>,
    /// Abbreviated commit SHA at the branch tip.
    pub commit_short: String,
}

/// Result of dry-running a merge without modifying the working tree or index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergePreview {
    /// Source ref/branch being merged in.
    pub source: String,
    /// Target branch (or `"HEAD"` when detached).
    pub target: String,
    /// Whether the merge would complete without conflicts.
    pub clean: bool,
    /// Whether target already contains source.
    pub already_up_to_date: bool,
    /// Sorted list of file paths that would conflict.
    pub conflicts: Vec<String>,
}

/// Result of executing a merge or pull-merge operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeOutcome {
    /// Target already contained all commits from source.
    AlreadyUpToDate,
    /// Branch pointer fast-forwarded cleanly to `commit`.
    FastForward {
        /// Resulting HEAD commit SHA.
        commit: String,
    },
    /// A merge commit was created cleanly.
    Merged {
        /// Resulting merge commit SHA.
        commit: String,
    },
    /// Merge stopped with conflicts that must be resolved.
    Conflicts {
        /// Conflicted file paths.
        files: Vec<String>,
    },
}

/// Strategy for resolving a conflicted file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    /// Keep the current branch's version (`--ours`) and stage it.
    Ours,
    /// Take the incoming branch's version (`--theirs`) and stage it.
    Theirs,
    /// Stage the file as currently edited in the working tree.
    MarkResolved,
}

/// Direction of a forced synchronization overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverwriteDirection {
    /// Replace the local working tree and branch tip with remote state.
    RemoteToLocal,
    /// Replace the remote branch tip with local HEAD using a lease.
    LocalToRemote,
}

/// Preview of what a forced overwrite would change or discard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverwritePreview {
    /// Direction of the overwrite.
    pub direction: OverwriteDirection,
    /// Remote name.
    pub remote: String,
    /// Target branch name.
    pub branch: String,
    /// Current local HEAD commit SHA, if any.
    pub local_sha: Option<String>,
    /// Remote branch commit SHA, if any.
    pub remote_sha: Option<String>,
    /// Sorted file paths that differ and would be affected.
    pub affected_files: Vec<String>,
    /// Commits that would be discarded by the overwrite.
    pub discarded_commits: Vec<CommitSummary>,
    /// Whether the remote branch appears to hold published static-site output
    /// (`gh-pages` or containing `.pica-published` / `.pica-root`).
    pub is_artifact_branch: bool,
}

/// Result of applying a forced overwrite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverwriteResult {
    /// Direction of the overwrite that was applied.
    pub direction: OverwriteDirection,
    /// Commit SHA now active at the destination.
    pub target_sha: String,
    /// Backup ref created before overwriting local state, when requested.
    pub backup_ref: Option<String>,
}
