//! User-private, bounded and atomic link/Base/recovery storage.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use pica_buffer::Rope;
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::remote::RemoteSnapshot;
use crate::types::{
    AccountId, BaseSnapshot, ContentHash, FileToken, LinkId, MAX_CONTENT_BYTES, RemoteKind,
    RemoteVersion,
};

const RECORD_VERSION: u32 = 1;
const MAX_LINKS: usize = 64;
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const MAX_RECOVERY_BYTES: usize = 128 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RECOVERIES: usize = 2;
const MAX_RECOVERY_BUNDLES: usize = MAX_LINKS;

/// A persistent local↔remote link and its last common Base.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRecord {
    /// Schema version.
    pub version: u32,
    /// Stable link identity, independent of later local renames.
    pub id: LinkId,
    /// Canonical workspace root at the last validated location.
    pub workspace_root: PathBuf,
    /// Canonical absolute local document path.
    pub local_path: PathBuf,
    /// Verified non-secret account identity.
    pub account: AccountId,
    /// Feishu Drive file token.
    pub file_token: FileToken,
    /// Current native `.md` name.
    pub file_name: String,
    /// Remote type discriminator.
    pub remote_kind: RemoteKind,
    /// Last common exact body and remote version.
    pub base: BaseSnapshot,
    /// Hash of the local body actually used for the last successful sync.
    pub last_local_hash: ContentHash,
    /// Informational runtime revision; never durable authority.
    pub last_runtime_revision: Option<u64>,
    /// Online-document details; present only when `remote_kind` is `Docx`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docx: Option<DocxLink>,
}

/// Extra link data of an online Docx document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocxLink {
    /// The URL the user linked, without query or fragment.
    pub source_url: String,
}

impl SyncRecord {
    /// Creates a new validated record after a remote snapshot has been verified.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace_root: PathBuf,
        local_path: PathBuf,
        account: AccountId,
        file_token: FileToken,
        file_name: String,
        base: BaseSnapshot,
        last_runtime_revision: Option<u64>,
    ) -> Result<Self, StoreError> {
        let workspace = path_text(&workspace_root)?;
        let local = path_text(&local_path)?;
        let id = LinkId::generate(&workspace, &local, &account, &file_token);
        let last_local_hash = base.content_hash.clone();
        let record = Self {
            version: RECORD_VERSION,
            id,
            workspace_root,
            local_path,
            account,
            file_token,
            file_name,
            remote_kind: RemoteKind::NativeMarkdown,
            base,
            last_local_hash,
            last_runtime_revision,
            docx: None,
        };
        record.validate()?;
        Ok(record)
    }

    /// Validates all persisted invariants without touching the workspace.
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.version != RECORD_VERSION {
            return Err(StoreError::UnsupportedVersion(self.version));
        }
        LinkId::parse(self.id.as_str().to_owned()).map_err(StoreError::Corrupt)?;
        AccountId::parse(self.account.as_str().to_owned()).map_err(StoreError::Corrupt)?;
        FileToken::parse(self.file_token.as_str()).map_err(StoreError::Corrupt)?;
        ContentHash::parse(self.last_local_hash.as_str().to_owned())
            .map_err(StoreError::Corrupt)?;
        self.base.validate().map_err(StoreError::Corrupt)?;
        validate_location(&self.workspace_root, &self.local_path)?;
        match (self.remote_kind, &self.docx) {
            (RemoteKind::NativeMarkdown, None) => validate_remote_name(&self.file_name)?,
            (RemoteKind::Docx, Some(docx)) => validate_docx_link(&self.file_name, docx)?,
            _ => return Err(StoreError::Corrupt("remote kind and link data disagree")),
        }
        Ok(())
    }

    /// Validates a canonical workspace/document location before any remote write.
    pub fn validate_new_location(root: &Path, local: &Path) -> Result<(), StoreError> {
        validate_location(root, local)?;
        let canonical_root = fs::canonicalize(root).map_err(|error| StoreError::io(root, error))?;
        let canonical_local =
            fs::canonicalize(local).map_err(|error| StoreError::io(local, error))?;
        if canonical_root != root || canonical_local != local {
            return Err(StoreError::Invalid(
                "sync paths must be current canonical absolute paths",
            ));
        }
        Ok(())
    }

    /// Rejects a renamed, replaced or symlink-escaped local location.
    pub fn validate_current_location(&self) -> Result<(), StoreError> {
        self.validate()?;
        Self::validate_new_location(&self.workspace_root, &self.local_path)
    }

    /// Advances Base only to the body that was actually synchronized.
    pub fn advance_base(
        &mut self,
        body: String,
        remote_version: RemoteVersion,
        runtime_revision: Option<u64>,
    ) -> Result<(), StoreError> {
        self.last_local_hash = ContentHash::from_bytes(body.as_bytes());
        self.base = BaseSnapshot::new(body, remote_version);
        self.last_runtime_revision = runtime_revision;
        self.validate()
    }

    /// Advances Base from a frozen Rope without joining it before hashing.
    pub fn advance_base_from_rope(
        &mut self,
        body: &Rope,
        remote_version: RemoteVersion,
        runtime_revision: Option<u64>,
    ) -> Result<(), StoreError> {
        self.last_local_hash = ContentHash::from_rope(body);
        self.base = BaseSnapshot::new(body.to_string(), remote_version);
        self.last_runtime_revision = runtime_revision;
        self.validate()
    }

    /// Advances Base to the verified Remote body while recording the distinct
    /// local result hash. This is required after a merge: the merged result is
    /// not present remotely until a later push succeeds.
    pub fn advance_merged_base(
        &mut self,
        remote_body: String,
        local_result: &str,
        remote_version: RemoteVersion,
        runtime_revision: Option<u64>,
    ) -> Result<(), StoreError> {
        if local_result.len() > MAX_CONTENT_BYTES {
            return Err(StoreError::Corrupt("merged local result is too large"));
        }
        self.last_local_hash = ContentHash::from_bytes(local_result.as_bytes());
        self.base = BaseSnapshot::new(remote_body, remote_version);
        self.last_runtime_revision = runtime_revision;
        self.validate()
    }

    /// Updates the canonical local location while retaining the same LinkId.
    pub fn relocate(
        &mut self,
        workspace_root: PathBuf,
        local_path: PathBuf,
    ) -> Result<(), StoreError> {
        Self::validate_new_location(&workspace_root, &local_path)?;
        self.workspace_root = workspace_root;
        self.local_path = local_path;
        self.validate()
    }
}

