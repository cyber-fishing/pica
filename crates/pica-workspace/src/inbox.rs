//! Quick Note Inbox directory management, Markdown title/heading extraction,
//! and lossless note-plus-media migration into a target Workspace.
//!
//! Quick Notes live in a plain user-visible local folder (default
//! `~/Documents/Pica/Inbox`) structured identically to a Workspace, so pasted
//! images/audio/video immediately land in `<inbox>/.pica-assets/`. When the
//! user promotes a note into any Workspace, [`migrate_note_to_workspace`]
//! walks the lossless `pica-markdown` CST, imports every referenced local
//! media file into `<target>/.pica-assets/` with SHA-256 deduplication,
//! rewrites all links relative to the destination note, writes the destination
//! atomically, removes the source note when requested, and cleans orphaned
//! media from the source Inbox.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};
use serde::{Deserialize, Serialize};

use crate::asset::collect::{
    DestinationSpan, collect_destination_spans, resolve_local_wp, split_local_destination,
};
use crate::asset::{
    AssetImportMeta, AssetOrigin, AssetStore, ImportHooks, is_importable_media_path,
};
use crate::error::WorkspaceError;
use crate::session::WorkspaceConfig;
use crate::{MANAGED_MEDIA_DIR, atomic, sandbox};

/// Summary returned by [`migrate_note_to_workspace`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteMigrationReport {
    /// Final workspace-relative path written inside the target workspace.
    pub target_rel_path: String,
    /// Absolute filesystem path written inside the target workspace.
    pub target_abs_path: PathBuf,
    /// Number of referenced media files imported into target `.pica-assets/`.
    pub migrated_media: usize,
    /// Number of media files deduplicated against hashes already in target `.pica-assets/`.
    pub deduplicated_media: usize,
    /// Number of Markdown/HTML media links rewritten to target relative paths.
    pub rewritten_links: usize,
    /// Number of orphaned media files cleaned from the source Inbox after removal.
    pub cleaned_source_orphans: usize,
    /// Whether the original source note was removed after successful migration.
    pub removed_source: bool,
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

/// Generates a clean, non-colliding timestamped Markdown filename inside `dir`
/// (for example `2026-12-10-1845.md` or `2026-12-10-1845-2.md`).
#[must_use]
pub fn next_quick_note_filename(dir: &Path) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (year, month, day, hour, minute) = civil_ymdhms_utc(secs);
    let stem = format!("{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}");
    unique_markdown_filename(dir, &stem)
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
    let first = format!("{base}.md");
    if !dir.join(&first).exists() {
        return first;
    }
    for n in 2..=9_999 {
        let candidate = format!("{base}-{n}.md");
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{base}-copy.md")
}

/// Extracts the primary display title of a Markdown note: YAML frontmatter
/// `title:` if present, otherwise the first ATX `# ` heading (`H1`).
///
/// Fast linear scan (reads only the opening ~4 KiB) so sidebars, launchers,
/// and Quick Open can display human-readable note titles without full AST parses.
#[must_use]
pub fn extract_markdown_title(content: &str) -> Option<String> {
    let slice = prefix_at_char_boundary(content, 4096);
    let mut lines = slice.lines().peekable();

    // 1. Optional YAML frontmatter `title:`
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        let _ = lines.next();
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if trimmed == "---" || trimmed == "..." {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("title:") {
                let val = rest.trim().trim_matches(|c| c == '"' || c == '\'').trim();
                if !val.is_empty() {
                    return Some(val.to_owned());
                }
            }
        }
    }

    // 2. First `# H1` heading outside fenced code blocks
    let mut in_fence = false;
    for line in lines {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let title = clean_heading_text(rest);
            if !title.is_empty() {
                return Some(title);
            }
        }
    }
    None
}

