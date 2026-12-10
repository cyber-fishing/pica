//! Lossless CST Media Consolidation: collects scattered images, audio, and video
//! referenced by Markdown notes into the unified categorized media vault
//! (`.pica-assets/{images,audio,video}/`), records unique SHA-256 provenance in
//! `ledger.json`, rewrites every referencing note cleanly via CST byte spans,
//! and safely trashes (or keeps) the original scattered files.
//!
//! Zero regex: walks `pica_markdown::SyntaxTree` directly, skipping code fences,
//! indented code blocks, and inline code spans.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use pica_buffer::{BufferMetadata, Rope};
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree, TokenKind, unescape};
use pica_media::probe_reader;
use serde::{Deserialize, Serialize};

use super::kind::AssetKind;
use super::vault::{AssetImportMeta, AssetOrigin};
use super::{AssetStore, ImportHooks};
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::WorkspaceConfig;
use crate::uri::{decode_link_component_lossy, encode_markdown_path};
use crate::{atomic, sandbox, tree};

/// What to do with original scattered media files after they have been safely
/// imported into `.pica-assets/` and all referencing notes have been updated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectDisposition {
    /// Move collected originals into the OS Trash / Recycle Bin (recommended, reversible).
    #[default]
    TrashOriginals,
    /// Leave original scattered files untouched on disk (copy-only migration).
    KeepOriginals,
    /// Permanently remove collected originals after every referencing note succeeds.
    RemoveOriginals,
}

/// One scattered media file found outside the managed media vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScatteredMediaItem {
    /// Normalized workspace-relative path of the scattered file (e.g. `"ch01/fig.png"`).
    pub source_path: String,
    /// Content-probed media category (`image`, `audio`, or `video`).
    pub kind: AssetKind,
    /// File size on disk in bytes.
    pub bytes: u64,
    /// Sorted workspace-relative Markdown note paths referencing this file.
    pub referenced_by: Vec<String>,
}

/// Read-only preview returned by [`plan_media_collection`] before mutating anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCollectPlan {
    /// Target managed vault directory (e.g. `".pica-assets"`).
    pub vault_dir: String,
    /// Total distinct scattered media files eligible for consolidation.
    pub total_files: usize,
    /// Total byte size across all scattered media files.
    pub total_bytes: u64,
    /// Number of scattered images.
    pub images: usize,
    /// Number of scattered audio files.
    pub audio: usize,
    /// Number of scattered video files.
    pub video: usize,
    /// Sorted list of Markdown notes whose links will be rewritten.
    pub affected_notes: Vec<String>,
    /// Detailed per-file consolidation preview.
    pub items: Vec<ScatteredMediaItem>,
}

impl MediaCollectPlan {
    /// True when no scattered media exists outside the managed vault.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total_files == 0
    }
}

/// Updated content for a Markdown document that is currently open in the editor,
/// returned so the desktop host applies it through a single undoable transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewrittenOpenNote {
    /// Workspace-relative path of the open Markdown document.
    pub path: WorkspacePath,
    /// Exact original snapshot text that was analyzed (for conflict check before apply).
    pub expected_original: String,
    /// Losslessly rewritten Markdown text pointing into `.pica-assets/{images,audio,video}/`.
    pub updated_text: String,
    /// Number of link/embed destinations rewritten in this document.
    pub rewritten_links: usize,
    /// Workspace-relative paths of scattered media originals referenced by this note.
    pub source_paths: Vec<String>,
}

/// Result returned by [`collect_scattered_media`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCollectReport {
    /// Whether this run only previewed consolidation without modifying disk.
    pub dry_run: bool,
    /// Disposition applied to original scattered files.
    pub disposition: CollectDisposition,
    /// Total distinct scattered source files consolidated into the vault.
    pub collected_files: usize,
    /// Number of scattered files whose SHA-256 content already existed in the vault.
    pub deduplicated_files: usize,
    /// Total bytes across all consolidated source files.
    pub total_bytes: u64,
    /// Number of Markdown notes rewritten (closed + open).
    pub rewritten_notes: usize,
    /// Total link/embed destinations rewritten across all notes.
    pub rewritten_links: usize,
    /// Number of original scattered files moved to Trash or removed.
    pub cleaned_originals: usize,
    /// Number of newly emptied old media directories removed.
    pub removed_empty_dirs: usize,
    /// Count of images consolidated.
    pub images: usize,
    /// Count of audio clips consolidated.
    pub audio: usize,
    /// Count of video clips consolidated.
    pub video: usize,
    /// Non-fatal warnings or files that could not be processed.
    pub warnings: Vec<String>,
    /// Rewritten texts for currently open editor buffers (applied via `DocumentSession`
    /// transaction by the desktop host; skipped in JSON serialization).
    #[serde(skip)]
    pub updated_open_notes: Vec<RewrittenOpenNote>,
    /// Originals referenced by at least one open editor buffer whose cleanup is
    /// deferred until the desktop host applies every referencing open-note transaction
    /// and calls [`finalize_collected_originals`].
    #[serde(skip)]
    pub pending_open_originals: Vec<String>,
}

