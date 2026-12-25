//! Unified Categorized Media Vault (`.pica-assets/{images,audio,video}/`),
//! cryptographic provenance ledger (`ledger.json`), lossless CST reference
//! auditing, and grace-window orphan garbage collection.
//!
//! Layout inside a workspace:
//! ```text
//! <workspace>/
//! ├── notes.md                  (note folders stay free of image/video clutter)
//! └── .pica-assets/             (hidden from Files tree & Folder Browser)
//!     ├── images/pica-<hash>.png
//!     ├── audio/pica-<hash>.mp3
//!     ├── video/pica-<hash>.mp4
//!     └── ledger.json           (unique SHA-256 provenance + optional publish URLs)
//! ```

mod gc;
mod ledger;

#[cfg(test)]
pub(super) use self::gc::gc_with_trash;
pub use self::gc::{MediaGcReport, gc_media_vault, media_gc_due};

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::kind::AssetKind;
use super::references::collect_workspace_media_references;
use crate::cleanup::rel_forward_slash;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::WorkspaceConfig;
use crate::{atomic, sandbox};

/// Filename of the unique media provenance ledger inside the managed vault.
pub const MEDIA_LEDGER_FILE: &str = "ledger.json";

/// Default grace period (24 hours) for quiet automatic orphan GC so freshly
/// imported assets in unsaved drafts are never stripped prematurely.
pub const DEFAULT_AUTO_GC_GRACE_SECS: u64 = 24 * 60 * 60;

/// How a media asset entered the workspace vault.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetOrigin {
    /// Pasted directly from the OS clipboard.
    Clipboard,
    /// Dropped onto an editor pane from the OS file manager.
    FileDrop,
    /// Chosen from the native file picker dialog.
    #[default]
    FilePicker,
    /// Imported via CLI, Feishu sync, or external tool.
    ExternalImport,
    /// Discovered already on disk inside the vault without an existing ledger row.
    Discovered,
}

/// Optional provenance metadata supplied when importing an asset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetImportMeta {
    /// Entry channel through which the asset was imported.
    pub origin: AssetOrigin,
    /// Original human filename (when available, e.g. `"diagram.png"` or `"demo.mp4"`).
    pub original_name: Option<String>,
}

/// Unique cryptographic provenance record for one managed media asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetProvenance {
    /// Canonical cryptographic identity (`"sha256:<64-lowercase-hex>"`).
    pub asset_id: String,
    /// Normalized workspace-relative path (e.g. `".pica-assets/images/pica-<hash>.png"`).
    pub relative_path: String,
    /// Categorized media kind (`image`, `audio`, or `video`).
    pub kind: AssetKind,
    /// Exact byte size on disk.
    pub bytes: u64,
    /// Pixel dimensions for raster images, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<(u32, u32)>,
    /// Unix timestamp (seconds) when first imported into the vault.
    pub imported_at_secs: u64,
    /// Original import channel.
    pub origin: AssetOrigin,
    /// Original source filename before content-addressed naming, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    /// Workspace-relative Markdown note where this asset was first inserted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_inserted_in: Option<String>,
    /// Assigned public/CDN URLs keyed by publish target profile (e.g. `"default"`,
    /// `"r2-cdn"`, `"oss"`), ready for future web-publishing link assignment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_urls: BTreeMap<String, String>,
}

/// Persistent provenance ledger stored atomically at `<vault>/ledger.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetLedger {
    /// Schema version (currently `1`).
    #[serde(default = "default_ledger_version")]
    pub version: u32,
    /// Provenance records keyed by unique `asset_id` (`"sha256:<64-hex>"`).
    #[serde(default)]
    pub entries: BTreeMap<String, AssetProvenance>,
}

const fn default_ledger_version() -> u32 {
    1
}

impl Default for AssetLedger {
    fn default() -> Self {
        Self {
            version: default_ledger_version(),
            entries: BTreeMap::new(),
        }
    }
}

