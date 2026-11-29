//! What the Git panel shows, derived from a [`RepoStatus`] without any
//! window: file rows by section, the branch line and the localised
//! explanation of each [`GitError`].

use std::path::PathBuf;

use gpui::SharedString;
use pica_git::{BranchInfo, Change, ConflictKind, GitError, RepoStatus};

use crate::i18n;

/// The list a file row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Unresolved merge conflicts.
    Conflicts,
    /// Changes in the index.
    Staged,
    /// Unstaged and untracked changes.
    Changes,
}

/// One file in one section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRow {
    /// Relative to the workspace folder.
    pub path: PathBuf,
    /// The list the row is in.
    pub section: Section,
    /// A single-letter state: `A M D R C T`, `U` untracked, `!` conflict.
    pub badge: &'static str,
    /// Whether git does not track the file yet.
    pub untracked: bool,
    /// Whether the change removes the file, so it cannot be opened.
    pub deleted: bool,
    /// The kind of conflict, for a conflict row.
    pub conflict: Option<ConflictKind>,
    /// Where a renamed file came from.
    pub original: Option<PathBuf>,
}

impl FileRow {
    /// The path as shown, with `/` separators.
    pub fn label(&self) -> String {
        self.path.to_string_lossy().replace('\\', "/")
    }
}

fn letter(change: Change) -> &'static str {
    match change {
        Change::Added => "A",
        Change::Modified => "M",
        Change::Deleted => "D",
        Change::Renamed => "R",
        Change::Copied => "C",
        Change::TypeChanged => "T",
    }
}

/// Rows in display order: conflicts, then staged, then changes. A file with
/// both a staged and an unstaged change appears in both sections.
pub(crate) fn rows(status: &RepoStatus) -> Vec<FileRow> {
    let mut rows = Vec::new();
    for section in [Section::Conflicts, Section::Staged, Section::Changes] {
        for entry in &status.entries {
            let (badge, change, untracked) = match section {
                Section::Conflicts => (entry.conflict.map(|_| "!"), None, false),
                Section::Staged => (entry.index.map(letter), entry.index, false),
                Section::Changes if entry.untracked => (Some("U"), None, true),
                Section::Changes => (entry.worktree.map(letter), entry.worktree, false),
            };
            let Some(badge) = badge else { continue };
            rows.push(FileRow {
                path: entry.path.clone(),
                section,
                badge,
                untracked,
                deleted: change == Some(Change::Deleted),
                conflict: entry.conflict,
                original: entry
                    .original
                    .clone()
                    .filter(|_| section == Section::Staged),
            });
        }
    }
    rows
}

/// The branch name and how it relates to its upstream.
pub(crate) fn branch_title(branch: &BranchInfo) -> SharedString {
    let Some(head) = &branch.head else {
        return i18n::tr("git.branch_detached");
    };
    if branch.unborn {
        return i18n::text(
            "git.branch_unborn",
            &[("branch".to_owned(), head.clone())],
            head,
        );
    }
    head.clone().into()
}

/// `origin/main · 1 ahead, 2 behind`, or that there is no upstream.
pub(crate) fn upstream_line(branch: &BranchInfo) -> SharedString {
    match (&branch.upstream, branch.ahead, branch.behind) {
        (Some(upstream), Some(ahead), Some(behind)) => i18n::text(
            "git.upstream_counts",
            &[
                ("upstream".to_owned(), upstream.clone()),
                ("ahead".to_owned(), ahead.to_string()),
                ("behind".to_owned(), behind.to_string()),
            ],
            upstream,
        ),
        (Some(upstream), _, _) => upstream.clone().into(),
        (None, _, _) => i18n::tr("git.no_upstream"),
    }
}

/// The text of a conflict kind.
pub(crate) fn conflict_text(kind: ConflictKind) -> SharedString {
    i18n::tr(match kind {
        ConflictKind::BothModified => "git.conflict_both_modified",
        ConflictKind::BothAdded => "git.conflict_both_added",
        ConflictKind::BothDeleted => "git.conflict_both_deleted",
        ConflictKind::AddedByUs => "git.conflict_added_by_us",
        ConflictKind::AddedByThem => "git.conflict_added_by_them",
        ConflictKind::DeletedByUs => "git.conflict_deleted_by_us",
        ConflictKind::DeletedByThem => "git.conflict_deleted_by_them",
    })
}

