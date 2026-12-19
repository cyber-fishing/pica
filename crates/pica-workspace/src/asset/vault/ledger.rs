//! Only a missing ledger is an empty one. Recheck the version being edited
//! just before commit so a scan never replaces changes from another writer.
use std::path::{Path, PathBuf};

use super::{AssetLedger, MEDIA_LEDGER_FILE, default_ledger_version, ledger_lock};
use crate::{RecoveryBase, WorkspaceError, atomic, disk, sandbox};

pub(crate) struct LedgerCheck {
    path: PathBuf,
    base: Option<RecoveryBase>,
}

fn check_location(vault: &Path) -> Result<PathBuf, WorkspaceError> {
    let path = vault.join(MEDIA_LEDGER_FILE);
    for item in [vault, &path] {
        match std::fs::symlink_metadata(item) {
            Ok(meta) if meta.is_symlink() => {
                return Err(WorkspaceError::InvalidPath {
                    path: item.to_owned(),
                    reason: "the media vault and ledger must not be symbolic links",
                });
            }
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(WorkspaceError::from_io(item, err));
            }
            _ => {}
        }
    }
    Ok(path)
}

impl LedgerCheck {
    fn verify(&self) -> Result<(), WorkspaceError> {
        let path = &self.path;
        if let Some(vault) = path.parent() {
            check_location(vault)?;
        }
        match (self.base, disk::open_regular(path, path)) {
            (None, Err(WorkspaceError::NotFound { .. })) => return Ok(()),
            (Some(base), Ok((file, meta))) if meta.len() == base.len => {
                if base
                    .matches_reader(file)
                    .map_err(|err| WorkspaceError::from_io(path, err))?
                {
                    return Ok(());
                }
            }
            (_, Err(err)) => return Err(err),
            _ => {}
        }
        Err(WorkspaceError::DiskChanged { path: path.clone() })
    }

    pub(crate) fn existed(&self) -> bool {
        self.base.is_some()
    }

    pub(crate) fn save(self, ledger: &AssetLedger) -> Result<(), WorkspaceError> {
        let json = serde_json::to_vec_pretty(ledger)
            .map_err(|err| WorkspaceError::from_io(&self.path, std::io::Error::other(err)))?;
        atomic::write_atomic_checked(&self.path, &json, || self.verify())
    }

    pub(crate) fn remove(self) -> Result<(), WorkspaceError> {
        self.verify()?;
        std::fs::remove_file(&self.path).map_err(|err| WorkspaceError::from_io(&self.path, err))
    }
}

impl AssetLedger {
    /// Refuses overwriting an existing `ledger.json` that is unreadable, corrupt
    /// JSON, or from an unsupported schema version.
    pub(crate) fn ensure_not_corrupt(vault_abs: &Path) -> Result<(), WorkspaceError> {
        let _ = Self::load_for_update(vault_abs)?;
        Ok(())
    }

    pub(crate) fn load_for_update(vault: &Path) -> Result<(Self, LedgerCheck), WorkspaceError> {
        let path = check_location(vault)?;
        let (bytes, metadata) = match disk::read_regular(&path, &path) {
            Err(WorkspaceError::NotFound { .. }) => {
                return Ok((Self::default(), LedgerCheck { path, base: None }));
            }
            other => other?,
        };
        let ledger: Self = serde_json::from_slice(&bytes).map_err(|err| {
            WorkspaceError::from_io(
                &path,
                std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            )
        })?;
        if ledger.version != default_ledger_version() {
            return Err(WorkspaceError::from_io(
                &path,
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("unsupported media ledger version {}", ledger.version),
                ),
            ));
        }
        let base = Some(RecoveryBase::of(&bytes, Some(&metadata)));
        Ok((ledger, LedgerCheck { path, base }))
    }

    /// Assigns a publish URL in an existing workspace vault. A dry run
    /// validates the same paths and id but leaves the ledger untouched.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid or redirected locations, unreadable or
    /// unsupported ledgers and a concurrent change before the write.
    pub fn assign_public_url(
        workspace_root: &Path,
        vault_dir: &str,
        asset_id: &str,
        profile: &str,
        url: &str,
        dry_run: bool,
    ) -> Result<bool, WorkspaceError> {
        let root = std::fs::canonicalize(workspace_root)
            .map_err(|err| WorkspaceError::from_io(workspace_root, err))?;
        let wp = sandbox::resolve(&root, vault_dir)?;
        let vault = sandbox::check_real(&root, &wp, Path::new(wp.as_str()))?;
        if vault != root.join(wp.as_str()) {
            return Err(WorkspaceError::InvalidPath {
                path: vault_dir.into(),
                reason: "media vault must not redirect to another directory",
            });
        }
        let _guard = ledger_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut ledger, check) = Self::load_for_update(&vault)?;
        if !ledger.set_public_url(asset_id, profile, url) {
            return Ok(false);
        }
        if !dry_run {
            check.save(&ledger)?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_ledger_json_is_never_overwritten_by_save() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let vault = tmp.path().join(".pica-assets");
        std::fs::create_dir_all(&vault).expect("mkdir");
        let ledger_path = vault.join(MEDIA_LEDGER_FILE);
        let corrupt = "{corrupt ledger bytes kept verbatim";
        std::fs::write(&ledger_path, corrupt).expect("write corrupt");

        let loaded = AssetLedger::load(&vault);
        assert!(loaded.entries.is_empty());
        assert!(loaded.save(&vault).is_err());
        assert_eq!(
            std::fs::read_to_string(&ledger_path).expect("read"),
            corrupt
        );
    }
}
