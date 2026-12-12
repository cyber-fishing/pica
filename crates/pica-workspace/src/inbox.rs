//! Quick Note Inbox directory management, atomic no-clobber note creation,
//! deterministic Inbox listing, Markdown title/heading extraction, and
//! crash-safe `Plan → Commit → Source Cleanup` Workspace handoff.
//!
//! Quick Notes live in a plain user-visible local folder (default
//! `~/Documents/Pica/Inbox`) structured identically to a Workspace, so pasted
//! images/audio/video/attachments immediately land in `<inbox>/.pica-assets/`.
//! When the user promotes a note into any Workspace, [`handoff_note_to_workspace`]
//! (and its backward-compatible wrapper [`migrate_note_to_workspace_with_options`])
//! walks the lossless `pica-markdown` CST, preflights all local references,
//! imports referenced media and local attachments into `<target>/.pica-assets/`
//! with SHA-256 deduplication and preserved provenance, updates the target
//! ledger, atomically creates the rewritten destination note with no-clobber
//! semantics, and only then removes the source note and cleans newly-orphaned
//! source vault assets.

mod handoff;
mod list;

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use pica_markdown::frontmatter::Frontmatter;
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree, outline};
use serde::{Deserialize, Serialize};

use crate::atomic;
use crate::error::WorkspaceError;

pub use self::handoff::{
    HandoffBlockingIssue, HandoffBlockingIssueKind, HandoffStage, HandoffStageHook,
    NoteHandoffOptions, NoteHandoffPlan, NoteMigrationReport, PlannedHandoffResource,
    TargetCollisionPolicy, commit_note_handoff, commit_note_handoff_with_hooks,
    handoff_note_to_workspace, handoff_note_to_workspace_with_hooks,
    migrate_note_to_workspace_with_options, plan_note_handoff,
};
pub use self::list::{InboxNoteEntry, list_inbox_notes, list_inbox_notes_cancellable};

/// Default bounded retry limit when atomically reserving non-colliding
/// timestamped or suffixed Markdown filenames (`stem.md`, `stem-2.md`, ...).
pub const DEFAULT_MAX_NAME_ATTEMPTS: u32 = 9_999;

/// Permissions given to newly created Inbox/handoff Markdown files on Unix.
#[cfg(unix)]
const NEW_NOTE_MODE: u32 = 0o644;

/// Result of atomically reserving and creating a new Quick Note file inside
/// an Inbox directory via [`create_quick_note_file`] or [`create_quick_note_file_at`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedInboxNote {
    /// Relative filename inside the Inbox root (e.g. `"2026-12-11-2036.md"` or
    /// `"2026-12-11-2036-2.md"`).
    pub rel_path: String,
    /// Canonical absolute path of the newly created file on disk.
    pub abs_path: PathBuf,
}

/// Platform default Quick Note Inbox directory (`~/Documents/Pica/Inbox`).
///
/// Honors `PICA_INBOX_DIR` when set (used by tests and custom launch scripts).
#[must_use]
pub fn default_inbox_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("PICA_INBOX_DIR")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let docs = home.join("Documents");
    if docs.is_dir() {
        docs.join("Pica").join("Inbox")
    } else {
        home.join("Pica").join("Inbox")
    }
}

/// Resolves the configured Inbox directory (empty string falls back to [`default_inbox_dir`]).
#[must_use]
pub fn resolve_inbox_dir(configured: &str) -> PathBuf {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        default_inbox_dir()
    } else {
        PathBuf::from(trimmed)
    }
}

pub(crate) fn local_note_stem() -> String {
    chrono::Local::now().format("%Y-%m-%d-%H%M").to_string()
}

/// Atomically creates a new empty Markdown file named in local time inside `inbox_dir`
/// (`YYYY-MM-DD-HHMM.md`, `-2.md`, `-3.md`, ...) using `OpenOptions::create_new(true)`
/// in a bounded retry loop.
///
/// Concurrent callers in the same minute never clobber or truncate each other's
/// notes, and suffix exhaustion returns [`WorkspaceError::AlreadyExists`] rather
/// than falling back to an unchecked filename.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `inbox_dir` cannot be created/canonicalized,
/// file creation fails with an I/O error, or all bounded suffix attempts collide.
pub fn create_quick_note_file(inbox_dir: &Path) -> Result<CreatedInboxNote, WorkspaceError> {
    create_unique_markdown_file_atomic(inbox_dir, &local_note_stem(), DEFAULT_MAX_NAME_ATTEMPTS)
}