impl fmt::Debug for SyncRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncRecord")
            .field("version", &self.version)
            .field("id", &self.id)
            .field("workspace_root", &"[redacted]")
            .field("local_path", &"[redacted]")
            .field("account", &self.account)
            .field("file_token", &self.file_token)
            .field("file_name", &self.file_name)
            .field("remote_kind", &self.remote_kind)
            .field("base", &self.base)
            .field("last_local_hash", &self.last_local_hash)
            .field("last_runtime_revision", &self.last_runtime_revision)
            .finish()
    }
}

/// Why a remote write needs manual recovery/review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryReason {
    /// The write transport failed; the remote may or may not have changed.
    Transport,
    /// A pre-write remote check detected a new version.
    RemoteChanged,
    /// The receipt and subsequent snapshot disagree.
    VersionMismatch,
    /// The final body differs from the exact attempted frozen Rope.
    ContentMismatch,
    /// A verified snapshot could not be obtained after the write.
    SnapshotUnavailable,
    /// The remote write was verified, but the local Base could not be replaced.
    BasePersist,
    /// The note's text just before a pull or conflict resolution replaced it.
    BeforePull,
}

/// Private recovery data for an ambiguous or failed remote write.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryRecord {
    /// Link whose Base must remain unchanged.
    pub link_id: LinkId,
    /// Account that authorized the attempt.
    pub account: AccountId,
    /// Target token.
    pub file_token: FileToken,
    /// Previous common remote version.
    pub base_version: Option<RemoteVersion>,
    /// Exact body sent on stdin.
    pub attempted_content: String,
    /// Hash of `attempted_content`.
    pub attempted_hash: ContentHash,
    /// Receipt version if overwrite returned one.
    pub receipt_version: Option<RemoteVersion>,
    /// Best-effort observed remote snapshot, if available.
    pub observed: Option<RemoteSnapshot>,
    /// Structured reason; no raw error/body/stderr text.
    pub reason: RecoveryReason,
}