struct DestinationSpan {
    byte_range: Range<usize>,
    decoded: String,
}

struct AnalyzedNote {
    path: WorkspacePath,
    is_open: bool,
    metadata: Option<BufferMetadata>,
    source_text: String,
    /// `(byte_range, target_source_rel_path, suffix)`
    hits: Vec<(Range<usize>, String, String)>,
}

struct AnalyzedWorkspace {
    root: PathBuf,
    vault_prefix: String,
    plan: MediaCollectPlan,
    /// `source_rel_path -> (canonical_real_path, AssetKind, bytes)`
    sources: BTreeMap<String, (PathBuf, AssetKind, u64)>,
    notes: Vec<AnalyzedNote>,
}

/// Scans every Markdown note in `workspace_root` via the lossless `pica-markdown`
/// CST and returns a read-only preview of all scattered images, audio, and video
/// referenced outside `vault_dir` (e.g. `.pica-assets`).
///
/// Touches ZERO files on disk.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized or
/// `vault_dir` fails sandbox resolution.
pub fn plan_media_collection(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
) -> Result<MediaCollectPlan, WorkspaceError> {
    let analyzed = analyze_scattered_media(workspace_root, config, vault_dir, open_documents)?;
    Ok(analyzed.plan)
}

/// Consolidates scattered images, audio, and video referenced by Markdown notes
/// into `vault_dir` (`.pica-assets/{images,audio,video}/`), records provenance
/// in `ledger.json`, losslessly rewrites every referencing note via CST spans,
/// and applies `disposition` (`TrashOriginals`, `KeepOriginals`, or `RemoveOriginals`).
///
/// Notes listed in `open_documents` are NOT modified directly on disk; their
/// rewritten text is returned in [`MediaCollectReport::updated_open_notes`] so
/// the desktop host can apply them through undoable `DocumentSession` transactions.
///
/// # Errors
///
/// Returns [`WorkspaceError`] when workspace validation or atomic writes fail.
pub fn collect_scattered_media(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    disposition: CollectDisposition,
    dry_run: bool,
) -> Result<MediaCollectReport, WorkspaceError> {
    let analyzed = analyze_scattered_media(workspace_root, config, vault_dir, open_documents)?;
    let mut report = MediaCollectReport {
        dry_run,
        disposition,
        ..MediaCollectReport::default()
    };

    if analyzed.plan.is_empty() {
        return Ok(report);
    }

    if dry_run {
        report.collected_files = analyzed.plan.total_files;
        report.total_bytes = analyzed.plan.total_bytes;
        report.rewritten_notes = analyzed.plan.affected_notes.len();
        report.rewritten_links = analyzed.notes.iter().map(|n| n.hits.len()).sum();
        report.images = analyzed.plan.images;
        report.audio = analyzed.plan.audio;
        report.video = analyzed.plan.video;
        return Ok(report);
    }

    let store = AssetStore::new(&analyzed.root, &analyzed.vault_prefix)
        .map_err(|err| WorkspaceError::from_io(&analyzed.root, std::io::Error::other(err)))?;

    // 1. Import every unique scattered media file into `.pica-assets/{images,audio,video}/`
    //    and record full provenance (`origin = ExternalImport`, `original_name = old rel path`).
    let mut imported_map: HashMap<String, WorkspacePath> = HashMap::new();
    let mut imported_sources: Vec<(String, PathBuf)> = Vec::new();
    let dummy_doc = WorkspacePath::from_normalized("README.md".to_owned());

    for (source_rel, (real_path, kind, bytes)) in &analyzed.sources {
        let first_doc = analyzed
            .plan
            .items
            .iter()
            .find(|i| i.source_path == *source_rel)
            .and_then(|i| i.referenced_by.first())
            .map(|p| WorkspacePath::from_normalized(p.clone()))
            .unwrap_or_else(|| dummy_doc.clone());
        let meta = AssetImportMeta {
            origin: AssetOrigin::ExternalImport,
            original_name: Some(source_rel.clone()),
        };
        match store.import_file_with_meta(&first_doc, real_path, ImportHooks::default(), &meta) {
            Ok(stored) => {
                report.collected_files += 1;
                report.total_bytes = report.total_bytes.saturating_add(*bytes);
                if stored.reused {
                    report.deduplicated_files += 1;
                }
                match kind {
                    AssetKind::Image => report.images += 1,
                    AssetKind::Audio => report.audio += 1,
                    AssetKind::Video => report.video += 1,
                }
                imported_map.insert(source_rel.clone(), stored.path);
                imported_sources.push((source_rel.clone(), real_path.clone()));
            }
            Err(err) => {
                report.warnings.push(format!("{source_rel}: {err}"));
            }
        }
    }

    if imported_map.is_empty() {
        return Ok(report);
    }

    // 2. Losslessly rewrite every affected Markdown note via exact CST destination spans.
    let mut failed_sources: BTreeSet<String> = BTreeSet::new();
    let mut open_referenced_sources: BTreeSet<String> = BTreeSet::new();
    for note in analyzed.notes {
        let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
        let mut note_sources: BTreeSet<String> = BTreeSet::new();

        for (range, source_rel, suffix) in note.hits {
            let Some(vault_target) = imported_map.get(&source_rel) else {
                continue;
            };
            let rel = note.path.relative_path_to(Some(vault_target));
            let encoded = encode_markdown_path(&rel);
            let rewritten = if suffix.is_empty() {
                encoded
            } else {
                format!("{encoded}{suffix}")
            };
            replacements.push((range, rewritten));
            note_sources.insert(source_rel);
        }

        if replacements.is_empty() {
            continue;
        }
        let link_count = replacements.len();
        replacements.sort_by_key(|a| std::cmp::Reverse(a.0.start));
        let mut updated = note.source_text.clone();
        let mut last_start = usize::MAX;
        for (range, replacement) in replacements {
            if range.end <= last_start && range.end <= updated.len() && range.start <= range.end {
                updated.replace_range(range.clone(), &replacement);
                last_start = range.start;
            }
        }
        if updated == note.source_text {
            continue;
        }

        if note.is_open {
            for src in &note_sources {
                open_referenced_sources.insert(src.clone());
            }
            report.updated_open_notes.push(RewrittenOpenNote {
                path: note.path,
                expected_original: note.source_text,
                updated_text: updated,
                rewritten_links: link_count,
                source_paths: note_sources.into_iter().collect(),
            });
            report.rewritten_notes += 1;
            report.rewritten_links += link_count;
        } else {
            let encoded_bytes = match &note.metadata {
                Some(meta) => meta.encode(&Rope::from(updated.as_str())),
                None => updated.into_bytes(),
            };
            let real_note =
                sandbox::check_real(&analyzed.root, &note.path, Path::new(note.path.as_str()));
            match real_note.and_then(|dest| atomic::write_atomic(&dest, &encoded_bytes)) {
                Ok(()) => {
                    report.rewritten_notes += 1;
                    report.rewritten_links += link_count;
                }
                Err(err) => {
                    for src in note_sources {
                        failed_sources.insert(src);
                    }
                    report.warnings.push(format!("{}: {err}", note.path));
                }
            }
        }
    }

    // 3. Apply original file disposition ONLY for sources whose referencing notes all succeeded.
    //    Originals referenced by open editor buffers are returned in `pending_open_originals`
    //    so the host trashes/removes them only after open-buffer transactions succeed!
    if disposition != CollectDisposition::KeepOriginals {
        let mut ready_now: Vec<String> = Vec::new();
        for (source_rel, _) in imported_sources {
            if failed_sources.contains(&source_rel) {
                continue;
            }
            if open_referenced_sources.contains(&source_rel) {
                report.pending_open_originals.push(source_rel);
            } else {
                ready_now.push(source_rel);
            }
        }
        let (cleaned, removed_dirs, warnings) =
            finalize_collected_originals(&analyzed.root, &ready_now, disposition);
        report.cleaned_originals = cleaned;
        report.removed_empty_dirs = removed_dirs;
        report.warnings.extend(warnings);
    }

    Ok(report)
}

