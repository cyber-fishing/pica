//! A package is downloaded outside the editor, in the destination directory.
//! The final name appears only after the body, size and digest have been checked.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};
use ureq::http::{Response, Uri};

use super::{RELEASE_USER_AGENT, ReleasePackage};
use crate::lock_or_recover;

const ASSET_HOST: &str = "release-assets.githubusercontent.com";
const BLOCK_BYTES: usize = 64 * 1024;

/// A failed download leaves the running app and existing files alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    /// The user cancelled the operation.
    #[error("download cancelled")]
    Cancelled,
    /// The transport failed, stalled or returned a non-success status.
    #[error("could not download the release package")]
    Network,
    /// The server tried to move the download outside GitHub release storage.
    #[error("unexpected release download destination")]
    Redirect,
    /// The package contents differ from GitHub's release metadata.
    #[error("release package size or SHA-256 mismatch")]
    Integrity,
    /// A different file already has this name, or the name is a link.
    #[error("the destination already contains a different file")]
    Conflict,
    /// The package could not be saved to local storage.
    #[error("could not save the release package")]
    Storage,
}

/// Shared by one download and the window that owns it. The owner can unlink
/// its own partial file on exit even if the worker is blocked in a network read.
#[derive(Default)]
pub struct DownloadControl {
    cancelled: AtomicBool,
    partial: Mutex<Option<tempfile::TempPath>>,
}

impl DownloadControl {
    /// Cancel this transfer and release its temporary name, never the destination.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let partial = lock_or_recover(&self.partial).take();
        drop(partial);
    }

    /// Whether the user or the owning window has cancelled the transfer.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn stage(
        &self,
        path: tempfile::TempPath,
        write: impl FnOnce() -> Result<(), DownloadError>,
    ) -> Result<tempfile::TempPath, DownloadError> {
        {
            let mut slot = lock_or_recover(&self.partial);
            if self.is_cancelled() {
                return Err(DownloadError::Cancelled);
            }
            if slot.is_some() {
                return Err(DownloadError::Storage);
            }
            *slot = Some(path);
        }
        // Never hold the lock across I/O or progress callbacks.
        let result = write();
        let path = lock_or_recover(&self.partial)
            .take()
            .ok_or(DownloadError::Cancelled)?;
        result?;
        Ok(path)
    }
}

impl ReleasePackage {
    /// Streams a package into an existing directory. An identical existing file
    /// can be reused after verification. Different files are never overwritten.
    /// The callback receives the bytes processed, and returns false to cancel.
    /// Run this on a worker. No login, proxy, cookies or editor state are used.
    ///
    /// # Errors
    /// Returns a bounded, URL-free error on failure or cancellation.
    pub fn download_to(
        &self,
        directory: &Path,
        progress: impl FnMut(u64) -> bool,
    ) -> Result<PathBuf, DownloadError> {
        self.download_cancellable(directory, &DownloadControl::default(), progress)
    }

    /// Download with an externally cancellable staging file. Use a separate
    /// [`DownloadControl`] per transfer and cancel it before the window exits.
    ///
    /// # Errors
    /// As for [`Self::download_to`], including cancellation by the owner.
    pub fn download_cancellable(
        &self,
        directory: &Path,
        control: &DownloadControl,
        progress: impl FnMut(u64) -> bool,
    ) -> Result<PathBuf, DownloadError> {
        self.save_with(directory, control, progress, || {
            let response = fetch_package(&self.url)?;
            Ok(response.into_body().into_reader())
        })
    }

    fn save_with<R: Read>(
        &self,
        directory: &Path,
        control: &DownloadControl,
        mut progress: impl FnMut(u64) -> bool,
        fetch: impl FnOnce() -> Result<R, DownloadError>,
    ) -> Result<PathBuf, DownloadError> {
        let mut progress = |bytes| !control.is_cancelled() && progress(bytes);
        if !progress(0) {
            return Err(DownloadError::Cancelled);
        }
        let destination = directory.join(&self.name);
        if self.existing(&destination, &mut progress)? {
            return Ok(destination);
        }

        let tmp = tempfile::Builder::new()
            .prefix(".pica-")
            .suffix(".part")
            .tempfile_in(directory)
            .map_err(|_| DownloadError::Storage)?;
        let (mut file, path) = tmp.into_parts();
        let path = control.stage(path, || {
            let body = fetch()?;
            self.verify(body, &mut file, &mut progress)?;
            file.sync_all().map_err(|_| DownloadError::Storage)
        })?;
        drop(file);
        mark_internet_origin(&path).map_err(|_| DownloadError::Storage)?;
        if !progress(self.bytes) {
            return Err(DownloadError::Cancelled);
        }
        path.persist_noclobber(&destination).map_err(|err| {
            if err.error.kind() == io::ErrorKind::AlreadyExists {
                DownloadError::Conflict
            } else {
                DownloadError::Storage
            }
        })?;
        Ok(destination)
    }

