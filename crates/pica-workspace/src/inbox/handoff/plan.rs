use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use pica_buffer::DecodeError;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_media::{Container, MediaKind, decode_raster, probe_reader};

use super::io::{hash_reader_bounded, read_and_hash_bounded, verify_existing_asset};
use super::paths::{
    extract_raw_suffix, normalize_target_dir, path_escapes_root, select_initial_target_rel,
    split_target_filename,
};
use super::{
    HandoffBlockingIssue, HandoffBlockingIssueKind, NoteHandoffOptions, NoteHandoffPlan,
    PlannedHandoffResource, PlannedSpanRewrite, RewriteTarget,
};
use crate::asset::{
    AssetKind, AssetLedger, AssetOrigin, is_importable_media_path, now_unix_secs,
    sanitize_generic_extension, stored_extension,
};
use crate::error::WorkspaceError;
use crate::link_scan::{
    DestinationSpan, collect_destination_spans, resolve_local_wp, split_local_destination,
};
use crate::path::WorkspacePath;
use crate::{MANAGED_MEDIA_DIR, sandbox};

/// Builds a side-effect-free [`NoteHandoffPlan`] by walking the lossless
/// `pica-markdown` CST via [`crate::link_scan::collect_destination_spans`],
/// classifying and hashing every referenced local resource, and surfacing any
/// preflight blockers before touching disk.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if source/target paths or UTF-8 decoding are
/// invalid, or if the target path already exists under
/// [`super::TargetCollisionPolicy::FailIfExists`] (or exhausts bounded suffixes under
/// [`super::TargetCollisionPolicy::AutoSuffix`]).
pub fn plan_note_handoff(options: &NoteHandoffOptions) -> Result<NoteHandoffPlan, WorkspaceError> {
    let canonical_source_root = std::fs::canonicalize(&options.source_root)
        .map_err(|source| WorkspaceError::from_io(&options.source_root, source))?;
    let source_wp = sandbox::resolve(&canonical_source_root, &options.source_rel)?;
    let source_abs = sandbox::check_real(
        &canonical_source_root,
        &source_wp,
        Path::new(source_wp.as_str()),
    )?;
    let (target_root_resolved, target_root_exists) = match std::fs::metadata(&options.target_root) {
        Ok(meta) if meta.is_dir() => (
            std::fs::canonicalize(&options.target_root)
                .map_err(|source| WorkspaceError::from_io(&options.target_root, source))?,
            true,
        ),
        Ok(_) => {
            return Err(WorkspaceError::InvalidPath {
                path: options.target_root.clone(),
                reason: "target workspace root is not a directory",
            });
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            (options.target_root.clone(), false)
        }
        Err(source) => return Err(WorkspaceError::from_io(&options.target_root, source)),
    };

    let target_dir = normalize_target_dir(&options.target_dir)?;
    let (desired_stem, desired_extension) = split_target_filename(&options.desired_filename)?;

    let (initial_target_rel, initial_attempt) = select_initial_target_rel(
        &target_root_resolved,
        target_root_exists,
        &target_dir,
        &desired_stem,
        &desired_extension,
        options.collision_policy,
    )?;

    let same_workspace = target_root_exists && canonical_source_root == target_root_resolved;

    // Capture the actual disk version independently of an unsaved editor
    // override. No preflight path writes the source file.
    let (source_base, mut source_text) = if let Some(text) = &options.markdown_override {
        let base = if options.remove_source {
            match crate::disk::open_regular(&source_abs, &source_abs) {
                Ok((file, meta)) => Some(
                    crate::RecoveryBase::of_reader(file, meta.len())
                        .map_err(|err| WorkspaceError::from_io(&source_abs, err))?
                        .ok_or_else(|| WorkspaceError::DiskChanged {
                            path: source_abs.clone(),
                        })?,
                ),
                Err(WorkspaceError::NotFound { .. }) => None,
                Err(err) => return Err(err),
            }
        } else {
            None
        };
        (base, text.clone())
    } else {
        let (bytes, meta) = crate::disk::read_regular(&source_abs, &source_abs)?;
        let base = crate::RecoveryBase::of(&bytes, Some(&meta));
        let text = String::from_utf8(bytes).map_err(|err| WorkspaceError::Decode {
            path: source_abs.clone(),
            source: DecodeError::InvalidUtf8 {
                position: err.utf8_error().valid_up_to(),
            },
        })?;
        (Some(base), text)
    };
    let has_bom = source_text.starts_with('\u{feff}');
    if has_bom {
        source_text.remove(0);
    }
    let mut spans: Vec<DestinationSpan> = Vec::new();
    {
        let tree = SyntaxTree::parse(source_text.as_str(), DialectFlags::pica());
        collect_destination_spans(&tree, source_text.as_str(), &source_text, &mut spans);
    }

    let source_ledger = if spans.is_empty() {
        AssetLedger::default()
    } else {
        AssetLedger::load_for_update(&canonical_source_root.join(MANAGED_MEDIA_DIR))?.0
    };
    let mut resources: Vec<PlannedHandoffResource> = Vec::new();
    let mut resource_index_by_vault_rel: BTreeMap<String, usize> = BTreeMap::new();
    let mut analyzed_by_source: BTreeMap<PathBuf, Result<WorkspacePath, HandoffBlockingIssue>> =
        BTreeMap::new();
    let mut source_vault_asset_rels = BTreeMap::new();
    let mut span_rewrites: Vec<PlannedSpanRewrite> = Vec::new();
    let mut blocking_issues: Vec<HandoffBlockingIssue> = Vec::new();

    for span in spans {
        let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
            continue;
        };
        let raw_slice = source_text.get(span.byte_range.clone()).unwrap_or("");
        let suffix = extract_raw_suffix(raw_slice.trim(), suffix_part).to_owned();

        let Some(local_wp) = resolve_local_wp(&source_wp, path_part) else {
            let kind = if path_escapes_root(&source_wp, path_part) {
                HandoffBlockingIssueKind::EscapesSourceRoot
            } else {
                HandoffBlockingIssueKind::NotAFile
            };
            blocking_issues.push(HandoffBlockingIssue {
                kind,
                destination: span.decoded.clone(),
                message: format!(
                    "local reference `{}` resolves outside the source root or is not a file",
                    span.decoded
                ),
            });
            continue;
        };

        let canonical_ref = match sandbox::check_real(
            &canonical_source_root,
            &local_wp,
            Path::new(local_wp.as_str()),
        ) {
            Ok(path) => path,
            Err(WorkspaceError::OutsideWorkspace { .. }) => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::EscapesSourceRoot,
                    destination: span.decoded.clone(),
                    message: format!(
                        "local reference `{}` escapes the source folder",
                        span.decoded
                    ),
                });
                continue;
            }
            Err(err) => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: span.decoded.clone(),
                    message: format!("cannot resolve local reference `{}`: {err}", span.decoded),
                });
                continue;
            }
        };

        let meta = match std::fs::metadata(&canonical_ref) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::MissingLocalFile,
                    destination: span.decoded.clone(),
                    message: format!(
                        "referenced local file `{}` does not exist",
                        local_wp.as_str()
                    ),
                });
                continue;
            }
            Err(err) => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: span.decoded.clone(),
                    message: format!("cannot inspect local file `{}`: {err}", local_wp.as_str()),
                });
                continue;
            }
        };

        if !meta.is_file() {
            blocking_issues.push(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::NotAFile,
                destination: span.decoded.clone(),
                message: format!(
                    "referenced local path `{}` is not a regular file",
                    local_wp.as_str()
                ),
            });
            continue;
        }

        // Self-reference to the note being moved.
        if canonical_ref == source_abs {
            span_rewrites.push(PlannedSpanRewrite {
                byte_range: span.byte_range,
                target: RewriteTarget::SelfNote,
                suffix,
            });
            continue;
        }

        // Link to another Markdown note outside `.pica-assets/`.
        if local_wp.is_markdown() && !crate::is_managed_media_path(&local_wp) {
            if same_workspace {
                span_rewrites.push(PlannedSpanRewrite {
                    byte_range: span.byte_range,
                    target: RewriteTarget::SameWorkspacePath(local_wp),
                    suffix,
                });
            } else {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnsupportedLocalReference,
                    destination: span.decoded.clone(),
                    message: format!(
                        "local link `{}` targets another Markdown note in the source folder",
                        local_wp.as_str()
                    ),
                });
            }
            continue;
        }

        let from_source_vault = crate::is_managed_media_path(&local_wp);

        if let Some(cached) = analyzed_by_source.get(&canonical_ref) {
            match cached {
                Ok(vault_wp) => {
                    if from_source_vault {
                        source_vault_asset_rels
                            .insert(local_wp.as_str().to_owned(), vault_wp.as_str().to_owned());
                    }
                    span_rewrites.push(PlannedSpanRewrite {
                        byte_range: span.byte_range,
                        target: RewriteTarget::VaultAsset(vault_wp.clone()),
                        suffix,
                    });
                }
                Err(issue) => blocking_issues.push(issue.clone()),
            }
            continue;
        }

        match analyze_local_asset(
            &local_wp,
            &canonical_ref,
            &meta,
            from_source_vault,
            &span.decoded,
            &source_ledger,
            &target_root_resolved,
            target_root_exists,
        ) {
            Ok(planned_resource) => {
                if from_source_vault {
                    source_vault_asset_rels.insert(
                        local_wp.as_str().to_owned(),
                        planned_resource.target_vault_rel.clone(),
                    );
                }
                let target_vault_wp =
                    WorkspacePath::from_normalized(planned_resource.target_vault_rel.clone());
                if let Some(&existing_idx) =
                    resource_index_by_vault_rel.get(&planned_resource.target_vault_rel)
                {
                    let existing = &mut resources[existing_idx];
                    existing.extra_duplicate_sources += 1;
                    if existing.original_name.is_none() {
                        existing.original_name = planned_resource.original_name;
                    }
                    if existing.dimensions.is_none() {
                        existing.dimensions = planned_resource.dimensions;
                    }
                    for (profile, url) in planned_resource.public_urls {
                        existing.public_urls.entry(profile).or_insert(url);
                    }
                } else {
                    let idx = resources.len();
                    resource_index_by_vault_rel
                        .insert(planned_resource.target_vault_rel.clone(), idx);
                    resources.push(planned_resource);
                }
                analyzed_by_source.insert(canonical_ref, Ok(target_vault_wp.clone()));
                span_rewrites.push(PlannedSpanRewrite {
                    byte_range: span.byte_range,
                    target: RewriteTarget::VaultAsset(target_vault_wp),
                    suffix,
                });
            }
            Err(issue) => {
                analyzed_by_source.insert(canonical_ref, Err(issue.clone()));
                blocking_issues.push(issue);
            }
        }
    }

    let planned_rewrites = span_rewrites.len();
    Ok(NoteHandoffPlan {
        source_root: canonical_source_root,
        source_rel: source_wp.as_str().to_owned(),
        source_abs,
        target_root: target_root_resolved,
        target_dir,
        desired_stem,
        desired_extension,
        initial_target_rel,
        collision_policy: options.collision_policy,
        has_bom,
        resources,
        planned_rewrites,
        blocking_issues,
        initial_attempt,
        source_text,
        source_base,
        span_rewrites,
        source_vault_asset_rels,
        remove_source: options.remove_source,
        clean_source_vault: options.clean_source_vault,
    })
}