/// Applies `disposition` (`TrashOriginals` or `RemoveOriginals`) to already-imported
/// scattered originals and removes newly emptied subdirectories bottom-up strictly
/// inside `workspace_root`.
///
/// Called automatically for closed notes inside [`collect_scattered_media`], and
/// called by the desktop host for `pending_open_originals` only after the open-note
/// `DocumentSession` transactions apply without conflict.
///
/// Returns `(cleaned_originals, removed_empty_dirs, warnings)`.
#[must_use]
pub fn finalize_collected_originals(
    workspace_root: &Path,
    source_rel_paths: &[String],
    disposition: CollectDisposition,
) -> (usize, usize, Vec<String>) {
    if disposition == CollectDisposition::KeepOriginals || source_rel_paths.is_empty() {
        return (0, 0, Vec::new());
    }
    let Ok(root) = std::fs::canonicalize(workspace_root) else {
        return (
            0,
            0,
            vec!["workspace root could not be resolved".to_owned()],
        );
    };

    let mut cleaned = 0usize;
    let mut removed_empty_dirs = 0usize;
    let mut warnings = Vec::new();
    let mut candidate_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    for source_rel in source_rel_paths {
        let Ok(wp) = sandbox::resolve(&root, source_rel) else {
            continue;
        };
        let Ok(real_path) = sandbox::check_real(&root, &wp, Path::new(wp.as_str())) else {
            continue;
        };
        if !real_path.is_file() {
            continue;
        }
        let removal_result: Result<(), String> = match disposition {
            CollectDisposition::TrashOriginals => {
                trash::delete(&real_path).map_err(|e| e.to_string())
            }
            CollectDisposition::RemoveOriginals => {
                std::fs::remove_file(&real_path).map_err(|e| e.to_string())
            }
            CollectDisposition::KeepOriginals => Ok(()),
        };
        match removal_result {
            Ok(()) => {
                cleaned += 1;
                if let Some(parent) = real_path.parent() {
                    candidate_dirs.insert(parent.to_path_buf());
                }
            }
            Err(err) => {
                warnings.push(format!("keep original {source_rel}: {err}"));
            }
        }
    }

    // Remove newly emptied directories bottom-up (strictly inside workspace root, never root/.git/.pica-*).
    let mut dirs: Vec<PathBuf> = candidate_dirs.into_iter().collect();
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs {
        let mut cur = dir;
        while cur != root && cur.starts_with(&root) {
            let name = cur.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name.is_empty()
                || name.eq_ignore_ascii_case(".git")
                || name.to_ascii_lowercase().starts_with(".pica-")
            {
                break;
            }
            let is_empty = std::fs::read_dir(&cur)
                .ok()
                .and_then(|mut rd| rd.next().transpose().ok())
                .is_none_or(|first| first.is_none());
            if !is_empty {
                break;
            }
            if std::fs::remove_dir(&cur).is_ok() {
                removed_empty_dirs += 1;
                match cur.parent() {
                    Some(parent) => cur = parent.to_path_buf(),
                    None => break,
                }
            } else {
                break;
            }
        }
    }

    (cleaned, removed_empty_dirs, warnings)
}

