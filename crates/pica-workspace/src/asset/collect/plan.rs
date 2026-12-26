//! Read-only CST analysis and legacy media-folder discovery for scattered media
//! consolidation.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};

use pica_buffer::BufferMetadata;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_media::{MediaProbe, probe_reader};
use sha2::{Digest, Sha256};

use super::{
    AnalyzedNote, AnalyzedWorkspace, CollectProgress, MediaCollectPlan, NoteSource,
    ScatteredMediaItem,
};
use crate::asset::kind::{AssetKind, stored_extension};
use crate::asset::references::collect_workspace_media_references;
use crate::cleanup::{is_os_junk_name, is_skipped_dir_name, rel_forward_slash};
use crate::error::WorkspaceError;
use crate::link_scan::{collect_destination_spans, resolve_local_wp, split_local_destination};
use crate::path::WorkspacePath;
use crate::session::WorkspaceConfig;
use crate::{sandbox, tree};

/// Upper bound on Markdown file size parsed during scattered-media planning (16 MiB),
/// preventing unbounded heap spikes from huge generated `.md` dumps during workspace stats scans (#539).
const MAX_SCATTERED_SCAN_MD_BYTES: u64 = 16 * 1024 * 1024;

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
    let analyzed = analyze_scattered_media(
        workspace_root,
        config,
        vault_dir,
        open_documents,
        false,
        &|_| {},
    )?;
    Ok(analyzed.plan)
}