/// Deterministic variant of [`create_quick_note_file`] that derives the UTC
/// `YYYY-MM-DD-HHMM` filename stem from `unix_secs`.
///
/// # Errors
///
/// As [`create_quick_note_file`].
pub fn create_quick_note_file_at(
    inbox_dir: &Path,
    unix_secs: u64,
) -> Result<CreatedInboxNote, WorkspaceError> {
    let stem = format_utc_note_stem(unix_secs);
    create_unique_markdown_file_atomic(inbox_dir, &stem, DEFAULT_MAX_NAME_ATTEMPTS)
}

pub(crate) fn create_unique_markdown_file_atomic(
    inbox_dir: &Path,
    stem: &str,
    max_attempts: u32,
) -> Result<CreatedInboxNote, WorkspaceError> {
    let (created, pending) = reserve_unique_markdown_file(inbox_dir, stem, max_attempts)?;
    pending.sync()?;
    Ok(created)
}

/// Claim an empty file immediately. The interactive editor can start accepting
/// input before sending the accompanying sync operation to its worker pool.
///
/// # Errors
///
/// Returns the creation and collision errors of [create_quick_note_file].
pub fn reserve_quick_note(
    inbox_dir: &Path,
) -> Result<(CreatedInboxNote, PendingNoteSync), WorkspaceError> {
    reserve_unique_markdown_file(inbox_dir, &local_note_stem(), DEFAULT_MAX_NAME_ATTEMPTS)
}

fn reserve_unique_markdown_file(
    inbox_dir: &Path,
    stem: &str,
    max_attempts: u32,
) -> Result<(CreatedInboxNote, PendingNoteSync), WorkspaceError> {
    let base = if stem.is_empty() { "note" } else { stem };
    if base == "."
        || base == ".."
        || base.contains(['/', '\\', '\0'])
        || base.chars().any(char::is_control)
    {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(base),
            reason: "invalid note filename stem",
        });
    }
    std::fs::create_dir_all(inbox_dir)
        .map_err(|source| WorkspaceError::from_io(inbox_dir, source))?;
    let canonical_dir = std::fs::canonicalize(inbox_dir)
        .map_err(|source| WorkspaceError::from_io(inbox_dir, source))?;

    let limit = max_attempts.max(1);
    let mut last_candidate = canonical_dir.join(format!("{base}.md"));
    for attempt in 1..=limit {
        let filename = format_numbered_filename(base, "md", attempt);
        let candidate = canonical_dir.join(&filename);
        last_candidate = candidate.clone();

        match create_empty_note(&candidate) {
            Ok(pending) => {
                return Ok((
                    CreatedInboxNote {
                        rel_path: filename,
                        abs_path: candidate,
                    },
                    pending,
                ));
            }
            Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(WorkspaceError::from_io(&candidate, source)),
        }
    }

    Err(WorkspaceError::AlreadyExists {
        path: last_candidate,
    })
}

/// Reserve a name without following an existing file or truncating a concurrent write.
pub(crate) fn create_empty_note(candidate: &Path) -> std::io::Result<PendingNoteSync> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(NEW_NOTE_MODE);
    }
    Ok(PendingNoteSync {
        file: opts.open(candidate)?,
        path: candidate.to_owned(),
    })
}

/// Flushes the originally reserved handle, even if an atomic save, rename or
/// another program has since replaced the path. A late error never removes it.
#[derive(Debug)]
#[must_use = "schedule the pending sync or call sync before returning"]
pub struct PendingNoteSync {
    file: std::fs::File,
    path: PathBuf,
}

impl PendingNoteSync {
    /// Sync the empty note and its parent directory.
    ///
    /// # Errors
    ///
    /// Returns the file sync error; directory sync is best effort.
    pub fn sync(self) -> Result<(), WorkspaceError> {
        self.file
            .sync_all()
            .map_err(|err| WorkspaceError::from_io(&self.path, err))?;
        if let Some(parent) = self.path.parent() {
            atomic::sync_directory(parent);
        }
        Ok(())
    }
}

/// Generates a clean, non-colliding timestamped Markdown filename inside `dir`
/// (for example `2026-12-10-1845.md` or `2026-12-10-1845-2.md`).
///
/// Prefer [`create_quick_note_file`] for atomic no-clobber creation on disk.
#[must_use]
pub fn next_quick_note_filename(dir: &Path) -> String {
    unique_markdown_filename(dir, &local_note_stem())
}