fn analyze_scattered_media(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
) -> Result<AnalyzedWorkspace, WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    let vault_path = sandbox::resolve(&root, vault_dir)?;
    let vault_prefix = vault_path.as_str().trim_end_matches('/').to_owned();

    let open_map: BTreeMap<String, &str> = open_documents
        .iter()
        .map(|(path, text)| (path.as_str().to_owned(), text.as_str()))
        .collect();

    let mut all_notes: BTreeSet<WorkspacePath> =
        tree::markdown_files(&root, config).into_iter().collect();
    for (path, _) in open_documents {
        all_notes.insert(path.clone());
    }

    let mut probe_cache: HashMap<PathBuf, Option<(AssetKind, u64)>> = HashMap::new();
    let mut sources: BTreeMap<String, (PathBuf, AssetKind, u64)> = BTreeMap::new();
    let mut refs_by_source: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut affected_notes: BTreeSet<String> = BTreeSet::new();
    let mut notes = Vec::new();

    for note in all_notes {
        let is_open = open_map.contains_key(note.as_str());
        let (source_text, metadata) = if let Some(open_text) = open_map.get(note.as_str()) {
            ((*open_text).to_owned(), None)
        } else {
            let Ok(real) = sandbox::check_real(&root, &note, Path::new(note.as_str())) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&real) else {
                continue;
            };
            let Ok((decoded, meta)) = BufferMetadata::decode(&bytes) else {
                continue;
            };
            (decoded.to_string(), Some(meta))
        };

        let rope = Rope::from(source_text.as_str());
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

        let mut spans = Vec::new();
        collect_destination_spans(&tree, &rope, &source_text, &mut spans);

        let mut hits = Vec::new();
        for span in spans {
            let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
                continue;
            };
            let Some(resolved_wp) = resolve_local_wp(&note, path_part) else {
                continue;
            };
            let rel_str = resolved_wp.as_str();
            // Already inside the managed vault -> nothing to consolidate!
            if rel_str == vault_prefix
                || rel_str
                    .strip_prefix(&vault_prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
                || crate::is_managed_media_rel(rel_str)
            {
                continue;
            }
            let Ok(real) = sandbox::check_real(&root, &resolved_wp, Path::new(rel_str)) else {
                continue;
            };
            let probed = *probe_cache
                .entry(real.clone())
                .or_insert_with(|| probe_importable_media(&real));
            let Some((kind, bytes)) = probed else {
                continue;
            };
            let canonical_rel = match real.strip_prefix(&root) {
                Ok(rel) => rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
                Err(_) => continue,
            };
            if canonical_rel == vault_prefix
                || canonical_rel
                    .strip_prefix(&vault_prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
                || crate::is_managed_media_rel(&canonical_rel)
            {
                continue;
            }

            sources
                .entry(canonical_rel.clone())
                .or_insert((real, kind, bytes));
            refs_by_source
                .entry(canonical_rel.clone())
                .or_default()
                .insert(note.as_str().to_owned());
            affected_notes.insert(note.as_str().to_owned());
            hits.push((span.byte_range, canonical_rel, suffix_part.to_owned()));
        }

        if !hits.is_empty() {
            notes.push(AnalyzedNote {
                path: note,
                is_open,
                metadata,
                source_text,
                hits,
            });
        }
    }

    let mut plan = MediaCollectPlan {
        vault_dir: vault_prefix.clone(),
        affected_notes: affected_notes.into_iter().collect(),
        ..MediaCollectPlan::default()
    };
    for (source_path, (_, kind, bytes)) in &sources {
        plan.total_files += 1;
        plan.total_bytes = plan.total_bytes.saturating_add(*bytes);
        match kind {
            AssetKind::Image => plan.images += 1,
            AssetKind::Audio => plan.audio += 1,
            AssetKind::Video => plan.video += 1,
        }
        let referenced_by = refs_by_source
            .get(source_path)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        plan.items.push(ScatteredMediaItem {
            source_path: source_path.clone(),
            kind: *kind,
            bytes: *bytes,
            referenced_by,
        });
    }

    Ok(AnalyzedWorkspace {
        root,
        vault_prefix,
        plan,
        sources,
        notes,
    })
}