impl RecoveryRecord {
    /// Validates bodies, hashes and versions before storage.
    pub fn validate(&self) -> Result<(), StoreError> {
        LinkId::parse(self.link_id.as_str().to_owned()).map_err(StoreError::Corrupt)?;
        AccountId::parse(self.account.as_str().to_owned()).map_err(StoreError::Corrupt)?;
        FileToken::parse(self.file_token.as_str()).map_err(StoreError::Corrupt)?;
        if let Some(version) = &self.base_version {
            RemoteVersion::parse(version.as_str().to_owned()).map_err(StoreError::Corrupt)?;
        }
        if self.attempted_content.len() > MAX_CONTENT_BYTES
            || self.attempted_hash != ContentHash::from_bytes(self.attempted_content.as_bytes())
        {
            return Err(StoreError::Corrupt("invalid attempted recovery body"));
        }
        if let Some(version) = &self.receipt_version {
            RemoteVersion::parse(version.as_str().to_owned()).map_err(StoreError::Corrupt)?;
        }
        if let Some(observed) = &self.observed {
            observed
                .validate()
                .map_err(|_| StoreError::Corrupt("invalid observed recovery snapshot"))?;
            if observed.file_token != self.file_token {
                return Err(StoreError::Corrupt("observed token differs from the link"));
            }
        }
        Ok(())
    }
}

impl fmt::Debug for RecoveryRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RecoveryRecord")
            .field("link_id", &self.link_id)
            .field("account", &self.account)
            .field("file_token", &self.file_token)
            .field("base_version", &self.base_version)
            .field("attempted_bytes", &self.attempted_content.len())
            .field("attempted_hash", &self.attempted_hash)
            .field("receipt_version", &self.receipt_version)
            .field(
                "observed_version",
                &self.observed.as_ref().map(|value| &value.version),
            )
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryBundle {
    version: u32,
    records: Vec<RecoveryRecord>,
}

/// A private root containing only application-managed link/recovery records.
#[derive(Clone, Debug)]
pub struct SyncStore {
    root: PathBuf,
    operation: Arc<Mutex<()>>,
    #[cfg(test)]
    fail_next_save: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SyncStore {
    /// Opens or creates a private root. The workspace is never inferred.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let store = Self {
            root: root.into(),
            operation: Arc::new(Mutex::new(())),
            #[cfg(test)]
            fail_next_save: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        prepare_private_directory(&store.root)?;
        prepare_private_directory(&store.root.join("links"))?;
        prepare_private_directory(&store.root.join("recovery"))?;
        Ok(store)
    }

    /// Returns the private root for user-facing storage lifecycle information.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Atomically saves one link and Base in the same record.
    pub fn save(&self, record: &SyncRecord) -> Result<(), StoreError> {
        let _operation = self.operation();
        self.save_unlocked(record)
    }

    /// Replaces a record only if its complete persisted value still equals
    /// `expected`. Clones of one store share the check-and-write lock.
    pub fn compare_and_save(
        &self,
        expected: &SyncRecord,
        updated: &SyncRecord,
    ) -> Result<(), StoreError> {
        if expected.id != updated.id {
            return Err(StoreError::Invalid(
                "conditional replacement changed the link id",
            ));
        }
        let _operation = self.operation();
        let current = self.load_unlocked(&expected.id)?;
        if current != *expected {
            return Err(StoreError::ConcurrentModification);
        }
        self.save_unlocked(updated)
    }