/// Produces a sanitized `.md` filename suggestion from a note's H1/frontmatter
/// title, falling back to `fallback` when the title has no usable characters.
#[must_use]
pub fn suggest_note_filename(title: Option<&str>, fallback: &str) -> String {
    let raw = title.unwrap_or("").trim();
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push('-');
                prev_space = true;
            }
        } else if ch.is_whitespace() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
        if cleaned.chars().count() >= 64 {
            break;
        }
    }
    let cleaned = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '-');
    if cleaned.is_empty() {
        if fallback.ends_with(".md") {
            fallback.to_owned()
        } else {
            format!("{fallback}.md")
        }
    } else if cleaned.ends_with(".md") {
        cleaned.to_owned()
    } else {
        format!("{cleaned}.md")
    }
}

/// Returns a non-colliding workspace-relative `.md` path inside `target_root`
/// given an optional target subdirectory (`""` = root) and desired filename.
///
/// Prefer [`handoff_note_to_workspace`] with [`TargetCollisionPolicy::AutoSuffix`]
/// for atomic no-clobber target reservation.
#[must_use]
pub fn unique_target_rel_path(target_root: &Path, target_dir: &str, filename: &str) -> String {
    let dir_clean = target_dir.trim().trim_matches('/');
    let base_name = Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("note.md");
    let stem = base_name
        .strip_suffix(".md")
        .or_else(|| base_name.strip_suffix(".markdown"))
        .unwrap_or(base_name);
    let abs_dir = if dir_clean.is_empty() {
        target_root.to_path_buf()
    } else {
        target_root.join(dir_clean)
    };
    let unique_name = unique_markdown_filename(&abs_dir, stem);
    if dir_clean.is_empty() {
        unique_name
    } else {
        format!("{dir_clean}/{unique_name}")
    }
}

fn unique_markdown_filename(dir: &Path, stem: &str) -> String {
    let base = if stem.is_empty() { "note" } else { stem };
    for attempt in 1..=u32::MAX {
        let candidate = format_numbered_filename(base, "md", attempt);
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{base}-1.md")
}

pub(crate) fn format_numbered_filename(stem: &str, extension: &str, attempt: u32) -> String {
    if attempt <= 1 {
        format!("{stem}.{extension}")
    } else {
        format!("{stem}-{attempt}.{extension}")
    }
}

fn format_utc_note_stem(unix_secs: u64) -> String {
    let (year, month, day, hour, minute) = civil_ymdhms_utc(unix_secs);
    format!("{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}")
}

/// Copy at most the first 4 KiB of a live buffer, ending on a UTF-8
/// boundary. Shared by the inbox, quick open and the move dialog.
#[must_use]
pub fn markdown_preview_prefix(text: &pica_buffer::Rope) -> String {
    const HEADER_BYTES: usize = 4096;
    let mut head = String::with_capacity(text.len().min(HEADER_BYTES));
    for chunk in text.chunks() {
        let end = chunk.floor_char_boundary(HEADER_BYTES - head.len());
        head.push_str(&chunk[..end]);
        if end < chunk.len() || head.len() == HEADER_BYTES {
            break;
        }
    }
    head
}

/// Extracts the primary display title of a Markdown note: YAML/TOML frontmatter
/// `title` if present, otherwise the first level-1 heading (`H1`).
///
/// Parses only a bounded opening prefix (~4 KiB, ignoring any leading UTF-8 BOM)
/// via the canonical `pica-markdown` CST so sidebars, launchers, and Quick Open
/// stay fast on large files while honoring Invariant #3.
#[must_use]
pub fn extract_markdown_title(content: &str) -> Option<String> {
    extract_markdown_summary(content, 0, 0).title
}

/// Title, first section names and short body preview derived together. Only
/// the requested fields are populated, so indexes need not retain previews.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkdownSummary {
    /// Frontmatter title, falling back to the first top-level H1.
    pub title: Option<String>,
    /// Headings in reading order (levels 1–4), excluding the repeated title.
    pub headings: Vec<String>,
    /// Initial body lines without frontmatter, code blocks or headings.
    pub preview: String,
}

/// Parse a single UTF-8-safe 4 KiB prefix for a note card or Quick Open row.
#[must_use]
pub fn extract_markdown_summary(
    content: &str,
    max_headings: usize,
    max_lines: usize,
) -> MarkdownSummary {
    let (text, tree) = parse_bounded_prefix(content, 4096);
    let mut title = frontmatter_title(&tree, text);
    let mut headings = Vec::new();
    if max_headings > 0 || title.is_none() {
        for item in outline(&tree, text) {
            if item.title.is_empty() {
                continue;
            }
            if item.level == 1 && title.is_none() {
                title = Some(item.title);
            } else if (1..=4).contains(&item.level)
                && headings.len() < max_headings
                && title.as_deref() != Some(item.title.as_str())
            {
                headings.push(item.title);
            }
            if title.is_some() && headings.len() >= max_headings {
                break;
            }
        }
    }
    let preview = if max_lines > 0 {
        preview_from_tree(&tree, text, max_lines)
    } else {
        String::new()
    };
    MarkdownSummary {
        title,
        headings,
        preview,
    }
}

