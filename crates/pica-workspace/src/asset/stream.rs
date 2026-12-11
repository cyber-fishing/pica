//! Streaming import of audio and video: the source is hashed and copied to a
//! staging file in fixed-size chunks, verified, then moved into place without
//! replacing anything. The staging file is removed on every failure, and
//! leftovers of a killed run are swept before the next one starts.

use std::fs::File;
use std::path::Path;

use pica_media::{CopyError, MediaProbe, copy_hashed, probe_reader, sweep_stale_staging};
use tempfile::{Builder, NamedTempFile};

use super::kind::stored_extension;
use super::{
    AssetError, AssetImportMeta, AssetKind, AssetStore, ImportHooks, StoredAsset, too_large,
};
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::shown;

const STAGING_PREFIX: &str = ".pica-import-";
const STAGING_SUFFIX: &str = ".tmp";

#[cfg(unix)]
const NEW_FILE_MODE: u32 = 0o644;

/// Maps a stopped copy to the import's error.
pub(super) fn asset_error(
    error: CopyError,
    kind: AssetKind,
    source: &Path,
    directory: &WorkspacePath,
) -> AssetError {
    match error {
        CopyError::Read(error) => WorkspaceError::from_io(source, error).into(),
        CopyError::Write(error) => WorkspaceError::from_io(shown(directory), error).into(),
        CopyError::TooLarge(_) => too_large(kind),
        CopyError::Cancelled => AssetError::Cancelled,
    }
}

fn is_import_staging(name: &str) -> bool {
    name.starts_with(STAGING_PREFIX) && name.ends_with(STAGING_SUFFIX)
}