    /// Rechecks an already downloaded package locally before a user-requested
    /// handoff to the OS. Run on a worker, as this reads the whole file.
    ///
    /// # Errors
    /// Rejects missing files, unexpected filenames, symlinks, and changed bytes.
    pub fn verify_download(&self, path: &Path) -> Result<(), DownloadError> {
        if path.file_name() != Some(self.name.as_ref()) || !self.existing(path, |_| true)? {
            return Err(DownloadError::Integrity);
        }
        Ok(())
    }

    fn existing(
        &self,
        path: &Path,
        progress: impl FnMut(u64) -> bool,
    ) -> Result<bool, DownloadError> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() == self.bytes => {
                let file = File::open(path).map_err(|_| DownloadError::Storage)?;
                self.verify(file, io::sink(), progress)
                    .map_err(|error| match error {
                        DownloadError::Cancelled => error,
                        _ => DownloadError::Conflict,
                    })?;
                Ok(true)
            }
            Ok(_) => Err(DownloadError::Conflict),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(DownloadError::Storage),
        }
    }

    fn verify(
        &self,
        mut source: impl Read,
        mut target: impl Write,
        mut progress: impl FnMut(u64) -> bool,
    ) -> Result<(), DownloadError> {
        let mut buffer = vec![0; BLOCK_BYTES];
        let mut digest = Sha256::new();
        let mut total = 0;
        loop {
            if !progress(total) {
                return Err(DownloadError::Cancelled);
            }
            let n = source
                .read(&mut buffer)
                .map_err(|_| DownloadError::Network)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > self.bytes {
                return Err(DownloadError::Integrity);
            }
            digest.update(&buffer[..n]);
            target
                .write_all(&buffer[..n])
                .map_err(|_| DownloadError::Storage)?;
        }
        let actual: [u8; 32] = digest.finalize().into();
        if total != self.bytes || actual != self.digest {
            return Err(DownloadError::Integrity);
        }
        Ok(())
    }
}

fn fetch_package(url: &str) -> Result<Response<ureq::Body>, DownloadError> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15 * 60)))
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .https_only(true)
            .max_redirects(0)
            .user_agent(RELEASE_USER_AGENT)
            .proxy(None)
            .build(),
    );
    fetch_with(&agent, url)
}

fn fetch_with(agent: &ureq::Agent, url: &str) -> Result<Response<ureq::Body>, DownloadError> {
    let get = |url: &str| {
        agent
            .get(url)
            .header("Accept", "application/octet-stream")
            .header("Accept-Encoding", "identity")
            .call()
            .map_err(|_| DownloadError::Network)
    };
    let mut response = get(url)?;
    if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        // GitHub returns a short-lived signed URL. Never log it, send credentials
        // to it, or follow further redirects.
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .filter(|location| allowed_asset_url(location))
            .ok_or(DownloadError::Redirect)?;
        response = get(location)?;
    }
    match response.status().as_u16() {
        200 => Ok(response),
        300..=399 => Err(DownloadError::Redirect),
        _ => Err(DownloadError::Network),
    }
}

fn allowed_asset_url(location: &str) -> bool {
    !location.contains(['#', '\\'])
        && location.parse::<Uri>().is_ok_and(|uri| {
            uri.scheme_str() == Some("https")
                && uri
                    .authority()
                    .is_some_and(|authority| authority.as_str() == ASSET_HOST)
                && uri.path().starts_with("/github-production-release-asset/")
        })
}

// Keep the operating system's downloaded-file protections when the user
// later opens the package. Only the new, verified temporary file is marked.
#[cfg(target_os = "windows")]
fn mark_internet_origin(path: &Path) -> io::Result<()> {
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(target_os = "macos")]
fn mark_internet_origin(path: &Path) -> io::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let status = std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", &format!("0081;{now:x};Pica;")])
        .arg(path.canonicalize()?)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("unable to record download origin"))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn mark_internet_origin(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests;
