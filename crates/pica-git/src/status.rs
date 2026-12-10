//! `git status --porcelain=v2 -z --branch`, parsed.

use std::path::{Path, PathBuf};

use crate::error::GitError;

/// What happened to a file on one side (index or work tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The file is new.
    Added,
    /// The content changed.
    Modified,
    /// The file is gone.
    Deleted,
    /// The file moved here from another path.
    Renamed,
    /// The file was copied here.
    Copied,
    /// The file changed between regular file, symlink and so on.
    TypeChanged,
}

impl Change {
    fn from_code(code: u8) -> Option<Self> {
        match code {
            b'A' => Some(Self::Added),
            b'M' => Some(Self::Modified),
            b'D' => Some(Self::Deleted),
            b'R' => Some(Self::Renamed),
            b'C' => Some(Self::Copied),
            b'T' => Some(Self::TypeChanged),
            _ => None,
        }
    }
}

/// Which side of an unresolved merge a path was touched on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both sides changed the file (`UU`).
    BothModified,
    /// Both sides added the file (`AA`).
    BothAdded,
    /// Both sides deleted the file (`DD`).
    BothDeleted,
    /// Only the local side added it (`AU`).
    AddedByUs,
    /// Only the remote side added it (`UA`).
    AddedByThem,
    /// The local side deleted it, the remote changed it (`DU`).
    DeletedByUs,
    /// The remote side deleted it, the local changed it (`UD`).
    DeletedByThem,
}

/// The two sides of a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The branch being updated: what the user has locally.
    Ours,
    /// The incoming changes: what the remote has.
    Theirs,
}

impl ConflictKind {
    fn from_code(code: &[u8]) -> Option<Self> {
        match code {
            b"UU" => Some(Self::BothModified),
            b"AA" => Some(Self::BothAdded),
            b"DD" => Some(Self::BothDeleted),
            b"AU" => Some(Self::AddedByUs),
            b"UA" => Some(Self::AddedByThem),
            b"DU" => Some(Self::DeletedByUs),
            b"UD" => Some(Self::DeletedByThem),
            _ => None,
        }
    }

    /// Whether `side` has no version of the file at all.
    #[must_use]
    pub fn lacks(self, side: Side) -> bool {
        match side {
            Side::Ours => matches!(
                self,
                Self::BothDeleted | Self::DeletedByUs | Self::AddedByThem
            ),
            Side::Theirs => matches!(
                self,
                Self::BothDeleted | Self::DeletedByThem | Self::AddedByUs
            ),
        }
    }
}

/// One changed path, relative to the workspace folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    /// The path inside the workspace folder.
    pub path: PathBuf,
    /// Where a renamed or copied file came from.
    pub original: Option<PathBuf>,
    /// The staged change, if any.
    pub index: Option<Change>,
    /// The unstaged change, if any.
    pub worktree: Option<Change>,
    /// Set while the path has an unresolved conflict.
    pub conflict: Option<ConflictKind>,
    /// Whether git does not track the file yet.
    pub untracked: bool,
}

/// The branch HEAD is on and how it relates to its upstream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchInfo {
    /// The branch name; `None` while HEAD is detached.
    pub head: Option<String>,
    /// Whether the branch has no commit yet.
    pub unborn: bool,
    /// The upstream as `remote/branch`.
    pub upstream: Option<String>,
    /// Local commits the upstream lacks; `None` without an upstream.
    pub ahead: Option<u32>,
    /// Upstream commits the local branch lacks; `None` without an upstream.
    pub behind: Option<u32>,
}

/// A configured remote, credentials removed from its URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// The remote's name.
    pub name: String,
    /// Its fetch URL with any secret hidden.
    pub url: String,
}

/// A multi-step git operation that is not finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InProgress {
    /// `git merge` stopped on conflicts.
    Merge,
    /// `git rebase` stopped.
    Rebase,
    /// `git cherry-pick` stopped.
    CherryPick,
    /// `git revert` stopped.
    Revert,
}

