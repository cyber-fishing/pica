//! Target discovery, output path assignment, and note reference/incremental
//! preflight analysis for batch export planning.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use pica_buffer::Rope;
use pica_markdown::{
    CustomSyntaxRuleSet, DialectFlags, ExportDegradeTarget, GlossaryEntry, SyntaxTree,
};
use pica_workspace::link_scan::split_local_destination;
use pica_workspace::{FolderViewRules, WorkspacePath, WorkspaceSession};
use sha2::{Digest, Sha256};

use crate::assets::{degrade_if_enabled, degrade_target_for_format};
use crate::ast::GlossaryExportMode;
use crate::error::ExportError;
use crate::glossary::export_markdown_with_glossary;

use super::links::{
    ResolvedLocal, collect_cst_references, is_markdown_path, lookup_batch_target,
    resolve_local_in_workspace,
};
use super::report::{BatchManifest, BatchWarning, BatchWarningKind, sha256_file, sha256_hex};
use super::{
    BatchExportRequest, BatchMediaLayout, BatchOutputLayout, BatchTargetFormat, FlatCollisionPolicy,
};

pub(super) struct LoadedCandidate {
    pub source_rel: String,
    pub source_abs: PathBuf,
    pub bytes: Vec<u8>,
    pub rope: Rope,
    pub tree: SyntaxTree,
}

pub(super) struct NoteAnalysis {
    pub input_digest: String,
    pub planned_media_count: usize,
    pub warnings: Vec<BatchWarning>,
}

/// Discovers candidate workspace paths from `--all` and/or explicit files and
/// directories, enforcing workspace sandbox containment and `.gitignore`/`.picaignore`.
pub(super) fn discover_candidates(
    session: &WorkspaceSession,
    folder_rules: &FolderViewRules,
    canonical_workspace: &Path,
    req: &BatchExportRequest,
) -> Result<Vec<WorkspacePath>, ExportError> {
    let mut all_listed: Option<Vec<WorkspacePath>> = None;
    let mut selected: BTreeMap<String, WorkspacePath> = BTreeMap::new();
    if req.all {
        for wp in ensure_all_listed(&mut all_listed, session, folder_rules)? {
            selected.insert(wp.as_str().to_owned(), wp.clone());
        }
    }

    for raw_input in &req.inputs {
        let candidate_abs = if raw_input.is_absolute() {
            raw_input.clone()
        } else {
            canonical_workspace.join(raw_input)
        };
        let real = candidate_abs
            .canonicalize()
            .map_err(|error| ExportError::io(format!("reading {}", raw_input.display()), error))?;
        if !real.starts_with(canonical_workspace) {
            return Err(ExportError::io(
                "path outside workspace sandbox",
                std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!(
                        "{} is outside workspace {}",
                        raw_input.display(),
                        canonical_workspace.display()
                    ),
                ),
            ));
        }
        if real == canonical_workspace {
            for wp in ensure_all_listed(&mut all_listed, session, folder_rules)? {
                selected.insert(wp.as_str().to_owned(), wp.clone());
            }
            continue;
        }
        let rel = path_to_slash_rel(&real, canonical_workspace)?;
        if real.is_dir() {
            let prefix = format!("{rel}/");
            for wp in ensure_all_listed(&mut all_listed, session, folder_rules)? {
                if wp.as_str().starts_with(&prefix) {
                    selected.insert(wp.as_str().to_owned(), wp.clone());
                }
            }
        } else if real.is_file() {
            let wp = session.resolve(&rel).map_err(|error| {
                ExportError::io(
                    format!("path outside workspace sandbox: {rel}"),
                    std::io::Error::new(ErrorKind::PermissionDenied, error.to_string()),
                )
            })?;
            selected.insert(wp.as_str().to_owned(), wp);
        } else {
            return Err(ExportError::invalid_argument(format!(
                "{} is neither a regular file nor a directory",
                raw_input.display()
            )));
        }
    }

    Ok(selected.into_values().collect())
}