pub(super) fn analyze_scattered_media(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    retain_rewrites: bool,
    on_progress: &dyn Fn(CollectProgress),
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
    let all_notes_vec: Vec<WorkspacePath> = all_notes.into_iter().collect();
    let scanned_note_set: BTreeSet<String> = all_notes_vec
        .iter()
        .map(|p| p.as_str().to_owned())
        .collect();

    let total_notes = all_notes_vec.len();
    on_progress(CollectProgress::Scanning {
        done_notes: 0,
        total_notes,
    });

    let scan_note = |note_idx: usize, note: &WorkspacePath| {
        let bytes;
        let source_text = if let Some(open_text) = open_map.get(note.as_str()) {
            bytes = None;
            *open_text
        } else {
            let Ok(real) = sandbox::check_real(&root, note, Path::new(note.as_str())) else {
                return None;
            };
            if std::fs::metadata(&real)
                .map(|m| m.len())
                .unwrap_or(u64::MAX)
                > MAX_SCATTERED_SCAN_MD_BYTES
            {
                return None;
            }
            bytes = std::fs::read(real).ok();
            bytes
                .as_deref()
                .and_then(|b| BufferMetadata::utf8_content(b).ok())?
        };

        // Fast skip: Markdown inline/reference links and images require `](` or `]:`,
        // and HTML media tags require `<`. Skip plain prose and task lists (`- [x]`)
        // without allocating a full SyntaxTree (#539).
        if !source_text.contains("](") && !source_text.contains("]:") && !source_text.contains('<')
        {
            return None;
        }

        let tree = SyntaxTree::parse(source_text, DialectFlags::pica());
        let mut spans = Vec::new();
        collect_destination_spans(&tree, source_text, source_text, &mut spans);
        drop(tree);
        if spans.is_empty() {
            return None;
        }
        let note_source = retain_rewrites.then(|| match bytes.as_deref() {
            Some(data) => NoteSource::Disk(Sha256::digest(data).into()),
            None => NoteSource::Open(source_text.to_owned()),
        });
        Some((note_idx, note.clone(), spans, note_source))
    };

    let mut scanned = if all_notes_vec.len() <= 8 {
        all_notes_vec
            .iter()
            .enumerate()
            .filter_map(|(idx, note)| scan_note(idx, note))
            .collect::<Vec<_>>()
    } else {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let workers = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 8)
            .min(all_notes_vec.len());
        let next_idx = AtomicUsize::new(0);
        let parts = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let next_idx = &next_idx;
                let all_notes_vec = &all_notes_vec;
                let scan_note = &scan_note;
                handles.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(note) = all_notes_vec.get(idx) else {
                            break;
                        };
                        if let Some(hit) = scan_note(idx, note) {
                            local.push(hit);
                        }
                    }
                    local
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect::<Vec<_>>()
        });
        let mut merged = Vec::new();
        for part in parts {
            merged.extend(part);
        }
        merged.sort_unstable_by_key(|(idx, _, _, _)| *idx);
        merged
    };

    let mut probe_cache: HashMap<PathBuf, Option<(AssetKind, u64, &'static str)>> = HashMap::new();
    let mut sources: BTreeMap<String, (PathBuf, AssetKind, u64, &'static str)> = BTreeMap::new();
    let mut refs_by_source: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut affected_notes: BTreeSet<String> = BTreeSet::new();
    let mut notes = Vec::new();

    for (note_idx, note, spans, note_source) in scanned.drain(..) {
        if note_idx == 0 || (note_idx + 1) % 8 == 0 || note_idx + 1 == total_notes {
            on_progress(CollectProgress::Scanning {
                done_notes: note_idx + 1,
                total_notes,
            });
        }
        let mut hits = Vec::new();
        for span in spans {
            let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
                continue;
            };
            let Some(resolved_wp) = resolve_local_wp(&note, path_part) else {
                continue;
            };
            let rel_str = resolved_wp.as_str();
            if is_inside_vault(rel_str, &vault_prefix) {
                continue;
            }
            let Ok(real) = sandbox::check_real(&root, &resolved_wp, Path::new(rel_str)) else {
                continue;
            };
            let probed = *probe_cache
                .entry(real.clone())
                .or_insert_with(|| probe_importable_media(&real));
            let Some((kind, bytes, ext)) = probed else {
                continue;
            };
            let Some(canonical_rel) = rel_forward_slash(&root, &real) else {
                continue;
            };
            if is_inside_vault(&canonical_rel, &vault_prefix) {
                continue;
            }

            sources
                .entry(canonical_rel.clone())
                .or_insert((real, kind, bytes, ext));
            refs_by_source
                .entry(canonical_rel.clone())
                .or_default()
                .insert(note.as_str().to_owned());
            affected_notes.insert(note.as_str().to_owned());
            if retain_rewrites {
                hits.push((span.byte_range, canonical_rel, suffix_part.to_owned()));
            }
        }

        if !hits.is_empty()
            && let Some(source) = note_source
        {
            notes.push(AnalyzedNote {
                path: note,
                source,
                hits,
            });
        }
    }
    if total_notes > 0 {
        on_progress(CollectProgress::Scanning {
            done_notes: total_notes,
            total_notes,
        });
    }

    let protected_hidden_set = if sources.is_empty() {
        BTreeSet::new()
    } else {
        // A hidden note or an unsaved reference outside the rewrite set
        // (such as a cover or srcset) must keep the original file alive.
        let (refs, _) = collect_workspace_media_references(&root, open_documents, |p| {
            !scanned_note_set.contains(p.as_str())
        });
        sources
            .keys()
            .filter(|src| {
                refs.get(*src).is_some_and(|notes| {
                    notes.iter().any(|note| {
                        !refs_by_source
                            .get(*src)
                            .is_some_and(|updated| updated.contains(note))
                    })
                })
            })
            .cloned()
            .collect()
    };

    let (legacy_asset_dirs, unreferenced_asset_files) =
        discover_legacy_asset_dirs(&root, &vault_prefix, &sources, &protected_hidden_set);
    let mut plan = MediaCollectPlan {
        vault_dir: vault_prefix.clone(),
        affected_notes: affected_notes.into_iter().collect(),
        legacy_asset_dirs,
        unreferenced_asset_files,
        ..MediaCollectPlan::default()
    };
    for (source_path, (_, kind, bytes, _)) in &sources {
        plan.total_files += 1;
        plan.total_bytes = plan.total_bytes.saturating_add(*bytes);
        match kind {
            AssetKind::Image => plan.images += 1,
            AssetKind::Audio => plan.audio += 1,
            AssetKind::Video => plan.video += 1,
            AssetKind::File => {}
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
        protected_by_hidden_notes: protected_hidden_set.into_iter().collect(),
    })
}