/// The state of the repository around a workspace folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoStatus {
    /// Branch and upstream.
    pub branch: BranchInfo,
    /// Configured remotes.
    pub remotes: Vec<Remote>,
    /// Changed files inside the workspace folder, conflicts first.
    pub entries: Vec<StatusEntry>,
    /// Changed paths elsewhere in the repository, not listed.
    pub outside_changes: usize,
    /// Staged changes elsewhere in the repository; a commit would include them.
    pub outside_staged: usize,
    /// A merge, rebase, cherry-pick or revert waiting for the user.
    pub in_progress: Option<InProgress>,
}

impl RepoStatus {
    /// Entries with an unresolved conflict.
    pub fn conflicts(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries.iter().filter(|entry| entry.conflict.is_some())
    }

    /// Entries with a staged change.
    pub fn staged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.index.is_some() && entry.conflict.is_none())
    }
}

/// Files Pica keeps inside the workspace for itself.
#[must_use]
pub fn is_pica_internal(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| name.starts_with(".pica-"))
    })
}

/// The parsed output before it is joined with remotes and in-progress state.
#[derive(Debug, Default)]
pub(crate) struct Porcelain {
    pub(crate) branch: BranchInfo,
    pub(crate) entries: Vec<StatusEntry>,
    pub(crate) outside_changes: usize,
    pub(crate) outside_staged: usize,
}