#[allow(clippy::too_many_arguments)]
fn analyze_local_asset(
    local_wp: &WorkspacePath,
    canonical_ref: &Path,
    meta: &std::fs::Metadata,
    from_source_vault: bool,
    original_destination: &str,
    source_ledger: &AssetLedger,
    target_root: &Path,
    target_root_exists: bool,
) -> Result<PlannedHandoffResource, HandoffBlockingIssue> {
    let mut file = File::open(canonical_ref).map_err(|err| HandoffBlockingIssue {
        kind: HandoffBlockingIssueKind::UnreadableAsset,
        destination: original_destination.to_owned(),
        message: format!("cannot open `{}`: {err}", local_wp.as_str()),
    })?;
    let probe = probe_reader(&mut file).map_err(|err| HandoffBlockingIssue {
        kind: HandoffBlockingIssueKind::UnreadableAsset,
        destination: original_destination.to_owned(),
        message: format!("cannot probe `{}`: {err}", local_wp.as_str()),
    })?;
    file.seek(SeekFrom::Start(0))
        .map_err(|err| HandoffBlockingIssue {
            kind: HandoffBlockingIssueKind::UnreadableAsset,
            destination: original_destination.to_owned(),
            message: format!("cannot rewind `{}`: {err}", local_wp.as_str()),
        })?;

    let bytes_len = meta.len();
    let (kind, ext, sha256, dimensions) = if let Some(probe) = probe {
        let kind = AssetKind::from(probe.kind);
        if bytes_len > kind.max_bytes() {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!(
                    "asset `{}` ({bytes_len} bytes) exceeds the {}-byte limit",
                    local_wp.as_str(),
                    kind.max_bytes()
                ),
            });
        }
        if probe.kind == MediaKind::Image && probe.container != Container::Svg {
            let mut raw = Vec::with_capacity(usize::try_from(bytes_len).unwrap_or(0));
            let (hashed_len, digest) = read_and_hash_bounded(&mut file, &mut raw, kind.max_bytes())
                .map_err(|err| HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: original_destination.to_owned(),
                    message: format!("cannot read `{}`: {err}", local_wp.as_str()),
                })?;
            if hashed_len != bytes_len {
                return Err(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: original_destination.to_owned(),
                    message: format!("image `{}` changed while reading", local_wp.as_str()),
                });
            }
            let decoded = decode_raster(&raw).map_err(|err| HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!("invalid image `{}`: {err}", local_wp.as_str()),
            })?;
            (
                AssetKind::Image,
                decoded.extension().to_owned(),
                digest,
                Some(decoded.dimensions()),
            )
        } else {
            let (hashed_len, digest) =
                hash_reader_bounded(&mut file, kind.max_bytes()).map_err(|err| {
                    HandoffBlockingIssue {
                        kind: HandoffBlockingIssueKind::UnreadableAsset,
                        destination: original_destination.to_owned(),
                        message: format!("cannot hash `{}`: {err}", local_wp.as_str()),
                    }
                })?;
            if hashed_len != bytes_len {
                return Err(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: original_destination.to_owned(),
                    message: format!("media `{}` changed while hashing", local_wp.as_str()),
                });
            }
            (
                kind,
                stored_extension(&probe, canonical_ref).to_owned(),
                digest,
                None,
            )
        }
    } else {
        if is_importable_media_path(canonical_ref) {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!(
                    "media file `{}` has unsupported or corrupt contents",
                    local_wp.as_str()
                ),
            });
        }
        if bytes_len > AssetKind::File.max_bytes() {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!(
                    "attachment `{}` ({bytes_len} bytes) exceeds the {}-byte limit",
                    local_wp.as_str(),
                    AssetKind::File.max_bytes()
                ),
            });
        }
        let (hashed_len, digest) = hash_reader_bounded(&mut file, AssetKind::File.max_bytes())
            .map_err(|err| HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::UnreadableAsset,
                destination: original_destination.to_owned(),
                message: format!("cannot hash attachment `{}`: {err}", local_wp.as_str()),
            })?;
        if hashed_len != bytes_len {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::UnreadableAsset,
                destination: original_destination.to_owned(),
                message: format!("attachment `{}` changed while hashing", local_wp.as_str()),
            });
        }
        (
            AssetKind::File,
            sanitize_generic_extension(canonical_ref),
            digest,
            None,
        )
    };

    let target_filename = if ext.is_empty() {
        format!("pica-{}", &sha256[..32])
    } else {
        format!("pica-{}.{ext}", &sha256[..32])
    };
    let target_vault_rel = format!(
        "{}/{}/{}",
        MANAGED_MEDIA_DIR,
        kind.vault_subdir(),
        target_filename
    );

    let target_already_exists = if target_root_exists {
        let dest_wp = sandbox::resolve(target_root, &target_vault_rel).map_err(|err| {
            HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!("invalid target vault path `{target_vault_rel}`: {err}"),
            }
        })?;
        let dest_abs = sandbox::check_real(target_root, &dest_wp, Path::new(dest_wp.as_str()))
            .map_err(|err| HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!("target vault path `{target_vault_rel}` is unsafe: {err}"),
            })?;
        if dest_abs.exists() {
            verify_existing_asset(&dest_abs, bytes_len, &sha256).map_err(|err| {
                HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::InvalidAsset,
                    destination: original_destination.to_owned(),
                    message: format!("target asset collision at `{target_vault_rel}`: {err}"),
                }
            })?;
            true
        } else {
            false
        }
    } else {
        false
    };

    // Preserve provenance from source ledger when available; never flatten indiscriminately.
    let asset_id = format!("sha256:{sha256}");
    let source_prov = source_ledger
        .entries
        .get(&asset_id)
        .or_else(|| source_ledger.by_relative_path(local_wp.as_str()));

    let (origin, original_name, imported_at_secs, dimensions, public_urls) =
        if let Some(prov) = source_prov {
            (
                prov.origin,
                prov.original_name.clone(),
                prov.imported_at_secs,
                dimensions.or(prov.dimensions),
                prov.public_urls.clone(),
            )
        } else if from_source_vault {
            let modified_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or_else(now_unix_secs, |d| d.as_secs());
            (
                AssetOrigin::Discovered,
                None,
                modified_secs,
                dimensions,
                BTreeMap::new(),
            )
        } else {
            let original_name = canonical_ref
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned);
            (
                AssetOrigin::ExternalImport,
                original_name,
                now_unix_secs(),
                dimensions,
                BTreeMap::new(),
            )
        };

    Ok(PlannedHandoffResource {
        source_rel: local_wp.as_str().to_owned(),
        source_abs: canonical_ref.to_path_buf(),
        kind,
        sha256,
        target_vault_rel,
        bytes: bytes_len,
        dimensions,
        target_already_exists,
        from_source_vault,
        origin,
        original_name,
        imported_at_secs,
        public_urls,
        extra_duplicate_sources: 0,
    })
}