fn probe_importable_media(real: &Path) -> Option<(AssetKind, u64)> {
    let meta = std::fs::metadata(real).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut file = File::open(real).ok()?;
    let probe = probe_reader(&mut file).ok()??;
    // Only consolidate formats that AssetStore can validate and import (skip SVG, etc.).
    if probe.container == pica_media::Container::Svg {
        return None;
    }
    let kind = AssetKind::from(probe.kind);
    if meta.len() > kind.max_bytes() {
        return None;
    }
    Some((kind, meta.len()))
}

fn collect_destination_spans(
    tree: &SyntaxTree,
    rope: &Rope,
    source_text: &str,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(rope, &node);
                    collect_inline_spans(rope, tree, source_text, &resolved, out);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(dest) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(rope, &dest);
                    let trimmed = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    push_markdown_span(&dest, source_text, unescape(trimmed), out);
                }
            }
            SyntaxKind::HtmlBlock => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    collect_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn collect_inline_spans(
    rope: &Rope,
    tree: &SyntaxTree,
    source_text: &str,
    root: &RedNode,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(dest), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(rope, tree, &node),
                ) {
                    push_markdown_span(&dest, source_text, target.destination, out);
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    collect_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::CodeSpan | SyntaxKind::Destination | SyntaxKind::Title => continue,
            _ => {}
        }
        stack.extend(node.child_nodes().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::Destination | SyntaxKind::Title | SyntaxKind::CodeSpan
            )
        }));
    }
}