/// Parses `status --porcelain=v2 -z --branch` output. `prefix` is the
/// workspace folder relative to the repository root with a trailing `/`, or
/// empty; entries outside it are only counted.
pub(crate) fn parse_porcelain(raw: &[u8], prefix: &str) -> Result<Porcelain, GitError> {
    let mut parsed = Porcelain::default();
    let mut records = raw
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let line = String::from_utf8_lossy(record);
        if let Some(header) = line.strip_prefix("# ") {
            parse_header(header, &mut parsed.branch);
            continue;
        }
        let (kind, rest) = line
            .split_at_checked(2)
            .ok_or_else(|| GitError::UnexpectedOutput(line.to_string()))?;
        let entry = match kind {
            "1 " => parse_ordinary(rest, 8)?,
            "2 " => {
                let original = records
                    .next()
                    .map(|raw| String::from_utf8_lossy(raw).into_owned());
                let mut entry = parse_ordinary(rest, 9)?;
                entry.original = original.map(PathBuf::from);
                entry
            }
            "u " => parse_unmerged(rest)?,
            "? " => StatusEntry {
                path: PathBuf::from(rest),
                original: None,
                index: None,
                worktree: None,
                conflict: None,
                untracked: true,
            },
            _ => continue,
        };
        place(entry, prefix, &mut parsed);
    }
    parsed.entries.sort_by(|a, b| {
        b.conflict
            .is_some()
            .cmp(&a.conflict.is_some())
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(parsed)
}

fn place(mut entry: StatusEntry, prefix: &str, parsed: &mut Porcelain) {
    let staged = usize::from(entry.index.is_some());
    let inside = entry.path.strip_prefix(prefix).map(Path::to_path_buf);
    let Ok(path) = inside else {
        parsed.outside_changes += 1;
        parsed.outside_staged += staged;
        return;
    };
    // A staged change the panel cannot show would be committed unseen:
    // Pica's own files, and the source of a rename that left the folder.
    let original = entry
        .original
        .take()
        .map(|original| original.strip_prefix(prefix).map(Path::to_path_buf));
    let hidden_source = match &original {
        Some(Ok(source)) => is_pica_internal(source),
        Some(Err(_)) => true,
        None => false,
    };
    if is_pica_internal(&path) || hidden_source {
        parsed.outside_staged += staged;
    }
    if is_pica_internal(&path) {
        return;
    }
    entry.path = path;
    entry.original = original
        .and_then(Result::ok)
        .filter(|source| !is_pica_internal(source));
    parsed.entries.push(entry);
}

fn parse_header(header: &str, branch: &mut BranchInfo) {
    if let Some(oid) = header.strip_prefix("branch.oid ") {
        branch.unborn = oid == "(initial)";
    } else if let Some(head) = header.strip_prefix("branch.head ") {
        branch.head = (head != "(detached)").then(|| head.to_owned());
    } else if let Some(upstream) = header.strip_prefix("branch.upstream ") {
        branch.upstream = Some(upstream.to_owned());
    } else if let Some(counts) = header.strip_prefix("branch.ab ") {
        let mut numbers = counts
            .split_whitespace()
            .map(|part| part.get(1..)?.parse::<u32>().ok());
        branch.ahead = numbers.next().flatten();
        branch.behind = numbers.next().flatten();
    }
}

/// Fields after `1 ` / `2 `: `XY sub mH mI mW hH hI [score] path`, so the
/// path is everything after the first `fields` spaces.
fn parse_ordinary(rest: &str, fields: usize) -> Result<StatusEntry, GitError> {
    let mut parts = rest.splitn(fields, ' ');
    let xy = parts
        .next()
        .ok_or_else(|| GitError::UnexpectedOutput(rest.to_owned()))?;
    let path = parts
        .last()
        .ok_or_else(|| GitError::UnexpectedOutput(rest.to_owned()))?;
    let (index, worktree) = states(xy)?;
    Ok(StatusEntry {
        path: PathBuf::from(path),
        original: None,
        index,
        worktree,
        conflict: None,
        untracked: false,
    })
}

/// `XY sub m1 m2 m3 mW h1 h2 h3 path`.
fn parse_unmerged(rest: &str) -> Result<StatusEntry, GitError> {
    let mut parts = rest.splitn(10, ' ');
    let xy = parts
        .next()
        .ok_or_else(|| GitError::UnexpectedOutput(rest.to_owned()))?;
    let path = parts
        .last()
        .ok_or_else(|| GitError::UnexpectedOutput(rest.to_owned()))?;
    let conflict = ConflictKind::from_code(xy.as_bytes())
        .ok_or_else(|| GitError::UnexpectedOutput(rest.to_owned()))?;
    Ok(StatusEntry {
        path: PathBuf::from(path),
        original: None,
        index: None,
        worktree: None,
        conflict: Some(conflict),
        untracked: false,
    })
}

fn states(xy: &str) -> Result<(Option<Change>, Option<Change>), GitError> {
    match xy.as_bytes() {
        [x, y] => Ok((Change::from_code(*x), Change::from_code(*y))),
        _ => Err(GitError::UnexpectedOutput(xy.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nul(records: &[&str]) -> Vec<u8> {
        let mut raw = Vec::new();
        for record in records {
            raw.extend_from_slice(record.as_bytes());
            raw.push(0);
        }
        raw
    }

    #[test]
    fn branch_headers_are_read() {
        let raw = nul(&[
            "# branch.oid 1234",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -3",
        ]);
        let parsed = parse_porcelain(&raw, "").expect("parse");
        assert_eq!(
            parsed.branch,
            BranchInfo {
                head: Some("main".into()),
                unborn: false,
                upstream: Some("origin/main".into()),
                ahead: Some(2),
                behind: Some(3),
            }
        );
    }

    #[test]
    fn detached_and_unborn_heads() {
        let raw = nul(&["# branch.oid (initial)", "# branch.head (detached)"]);
        let parsed = parse_porcelain(&raw, "").expect("parse");
        assert!(parsed.branch.unborn);
        assert_eq!(parsed.branch.head, None);
        assert_eq!(parsed.branch.ahead, None);
    }

    #[test]
    fn file_states_with_cjk_emoji_and_spaces() {
        let raw = nul(&[
            "1 M. N... 100644 100644 100644 aaa bbb 笔记 🙂/a b.md",
            "1 .M N... 100644 100644 100644 aaa bbb c.md",
            "1 AD N... 000000 100644 000000 000 bbb d.md",
            "2 R. N... 100644 100644 100644 aaa bbb R100 新 名.md",
            "旧 名.md",
            "? 未跟踪/x y.md",
        ]);
        let parsed = parse_porcelain(&raw, "").expect("parse");
        let by_path = |name: &str| {
            parsed
                .entries
                .iter()
                .find(|entry| entry.path == Path::new(name))
                .unwrap_or_else(|| panic!("{name} missing"))
        };
        assert_eq!(by_path("笔记 🙂/a b.md").index, Some(Change::Modified));
        assert_eq!(by_path("c.md").worktree, Some(Change::Modified));
        assert_eq!(by_path("d.md").index, Some(Change::Added));
        assert_eq!(by_path("d.md").worktree, Some(Change::Deleted));
        let renamed = by_path("新 名.md");
        assert_eq!(renamed.index, Some(Change::Renamed));
        assert_eq!(renamed.original.as_deref(), Some(Path::new("旧 名.md")));
        assert!(by_path("未跟踪/x y.md").untracked);
    }

    #[test]
    fn conflicts_sort_first() {
        let raw = nul(&[
            "1 .M N... 100644 100644 100644 a b a.md",
            "u UU N... 100644 100644 100644 100644 a b c z.md",
            "u DU N... 100644 000000 100644 100644 a b c y.md",
        ]);
        let parsed = parse_porcelain(&raw, "").expect("parse");
        let order: Vec<_> = parsed.entries.iter().map(|e| e.path.to_str()).collect();
        assert_eq!(order, [Some("y.md"), Some("z.md"), Some("a.md")]);
        assert_eq!(parsed.entries[0].conflict, Some(ConflictKind::DeletedByUs));
    }

    #[test]
    fn a_subfolder_workspace_sees_only_its_own_files() {
        let raw = nul(&[
            "1 M. N... 100644 100644 100644 a b docs/in.md",
            "1 M. N... 100644 100644 100644 a b other/out.md",
            "1 .M N... 100644 100644 100644 a b top.md",
            "? docs/.pica-recovery/draft",
            "? docs/.pica-session.json",
        ]);
        let parsed = parse_porcelain(&raw, "docs/").expect("parse");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].path, Path::new("in.md"));
        assert_eq!(parsed.outside_changes, 2);
        assert_eq!(parsed.outside_staged, 1);
    }

    #[test]
    fn a_rename_out_of_the_folder_counts_as_a_staged_change_outside() {
        let raw = nul(&[
            "2 R. N... 100644 100644 100644 aaa bbb R100 docs/新 名🙂.md",
            "别处/旧 名.md",
            "2 .R N... 100644 100644 100644 aaa bbb R100 docs/x.md",
            "别处/y.md",
        ]);
        let parsed = parse_porcelain(&raw, "docs/").expect("parse");
        assert_eq!(parsed.outside_staged, 1);
        assert_eq!(parsed.entries.len(), 2);
        assert!(parsed.entries.iter().all(|entry| entry.original.is_none()));
    }

    #[test]
    fn staged_pica_files_block_the_commit_but_unstaged_ones_do_not() {
        let raw = nul(&[
            "1 A. N... 000000 100644 100644 a b docs/.pica-session.json",
            "1 .M N... 100644 100644 100644 a b docs/.pica-recovery/x 🙂",
            "? docs/.pica-other",
        ]);
        let parsed = parse_porcelain(&raw, "docs/").expect("parse");
        assert!(parsed.entries.is_empty());
        assert_eq!(parsed.outside_staged, 1);
    }

    #[test]
    fn lacking_sides_follow_the_conflict_kind() {
        assert!(ConflictKind::DeletedByUs.lacks(Side::Ours));
        assert!(!ConflictKind::DeletedByUs.lacks(Side::Theirs));
        assert!(ConflictKind::AddedByUs.lacks(Side::Theirs));
        assert!(ConflictKind::AddedByThem.lacks(Side::Ours));
        assert!(!ConflictKind::BothModified.lacks(Side::Ours));
    }

    #[test]
    fn pica_internal_paths_are_recognised_at_any_depth() {
        assert!(is_pica_internal(Path::new(".pica-recovery/x")));
        assert!(is_pica_internal(Path::new("a/.pica-session.json")));
        assert!(!is_pica_internal(Path::new("pica-notes.md")));
    }

    #[test]
    fn parse_header_handles_empty_or_non_ascii_branch_ab_safely() {
        let mut branch = BranchInfo::default();
        parse_header("branch.ab ", &mut branch);
        assert_eq!(branch.ahead, None);
        assert_eq!(branch.behind, None);

        parse_header("branch.ab 中 文", &mut branch);
        assert_eq!(branch.ahead, None);
        assert_eq!(branch.behind, None);

        parse_header("branch.ab  +3 -5", &mut branch);
        assert_eq!(branch.ahead, Some(3));
        assert_eq!(branch.behind, Some(5));
    }
}
