//! Locally verified HTML stored in the workspace. A copied checkout may
//! contain arbitrary bytes at a cache path. Only a receipt outside the
//! workspace can authorize those exact bytes as output.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use pica_workspace::WORKSPACE_CACHE_DIR;
use sha2::{Digest, Sha256};

use super::{ENTRY_BYTES, regular_file};

const CACHE_SUBDIR: &str = "site-html";
const IGNORE: &[u8] = b"# Rebuildable Pica site cache\n*\n";
pub(super) const RECEIPTS: &str = "workspace-html-digests-v1";

pub(super) struct WorkspaceCache {
    private: PathBuf,
    pages: PathBuf,
}

impl WorkspaceCache {
    pub(super) fn prepare(root: &Path) -> Option<Self> {
        let private = root.join(WORKSPACE_CACHE_DIR);
        ensure_directory(&private).ok()?;
        let pages = private.join(CACHE_SUBDIR);
        ensure_directory(&pages).ok()?;
        let cache = Self { private, pages };
        cache.ensure_ignore()?;
        Some(cache)
    }

    /// Returns the folder only while every cache component is still a plain directory.
    pub(super) fn directory(&self) -> Option<&Path> {
        (is_plain_directory(&self.private) && is_plain_directory(&self.pages))
            .then_some(self.pages.as_path())
    }

    fn ensure_ignore(&self) -> Option<()> {
        let directory = self.directory()?;
        let path = directory.join(".gitignore");
        if missing(&path) {
            let mut temp = tempfile::NamedTempFile::new_in(directory).ok()?;
            temp.write_all(IGNORE).ok()?;
            // Another builder may have installed the same file.
            let _ = temp.persist_noclobber(&path);
        }
        let mut found = [0; IGNORE.len()];
        let mut file = regular_file(&path, IGNORE.len() as u64, IGNORE.len() as u64)?;
        file.read_exact(&mut found).ok()?;
        (found == IGNORE).then_some(())
    }

    pub(super) fn restore(&self, name: &str, receipts: &Path, output: &Path) -> Option<()> {
        if !is_plain_directory(receipts) {
            return None;
        }
        let receipt = receipt_path(receipts, name)?;
        let mut expected = [0; 32];
        regular_file(&receipt, 32, 32)?
            .read_exact(&mut expected)
            .ok()?;
        let input = regular_file(&self.directory()?.join(name), 1, ENTRY_BYTES)?;
        // The exact bytes that were checked are the ones eventually published.
        let parent = output.parent()?;
        fs::create_dir_all(parent).ok()?;
        #[cfg(unix)]
        let mut temporary = {
            use std::os::unix::fs::PermissionsExt as _;
            // Publish restored pages with the same default mode as converted pages.
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(parent)
                .ok()?
        };
        #[cfg(not(unix))]
        let mut temporary = tempfile::NamedTempFile::new_in(parent).ok()?;
        let digest = transfer(input, temporary.as_file_mut())?;
        if digest != expected {
            return None;
        }
        temporary.persist(output).ok()?;
        Some(())
    }

    /// Once the receipt is stored, return whether the workspace entry was also stored.
    pub(super) fn store(&self, name: &str, receipts: &Path, output: &Path) -> Option<bool> {
        let directory = self.directory()?;
        let input = regular_file(output, 1, ENTRY_BYTES)?;
        ensure_directory(receipts).ok()?;
        let receipt = receipt_path(receipts, name)?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory).ok()?;
        let digest = transfer(input, temporary.as_file_mut())?;
        let mut record = tempfile::NamedTempFile::new_in(receipts).ok()?;
        record.write_all(&digest).ok()?;
        record.persist(receipt).ok()?;
        Some(
            self.directory()
                .is_some_and(|directory| temporary.persist(directory.join(name)).is_ok()),
        )
    }
}

fn receipt_path(receipts: &Path, name: &str) -> Option<PathBuf> {
    Some(receipts.join(format!("{}.sha256", name.strip_suffix(".html")?)))
}

/// Copies at most one page's byte budget while fingerprinting the bytes.
fn transfer(input: File, destination: &mut File) -> Option<[u8; 32]> {
    let mut input = input.take(ENTRY_BYTES + 1);
    let mut digest = Sha256::new();
    let mut total = 0;
    let mut chunk = [0; 32 * 1024];
    loop {
        let bytes = input.read(&mut chunk).ok()?;
        if bytes == 0 {
            break;
        }
        total += bytes as u64;
        if total > ENTRY_BYTES {
            return None;
        }
        digest.update(&chunk[..bytes]);
        destination.write_all(&chunk[..bytes]).ok()?;
    }
    (total > 0).then(|| digest.finalize().into())
}

fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if is_plain_directory(path) {
        Ok(())
    } else {
        Err(io::Error::other(
            "workspace cache path is not a plain directory",
        ))
    }
}

pub(super) fn is_plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
        && path.canonicalize().is_ok_and(|resolved| resolved == path)
}