impl AssetLedger {
    /// Loads `<vault_abs>/ledger.json`, returning an empty ledger when missing or corrupt.
    #[must_use]
    pub fn load(vault_abs: &Path) -> Self {
        let path = vault_abs.join(MEDIA_LEDGER_FILE);
        match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Atomically persists `<vault_abs>/ledger.json`, refusing to overwrite corrupt files.
    ///
    /// # Errors
    /// Returns [`WorkspaceError`] on corrupt ledger, directory creation, or I/O failure.
    pub fn save(&self, vault_abs: &Path) -> Result<(), WorkspaceError> {
        Self::ensure_not_corrupt(vault_abs)?;
        std::fs::create_dir_all(vault_abs)
            .map_err(|error| WorkspaceError::from_io(vault_abs, error))?;
        let path = vault_abs.join(MEDIA_LEDGER_FILE);
        let json = serde_json::to_vec_pretty(self).map_err(|error| {
            WorkspaceError::from_io(&path, std::io::Error::other(error.to_string()))
        })?;
        atomic::write_atomic(&path, &json)
    }

    /// Upserts a provenance record by `asset_id`, preserving first-import timestamps
    /// and any previously assigned `public_urls` when identical content is reused.
    pub fn upsert(&mut self, record: AssetProvenance) {
        match self.entries.get_mut(&record.asset_id) {
            Some(existing) => {
                existing.relative_path = record.relative_path;
                existing.bytes = record.bytes;
                if existing.dimensions.is_none() {
                    existing.dimensions = record.dimensions;
                }
                if existing.original_name.is_none() {
                    existing.original_name = record.original_name;
                }
                if existing.first_inserted_in.is_none() {
                    existing.first_inserted_in = record.first_inserted_in;
                }
                for (profile, url) in record.public_urls {
                    existing.public_urls.entry(profile).or_insert(url);
                }
            }
            None => {
                self.entries.insert(record.asset_id.clone(), record);
            }
        }
    }

    /// Assigns a published public/CDN URL for `asset_id` under `profile` (e.g. `"default"`).
    ///
    /// Returns `true` when the asset existed in the ledger and was updated.
    pub fn set_public_url(
        &mut self,
        asset_id: &str,
        profile: impl Into<String>,
        url: impl Into<String>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(asset_id) else {
            return false;
        };
        entry.public_urls.insert(profile.into(), url.into());
        true
    }

    /// Looks up a provenance record by normalized workspace-relative path.
    #[must_use]
    pub fn by_relative_path(&self, rel_path: &str) -> Option<&AssetProvenance> {
        self.entries
            .values()
            .find(|entry| entry.relative_path == rel_path)
    }
}

/// Process-wide lock protecting atomic read-modify-write updates to `ledger.json`
/// across concurrent background import threads.
pub(crate) fn ledger_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Atomically records one imported asset's provenance in `<vault_abs>/ledger.json`.
pub(crate) fn record_provenance(vault_abs: &Path, record: AssetProvenance) {
    let _guard = ledger_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Ok((mut ledger, check)) = AssetLedger::load_for_update(vault_abs) {
        ledger.upsert(record);
        let _ = check.save(&ledger);
    }
}

/// Per-category storage & reference totals inside the managed media vault.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultKindStats {
    /// Total files of this kind currently stored in the vault.
    pub total_count: usize,
    /// Total bytes occupied by files of this kind.
    pub total_bytes: u64,
    /// Number of files referenced by at least one Markdown note.
    pub referenced_count: usize,
    /// Number of unreferenced orphan files of this kind.
    pub orphan_count: usize,
    /// Total bytes reclaimable from unreferenced orphan files of this kind.
    pub orphan_bytes: u64,
}

/// Combined provenance + live reference list for one asset in the vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultAssetStatus {
    /// Unique provenance record.
    pub provenance: AssetProvenance,
    /// Sorted workspace-relative Markdown note paths referencing this asset.
    pub referenced_by: Vec<String>,
    /// File last-modification Unix timestamp (seconds), used for GC grace checks.
    pub modified_secs: u64,
}

/// Complete audit snapshot of the workspace's managed media vault.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaVaultReport {
    /// Vault relative directory (e.g. `".pica-assets"`).
    pub vault_dir: String,
    /// Total managed media files across images, audio, and video.
    pub total_assets: usize,
    /// Total bytes across all managed media files.
    pub total_bytes: u64,
    /// Assets currently referenced by at least one Markdown document.
    pub referenced_assets: usize,
    /// Unreferenced orphan assets eligible for cleanup.
    pub orphan_assets: usize,
    /// Total bytes occupied by orphan assets.
    pub orphan_bytes: u64,
    /// Categorized breakdown for images (`images/`).
    pub images: VaultKindStats,
    /// Categorized breakdown for audio (`audio/`).
    pub audio: VaultKindStats,
    /// Categorized breakdown for video (`video/`).
    pub video: VaultKindStats,
    /// Categorized breakdown for generic managed file attachments (`files/`).
    #[serde(default)]
    pub files: VaultKindStats,
    /// Detailed per-asset provenance and reference mapping.
    pub items: Vec<VaultAssetStatus>,
}