/// Explains `error` in the interface language, saying what to do about it.
pub(crate) fn describe(error: &GitError) -> SharedString {
    let arg = |name: &str, value: String| [(name.to_owned(), value)];
    match error {
        GitError::Timeout(_) => i18n::tr("git.err_timeout"),
        GitError::Busy => i18n::tr("git.err_busy"),
        GitError::AuthenticationNeeded { .. } => i18n::tr("git.err_auth"),
        GitError::IdentityMissing => i18n::tr("git.err_identity"),
        GitError::NoUpstream => i18n::tr("git.err_no_upstream"),
        GitError::NoRemote => i18n::tr("git.err_no_remote"),
        GitError::AmbiguousRemote(names) => i18n::text(
            "git.err_ambiguous_remote",
            &arg("names", names.join(", ")),
            &error.to_string(),
        ),
        GitError::DetachedHead => i18n::tr("git.err_detached"),
        GitError::NotFastForward { ahead, behind } => i18n::text(
            "git.err_not_ff",
            &[
                ("ahead".to_owned(), ahead.to_string()),
                ("behind".to_owned(), behind.to_string()),
            ],
            &error.to_string(),
        ),
        GitError::PushRejected { .. } => i18n::tr("git.err_rejected"),
        GitError::PushTransportUnsupported { scheme } => i18n::text(
            "git.err_push_transport",
            &arg("scheme", scheme.clone()),
            &error.to_string(),
        ),
        GitError::StalePlan => i18n::tr("git.err_stale"),
        GitError::NothingToCommit => i18n::tr("git.err_nothing"),
        GitError::EmptyMessage => i18n::tr("git.err_empty_message"),
        GitError::UnresolvedConflicts(count) => i18n::text(
            "git.err_conflicts",
            &arg("count", count.to_string()),
            &error.to_string(),
        ),
        GitError::StagedOutsideWorkspace(count) => i18n::text(
            "git.err_outside",
            &arg("count", count.to_string()),
            &error.to_string(),
        ),
        GitError::UnsafeRepoConfig { key } => i18n::text(
            "git.err_unsafe_config",
            &arg("key", key.clone()),
            &error.to_string(),
        ),
        GitError::NoOperationInProgress => i18n::tr("git.err_no_operation"),
        GitError::PathOutsideWorkspace(path) => i18n::text(
            "git.err_outside_path",
            &arg("path", path.display().to_string()),
            &error.to_string(),
        ),
        GitError::Failed {
            command, stderr, ..
        } => i18n::text(
            "git.err_failed",
            &[
                ("command".to_owned(), command.clone()),
                ("detail".to_owned(), stderr.clone()),
            ],
            &error.to_string(),
        ),
        GitError::GitNotFound
        | GitError::Cancelled
        | GitError::Io(_)
        | GitError::CredentialsInUrl
        | GitError::InvalidPublishTarget(_)
        | GitError::OriginExists(_)
        | GitError::UnsafePublishPath(_)
        | GitError::RootFileNotOwned { .. }
        | GitError::UnsafePublishCache { .. }
        | GitError::AlreadyRepository(_)
        | GitError::UnexpectedOutput(_) => i18n::text(
            "git.err_other",
            &arg("detail", error.to_string()),
            &error.to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use pica_git::StatusEntry;

    use super::*;

    fn entry(path: &str) -> StatusEntry {
        StatusEntry {
            path: path.into(),
            original: None,
            index: None,
            worktree: None,
            conflict: None,
            untracked: false,
        }
    }

    fn status(entries: Vec<StatusEntry>) -> RepoStatus {
        RepoStatus {
            branch: BranchInfo::default(),
            remotes: Vec::new(),
            entries,
            outside_changes: 0,
            outside_staged: 0,
            in_progress: None,
        }
    }

    #[test]
    fn a_file_changed_on_both_sides_appears_in_both_sections() {
        let mut both = entry("笔记 🙂.md");
        both.index = Some(Change::Added);
        both.worktree = Some(Change::Modified);
        let mut fresh = entry("新.md");
        fresh.untracked = true;
        let mut clash = entry("冲突.md");
        clash.conflict = Some(ConflictKind::BothModified);

        let rows = rows(&status(vec![both, fresh, clash]));
        let summary: Vec<_> = rows
            .iter()
            .map(|row| (row.label(), row.section, row.badge))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("冲突.md".to_owned(), Section::Conflicts, "!"),
                ("笔记 🙂.md".to_owned(), Section::Staged, "A"),
                ("笔记 🙂.md".to_owned(), Section::Changes, "M"),
                ("新.md".to_owned(), Section::Changes, "U"),
            ]
        );
        assert!(rows[3].untracked);
    }

    #[test]
    fn deleted_files_cannot_be_opened() {
        let mut gone = entry("a.md");
        gone.worktree = Some(Change::Deleted);
        assert!(rows(&status(vec![gone]))[0].deleted);
    }

    #[test]
    fn rename_sources_show_only_for_staged_rows() {
        let mut renamed = entry("新.md");
        renamed.index = Some(Change::Renamed);
        renamed.original = Some("旧.md".into());
        let rows = rows(&status(vec![renamed]));
        assert_eq!(
            rows[0].original.as_deref(),
            Some(std::path::Path::new("旧.md"))
        );
    }

    #[test]
    fn every_error_reads_as_a_sentence_not_a_key() {
        let errors = [
            GitError::GitNotFound,
            GitError::Busy,
            GitError::NoRemote,
            GitError::NotFastForward {
                ahead: 2,
                behind: 3,
            },
            GitError::UnresolvedConflicts(4),
            GitError::UnsafeRepoConfig {
                key: "filter.x.clean".into(),
            },
            GitError::NoOperationInProgress,
            GitError::AuthenticationNeeded { detail: "x".into() },
            GitError::Failed {
                command: "merge".into(),
                code: Some(1),
                stderr: "boom".into(),
            },
        ];
        for error in errors {
            let text = describe(&error);
            assert!(!text.starts_with("git."), "{text}");
            assert!(!text.contains("%{"), "{text}");
        }
        assert!(
            describe(&GitError::NotFastForward {
                ahead: 2,
                behind: 3
            })
            .contains('3')
        );
    }

    #[test]
    fn the_branch_line_covers_detached_unborn_and_tracked_heads() {
        let mut branch = BranchInfo::default();
        assert_eq!(branch_title(&branch), i18n::tr("git.branch_detached"));
        branch.head = Some("main".into());
        assert_eq!(branch_title(&branch), "main");
        branch.upstream = Some("origin/main".into());
        branch.ahead = Some(1);
        branch.behind = Some(2);
        let line = upstream_line(&branch);
        assert!(line.contains("origin/main") && line.contains('1') && line.contains('2'));
    }
}