impl AssetStore {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn import_stream(
        &self,
        document: &WorkspacePath,
        source: &Path,
        mut input: File,
        probe: &MediaProbe,
        expected: u64,
        hooks: ImportHooks<'_>,
        meta: &AssetImportMeta,
    ) -> Result<StoredAsset, AssetError> {
        let kind = AssetKind::from(probe.kind);
        let extension = stored_extension(probe, source);

        // The directory must exist to hold the staging file; the final name is
        // only known once the hash is.
        let directory = self.prepare_directory()?;
        sweep_stale_staging(&directory, &is_import_staging);
        let mut staging = staging_file(&directory)?;
        let copied = copy_hashed(
            &mut input,
            staging.as_file_mut(),
            kind.max_bytes(),
            &|| hooks.is_cancelled(),
            &mut |done| hooks.report(done, expected),
        )
        .map_err(|error| asset_error(error, kind, source, &self.directory))?;
        if copied.bytes != expected {
            return Err(AssetError::SourceChanged);
        }
        staging
            .as_file()
            .sync_all()
            .map_err(|error| WorkspaceError::from_io(shown(&self.directory), error))?;
        verify_staged(&mut staging, probe)?;

        let (path, real) = self.destination(kind, &copied.digest, extension)?;
        let reused = match std::fs::metadata(&real) {
            Ok(_) => {
                self.verify_existing(&path, &real, &copied, kind, hooks)?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let real = self.prepare_parent(&path)?;
                match staging.persist_noclobber(&real) {
                    Ok(_) => false,
                    // Another import of the same bytes won the race.
                    Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        self.verify_existing(&path, &real, &copied, kind, hooks)?;
                        true
                    }
                    Err(error) => {
                        return Err(WorkspaceError::from_io(shown(&path), error.error).into());
                    }
                }
            }
            Err(error) => return Err(WorkspaceError::from_io(shown(&path), error).into()),
        };
        self.record_provenance_if_managed(
            &copied.digest,
            &path,
            kind,
            copied.bytes,
            None,
            document,
            meta,
        );
        let label = source
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (destination, markdown) = self.reference(document, &path, &label);
        Ok(StoredAsset {
            path,
            destination,
            markdown,
            kind,
            dimensions: None,
            bytes: copied.bytes,
            reused,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn import_unprobed_stream(
        &self,
        document: &WorkspacePath,
        source: &Path,
        mut input: File,
        kind: AssetKind,
        extension: &str,
        expected: u64,
        hooks: ImportHooks<'_>,
        meta: &AssetImportMeta,
        is_embed: bool,
    ) -> Result<StoredAsset, AssetError> {
        let directory = self.prepare_directory()?;
        sweep_stale_staging(&directory, &is_import_staging);
        let mut staging = staging_file(&directory)?;
        let copied = copy_hashed(
            &mut input,
            staging.as_file_mut(),
            kind.max_bytes(),
            &|| hooks.is_cancelled(),
            &mut |done| hooks.report(done, expected),
        )
        .map_err(|error| asset_error(error, kind, source, &self.directory))?;
        if copied.bytes != expected {
            return Err(AssetError::SourceChanged);
        }
        staging
            .as_file()
            .sync_all()
            .map_err(|error| WorkspaceError::from_io(shown(&self.directory), error))?;

        let (path, real) = self.destination(kind, &copied.digest, extension)?;
        let reused = match std::fs::metadata(&real) {
            Ok(_) => {
                self.verify_existing(&path, &real, &copied, kind, hooks)?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let real = self.prepare_parent(&path)?;
                match staging.persist_noclobber(&real) {
                    Ok(_) => false,
                    Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        self.verify_existing(&path, &real, &copied, kind, hooks)?;
                        true
                    }
                    Err(error) => {
                        return Err(WorkspaceError::from_io(shown(&path), error.error).into());
                    }
                }
            }
            Err(error) => return Err(WorkspaceError::from_io(shown(&path), error).into()),
        };
        self.record_provenance_if_managed(
            &copied.digest,
            &path,
            kind,
            copied.bytes,
            None,
            document,
            meta,
        );
        let label = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (destination, markdown) = self.reference_with_embed(document, &path, &label, is_embed);
        Ok(StoredAsset {
            path,
            destination,
            markdown,
            kind,
            dimensions: None,
            bytes: copied.bytes,
            reused,
        })
    }

    /// An existing file at the content name must be exactly these bytes.
    fn verify_existing(
        &self,
        path: &WorkspacePath,
        real: &Path,
        copied: &pica_media::Copied,
        kind: AssetKind,
        hooks: ImportHooks<'_>,
    ) -> Result<(), AssetError> {
        let io = |error| WorkspaceError::from_io(shown(path), error);
        let metadata = std::fs::metadata(real).map_err(io)?;
        if !metadata.is_file() || metadata.len() != copied.bytes {
            return Err(AssetError::Collision(path.clone()));
        }
        let mut file = File::open(real).map_err(io)?;
        let existing = copy_hashed(
            &mut file,
            &mut std::io::sink(),
            kind.max_bytes(),
            &|| hooks.is_cancelled(),
            &mut |_| {},
        )
        .map_err(|error| asset_error(error, kind, real, path))?;
        if existing.digest == copied.digest {
            Ok(())
        } else {
            Err(AssetError::Collision(path.clone()))
        }
    }
}

fn staging_file(directory: &Path) -> Result<NamedTempFile, AssetError> {
    let mut builder = Builder::new();
    builder.prefix(STAGING_PREFIX).suffix(STAGING_SUFFIX);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(NEW_FILE_MODE));
    }
    Ok(builder
        .tempfile_in(directory)
        .map_err(|error| WorkspaceError::from_io(directory, error))?)
}

/// The staged copy must still probe as the same container the source did, so a
/// file swapped or truncated during the copy never becomes a blob.
fn verify_staged(staging: &mut NamedTempFile, expected: &MediaProbe) -> Result<(), AssetError> {
    use std::io::{Seek, SeekFrom};
    let io = |error| WorkspaceError::from_io(Path::new("staged import"), error);
    let file = staging.as_file_mut();
    file.seek(SeekFrom::Start(0)).map_err(io)?;
    let probe = probe_reader(file).map_err(io)?;
    match probe {
        Some(found) if found.kind == expected.kind && found.container == expected.container => {
            Ok(())
        }
        _ => Err(AssetError::SourceChanged),
    }
}