/// Scans the workspace's Markdown corpus via the lossless `pica-markdown` CST
/// (zero regex!) and cross-references every managed file in `vault_dir`
/// (`images/`, `audio/`, `video/`, plus any legacy top-level media) against
/// `ledger.json`.
///
/// `open_documents` optionally supplies unsaved in-memory buffers `(path, text)`
/// so newly pasted assets in open editors are counted as referenced immediately.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized or
/// `vault_dir` fails sandbox validation.
pub fn scan_media_vault(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
) -> Result<MediaVaultReport, WorkspaceError> {
    let (report, _unreadable) = scan_media_vault_internal(
        workspace_root,
        config,
        vault_dir,
        open_documents,
        true,
        false,
    )?;
    Ok(report)
}

fn scan_media_vault_internal(
    workspace_root: &Path,
    _config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    update_ledger: bool,
    rehash_orphans: bool,
) -> Result<(MediaVaultReport, Vec<String>), WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    let vault_path = sandbox::resolve(&root, vault_dir)?;
    let vault_abs = sandbox::check_real(&root, &vault_path, Path::new(vault_path.as_str()))?;
    if vault_abs != root.join(vault_path.as_str()) {
        return Err(WorkspaceError::InvalidPath {
            path: vault_dir.into(),
            reason: "media vault must not redirect to another directory",
        });
    }
    let vault_prefix = vault_path.as_str().trim_end_matches('/').to_owned();

    // A workspace without managed files needs no Markdown parsing. Enumerate
    // candidates before the reference scan, and never hold the ledger lock during it.
    let mut report = MediaVaultReport {
        vault_dir: vault_prefix.clone(),
        ..MediaVaultReport::default()
    };
    if !vault_abs.is_dir() {
        return Ok((report, Vec::new()));
    }
    let mut disk_files = Vec::new();
    visit_vault_files(&root, &vault_abs, &mut |rel, path, size, modified| {
        disk_files.push((rel, path, size, modified));
        false
    });
    if disk_files.is_empty() {
        return Ok((report, Vec::new()));
    }
    let (mut referenced, unreadable_notes) =
        collect_workspace_media_references(&root, open_documents, |_| true);
    // Resolve aliases once per unique destination rather than per occurrence.
    let aliases: Vec<_> = referenced
        .keys()
        .filter_map(|rel| {
            if rel.starts_with(&vault_prefix)
                && rel.as_bytes().get(vault_prefix.len()) == Some(&b'/')
            {
                return None;
            }
            let path = WorkspacePath::from_normalized(rel.clone());
            let real = sandbox::check_real(&root, &path, Path::new(rel)).ok()?;
            if !real.starts_with(&vault_abs) {
                return None;
            }
            Some((rel.clone(), rel_forward_slash(&root, &real)?))
        })
        .collect();
    for (alias, real) in aliases {
        if let Some(notes) = referenced.remove(&alias) {
            referenced.entry(real).or_default().extend(notes);
        }
    }
    // Read a versioned snapshot. Hashing newly discovered media can take
    // seconds and must not hold up an unrelated paste or import.
    let (ledger, check) = AssetLedger::load_for_update(&vault_abs)?;
    let mut changes = Vec::new();
    let mut stale_ids = Vec::new();
    disk_files.sort_by(|a, b| a.0.cmp(&b.0));
    let by_path: BTreeMap<_, _> = ledger
        .entries
        .values()
        .map(|entry| (entry.relative_path.as_str(), entry))
        .collect();

    for (rel_path, abs_path, bytes, modified_secs) in disk_files {
        let refs: Vec<String> = referenced
            .remove(&rel_path)
            .map(|set| set.into_iter().collect())
            .unwrap_or_default();
        let is_orphan = refs.is_empty();

        let provenance = if let Some(&existing) = by_path.get(rel_path.as_str()) {
            let mut updated = existing.clone();
            let needs_rehash = updated.bytes != bytes || (rehash_orphans && is_orphan);
            if needs_rehash {
                let fresh_id = match hash_file_sha256(&abs_path) {
                    Ok(digest) => Some(format!("sha256:{digest}")),
                    Err(err) if rehash_orphans && err.kind() == std::io::ErrorKind::NotFound => {
                        continue;
                    }
                    Err(err) => return Err(WorkspaceError::from_io(&abs_path, err)),
                };
                if let Some(fresh_id) = fresh_id {
                    let id_changed = updated.asset_id != fresh_id;
                    let bytes_changed = updated.bytes != bytes;
                    if id_changed {
                        stale_ids.push(updated.asset_id.clone());
                        updated.asset_id = fresh_id;
                    }
                    if bytes_changed {
                        updated.bytes = bytes;
                    }
                    if update_ledger && (id_changed || bytes_changed) {
                        changes.push(updated.clone());
                    }
                }
            }
            updated
        } else {
            let digest = hash_file_sha256(&abs_path)
                .map_err(|err| WorkspaceError::from_io(&abs_path, err))?;
            let kind = infer_kind_from_vault_path(&rel_path);
            let discovered = AssetProvenance {
                asset_id: format!("sha256:{digest}"),
                relative_path: rel_path.clone(),
                kind,
                bytes,
                dimensions: None,
                imported_at_secs: modified_secs,
                origin: AssetOrigin::Discovered,
                original_name: None,
                first_inserted_in: refs.first().cloned(),
                public_urls: BTreeMap::new(),
            };
            if update_ledger {
                changes.push(discovered.clone());
            }
            discovered
        };

        report.total_assets += 1;
        report.total_bytes = report.total_bytes.saturating_add(bytes);
        if is_orphan {
            report.orphan_assets += 1;
            report.orphan_bytes = report.orphan_bytes.saturating_add(bytes);
        } else {
            report.referenced_assets += 1;
        }
        let kind_stats = match provenance.kind {
            AssetKind::Image => &mut report.images,
            AssetKind::Audio => &mut report.audio,
            AssetKind::Video => &mut report.video,
            AssetKind::File => &mut report.files,
        };
        kind_stats.total_count += 1;
        kind_stats.total_bytes = kind_stats.total_bytes.saturating_add(bytes);
        if is_orphan {
            kind_stats.orphan_count += 1;
            kind_stats.orphan_bytes = kind_stats.orphan_bytes.saturating_add(bytes);
        } else {
            kind_stats.referenced_count += 1;
        }

        report.items.push(VaultAssetStatus {
            provenance,
            referenced_by: refs,
            modified_secs,
        });
    }

    if !changes.is_empty() {
        let _guard = ledger_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ledger = ledger;
        for id in stale_ids {
            ledger.entries.remove(&id);
        }
        for record in changes {
            ledger.entries.retain(|id, entry| {
                entry.relative_path != record.relative_path || id == &record.asset_id
            });
            ledger.upsert(record);
        }
        check.save(&ledger)?;
    }

    Ok((report, unreadable_notes))
}

