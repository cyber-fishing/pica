//! Parsers for git porcelain v2 status, `merge-tree`, `log`, `for-each-ref`,
//! and NUL-delimited path outputs.

use crate::error::GitError;

use super::{BranchInfo, CommitSummary, FileChange, FileChangeKind, WorkspaceGitStatus};

pub(super) fn parse_nul_list(raw: &[u8]) -> Vec<String> {
    raw.split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect()
}

fn parse_status_code(code: u8) -> Option<FileChangeKind> {
    match code {
        b'M' | b'T' => Some(FileChangeKind::Modified),
        b'A' => Some(FileChangeKind::Added),
        b'D' => Some(FileChangeKind::Deleted),
        b'R' | b'C' => Some(FileChangeKind::Renamed),
        b'U' => Some(FileChangeKind::Conflicted),
        b'?' => Some(FileChangeKind::Untracked),
        _ => None,
    }
}

pub(super) fn parse_porcelain_v2(raw: &[u8]) -> Result<WorkspaceGitStatus, GitError> {
    let mut branch: Option<String> = None;
    let mut detached_head = false;
    let mut upstream: Option<String> = None;
    let mut ahead = 0usize;
    let mut behind = 0usize;
    let mut files = Vec::new();
    let mut has_conflicts = false;

    let mut records = raw.split(|b| *b == 0);
    while let Some(record_bytes) = records.next() {
        if record_bytes.is_empty() {
            continue;
        }
        let record = String::from_utf8_lossy(record_bytes);
        if let Some(header) = record.strip_prefix("# ") {
            if let Some(head) = header.strip_prefix("branch.head ") {
                if head == "(detached)" {
                    detached_head = true;
                    branch = None;
                } else {
                    detached_head = false;
                    branch = Some(head.to_owned());
                }
            } else if let Some(up) = header.strip_prefix("branch.upstream ") {
                upstream = Some(up.to_owned());
            } else if let Some(ab) = header.strip_prefix("branch.ab ") {
                let mut parts = ab.split_whitespace();
                if let Some(a) = parts.next().and_then(|s| s.strip_prefix('+')) {
                    ahead = a.parse().unwrap_or(0);
                }
                if let Some(b) = parts.next().and_then(|s| s.strip_prefix('-')) {
                    behind = b.parse().unwrap_or(0);
                }
            }
        } else if record.starts_with("1 ") {
            let mut parts = record.splitn(9, ' ');
            let _tag = parts.next();
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(6).ok_or_else(|| {
                GitError::UnexpectedOutput(format!("malformed porcelain v2 line: {record}"))
            })?;
            let bytes = xy.as_bytes();
            let staged = bytes.first().copied().and_then(parse_status_code);
            let unstaged = bytes.get(1).copied().and_then(parse_status_code);
            files.push(FileChange {
                path: path.to_owned(),
                orig_path: None,
                staged,
                unstaged,
                conflicted: false,
            });
        } else if record.starts_with("2 ") {
            let mut parts = record.splitn(10, ' ');
            let _tag = parts.next();
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(7).ok_or_else(|| {
                GitError::UnexpectedOutput(format!("malformed porcelain v2 rename line: {record}"))
            })?;
            // Consume the NUL-terminated origPath that follows a type-2 entry in -z mode.
            let orig_path = records
                .next()
                .filter(|orig| !orig.is_empty())
                .map(|orig| String::from_utf8_lossy(orig).into_owned());
            let bytes = xy.as_bytes();
            let staged = bytes.first().copied().and_then(parse_status_code);
            let unstaged = bytes.get(1).copied().and_then(parse_status_code);
            files.push(FileChange {
                path: path.to_owned(),
                orig_path,
                staged,
                unstaged,
                conflicted: false,
            });
        } else if record.starts_with("u ") {
            let mut parts = record.splitn(11, ' ');
            let path = parts.nth(10).ok_or_else(|| {
                GitError::UnexpectedOutput(format!(
                    "malformed porcelain v2 unmerged line: {record}"
                ))
            })?;
            has_conflicts = true;
            files.push(FileChange {
                path: path.to_owned(),
                orig_path: None,
                staged: Some(FileChangeKind::Conflicted),
                unstaged: Some(FileChangeKind::Conflicted),
                conflicted: true,
            });
        } else if let Some(path) = record.strip_prefix("? ") {
            files.push(FileChange {
                path: path.to_owned(),
                orig_path: None,
                staged: None,
                unstaged: Some(FileChangeKind::Untracked),
                conflicted: false,
            });
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(WorkspaceGitStatus {
        branch,
        detached_head,
        upstream,
        remote_name: None,
        remote_url: None,
        ahead,
        behind,
        files,
        has_conflicts,
        is_merging: false,
    })
}

pub(super) fn parse_merge_tree_conflicts(raw: &[u8]) -> Vec<String> {
    let mut fields = raw.split(|b| *b == 0);
    // First NUL-terminated entry is the resulting tree OID.
    let _tree_oid = fields.next();
    let mut conflicts: Vec<String> = fields
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect();
    conflicts.sort();
    conflicts.dedup();
    conflicts
}

pub(super) fn parse_log_output(raw: &[u8]) -> Vec<CommitSummary> {
    let mut commits = Vec::new();
    for record in raw.split(|b| *b == 0) {
        let trimmed = record.strip_prefix(b"\n").unwrap_or(record);
        if trimmed.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(trimmed);
        let mut parts = text.split('\x1f');
        if let (Some(sha), Some(short_sha), Some(summary), Some(author), Some(date_iso)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) {
            commits.push(CommitSummary {
                sha: sha.to_owned(),
                short_sha: short_sha.to_owned(),
                summary: summary.to_owned(),
                author: author.to_owned(),
                date_iso: date_iso.to_owned(),
            });
        }
    }
    commits
}

pub(super) fn parse_branches(raw: &str) -> Vec<BranchInfo> {
    let mut branches = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let (Some(refname), Some(name), Some(head), Some(upstream), Some(commit_short)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let is_remote = refname.starts_with("refs/remotes/");
        if is_remote && refname.ends_with("/HEAD") {
            continue;
        }
        branches.push(BranchInfo {
            name: name.to_owned(),
            is_current: head == "*",
            is_remote,
            upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
            commit_short: commit_short.to_owned(),
        });
    }
    branches
}
