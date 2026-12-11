//! Deterministic flat listing of Markdown notes in a Quick Note Inbox folder.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{extract_markdown_preview, extract_markdown_title};
use crate::error::WorkspaceError;
use crate::path::{is_markdown_name, markdown_name_parts};
use crate::scan::ScanCancel;
use crate::{
    ARTIFACT_LEDGER_FILE, GLOSSARY_VAULT_DIR, LINT_CONFIG_FILE, MANAGED_MEDIA_DIR,
    MEDIA_LEDGER_FILE, PUBLISH_STATE_DIR, SIDECAR_COMMENTS_DIR, SIDECAR_META_DIR, SITE_CONFIG_FILE,
    WORKSPACE_CACHE_DIR,
};

/// Maximum prefix read per Inbox note when extracting display title and preview
/// (4 KiB body + optional 3-byte UTF-8 BOM).
const INBOX_METADATA_PREFIX_BYTES: u64 = 4096 + 3;

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Metadata for one Markdown note in the Quick Note Inbox, suitable for
/// deterministic sorting and virtualized UI list rendering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxNoteEntry {
    /// Normalized relative path inside the Inbox root (forward slashes, e.g.
    /// `"2026-12-11-2036.md"` or `"scratch/idea.md"`).
    pub rel_path: String,
    /// Canonical absolute path of the note on disk.
    pub abs_path: PathBuf,
    /// File basename (e.g. `"2026-12-11-2036.md"`).
    pub file_name: String,
    /// Extracted display title from YAML/TOML frontmatter `title` or first H1
    /// via bounded `pica-markdown` CST parse, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Ready-to-render display label: `title` when present, otherwise the
    /// Markdown filename stem (never renames files on disk).
    pub display_title: String,
    /// Concise plain-text body preview snippet (up to 2 lines), if any.
    pub preview: String,
    /// Last modification time in Unix milliseconds.
    pub modified_ms: u64,
    /// Last modification time in Unix seconds.
    pub modified_secs: u64,
    /// Exact byte size on disk.
    pub bytes: u64,
    /// `true` when the note is empty or contains only whitespace (ignoring an
    /// optional leading UTF-8 BOM).
    pub is_empty: bool,
}

/// Deterministically flat-lists Markdown notes inside `inbox_dir`.
///
/// - Strictly excludes `.pica-assets`, `.pica-meta`, `.pica-comments`,
///   `.pica-cache`, ledger files, temporary save files, and all hidden
///   dot-prefixed bookkeeping entries.
/// - Returns `Ok(Vec::new())` when `inbox_dir` does not exist yet.
/// - Sorts by OS modification time descending, breaking ties by normalized
///   relative path ascending.
/// - Extracts frontmatter/H1 display title and short preview via a bounded
///   `pica-markdown` CST parse without ever modifying or renaming files.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `inbox_dir` exists but is not a directory or
/// cannot be read/canonicalized.
pub fn list_inbox_notes(inbox_dir: &Path) -> Result<Vec<InboxNoteEntry>, WorkspaceError> {
    list_inbox_notes_cancellable(inbox_dir, &ScanCancel::new())
}

/// Cancellable variant of [`list_inbox_notes`] for non-blocking background UI
/// Inbox scans.
///
/// # Errors
///
/// Returns [`WorkspaceError::Cancelled`] if `cancel` triggers mid-scan, or
/// [`WorkspaceError`] if `inbox_dir` cannot be inspected.
pub fn list_inbox_notes_cancellable(
    inbox_dir: &Path,
    cancel: &ScanCancel,
) -> Result<Vec<InboxNoteEntry>, WorkspaceError> {
    if cancel.is_cancelled() {
        return Err(WorkspaceError::Cancelled);
    }
    match std::fs::metadata(inbox_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(WorkspaceError::InvalidPath {
                path: inbox_dir.to_path_buf(),
                reason: "inbox path is not a directory",
            });
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(WorkspaceError::from_io(inbox_dir, source)),
    }

    let root = std::fs::canonicalize(inbox_dir)
        .map_err(|source| WorkspaceError::from_io(inbox_dir, source))?;

    let mut stack: Vec<(PathBuf, String)> = vec![(root.clone(), String::new())];
    let mut collected: Vec<(SystemTime, InboxNoteEntry)> = Vec::new();

    while let Some((dir_abs, rel_prefix)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(WorkspaceError::Cancelled);
        }
        let read_dir = match std::fs::read_dir(&dir_abs) {
            Ok(rd) => rd,
            Err(source) if dir_abs == root => {
                return Err(WorkspaceError::from_io(&dir_abs, source));
            }
            Err(_) => continue,
        };

        for entry_res in read_dir {
            if cancel.is_cancelled() {
                return Err(WorkspaceError::Cancelled);
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if is_excluded_inbox_name(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let rel_path = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };

            if file_type.is_symlink() {
                // Never descend symlinked directories; admit symlinked Markdown files only
                // when their real target stays inside `root` and outside excluded subtrees.
                let Ok(real) = std::fs::canonicalize(&path) else {
                    continue;
                };
                if !is_admitted_real_target(&root, &real) {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&real) else {
                    continue;
                };
                if !meta.is_file() || !is_markdown_name(&name) {
                    continue;
                }
                if let Some(item) = build_inbox_entry(rel_path, real, name, &meta) {
                    collected.push(item);
                }
            } else if file_type.is_dir() {
                stack.push((path, rel_path));
            } else if file_type.is_file() && is_markdown_name(&name) {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if let Some(item) = build_inbox_entry(rel_path, path, name, &meta) {
                    collected.push(item);
                }
            }
        }
    }

    collected.sort_by(|(a_mtime, a_entry), (b_mtime, b_entry)| {
        b_mtime
            .cmp(a_mtime)
            .then_with(|| a_entry.rel_path.cmp(&b_entry.rel_path))
    });

    Ok(collected.into_iter().map(|(_, entry)| entry).collect())
}