/// Stop at the first entry for which the visitor returns true.
fn visit_vault_files(
    root: &Path,
    dir: &Path,
    visit: &mut dyn FnMut(String, PathBuf, u64, u64) -> bool,
) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if ft.is_dir() {
            if visit_vault_files(root, &path, visit) {
                return true;
            }
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        if name_s == MEDIA_LEDGER_FILE
            || name_s.starts_with(".pica-")
            || name_s.ends_with(".tmp")
            || name_s == ".DS_Store"
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(u64::MAX, |d| d.as_secs());
        let Some(rel_str) = rel_forward_slash(root, &path) else {
            continue;
        };
        if visit(rel_str, path, meta.len(), modified_secs) {
            return true;
        }
    }
    false
}

fn infer_kind_from_vault_path(rel_path: &str) -> AssetKind {
    if rel_path.contains("/files/") {
        return AssetKind::File;
    }
    if rel_path.contains("/video/") {
        return AssetKind::Video;
    }
    if rel_path.contains("/audio/") {
        return AssetKind::Audio;
    }
    if rel_path.contains("/images/") {
        return AssetKind::Image;
    }
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("mp4" | "m4v" | "mov" | "webm" | "mkv" | "ogv") => AssetKind::Video,
        Some("wav" | "mp3" | "m4a" | "aac" | "flac" | "aiff" | "aif" | "caf" | "ogg" | "oga") => {
            AssetKind::Audio
        }
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg") => AssetKind::Image,
        _ => AssetKind::File,
    }
}

pub(super) fn hash_file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