/// Extracts up to `limit` Markdown headings (`(level 1..=4, title)`) outside
/// fenced code blocks for Quick Open heading search and preview.
#[must_use]
pub fn extract_markdown_headings(content: &str, limit: usize) -> Vec<(u8, String)> {
    let mut out = Vec::new();
    if limit == 0 {
        return out;
    }
    let slice = prefix_at_char_boundary(content, 32_768);
    let mut lines = slice.lines().peekable();
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        let _ = lines.next();
        for line in lines.by_ref() {
            let t = line.trim();
            if t == "---" || t == "..." {
                break;
            }
        }
    }
    let mut in_fence = false;
    for line in lines {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=4).contains(&hashes)
            && trimmed
                .as_bytes()
                .get(hashes)
                .is_some_and(|&b| b == b' ' || b == b'\t')
        {
            let title = clean_heading_text(&trimmed[hashes..]);
            if !title.is_empty() {
                out.push((hashes as u8, title));
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    out
}

/// Extracts a concise plain-text preview snippet (up to `max_lines` non-empty
/// body lines after optional frontmatter, skipping ATX headings and fenced code
/// delimiters so Quick Open's preview never triple-duplicates titles).
#[must_use]
pub fn extract_markdown_preview(content: &str, max_lines: usize) -> String {
    let slice = prefix_at_char_boundary(content, 4096);
    let mut lines = slice.lines().peekable();
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        let _ = lines.next();
        for line in lines.by_ref() {
            let t = line.trim();
            if t == "---" || t == "..." {
                break;
            }
        }
    }
    let mut collected = Vec::new();
    let mut in_fence = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes)
            && trimmed
                .as_bytes()
                .get(hashes)
                .is_some_and(|&b| b == b' ' || b == b'\t')
        {
            continue;
        }
        if trimmed.is_empty() {
            if !collected.is_empty() && collected.last().is_some_and(|s: &String| !s.is_empty()) {
                collected.push(String::new());
            }
            continue;
        }
        collected.push(trimmed.chars().take(120).collect());
        if collected.len() >= max_lines {
            break;
        }
    }
    collected.join("\n").trim().to_owned()
}

fn clean_heading_text(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('#').trim();
    // Strip common inline Markdown & balanced inline-LaTeX wrappers so titles read cleanly in navigation.
    let cleaned = trimmed.replace("**", "").replace("__", "").replace('`', "");
    strip_inline_math_delimiters(&cleaned).trim().to_owned()
}