fn push_markdown_span(
    dest: &RedNode,
    source_text: &str,
    decoded: String,
    out: &mut Vec<DestinationSpan>,
) {
    let r = dest.range();
    let mut start = r.start.get();
    let mut end = r.end.get();
    if let Some(slice) = source_text.get(start..end)
        && slice.starts_with('<')
        && slice.ends_with('>')
        && end - start >= 2
    {
        start += 1;
        end -= 1;
    }
    out.push(DestinationSpan {
        byte_range: start..end,
        decoded,
    });
}

fn collect_html_attr_spans(html: &str, base_offset: usize, out: &mut Vec<DestinationSpan>) {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(close_rel) = bytes[i..].iter().position(|&b| b == b'>') else {
            break;
        };
        let tag_start = i + 1;
        let tag = &html[tag_start..i + close_rel];
        i += close_rel + 1;

        let leading_ws = tag.len() - tag.trim_start().len();
        let trimmed = &tag[leading_ws..];
        let name_len = trimmed
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .map(char::len_utf8)
            .sum::<usize>();
        let tag_name = trimmed[..name_len].to_ascii_lowercase();
        if !matches!(tag_name.as_str(), "img" | "video" | "audio" | "source") {
            continue;
        }
        let rest_offset = base_offset + tag_start + leading_ws + name_len;
        let rest = &trimmed[name_len..];
        for attr in ["src", "poster"] {
            if let Some((rel_range, val)) = find_html_attr_span(rest, attr) {
                out.push(DestinationSpan {
                    byte_range: (rest_offset + rel_range.start)..(rest_offset + rel_range.end),
                    decoded: val,
                });
            }
        }
    }
}

fn find_html_attr_span(attrs: &str, name: &str) -> Option<(Range<usize>, String)> {
    let lower = attrs.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = name.as_bytes();
    let mut pos = 0;
    while pos + needle.len() < bytes.len() {
        let found = lower[pos..].find(name)?;
        let start = pos + found;
        let boundary_before = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let after = start + needle.len();
        pos = after;
        if !boundary_before {
            continue;
        }
        let mut cursor = after;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            return None;
        }
        let quote = bytes[cursor];
        if quote == b'"' || quote == b'\'' {
            let val_start = cursor + 1;
            let end_rel = attrs[val_start..].find(quote as char)?;
            let val_end = val_start + end_rel;
            return Some((
                val_start..val_end,
                attrs[val_start..val_end].trim().to_owned(),
            ));
        }
        let val_end = attrs[cursor..]
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .map_or(attrs.len(), |off| cursor + off);
        return Some((cursor..val_end, attrs[cursor..val_end].trim().to_owned()));
    }
    None
}

fn split_local_destination(dest: &str) -> Option<(&str, &str)> {
    let trimmed = dest.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.contains(['\\', '\0'])
    {
        return None;
    }
    let split_at = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let path_part = &trimmed[..split_at];
    let suffix_part = &trimmed[split_at..];
    if path_part.is_empty() {
        return None;
    }
    let head = path_part
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    if head.contains(':') {
        return None;
    }
    Some((path_part, suffix_part))
}

fn resolve_local_wp(note: &WorkspacePath, raw_path: &str) -> Option<WorkspacePath> {
    let decoded = decode_link_component_lossy(raw_path);
    let (mut parts, rel) = if let Some(from_root) = decoded.strip_prefix('/') {
        (Vec::new(), from_root)
    } else {
        let base: Vec<String> = note
            .parent()
            .map(|p| p.components().map(str::to_owned).collect())
            .unwrap_or_default();
        (base, decoded.as_str())
    };
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| WorkspacePath::from_normalized(parts.join("/")))
}