fn ensure_all_listed<'a>(
    cache: &'a mut Option<Vec<WorkspacePath>>,
    session: &WorkspaceSession,
    folder_rules: &FolderViewRules,
) -> Result<&'a [WorkspacePath], ExportError> {
    if cache.is_none() {
        let files: Vec<WorkspacePath> = session
            .markdown_files()
            .map_err(|error| {
                ExportError::io("listing workspace notes", std::io::Error::other(error))
            })?
            .into_iter()
            .filter(|wp| folder_rules.admits(wp, false))
            .collect();
        *cache = Some(files);
    }
    Ok(cache.as_deref().unwrap_or(&[]))
}

pub(super) fn path_to_slash_rel(real: &Path, root: &Path) -> Result<String, ExportError> {
    let rel = real.strip_prefix(root).map_err(|_| {
        ExportError::io(
            "path outside workspace sandbox",
            std::io::Error::new(ErrorKind::PermissionDenied, "path escapes workspace"),
        )
    })?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        let Some(s) = comp.as_os_str().to_str() else {
            return Err(ExportError::invalid_argument(
                "non-UTF-8 path inside workspace is not supported",
            ));
        };
        parts.push(s);
    }
    Ok(parts.join("/"))
}

pub(super) fn assign_output_paths(
    candidates: &[LoadedCandidate],
    format: BatchTargetFormat,
    layout: BatchOutputLayout,
) -> Result<BTreeMap<String, String>, ExportError> {
    let ext = format.default_extension();
    let mut target_map = BTreeMap::new();
    let mut taken: HashMap<String, String> = HashMap::new();

    for cand in candidates {
        let desired = match layout {
            BatchOutputLayout::Mirror => replace_extension(&cand.source_rel, ext),
            BatchOutputLayout::Flat { .. } => {
                let name = cand
                    .source_rel
                    .rsplit('/')
                    .next()
                    .unwrap_or(&cand.source_rel);
                replace_extension(name, ext)
            }
        };
        let key = desired.to_lowercase();
        let final_out = if let Some(existing_src) = taken.get(&key) {
            match layout {
                BatchOutputLayout::Flat {
                    collision: FlatCollisionPolicy::Suffix,
                } => allocate_suffix_path(&desired, ext, &taken),
                BatchOutputLayout::Mirror
                | BatchOutputLayout::Flat {
                    collision: FlatCollisionPolicy::Error,
                } => {
                    return Err(ExportError::io(
                        "output path collision",
                        std::io::Error::new(
                            ErrorKind::AlreadyExists,
                            format!(
                                "{} and {} both map to {desired}; use mirror layout or --collision suffix",
                                existing_src, cand.source_rel
                            ),
                        ),
                    ));
                }
            }
        } else {
            desired
        };
        taken.insert(final_out.to_lowercase(), cand.source_rel.clone());
        target_map.insert(cand.source_rel.clone(), final_out);
    }

    Ok(target_map)
}

fn replace_extension(path: &str, new_ext: &str) -> String {
    let (dir_prefix, file_name) = match path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name),
        None => (String::new(), path),
    };
    let stem = match file_name.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s,
        _ => file_name,
    };
    format!("{dir_prefix}{stem}.{new_ext}")
}