    fn save_unlocked(&self, record: &SyncRecord) -> Result<(), StoreError> {
        #[cfg(test)]
        if self
            .fail_next_save
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Err(StoreError::Invalid("injected save failure"));
        }
        record.validate()?;
        let bytes = serde_json::to_vec(record)
            .map_err(|_| StoreError::Corrupt("record cannot be serialized"))?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(StoreError::Full("single link record is too large"));
        }
        let path = self.link_path(&record.id)?;
        if !path.exists() && self.list_unlocked()?.len() >= MAX_LINKS {
            return Err(StoreError::Full("too many active links"));
        }
        self.check_replacement_budget(&path, bytes.len())?;
        write_private_atomic(&path, &bytes)
    }

    /// Loads and validates one record with a hard read bound.
    pub fn load(&self, id: &LinkId) -> Result<SyncRecord, StoreError> {
        let _operation = self.operation();
        self.load_unlocked(id)
    }

    fn load_unlocked(&self, id: &LinkId) -> Result<SyncRecord, StoreError> {
        let path = self.link_path(id)?;
        let bytes = match read_private_bounded(&path, MAX_RECORD_BYTES) {
            Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(id.clone()));
            }
            result => result?,
        };
        let record: SyncRecord =
            serde_json::from_slice(&bytes).map_err(|_| StoreError::Corrupt("invalid link JSON"))?;
        if record.id != *id {
            return Err(StoreError::Corrupt("record id differs from its filename"));
        }
        record.validate()?;
        Ok(record)
    }

    /// Lists all valid links, bounded by `MAX_LINKS`.
    pub fn list(&self) -> Result<Vec<SyncRecord>, StoreError> {
        let _operation = self.operation();
        self.list_unlocked()
    }

    fn list_unlocked(&self) -> Result<Vec<SyncRecord>, StoreError> {
        let directory = self.root.join("links");
        let mut ids = Vec::new();
        for entry in fs::read_dir(&directory).map_err(|error| StoreError::io(&directory, error))? {
            let entry = entry.map_err(|error| StoreError::io(&directory, error))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            let Ok(id) = LinkId::parse(stem.to_owned()) else {
                continue;
            };
            ids.push(id);
            if ids.len() > MAX_LINKS {
                return Err(StoreError::Full("too many active links"));
            }
        }
        ids.sort();
        ids.into_iter().map(|id| self.load_unlocked(&id)).collect()
    }

    /// Removes only this link's private record; no document is touched.
    pub fn remove(&self, id: &LinkId) -> Result<(), StoreError> {
        let _operation = self.operation();
        let path = self.link_path(id)?;
        fs::remove_file(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StoreError::NotFound(id.clone())
            } else {
                StoreError::io(&path, error)
            }
        })
    }

    /// Saves bounded recovery information while retaining the current Base.
    pub fn save_recovery(&self, recovery: RecoveryRecord) -> Result<(), StoreError> {
        let _operation = self.operation();
        recovery.validate()?;
        let path = self.recovery_path(&recovery.link_id)?;
        if !path.exists() && self.recovery_ids_unlocked()?.len() >= MAX_RECOVERY_BUNDLES {
            return Err(StoreError::Full("too many recovery bundles"));
        }
        let mut bundle = self.read_recovery_bundle(&recovery.link_id)?;
        bundle.records.push(recovery);
        if bundle.records.len() > MAX_RECOVERIES {
            let excess = bundle.records.len() - MAX_RECOVERIES;
            bundle.records.drain(0..excess);
        }
        let bytes = serde_json::to_vec(&bundle)
            .map_err(|_| StoreError::Corrupt("recovery cannot be serialized"))?;
        if bytes.len() > MAX_RECOVERY_BYTES {
            return Err(StoreError::Full("recovery bundle is too large"));
        }
        self.check_replacement_budget(&path, bytes.len())?;
        write_private_atomic(&path, &bytes)
    }

    /// Reads retained recovery records for one link.
    pub fn recoveries(&self, id: &LinkId) -> Result<Vec<RecoveryRecord>, StoreError> {
        let _operation = self.operation();
        Ok(self.read_recovery_bundle(id)?.records)
    }

    /// Lists links that have retained recovery records, including a create
    /// whose remote verification failed before an active link was saved.
    pub fn recovery_ids(&self) -> Result<Vec<LinkId>, StoreError> {
        let _operation = self.operation();
        self.recovery_ids_unlocked()
    }

    fn recovery_ids_unlocked(&self) -> Result<Vec<LinkId>, StoreError> {
        let directory = self.root.join("recovery");
        let mut ids = Vec::new();
        for entry in fs::read_dir(&directory).map_err(|error| StoreError::io(&directory, error))? {
            let entry = entry.map_err(|error| StoreError::io(&directory, error))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            let Ok(id) = LinkId::parse(stem.to_owned()) else {
                continue;
            };
            // Validate ownership and hashes rather than merely listing a name.
            let _ = self.read_recovery_bundle(&id)?;
            ids.push(id);
            if ids.len() > MAX_LINKS {
                return Err(StoreError::Full("too many recovery bundles"));
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Deletes only this link's recovery bundle, never unknown files.
    pub fn clear_recoveries(&self, id: &LinkId) -> Result<(), StoreError> {
        let _operation = self.operation();
        let path = self.recovery_path(id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(StoreError::io(path, error)),
        }
    }

    #[cfg(test)]
    pub(crate) fn fail_next_save(&self) {
        self.fail_next_save
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn operation(&self) -> MutexGuard<'_, ()> {
        self.operation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn read_recovery_bundle(&self, id: &LinkId) -> Result<RecoveryBundle, StoreError> {
        let path = self.recovery_path(id)?;
        if !path.exists() {
            return Ok(RecoveryBundle {
                version: RECORD_VERSION,
                records: Vec::new(),
            });
        }
        let bytes = read_private_bounded(&path, MAX_RECOVERY_BYTES)?;
        let bundle: RecoveryBundle = serde_json::from_slice(&bytes)
            .map_err(|_| StoreError::Corrupt("invalid recovery JSON"))?;
        if bundle.version != RECORD_VERSION {
            return Err(StoreError::UnsupportedVersion(bundle.version));
        }
        if bundle.records.len() > MAX_RECOVERIES
            || bundle.records.iter().any(|record| record.link_id != *id)
        {
            return Err(StoreError::Corrupt("invalid recovery bundle ownership"));
        }
        for record in &bundle.records {
            record.validate()?;
        }
        Ok(bundle)
    }

    fn link_path(&self, id: &LinkId) -> Result<PathBuf, StoreError> {
        LinkId::parse(id.as_str().to_owned()).map_err(StoreError::Invalid)?;
        Ok(self
            .root
            .join("links")
            .join(format!("{}.json", id.as_str())))
    }

    fn recovery_path(&self, id: &LinkId) -> Result<PathBuf, StoreError> {
        LinkId::parse(id.as_str().to_owned()).map_err(StoreError::Invalid)?;
        Ok(self
            .root
            .join("recovery")
            .join(format!("{}.json", id.as_str())))
    }

    fn check_replacement_budget(&self, path: &Path, new_bytes: usize) -> Result<(), StoreError> {
        let old = fs::metadata(path).map_or(0, |metadata| metadata.len());
        let total = self.total_bytes()?.saturating_sub(old);
        if total.saturating_add(new_bytes as u64) > MAX_TOTAL_BYTES {
            Err(StoreError::Full("total private storage is too large"))
        } else {
            Ok(())
        }
    }

    fn total_bytes(&self) -> Result<u64, StoreError> {
        let mut total = 0_u64;
        for directory in [
            self.root.clone(),
            self.root.join("links"),
            self.root.join("recovery"),
        ] {
            for entry in
                fs::read_dir(&directory).map_err(|error| StoreError::io(&directory, error))?
            {
                let entry = entry.map_err(|error| StoreError::io(&directory, error))?;
                let metadata = fs::symlink_metadata(entry.path())
                    .map_err(|error| StoreError::io(entry.path(), error))?;
                if metadata.file_type().is_file() {
                    total = total.saturating_add(metadata.len());
                }
            }
        }
        Ok(total)
    }
}

fn validate_location(root: &Path, local: &Path) -> Result<(), StoreError> {
    path_text(root)?;
    path_text(local)?;
    if !root.is_absolute() || !local.is_absolute() || root == local || !local.starts_with(root) {
        return Err(StoreError::Corrupt(
            "local path must be a canonical descendant of workspace root",
        ));
    }
    for path in [root, local] {
        if path
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
        {
            return Err(StoreError::Corrupt("canonical path contains traversal"));
        }
    }
    if local.extension().and_then(|extension| extension.to_str()) != Some("md") {
        return Err(StoreError::Corrupt("local sync target must be a .md file"));
    }
    Ok(())
}

fn validate_remote_name(name: &str) -> Result<(), StoreError> {
    if name.is_empty()
        || name.len() > 1024
        || !name.ends_with(".md")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        Err(StoreError::Corrupt(
            "remote target is not a native .md file",
        ))
    } else {
        Ok(())
    }
}

fn validate_docx_link(title: &str, docx: &DocxLink) -> Result<(), StoreError> {
    if title.len() > 1024 || title.chars().any(char::is_control) {
        return Err(StoreError::Corrupt("online document title is invalid"));
    }
    if docx.source_url.len() > 2048 || docx.source_url.chars().any(char::is_control) {
        return Err(StoreError::Corrupt("online document URL is invalid"));
    }
    Ok(())
}

pub(crate) fn path_text(path: &Path) -> Result<String, StoreError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(StoreError::Invalid("canonical path must be valid UTF-8"))
}

fn prepare_private_directory(root: &Path) -> Result<(), StoreError> {
    if fs::symlink_metadata(root).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err(StoreError::Invalid("private sync directory is a symlink"));
    }
    fs::create_dir_all(root).map_err(|error| StoreError::io(root, error))?;
    if !fs::metadata(root)
        .map_err(|error| StoreError::io(root, error))?
        .is_dir()
    {
        return Err(StoreError::Invalid("private sync root is not a directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))
            .map_err(|error| StoreError::io(root, error))?;
    }
    Ok(())
}

fn read_private_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, StoreError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| StoreError::io(path, error))?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(StoreError::Invalid("private record is not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(StoreError::Invalid(
                "private record is accessible by group/other",
            ));
        }
    }
    if metadata.len() > limit as u64 {
        return Err(StoreError::Full("private record exceeds its read limit"));
    }
    let file = fs::File::open(path).map_err(|error| StoreError::io(path, error))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| StoreError::io(path, error))?;
    if bytes.len() > limit {
        return Err(StoreError::Full(
            "private record grew beyond its read limit",
        ));
    }
    Ok(bytes)
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let directory = path
        .parent()
        .ok_or(StoreError::Invalid("private record has no parent"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".pica-lark-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder
        .tempfile_in(directory)
        .map_err(|error| StoreError::io(path, error))?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|error| StoreError::io(path, error))?;
    temp.persist(path)
        .map_err(|error| StoreError::io(path, error.error))?;
    #[cfg(unix)]
    if let Ok(directory) = fs::File::open(directory) {
        let _ = directory.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(root: &Path, body: &str) -> SyncRecord {
        let workspace = root.join("workspace");
        let local = workspace.join("笔记.md");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(&local, body).expect("local");
        SyncRecord::new(
            fs::canonicalize(workspace).expect("root"),
            fs::canonicalize(local).expect("local"),
            AccountId::parse("ou_example").expect("account"),
            FileToken::parse("boxcnexample").expect("token"),
            "笔记.md".to_owned(),
            BaseSnapshot::new(
                body.to_owned(),
                RemoteVersion::parse("100").expect("version"),
            ),
            Some(7),
        )
        .expect("record")
    }

    #[test]
    fn save_load_round_trip_is_atomic_and_private() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let mut record = record(directory.path(), "中文 🙂\r\n");
        store.save(&record).expect("save");
        assert_eq!(store.load(&record.id).expect("load"), record);
        record
            .advance_base(
                "next\n".to_owned(),
                RemoteVersion::parse("101").expect("version"),
                Some(8),
            )
            .expect("advance");
        store.save(&record).expect("replace");
        assert_eq!(store.load(&record.id).expect("new").base.content, "next\n");
        let names: Vec<_> = fs::read_dir(store.root().join("links"))
            .expect("links")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names.len(), 1, "a temporary file was retained");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(store.root())
                    .expect("root")
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            let path = store.link_path(&record.id).expect("path");
            assert_eq!(
                fs::metadata(path).expect("record").permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn hash_mismatch_and_future_schema_are_rejected() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let record = record(directory.path(), "base");
        store.save(&record).expect("save");
        let path = store.link_path(&record.id).expect("path");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
        value["base"]["content"] = serde_json::Value::String("tampered".to_owned());
        fs::write(&path, serde_json::to_vec(&value).expect("JSON")).expect("tamper");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
        }
        assert!(matches!(
            store.load(&record.id),
            Err(StoreError::Corrupt(_))
        ));
        value["version"] = serde_json::Value::from(99);
        fs::write(&path, serde_json::to_vec(&value).expect("JSON")).expect("version");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
        }
        assert!(matches!(
            store.load(&record.id),
            Err(StoreError::Corrupt(_) | StoreError::UnsupportedVersion(99))
        ));
    }

    #[test]
    fn recovery_is_bounded_redacted_and_does_not_advance_base() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let record = record(directory.path(), "base");
        store.save(&record).expect("save");
        for version in ["101", "102", "103"] {
            let recovery = RecoveryRecord {
                link_id: record.id.clone(),
                account: record.account.clone(),
                file_token: record.file_token.clone(),
                base_version: Some(record.base.remote_version.clone()),
                attempted_content: format!("private body {version}"),
                attempted_hash: ContentHash::from_bytes(
                    format!("private body {version}").as_bytes(),
                ),
                receipt_version: Some(RemoteVersion::parse(version).expect("version")),
                observed: None,
                reason: RecoveryReason::VersionMismatch,
            };
            assert!(!format!("{recovery:?}").contains("private body"));
            store.save_recovery(recovery).expect("recovery");
        }
        let recoveries = store.recoveries(&record.id).expect("recoveries");
        assert_eq!(recoveries.len(), MAX_RECOVERIES);
        assert_eq!(
            recoveries[0]
                .receipt_version
                .as_ref()
                .expect("version")
                .as_str(),
            "102"
        );
        assert_eq!(store.load(&record.id).expect("base").base.content, "base");
        store.remove(&record.id).expect("unlink");
        assert_eq!(
            store.recoveries(&record.id).expect("retained").len(),
            2,
            "unlink deleted recovery data implicitly"
        );
        store.clear_recoveries(&record.id).expect("clear");
        assert!(store.recoveries(&record.id).expect("empty").is_empty());
    }

    #[test]
    fn conditional_replacement_never_overwrites_a_newer_record() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let expected = record(directory.path(), "base");
        store.save(&expected).expect("save");
        let mut current = expected.clone();
        current.last_runtime_revision = Some(99);
        store.save(&current).expect("newer record");
        let mut updated = expected.clone();
        updated
            .advance_base(
                "next".to_owned(),
                RemoteVersion::parse("101").expect("version"),
                Some(8),
            )
            .expect("advance");
        assert!(matches!(
            store.compare_and_save(&expected, &updated),
            Err(StoreError::ConcurrentModification)
        ));
        assert_eq!(store.load(&expected.id).expect("load"), current);
        store.compare_and_save(&current, &updated).expect("replace");
        assert_eq!(store.load(&expected.id).expect("updated"), updated);
    }

    #[test]
    fn concurrent_clones_cannot_exceed_the_active_link_budget() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let template = record(directory.path(), "base");
        let mut workers = Vec::new();
        for index in 0..MAX_LINKS + 8 {
            let store = store.clone();
            let mut record = template.clone();
            record.id = LinkId::parse(format!("{index:064x}")).expect("link id");
            workers.push(std::thread::spawn(move || store.save(&record)));
        }
        let results: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().expect("worker"))
            .collect();
        assert_eq!(
            results.iter().filter(|result| result.is_ok()).count(),
            MAX_LINKS
        );
        assert!(results.iter().all(|result| match result {
            Ok(()) | Err(StoreError::Full(_)) => true,
            Err(_) => false,
        }));
        assert_eq!(store.list().expect("list").len(), MAX_LINKS);
    }

    #[test]
    fn recovery_bundle_count_stays_enumerable_at_its_global_limit() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let template = record(directory.path(), "base");
        let make = |index: usize| RecoveryRecord {
            link_id: LinkId::parse(format!("{index:064x}")).expect("link id"),
            account: template.account.clone(),
            file_token: template.file_token.clone(),
            base_version: None,
            attempted_content: "attempt".to_owned(),
            attempted_hash: ContentHash::from_bytes(b"attempt"),
            receipt_version: None,
            observed: None,
            reason: RecoveryReason::BasePersist,
        };
        for index in 0..MAX_RECOVERY_BUNDLES {
            store.save_recovery(make(index)).expect("recovery");
        }
        assert!(matches!(
            store.save_recovery(make(MAX_RECOVERY_BUNDLES)),
            Err(StoreError::Full(_))
        ));
        assert_eq!(
            store.recovery_ids().expect("recovery ids").len(),
            MAX_RECOVERY_BUNDLES
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_group_readable_record_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path().join("private")).expect("store");
        let record = record(directory.path(), "base");
        store.save(&record).expect("save");
        let path = store.link_path(&record.id).expect("path");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("mode");
        assert!(matches!(
            store.load(&record.id),
            Err(StoreError::Invalid(_))
        ));
    }
}
