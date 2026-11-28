//! The one streaming copy used by every import and export of media: fixed
//! memory, a byte budget enforced while reading, cooperative cancellation and
//! a SHA-256 of what was copied. Also the sweep of staging leftovers.

use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

/// Bytes read, hashed and written per step; also the progress granularity.
pub const CHUNK_BYTES: usize = 1024 * 1024;

/// Why a copy stopped.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    /// Reading the source failed.
    #[error("cannot read the source: {0}")]
    Read(#[source] io::Error),
    /// Writing the copy failed.
    #[error("cannot write the copy: {0}")]
    Write(#[source] io::Error),
    /// The source has more bytes than the budget allows (it may have grown
    /// while it was being read).
    #[error("the source exceeds the {0}-byte budget")]
    TooLarge(u64),
    /// The caller's cancel check turned true.
    #[error("cancelled")]
    Cancelled,
}

/// What a finished copy produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    /// Bytes copied.
    pub bytes: u64,
    /// Lower-case hex SHA-256 of the bytes.
    pub digest: String,
}

/// Copies `reader` to `writer` in [`CHUNK_BYTES`] steps, hashing as it goes.
/// `cancelled` is checked before every chunk and `progress` is told the
/// running byte count after it. Pass [`io::sink`] as `writer` to only hash.
///
/// # Errors
///
/// [`CopyError::TooLarge`] as soon as more than `budget` bytes were read,
/// [`CopyError::Cancelled`], or the read or write error.
pub fn copy_hashed(
    reader: &mut impl Read,
    writer: &mut impl Write,
    budget: u64,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> Result<Copied, CopyError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK_BYTES];
    let mut bytes = 0u64;
    loop {
        if cancelled() {
            return Err(CopyError::Cancelled);
        }
        let read = reader.read(&mut buffer).map_err(CopyError::Read)?;
        if read == 0 {
            return Ok(Copied {
                bytes,
                digest: hasher
                    .finalize()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            });
        }
        bytes += read as u64;
        if bytes > budget {
            return Err(CopyError::TooLarge(budget));
        }
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(CopyError::Write)?;
        progress(bytes);
    }
}

/// Filesystems can timestamp a newly-created file with a coarse cached clock
/// slightly earlier than our precise process-start reading. Keep this small
/// grace interval conservative: a leftover may survive one extra sweep, but an
/// active staging file must never be deleted.
const STAGING_MTIME_GRACE: Duration = Duration::from_secs(1);

/// When this process first asked; staging files older than this belong to a
/// run that no longer exists.
fn process_start() -> SystemTime {
    static START: OnceLock<SystemTime> = OnceLock::new();
    *START.get_or_init(SystemTime::now)
}

/// Starts the clock [`sweep_stale_staging`] compares against. Call before any
/// staging file of this process exists (the stores do, on first use).
pub fn mark_process_start() {
    process_start();
}

/// Removes leftovers of a crashed or killed run from `directory`: entries
/// whose name satisfies `is_staging` and whose modification time is older
/// than this process. Only regular files and real directories are removed;
/// symbolic links are never followed or deleted. Errors are ignored: a
/// leftover that cannot be removed is no worse than before.
pub fn sweep_stale_staging(directory: &Path, is_staging: &dyn Fn(&str) -> bool) {
    let start = process_start();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(is_staging) {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if metadata.modified().map_or(true, |modified| {
            start
                .duration_since(modified)
                .map_or(true, |age| age <= STAGING_MTIME_GRACE)
        }) {
            continue;
        }
        let path = entry.path();
        if metadata.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else if metadata.is_file() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn copies_hashes_and_reports_progress_in_chunks() {
        let data = vec![7u8; CHUNK_BYTES * 2 + 5];
        let mut out = Vec::new();
        let mut seen = Vec::new();
        let copied = copy_hashed(
            &mut data.as_slice(),
            &mut out,
            u64::MAX,
            &|| false,
            &mut |done| seen.push(done),
        )
        .unwrap();
        assert_eq!(out, data);
        assert_eq!(copied.bytes, data.len() as u64);
        assert_eq!(copied.digest.len(), 64);
        assert_eq!(seen.last(), Some(&(data.len() as u64)));
        assert!(seen.len() >= 3);
        let again = copy_hashed(
            &mut data.as_slice(),
            &mut io::sink(),
            u64::MAX,
            &|| false,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(again, copied);
    }

    #[test]
    fn the_budget_is_enforced_while_reading_not_from_a_stale_length() {
        // A source that keeps producing bytes: only the in-stream check stops it.
        struct Endless;
        impl Read for Endless {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                buf.fill(1);
                Ok(buf.len())
            }
        }
        let mut written = 0u64;
        struct Count<'a>(&'a mut u64);
        impl Write for Count<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                *self.0 += buf.len() as u64;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = copy_hashed(
            &mut Endless,
            &mut Count(&mut written),
            CHUNK_BYTES as u64 + 1,
            &|| false,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(error, CopyError::TooLarge(_)));
        assert!(
            written <= CHUNK_BYTES as u64 + 1,
            "stopped promptly: {written}"
        );
    }

    #[test]
    fn cancellation_is_checked_between_chunks() {
        let data = vec![0u8; CHUNK_BYTES * 3];
        let polls = Cell::new(0);
        let error = copy_hashed(
            &mut data.as_slice(),
            &mut io::sink(),
            u64::MAX,
            &|| {
                polls.set(polls.get() + 1);
                polls.get() > 1
            },
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(error, CopyError::Cancelled));
    }

    #[test]
    fn only_old_matching_regular_entries_are_swept() {
        mark_process_start();
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join(".pica-x-old.tmp");
        let other = dir.path().join("keep.tmp");
        std::fs::write(&stale, "1").unwrap();
        std::fs::write(&other, "1").unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let fresh = dir.path().join(".pica-x-new.tmp");
        std::fs::write(&fresh, "1").unwrap();
        let coarse = dir.path().join(".pica-x-coarse.tmp");
        std::fs::write(&coarse, "1").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&coarse)
            .unwrap()
            .set_modified(process_start() - std::time::Duration::from_millis(500))
            .unwrap();
        sweep_stale_staging(dir.path(), &|name| name.starts_with(".pica-x-"));
        assert!(!stale.exists());
        assert!(other.exists(), "non-matching names are never touched");
        assert!(
            fresh.exists(),
            "this process's own staging is never touched"
        );
        assert!(
            coarse.exists(),
            "a coarse filesystem timestamp just before process start is preserved"
        );
    }
}