fn is_excluded_inbox_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".tmp") || lower.ends_with(".part") {
        return true;
    }
    name.eq_ignore_ascii_case(MANAGED_MEDIA_DIR)
        || name.eq_ignore_ascii_case(SIDECAR_META_DIR)
        || name.eq_ignore_ascii_case(SIDECAR_COMMENTS_DIR)
        || name.eq_ignore_ascii_case(WORKSPACE_CACHE_DIR)
        || name.eq_ignore_ascii_case(GLOSSARY_VAULT_DIR)
        || name.eq_ignore_ascii_case(PUBLISH_STATE_DIR)
        || name.eq_ignore_ascii_case(MEDIA_LEDGER_FILE)
        || name.eq_ignore_ascii_case(ARTIFACT_LEDGER_FILE)
        || name.eq_ignore_ascii_case(SITE_CONFIG_FILE)
        || name.eq_ignore_ascii_case(LINT_CONFIG_FILE)
        || lower == ".git"
}

fn is_admitted_real_target(root: &Path, real: &Path) -> bool {
    let Ok(rel) = real.strip_prefix(root) else {
        return false;
    };
    let mut has_component = false;
    for component in rel.components() {
        let Some(part) = component.as_os_str().to_str() else {
            return false;
        };
        if is_excluded_inbox_name(part) {
            return false;
        }
        has_component = true;
    }
    has_component
}

fn build_inbox_entry(
    rel_path: String,
    abs_path: PathBuf,
    file_name: String,
    meta: &std::fs::Metadata,
) -> Option<(SystemTime, InboxNoteEntry)> {
    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
    let duration = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    let modified_secs = duration.as_secs();
    let modified_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    let bytes = meta.len();

    let (title, preview, is_empty) = if bytes == 0 {
        (None, String::new(), true)
    } else if let Some((prefix, raw_len)) = read_bounded_utf8_prefix(&abs_path) {
        let is_empty = bytes <= raw_len as u64 && prefix.trim().is_empty();
        let title = extract_markdown_title(&prefix);
        let preview = extract_markdown_preview(&prefix, 2);
        (title, preview, is_empty)
    } else {
        (None, String::new(), false)
    };

    let stem = markdown_name_parts(&file_name)
        .map(|(stem, _)| stem.to_owned())
        .unwrap_or_else(|| file_name.clone());
    let display_title = title.clone().unwrap_or(stem);

    Some((
        modified,
        InboxNoteEntry {
            rel_path,
            abs_path,
            file_name,
            title,
            display_title,
            preview,
            modified_ms,
            modified_secs,
            bytes,
            is_empty,
        },
    ))
}

fn read_bounded_utf8_prefix(path: &Path) -> Option<(String, usize)> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(INBOX_METADATA_PREFIX_BYTES as usize);
    file.take(INBOX_METADATA_PREFIX_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    let raw_len = buf.len();
    let body = buf.strip_prefix(UTF8_BOM).unwrap_or(&buf);
    match std::str::from_utf8(body) {
        Ok(text) => Some((text.to_owned(), raw_len)),
        Err(err) if err.error_len().is_none() => {
            // Bounded read ended inside a multi-byte UTF-8 scalar; keep the valid prefix.
            std::str::from_utf8(&body[..err.valid_up_to()])
                .ok()
                .map(|text| (text.to_owned(), raw_len))
        }
        Err(_) => None,
    }
}