pub(super) fn is_legacy_asset_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "assets" | "asset" | "images" | "image" | "img" | "media" | "attachments" | "attachment"
    ) || lower.ends_with(".assets")
}

/// Returns `Some((media_files, nested_subdirs))` ONLY when `dir` (recursively)
/// contains zero symlinks, zero protected files, and zero non-media/non-junk files.
pub(super) fn inspect_legacy_asset_dir(
    dir: &Path,
    protected_real: &BTreeSet<PathBuf>,
) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut media_files = Vec::new();
    let mut subdirs = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let rd = std::fs::read_dir(&cur).ok()?;
        for entry in rd {
            let entry = entry.ok()?;
            let ft = entry.file_type().ok()?;
            if ft.is_symlink() {
                return None;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if ft.is_dir() {
                if is_skipped_dir_name(&name_s) {
                    return None;
                }
                subdirs.push(path.clone());
                stack.push(path);
            } else if ft.is_file() {
                if is_os_junk_name(&name_s) {
                    continue;
                }
                if protected_real.contains(&path) {
                    return None;
                }
                if is_media_file_for_cleanup(&path) {
                    media_files.push(path);
                } else {
                    // Contains a non-media document (e.g. `.md`, `.pdf`, code, config) -> never touch!
                    return None;
                }
            } else {
                return None;
            }
        }
    }
    Some((media_files, subdirs))
}

fn is_inside_vault(rel_str: &str, vault_prefix: &str) -> bool {
    rel_str == vault_prefix
        || rel_str
            .strip_prefix(vault_prefix)
            .is_some_and(|rest| rest.starts_with('/'))
        || crate::is_managed_media_rel(rel_str)
}

fn is_media_file_for_cleanup(path: &Path) -> bool {
    if crate::is_importable_media_path(path) {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && ext.eq_ignore_ascii_case("svg")
    {
        return true;
    }
    probe_importable_media(path).is_some()
}

fn probe_importable_media(real: &Path) -> Option<(AssetKind, u64, &'static str)> {
    let meta = std::fs::metadata(real).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut file = File::open(real).ok()?;
    let probe: MediaProbe = probe_reader(&mut file).ok()??;
    let kind = AssetKind::from(probe.kind);
    if meta.len() > kind.max_bytes() {
        return None;
    }
    let ext = stored_extension(&probe, real);
    Some((kind, meta.len(), ext))
}

/// Walks the workspace looking for legacy media-only directories (such as `assets/`,
/// `images/`, `media/`, `*.assets/`) whose media files are 100% referenced & being
/// migrated into `.pica-assets/` (or already empty save for OS junk like `.DS_Store`).
/// Directories containing unreferenced user media files are NEVER auto-wiped.
fn discover_legacy_asset_dirs(
    root: &Path,
    vault_prefix: &str,
    referenced_sources: &BTreeMap<String, (PathBuf, AssetKind, u64, &'static str)>,
    protected_by_hidden_notes: &BTreeSet<String>,
) -> (Vec<String>, usize) {
    let referenced_real: BTreeSet<PathBuf> = referenced_sources
        .iter()
        .filter(|(rel, _)| !protected_by_hidden_notes.contains(*rel))
        .map(|(_, (real, _, _, _))| real.clone())
        .collect();
    let empty_protected: BTreeSet<PathBuf> = BTreeSet::new();
    let mut legacy_dirs: BTreeSet<String> = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if is_skipped_dir_name(&name_s) {
                continue;
            }
            let Some(rel_str) = rel_forward_slash(root, &path) else {
                continue;
            };
            if is_inside_vault(&rel_str, vault_prefix) {
                continue;
            }
            if is_legacy_asset_dir_name(&name_s) {
                if let Some((media_files, _)) = inspect_legacy_asset_dir(&path, &empty_protected)
                    && media_files.iter().all(|p| referenced_real.contains(p))
                {
                    legacy_dirs.insert(rel_str);
                }
                // Do not descend into a legacy asset dir again to avoid double-counting nested subdirs.
                continue;
            }
            stack.push(path);
        }
    }

    (legacy_dirs.into_iter().collect(), 0)
}