fn allocate_suffix_path(desired: &str, ext: &str, taken: &HashMap<String, String>) -> String {
    let suffix = format!(".{ext}");
    let stem = desired.strip_suffix(&suffix).unwrap_or(desired);
    let mut n = 2_usize;
    loop {
        let candidate = format!("{stem}-{n}.{ext}");
        if !taken.contains_key(&candidate.to_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

pub(super) fn prepare_for_scan(
    tree: &SyntaxTree,
    rope: &Rope,
    custom_syntax: &CustomSyntaxRuleSet,
    format: BatchTargetFormat,
    workspace_glossary: &[GlossaryEntry],
    glossary_mode: Option<GlossaryExportMode>,
) -> (SyntaxTree, Rope) {
    let target = match format.as_export_format() {
        Some(fmt) => degrade_target_for_format(fmt),
        None => ExportDegradeTarget::Markdown,
    };
    let (mut active_tree, mut active_rope) =
        match degrade_if_enabled(tree, rope, Some(custom_syntax), target) {
            Some((r, t)) => (t, r),
            None => (tree.clone(), rope.clone()),
        };
    if format == BatchTargetFormat::Markdown
        && let Some(mode) = glossary_mode
    {
        let rendered =
            export_markdown_with_glossary(&active_tree, &active_rope, workspace_glossary, mode);
        active_rope = Rope::from(rendered.as_str());
        active_tree = SyntaxTree::parse(&active_rope, DialectFlags::pica());
    }
    (active_tree, active_rope)
}

pub(super) fn analyze_note_references(
    cand: &LoadedCandidate,
    canonical_workspace: &Path,
    target_map: &BTreeMap<String, String>,
    folded_map: &HashMap<String, Vec<String>>,
    req: &BatchExportRequest,
) -> NoteAnalysis {
    let (active_tree, active_rope) = prepare_for_scan(
        &cand.tree,
        &cand.rope,
        &req.custom_syntax,
        req.format,
        &req.workspace_glossary,
        req.glossary_mode,
    );
    let source_text = active_rope.to_string();
    let refs = collect_cst_references(&active_tree, &active_rope, &source_text);

    let mut warnings = Vec::new();
    let mut media_deps: BTreeMap<String, String> = BTreeMap::new();
    let mut linked_targets: BTreeSet<(String, String)> = BTreeSet::new();

    for r in refs {
        if r.dest_range.is_none() {
            continue;
        }
        let Some((path_part, _)) = split_local_destination(&r.decoded) else {
            continue;
        };
        match resolve_local_in_workspace(canonical_workspace, &cand.source_rel, path_part) {
            ResolvedLocal::SandboxEscape => warnings.push(BatchWarning {
                kind: BatchWarningKind::SandboxEscape,
                source: cand.source_rel.clone(),
                target: r.decoded,
                message: "resource path escapes workspace sandbox".to_owned(),
            }),
            ResolvedLocal::Inside {
                normalized_rel,
                real,
            } => {
                if !r.is_embed
                    && let Some(target_out) =
                        lookup_batch_target(target_map, folded_map, &normalized_rel)
                {
                    linked_targets.insert((normalized_rel, target_out.to_owned()));
                    continue;
                }
                match real {
                    Some(real_path) => {
                        if !r.is_embed && is_markdown_path(&normalized_rel) {
                            warnings.push(BatchWarning {
                                kind: BatchWarningKind::OutOfBatchLink,
                                source: cand.source_rel.clone(),
                                target: r.decoded,
                                message: format!(
                                    "link points to note outside this batch ({normalized_rel})"
                                ),
                            });
                        } else if (r.is_embed || req.portable)
                            && !media_deps.contains_key(&normalized_rel)
                            && let Ok(digest) = sha256_file(&real_path)
                        {
                            media_deps.insert(normalized_rel, digest);
                        }
                    }
                    None => warnings.push(BatchWarning {
                        kind: if r.is_embed {
                            BatchWarningKind::MissingMedia
                        } else {
                            BatchWarningKind::BrokenLink
                        },
                        source: cand.source_rel.clone(),
                        target: r.decoded,
                        message: if r.is_embed {
                            format!("missing media resource ({normalized_rel})")
                        } else {
                            format!("broken local link ({normalized_rel})")
                        },
                    }),
                }
            }
        }
    }

    let mut hasher = Sha256::new();
    hasher.update(b"src:");
    hasher.update(sha256_hex(&cand.bytes).as_bytes());
    for (dep_rel, dep_hash) in &media_deps {
        hasher.update(b"\ndep:");
        hasher.update(dep_rel.as_bytes());
        hasher.update(b"=");
        hasher.update(dep_hash.as_bytes());
    }
    for (src_link, dst_link) in &linked_targets {
        hasher.update(b"\nlink:");
        hasher.update(src_link.as_bytes());
        hasher.update(b"->");
        hasher.update(dst_link.as_bytes());
    }
    let input_digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    NoteAnalysis {
        input_digest,
        planned_media_count: media_deps.len(),
        warnings,
    }
}

pub(super) fn compute_options_digest(
    req: &BatchExportRequest,
    target_map: &BTreeMap<String, String>,
) -> String {
    let mut hasher = Sha256::new();
    let media_desc = match &req.media_layout {
        BatchMediaLayout::SharedAssetsDir { dir } => format!("shared:{dir}"),
        BatchMediaLayout::PerNoteAssets { dir } => format!("per-note:{dir}"),
    };
    let layout_desc = match req.layout {
        BatchOutputLayout::Mirror => "mirror",
        BatchOutputLayout::Flat {
            collision: FlatCollisionPolicy::Error,
        } => "flat:error",
        BatchOutputLayout::Flat {
            collision: FlatCollisionPolicy::Suffix,
        } => "flat:suffix",
    };
    let line = format!(
        "fmt={};portable={};media={media_desc};split={};base={:?};profile={:?};standalone={};theme={:?};remote={};glossary={:?};syntax={:016x};link={:?};layout={layout_desc}",
        req.format.name(),
        req.portable,
        req.split_media_by_kind,
        req.media_base_url,
        req.public_url_profile,
        req.standalone,
        req.theme,
        req.allow_remote_images,
        req.glossary_mode,
        req.custom_syntax.signature(),
        req.link_policy,
    );
    hasher.update(line.as_bytes());
    for entry in &req.workspace_glossary {
        hasher.update(b"\ng:");
        hasher.update(entry.term.as_bytes());
        hasher.update(b"=");
        hasher.update(entry.definition.as_bytes());
    }
    for (src, dst) in target_map {
        hasher.update(b"\nm:");
        hasher.update(src.as_bytes());
        hasher.update(b"->");
        hasher.update(dst.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_incremental_hit(
    manifest: Option<&BatchManifest>,
    output_dir: &Path,
    format_name: &str,
    runtime_fingerprint: &str,
    options_digest: &str,
    source_rel: &str,
    output_rel: &str,
    input_digest: &str,
) -> (bool, u64, Vec<String>) {
    let Some(m) = manifest else {
        return (false, 0, Vec::new());
    };
    if m.format != format_name
        || m.runtime_fingerprint != runtime_fingerprint
        || m.options_digest != options_digest
    {
        return (false, 0, Vec::new());
    }
    let Some(entry) = m.entries.get(source_rel) else {
        return (false, 0, Vec::new());
    };
    if entry.output != output_rel || entry.input_digest != input_digest {
        return (false, 0, Vec::new());
    }
    let out_file = output_dir.join(&entry.output);
    let Ok(actual_hash) = sha256_file(&out_file) else {
        return (false, 0, Vec::new());
    };
    if actual_hash != entry.output_sha256 {
        return (false, 0, Vec::new());
    }
    for asset_rel in &entry.assets {
        if !output_dir.join(asset_rel).is_file() {
            return (false, 0, Vec::new());
        }
    }
    (true, entry.bytes, entry.assets.clone())
}

pub(super) fn is_strict_blocking(kind: BatchWarningKind) -> bool {
    matches!(
        kind,
        BatchWarningKind::BrokenLink
            | BatchWarningKind::MissingMedia
            | BatchWarningKind::OutOfBatchLink
            | BatchWarningKind::SandboxEscape
    )
}