fn frontmatter_title(tree: &SyntaxTree, text: &str) -> Option<String> {
    if let Some(first) = tree.top_level_block(0)
        && let Some(fm) = Frontmatter::read(text, &first)
        && let Some(map) = fm.metadata()
        && let Some(title) = map.get("title").and_then(serde_json::Value::as_str)
    {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Extracts up to `limit` top-level Markdown headings (`(level 1..=4, title)`)
/// via a bounded-prefix `pica-markdown` CST parse for Quick Open heading search
/// and preview.
#[must_use]
pub fn extract_markdown_headings(content: &str, limit: usize) -> Vec<(u8, String)> {
    if limit == 0 {
        return Vec::new();
    }
    let (text, tree) = parse_bounded_prefix(content, 32_768);
    outline(&tree, text)
        .into_iter()
        .filter(|item| (1..=4).contains(&item.level) && !item.title.is_empty())
        .take(limit)
        .map(|item| (item.level, item.title))
        .collect()
}

/// Extracts a concise plain-text preview snippet (up to `max_lines` non-empty
/// body lines after optional frontmatter, skipping headings and code blocks so
/// Quick Open's preview never triple-duplicates titles) via a bounded-prefix
/// `pica-markdown` CST parse.
#[must_use]
pub fn extract_markdown_preview(content: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let (text, tree) = parse_bounded_prefix(content, 4096);
    preview_from_tree(&tree, text, max_lines)
}

fn preview_from_tree(tree: &SyntaxTree, source: &str, max_lines: usize) -> String {
    let mut out = String::new();
    let mut lines = 0;
    let mut gap = false;
    for index in 0..tree.top_level_count() {
        let Some(block) = tree.top_level_block(index) else {
            continue;
        };
        if block.kind() == SyntaxKind::BlankLines {
            gap = true;
            continue;
        }
        let text = pica_markdown::block_preview_text(tree, source, &block);
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if lines > 0 {
                out.push_str(if gap { "\n\n" } else { "\n" });
            }
            out.extend(line.chars().take(120));
            gap = false;
            lines += 1;
            if lines >= max_lines {
                return out;
            }
        }
    }
    out
}

fn parse_bounded_prefix(content: &str, max_bytes: usize) -> (&str, SyntaxTree) {
    let without_bom = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let slice = prefix_at_char_boundary(without_bom, max_bytes);
    let tree = SyntaxTree::parse(slice, DialectFlags::pica());
    (slice, tree)
}

fn prefix_at_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

/// Howard Hinnant's civil calendar conversion (UTC) without pulling in extra crates.
fn civil_ymdhms_utc(unix_secs: u64) -> (i64, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let rem = (unix_secs % 86_400) as u32;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32, hour, minute)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::AssetStore;
    use crate::{MANAGED_MEDIA_DIR, sandbox};

    /// Minimal valid 1×1 RGBA PNG (zero external test dependencies).
    const TINY_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn extract_title_prefers_frontmatter_then_h1_and_skips_code_fences() {
        let fm = "---\ntitle: \"光谱分析笔记\"\n---\n\n# 另一标题\n";
        assert_eq!(extract_markdown_title(fm).as_deref(), Some("光谱分析笔记"));

        let bom_fm = "\u{FEFF}---\r\ntitle: \"BOM 标题\"\r\n---\r\n\r\n正文。\r\n";
        assert_eq!(extract_markdown_title(bom_fm).as_deref(), Some("BOM 标题"));

        let h1 = "```md\n# 代码块里的假标题\n```\n\n# **真正的一级标题**\n\n正文内容。\n";
        assert_eq!(
            extract_markdown_title(h1).as_deref(),
            Some("真正的一级标题")
        );

        let headings = extract_markdown_headings("# 一级\n\n## 二级\n\n### 三级\n", 10);
        assert_eq!(
            headings,
            vec![
                (1, "一级".to_owned()),
                (2, "二级".to_owned()),
                (3, "三级".to_owned()),
            ]
        );

        let math_title = "# 02 — $x86-64$ 汇编 ($O(1)$) 与 $100 预算\n\n## 第一节\n\n```rust\nlet x = 1;\n```\n\n这里是真正的正文导语。\n";
        assert_eq!(
            extract_markdown_title(math_title).as_deref(),
            Some("02 — x86-64 汇编 (O(1)) 与 $100 预算")
        );
        assert_eq!(
            extract_markdown_preview(math_title, 4),
            "这里是真正的正文导语。"
        );

        let toml_fm = "+++\ntitle = \"TOML 笔记\"\n+++\n\n    indented code\n\n第一段正文。\n\n第二段正文。\n";
        assert_eq!(
            extract_markdown_title(toml_fm).as_deref(),
            Some("TOML 笔记")
        );
        assert_eq!(
            extract_markdown_preview(toml_fm, 4),
            "第一段正文。\n\n第二段正文。"
        );
    }

    #[test]
    fn atomic_creation_returns_structured_error_when_bounded_retries_exhaust() {
        let temp = tempfile::tempdir().expect("tempdir");
        let inbox = temp.path().join("inbox");
        let first = create_unique_markdown_file_atomic(&inbox, "2026-12-11-2036", 3).expect("1");
        let second = create_unique_markdown_file_atomic(&inbox, "2026-12-11-2036", 3).expect("2");
        let third = create_unique_markdown_file_atomic(&inbox, "2026-12-11-2036", 3).expect("3");
        assert_eq!(first.rel_path, "2026-12-11-2036.md");
        assert_eq!(second.rel_path, "2026-12-11-2036-2.md");
        assert_eq!(third.rel_path, "2026-12-11-2036-3.md");

        std::fs::write(&first.abs_path, "keep-1").expect("seed 1");
        std::fs::write(&second.abs_path, "keep-2").expect("seed 2");
        std::fs::write(&third.abs_path, "keep-3").expect("seed 3");

        let exhausted = create_unique_markdown_file_atomic(&inbox, "2026-12-11-2036", 3);
        assert!(
            matches!(exhausted, Err(WorkspaceError::AlreadyExists { .. })),
            "expected structured AlreadyExists error on exhaustion, got {exhausted:?}"
        );
        assert!(
            !inbox.join("2026-12-11-2036-copy.md").exists(),
            "must never fall back to unchecked -copy.md"
        );
        assert_eq!(
            std::fs::read_to_string(&first.abs_path).expect("read 1"),
            "keep-1"
        );
        assert_eq!(
            std::fs::read_to_string(&second.abs_path).expect("read 2"),
            "keep-2"
        );
        assert_eq!(
            std::fs::read_to_string(&third.abs_path).expect("read 3"),
            "keep-3"
        );
    }

    #[test]
    fn migrate_note_copies_dedups_rewrites_links_and_cleans_inbox_orphans() {
        let temp = tempfile::tempdir().expect("tempdir");
        let inbox = temp.path().join("inbox");
        let target = temp.path().join("wiki");
        std::fs::create_dir_all(&inbox).expect("inbox");
        std::fs::create_dir_all(&target).expect("target");

        // Store a pasted image inside inbox/.pica-assets/ using AssetStore.
        let canonical_inbox = std::fs::canonicalize(&inbox).expect("canonical inbox");
        let note_wp = sandbox::resolve(&canonical_inbox, "2026-12-10-1830.md").expect("wp");
        let inbox_store = AssetStore::new(&inbox, MANAGED_MEDIA_DIR).expect("inbox store");
        let stored = inbox_store
            .import_bytes(&note_wp, TINY_PNG)
            .expect("store image");

        let md = format!(
            "# 随手灵感\n\n贴图：![架构图]({})\n\n```md\n![代码里不动]({})\n```\n",
            stored.destination, stored.destination
        );
        std::fs::write(inbox.join("2026-12-10-1830.md"), &md).expect("write note");

        let report = migrate_note_to_workspace_with_options(
            &inbox,
            "2026-12-10-1830.md",
            None,
            &target,
            "10-计算机/notes/随手灵感.md",
            true,
            true,
        )
        .expect("migrate note");

        assert_eq!(report.target_rel_path, "10-计算机/notes/随手灵感.md");
        assert_eq!(report.migrated_media, 1);
        assert_eq!(report.rewritten_links, 1);
        assert!(report.removed_source);
        assert_eq!(report.cleaned_source_orphans, 1);
        assert!(report.source_cleanup_warning.is_none());
        assert!(!inbox.join("2026-12-10-1830.md").exists());

        let migrated_md = std::fs::read_to_string(&report.target_abs_path).expect("read target");
        assert!(
            migrated_md.contains("![架构图](../../.pica-assets/images/"),
            "rewritten link must navigate cleanly from nested dir: {migrated_md}"
        );
        assert!(
            migrated_md.contains(&format!("![代码里不动]({})", stored.destination)),
            "code fence links must stay untouched"
        );
    }
}
