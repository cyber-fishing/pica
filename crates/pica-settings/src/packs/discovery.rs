use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use super::{ACTION_MANIFEST_FILE, PACK_MANIFEST_FILE, PACK_MAX_PER_DIR, PackError, PackManifest};
use crate::user_config_path;

/// Where a Layer 0 pack or standalone action manifest was discovered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PackSource {
    /// `<config_dir>/packs/`
    UserConfig,
    /// `<workspace>/.pica-packs/`
    Workspace,
}

impl PackSource {
    /// Stable lowercase slug for CLI/JSON serialization.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::UserConfig => "user",
            Self::Workspace => "workspace",
        }
    }
}

/// Non-fatal issue recorded when one pack/action manifest in a scanned root is rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackLoadIssue {
    /// Path of the rejected manifest file.
    pub path: PathBuf,
    /// Human-readable validation or IO error reason.
    pub reason: String,
}

/// One validated manifest discovered from disk by [`discover_pack_manifests`].
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredPack {
    /// Parsed and validated manifest (external actions normalized to `enabled = false`).
    pub manifest: PackManifest,
    /// Origin directory category.
    pub source: PackSource,
    /// Canonical path to the manifest file inside its pack root.
    pub path: PathBuf,
    /// Measured load and validation time in milliseconds.
    pub load_ms: f64,
}

/// Canonical discovery result returned by [`discover_pack_manifests`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackDiscoveryResult {
    /// Valid discovered packs in deterministic ID order (workspace overrides user on collision).
    pub packs: Vec<DiscoveredPack>,
    /// Non-fatal load/validation/containment issues.
    pub issues: Vec<PackLoadIssue>,
}

/// Single-source pack and standalone `action.toml` directory scanner shared by
/// `pica-cli` and `pica-workbench`.
///
/// Scans `<config_dir>/packs/` first, then `<workspace>/.pica-packs/` (overriding
/// user packs on ID collision). All discovered external actions are normalized to
/// `enabled = false` so imported files can never self-enable.
#[must_use]
pub fn discover_pack_manifests(
    config_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> PackDiscoveryResult {
    let mut by_id: BTreeMap<String, DiscoveredPack> = BTreeMap::new();
    let mut issues = Vec::new();

    let user_dir = user_packs_dir(config_dir);
    scan_pack_root(&user_dir, PackSource::UserConfig, &mut by_id, &mut issues);

    if let Some(workspace) = workspace_root {
        let ws_dir = workspace_packs_dir(workspace);
        scan_pack_root(&ws_dir, PackSource::Workspace, &mut by_id, &mut issues);
    }

    PackDiscoveryResult {
        packs: by_id.into_values().collect(),
        issues,
    }
}

fn scan_pack_root(
    root: &Path,
    source: PackSource,
    by_id: &mut BTreeMap<String, DiscoveredPack>,
    issues: &mut Vec<PackLoadIssue>,
) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let pack_manifest = path.join(PACK_MANIFEST_FILE);
            if pack_manifest.exists() {
                candidates.push(pack_manifest);
            }
            let action_manifest = path.join(ACTION_MANIFEST_FILE);
            if action_manifest.exists() {
                candidates.push(action_manifest);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name == PACK_MANIFEST_FILE
                    || name.ends_with(".pica-pack.toml")
                    || name == ACTION_MANIFEST_FILE
                    || name.ends_with(".action.toml")
            })
        {
            candidates.push(path);
        }
    }
    candidates.sort();
    candidates.truncate(PACK_MAX_PER_DIR);

    for candidate in candidates {
        let start = Instant::now();
        let canonical = match ensure_contained_pack_path(root, &candidate) {
            Ok(path) => path,
            Err(err) => {
                issues.push(PackLoadIssue {
                    path: candidate,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        let mut manifest = match PackManifest::load_pack_or_action_file(&canonical) {
            Ok(m) => m,
            Err(err) => {
                issues.push(PackLoadIssue {
                    path: canonical,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        // Security invariant: externally discovered actions never self-enable.
        for action in &mut manifest.actions {
            action.enabled = false;
        }
        let load_ms = start.elapsed().as_secs_f64() * 1000.0;
        let id = manifest.id.clone();
        by_id.insert(
            id,
            DiscoveredPack {
                manifest,
                source,
                path: canonical,
                load_ms,
            },
        );
    }
}

/// Returns the user-level Layer 0 packs directory (`<config_dir>/packs`).
#[must_use]
pub fn user_packs_dir(config_dir: Option<&Path>) -> PathBuf {
    match config_dir {
        Some(dir) => dir.join("packs"),
        None => user_config_path()
            .parent()
            .map_or_else(|| PathBuf::from("packs"), |parent| parent.join("packs")),
    }
}

/// Returns the workspace-level Layer 0 packs directory (`<workspace>/.pica-packs`).
#[must_use]
pub fn workspace_packs_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".pica-packs")
}

/// Validates that `candidate` stays strictly inside `root` without path traversal
/// or escaping symlinks.
///
/// # Errors
///
/// Returns [`PackError::UnsafePath`] if `candidate` traverses above `root` or
/// resolves via symlink outside `root`.
pub fn ensure_contained_pack_path(root: &Path, candidate: &Path) -> Result<PathBuf, PackError> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(PackError::UnsafePath {
            field: "path",
            reason: "parent directory traversal ('..') is forbidden",
        });
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|source| PackError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    let canonical_candidate = std::fs::canonicalize(candidate).map_err(|source| PackError::Io {
        path: candidate.to_path_buf(),
        source,
    })?;
    if !canonical_candidate.starts_with(&canonical_root) {
        return Err(PackError::UnsafePath {
            field: "path",
            reason: "pack path escapes its pack root directory",
        });
    }
    Ok(canonical_candidate)
}