fn strip_inline_math_delimiters(input: &str) -> String {
    if !input.contains('$') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
            if i + 1 < bytes.len() && bytes[i + 1] == b'$' {
                // Skip `$$...$$` delimiter tokens while keeping inner formula readable.
                if let Some(rel_end) = input[i + 2..].find("$$") {
                    let inner = input[i + 2..i + 2 + rel_end].trim();
                    out.push_str(inner);
                    i += 2 + rel_end + 2;
                    continue;
                }
            } else if let Some(rel_end) = input[i + 1..].find('$') {
                let inner = &input[i + 1..i + 1 + rel_end];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                {
                    out.push_str(inner);
                    i += 1 + rel_end + 1;
                    continue;
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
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

/// Migrates one Markdown note together with every referenced local media file
/// (images, audio, video — whether already inside `source_root/.pica-assets/`
/// or stored relative beside the note) into `target_root/<target_rel>`.
///
/// - Imports every referenced media asset into `target_root/.pica-assets/`
///   using content-addressed SHA-256 deduplication and ledger provenance.
/// - Rewrites every Markdown/HTML media destination span losslessly via the
///   `pica-markdown` CST (code blocks & inline code stay untouched).
/// - Atomically writes the destination note (creating parent directories).
/// - When `remove_source` is `true`, removes `source_root/<source_rel>` and
///   runs `gc_media_vault` on `source_root` (0s grace) so no orphaned media
///   stays behind in the source Inbox.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if source/target paths are invalid, the target
/// file already exists, media import fails, or writing the destination fails.
pub fn migrate_note_to_workspace(
    source_root: &Path,
    source_rel: &str,
    markdown_override: Option<&str>,
    target_root: &Path,
    target_rel: &str,
    remove_source: bool,
) -> Result<NoteMigrationReport, WorkspaceError> {
    migrate_note_to_workspace_with_options(
        source_root,
        source_rel,
        markdown_override,
        target_root,
        target_rel,
        remove_source,
        remove_source,
    )
}

/// Like [`migrate_note_to_workspace`], allowing callers to control separately
/// whether orphaned vault assets inside `source_root/.pica-assets/` referenced
/// by this note are cleaned up (`clean_source_vault` = `true` for Quick-Note
/// Inbox, `false` when moving a standalone `SingleFile` out of an arbitrary user
/// folder such as `~/Desktop`).
pub fn migrate_note_to_workspace_with_options(
    source_root: &Path,
    source_rel: &str,
    markdown_override: Option<&str>,
    target_root: &Path,
    target_rel: &str,
    remove_source: bool,
    clean_source_vault: bool,
) -> Result<NoteMigrationReport, WorkspaceError> {
    let canonical_source_root = std::fs::canonicalize(source_root)
        .map_err(|source| WorkspaceError::from_io(source_root, source))?;
    std::fs::create_dir_all(target_root)
        .map_err(|source| WorkspaceError::from_io(target_root, source))?;
    let canonical_target_root = std::fs::canonicalize(target_root)
        .map_err(|source| WorkspaceError::from_io(target_root, source))?;

    let source_wp = sandbox::resolve(&canonical_source_root, source_rel)?;
    let target_wp = sandbox::resolve(&canonical_target_root, target_rel)?;
    let source_abs = sandbox::check_real(
        &canonical_source_root,
        &source_wp,
        Path::new(source_wp.as_str()),
    )?;
    let target_abs = sandbox::check_real(
        &canonical_target_root,
        &target_wp,
        Path::new(target_wp.as_str()),
    )?;

    if target_abs.exists() {
        return Err(WorkspaceError::AlreadyExists { path: target_abs });
    }

    let source_text = match markdown_override {
        Some(text) => text.to_owned(),
        None => std::fs::read_to_string(&source_abs)
            .map_err(|source| WorkspaceError::from_io(&source_abs, source))?,
    };

    // Parse lossless CST and locate every local media destination span.
    let rope = Rope::from(source_text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let mut spans: Vec<DestinationSpan> = Vec::new();
    collect_destination_spans(&tree, &rope, &source_text, &mut spans);

    let store = AssetStore::new(&canonical_target_root, MANAGED_MEDIA_DIR).map_err(|err| {
        WorkspaceError::Io {
            path: canonical_target_root.join(MANAGED_MEDIA_DIR),
            source: std::io::Error::other(err.to_string()),
        }
    })?;

    // Deduplicate imports per distinct canonical source file inside this migration.
    let mut imported_cache: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut source_vault_media_rels: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut migrated_media = 0usize;
    let mut deduplicated_media = 0usize;

    for span in spans {
        let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
            continue;
        };
        let Some(media_wp) = resolve_local_wp(&source_wp, path_part) else {
            continue;
        };
        let Ok(canonical_media) = sandbox::check_real(
            &canonical_source_root,
            &media_wp,
            Path::new(media_wp.as_str()),
        ) else {
            continue;
        };
        if !canonical_media.is_file() || !is_importable_media_path(&canonical_media) {
            continue;
        }
        if crate::is_managed_media_rel(media_wp.as_str()) {
            source_vault_media_rels.insert(media_wp.as_str().to_owned());
        }
        let dest_for_target = if let Some(cached_dest) = imported_cache.get(&canonical_media) {
            cached_dest.clone()
        } else {
            let meta = AssetImportMeta {
                origin: AssetOrigin::ExternalImport,
                original_name: canonical_media
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned),
            };
            let stored = store
                .import_file_with_meta(&target_wp, &canonical_media, ImportHooks::default(), &meta)
                .map_err(|err| WorkspaceError::Io {
                    path: canonical_media.clone(),
                    source: std::io::Error::other(err.to_string()),
                })?;
            if stored.reused {
                deduplicated_media += 1;
            } else {
                migrated_media += 1;
            }
            let dest = stored.destination;
            imported_cache.insert(canonical_media, dest.clone());
            dest
        };

        let encoded = format!("{dest_for_target}{suffix_part}");
        edits.push((span.byte_range, encoded));
    }

    // Apply CST span replacements in descending byte order so earlier ranges stay valid.
    edits.sort_by_key(|a| std::cmp::Reverse(a.0.start));
    let mut rewritten = source_text;
    let mut rewritten_links = 0usize;
    let mut last_start = usize::MAX;
    for (range, replacement) in edits {
        if range.end <= last_start && range.end <= rewritten.len() {
            rewritten.replace_range(range.clone(), &replacement);
            last_start = range.start;
            rewritten_links += 1;
        }
    }

    if let Some(parent) = target_abs.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|source| WorkspaceError::from_io(parent, source))?;
    }
    atomic::write_atomic(&target_abs, rewritten.as_bytes())?;

    let mut removed_source = false;
    let mut cleaned_source_orphans = 0usize;
    if remove_source && canonical_source_root != canonical_target_root {
        if source_abs.exists() && std::fs::remove_file(&source_abs).is_ok() {
            removed_source = true;
        }
        let source_vault_abs = canonical_source_root.join(MANAGED_MEDIA_DIR);
        if clean_source_vault
            && !source_vault_media_rels.is_empty()
            && source_vault_abs.is_dir()
            && let Ok(report) = crate::scan_media_vault(
                &canonical_source_root,
                &WorkspaceConfig::default(),
                MANAGED_MEDIA_DIR,
                &[],
            )
        {
            let mut removed_ids = std::collections::BTreeSet::new();
            for item in &report.items {
                if item.referenced_by.is_empty()
                    && source_vault_media_rels.contains(&item.provenance.relative_path)
                    && let Ok(wp) =
                        sandbox::resolve(&canonical_source_root, &item.provenance.relative_path)
                    && let Ok(real) =
                        sandbox::check_real(&canonical_source_root, &wp, Path::new(wp.as_str()))
                    && real.is_file()
                    && (trash::delete(&real).is_ok() || std::fs::remove_file(&real).is_ok())
                {
                    removed_ids.insert(item.provenance.asset_id.clone());
                    cleaned_source_orphans += 1;
                }
            }
            if !removed_ids.is_empty() {
                let mut ledger = crate::AssetLedger::load(&source_vault_abs);
                ledger.entries.retain(|id, entry| {
                    !removed_ids.contains(id)
                        && canonical_source_root.join(&entry.relative_path).is_file()
                });
                let _ = ledger.save(&source_vault_abs);
            }
        }
    }

    Ok(NoteMigrationReport {
        target_rel_path: target_wp.as_str().to_owned(),
        target_abs_path: target_abs,
        migrated_media,
        deduplicated_media,
        rewritten_links,
        cleaned_source_orphans,
        removed_source,
    })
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
    }

    #[test]
    fn migrate_note_copies_dedups_rewrites_links_and_cleans_inbox_orphans() {
        let temp = tempfile::tempdir().expect("tempdir");
        let inbox = temp.path().join("inbox");
        let target = temp.path().join("wiki");
        std::fs::create_dir_all(&inbox).expect("inbox");
        std::fs::create_dir_all(&target).expect("target");

        // Store a pasted image inside inbox/.pica-assets/ using AssetStore.
        let note_wp = sandbox::resolve(&inbox, "2026-12-10-1830.md").expect("wp");
        let inbox_store = AssetStore::new(&inbox, MANAGED_MEDIA_DIR).expect("inbox store");
        let stored = inbox_store
            .import_bytes(&note_wp, TINY_PNG)
            .expect("store image");

        let md = format!(
            "# 随手灵感\n\n贴图：![架构图]({})\n\n```md\n![代码里不动]({})\n```\n",
            stored.destination, stored.destination
        );
        std::fs::write(inbox.join("2026-12-10-1830.md"), &md).expect("write note");

        let report = migrate_note_to_workspace(
            &inbox,
            "2026-12-10-1830.md",
            None,
            &target,
            "10-计算机/notes/随手灵感.md",
            true,
        )
        .expect("migrate note");

        assert_eq!(report.target_rel_path, "10-计算机/notes/随手灵感.md");
        assert_eq!(report.migrated_media, 1);
        assert_eq!(report.rewritten_links, 1);
        assert!(report.removed_source);
        assert_eq!(report.cleaned_source_orphans, 1);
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
