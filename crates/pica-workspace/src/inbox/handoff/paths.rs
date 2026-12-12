use std::path::{Component, Path, PathBuf};

use super::super::{DEFAULT_MAX_NAME_ATTEMPTS, format_numbered_filename};
use super::{HandoffBlockingIssue, HandoffBlockingIssueKind, TargetCollisionPolicy};
use crate::error::WorkspaceError;
use crate::path::{WorkspacePath, markdown_name_parts};
use crate::sandbox;
use crate::uri::decode_link_component_lossy;

pub(super) fn normalize_target_dir(raw: &str) -> Result<String, WorkspaceError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with('/') {
        return Err(WorkspaceError::OutsideWorkspace {
            path: PathBuf::from(raw),
        });
    }
    if trimmed.contains(['\\', '\0']) || trimmed.chars().any(char::is_control) {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "target subdirectory contains invalid characters",
        });
    }
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => {
                return Err(WorkspaceError::InvalidPath {
                    path: PathBuf::from(raw),
                    reason: "target subdirectory contains empty or `.` components",
                });
            }
            ".." => {
                return Err(WorkspaceError::OutsideWorkspace {
                    path: PathBuf::from(raw),
                });
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

pub(super) fn split_target_filename(raw: &str) -> Result<(String, String), WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.chars().any(char::is_control)
    {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "invalid target Markdown filename",
        });
    }
    if let Some((stem, ext)) = markdown_name_parts(trimmed) {
        if stem.is_empty() {
            return Err(WorkspaceError::InvalidPath {
                path: PathBuf::from(raw),
                reason: "target Markdown filename has an empty stem",
            });
        }
        Ok((stem.to_owned(), ext.to_owned()))
    } else {
        Ok((trimmed.to_owned(), "md".to_owned()))
    }
}

pub(super) fn normalize_rel_path_lexical(raw: &str) -> Result<String, WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\\', '\0']) || trimmed.chars().any(char::is_control)
    {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "invalid target path",
        });
    }
    if trimmed.starts_with('/') {
        return Err(WorkspaceError::OutsideWorkspace {
            path: PathBuf::from(raw),
        });
    }
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => {
                return Err(WorkspaceError::InvalidPath {
                    path: PathBuf::from(raw),
                    reason: "target path contains empty or `.` components",
                });
            }
            ".." => {
                return Err(WorkspaceError::OutsideWorkspace {
                    path: PathBuf::from(raw),
                });
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

pub(super) fn compose_target_rel(dir: &str, stem: &str, ext: &str, attempt: u32) -> String {
    let filename = format_numbered_filename(stem, ext, attempt);
    if dir.is_empty() {
        filename
    } else {
        format!("{dir}/{filename}")
    }
}

pub(super) fn select_initial_target_rel(
    target_root: &Path,
    target_root_exists: bool,
    target_dir: &str,
    stem: &str,
    ext: &str,
    policy: TargetCollisionPolicy,
) -> Result<(String, u32), WorkspaceError> {
    let first_rel = compose_target_rel(target_dir, stem, ext, 1);
    if !target_root_exists {
        return Ok((first_rel, 1));
    }

    match policy {
        TargetCollisionPolicy::FailIfExists => {
            let wp = sandbox::resolve(target_root, &first_rel)?;
            let abs = sandbox::check_real(target_root, &wp, Path::new(wp.as_str()))?;
            if abs.exists() {
                return Err(WorkspaceError::AlreadyExists { path: abs });
            }
            Ok((wp.as_str().to_owned(), 1))
        }
        TargetCollisionPolicy::AutoSuffix => {
            let mut last_abs = target_root.join(&first_rel);
            for attempt in 1..=DEFAULT_MAX_NAME_ATTEMPTS {
                let candidate_rel = compose_target_rel(target_dir, stem, ext, attempt);
                let wp = sandbox::resolve(target_root, &candidate_rel)?;
                let abs = sandbox::check_real(target_root, &wp, Path::new(wp.as_str()))?;
                last_abs = abs.clone();
                if !abs.exists() {
                    return Ok((wp.as_str().to_owned(), attempt));
                }
            }
            Err(WorkspaceError::AlreadyExists { path: last_abs })
        }
    }
}

pub(super) fn path_escapes_root(note: &WorkspacePath, raw_path: &str) -> bool {
    let decoded = decode_link_component_lossy(raw_path);
    let (mut depth, rel) = if let Some(from_root) = decoded.strip_prefix('/') {
        (0usize, from_root)
    } else {
        let base_depth = note.parent().map_or(0, |p| p.components().count());
        (base_depth, decoded.as_str())
    };
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return true,
        }
    }
    false
}

pub(super) fn extract_raw_suffix<'a>(raw_slice: &'a str, fallback_suffix: &'a str) -> &'a str {
    if fallback_suffix.is_empty() {
        return "";
    }
    let bytes = raw_slice.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 1 < bytes.len() {
            index += 2;
            continue;
        }
        if matches!(bytes[index], b'?' | b'#') {
            return &raw_slice[index..];
        }
        index += 1;
    }
    fallback_suffix
}

pub(super) fn blocking_issue_to_error(issue: &HandoffBlockingIssue) -> WorkspaceError {
    let path = PathBuf::from(&issue.destination);
    match issue.kind {
        HandoffBlockingIssueKind::MissingLocalFile => WorkspaceError::NotFound { path },
        HandoffBlockingIssueKind::EscapesSourceRoot => WorkspaceError::OutsideWorkspace { path },
        HandoffBlockingIssueKind::NotAFile => WorkspaceError::NotAFile { path },
        HandoffBlockingIssueKind::UnsupportedLocalReference => WorkspaceError::InvalidPath {
            path,
            reason: "local reference points to another Markdown note in the source workspace",
        },
        HandoffBlockingIssueKind::InvalidAsset | HandoffBlockingIssueKind::UnreadableAsset => {
            WorkspaceError::Io {
                path,
                source: std::io::Error::other(issue.message.clone()),
            }
        }
    }
}
