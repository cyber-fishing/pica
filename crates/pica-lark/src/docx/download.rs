//! One media download. The CLI writes into a private directory that is
//! watched while it runs: once the files there exceed the limit the process
//! is cancelled, so an oversized file is stopped mid-download rather than
//! rejected after it filled the disk.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use super::transport::Downloaded;
use crate::error::LarkError;
use crate::process::CancelToken;

const POLL: Duration = Duration::from_millis(20);
const MAX_DEPTH: usize = 4;
/// The output name the CLI is asked to write (it appends the extension).
pub(super) const DOWNLOAD_STEM: &str = "download";

/// Runs `job` with a cancel token that fires when `cancel` does or when the
/// files below `directory` grow past `max_bytes`.
pub(super) fn guarded<T>(
    directory: &Path,
    max_bytes: u64,
    cancel: &CancelToken,
    job: impl FnOnce(&CancelToken) -> Result<T, LarkError>,
) -> Result<T, LarkError> {
    let inner = CancelToken::new();
    let (exceeded, done) = (AtomicBool::new(false), AtomicBool::new(false));
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) && !inner.is_cancelled() {
                if cancel.is_cancelled() {
                    inner.cancel();
                } else if directory_bytes(directory, 0) > max_bytes {
                    exceeded.store(true, Ordering::Release);
                    inner.cancel();
                } else {
                    thread::sleep(POLL);
                }
            }
        });
        let result = job(&inner);
        done.store(true, Ordering::Release);
        result
    });
    if exceeded.load(Ordering::Acquire) {
        return Err(LarkError::MediaTooLarge { limit: max_bytes });
    }
    result
}

fn directory_bytes(directory: &Path, depth: usize) -> u64 {
    let Ok(entries) = fs::read_dir(directory) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match fs::symlink_metadata(entry.path()) {
            Ok(metadata) if metadata.is_file() => metadata.len(),
            Ok(metadata) if metadata.is_dir() && depth < MAX_DEPTH => {
                directory_bytes(&entry.path(), depth + 1)
            }
            _ => 0,
        })
        .fold(0, u64::saturating_add)
}

/// Reads the one file the CLI wrote, re-checking the limit.
pub(super) fn read_download(directory: &Path, max_bytes: u64) -> Result<Downloaded, LarkError> {
    let entries =
        fs::read_dir(directory).map_err(|error| LarkError::io("reading the download", error))?;
    let mut found = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| name.starts_with(DOWNLOAD_STEM)) else {
            continue;
        };
        if found.replace((entry.path(), name.to_owned())).is_some() {
            return Err(LarkError::InvalidOutput("download produced several files"));
        }
    }
    let (path, name) = found.ok_or(LarkError::InvalidOutput("download produced no file"))?;
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| LarkError::io("reading the download", error))?;
    if !metadata.is_file() {
        return Err(LarkError::InvalidOutput("download is not a regular file"));
    }
    if metadata.len() > max_bytes {
        return Err(LarkError::MediaTooLarge { limit: max_bytes });
    }
    let bytes = fs::read(&path).map_err(|error| LarkError::io("reading the download", error))?;
    let extension = name
        .strip_prefix(DOWNLOAD_STEM)
        .and_then(|rest| rest.strip_prefix('.'))
        .filter(|extension| !extension.is_empty() && extension.len() <= 12)
        .map(str::to_ascii_lowercase);
    Ok(Downloaded { extension, bytes })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// Stands in for a CLI process: writes, then runs until cancelled.
    fn writer(
        directory: &Path,
        bytes: usize,
    ) -> impl FnOnce(&CancelToken) -> Result<(), LarkError> {
        let path = directory.join("sub/download.part");
        move |inner| {
            fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).expect("dir");
            fs::write(&path, vec![0_u8; bytes]).expect("write");
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if inner.is_cancelled() {
                    return Err(LarkError::Cancelled);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
    }

    #[test]
    fn an_oversized_download_is_stopped_while_it_runs() {
        let directory = tempfile::tempdir().expect("dir");
        let start = Instant::now();
        let result = guarded(
            directory.path(),
            10,
            &CancelToken::new(),
            writer(directory.path(), 11),
        );
        assert!(
            matches!(result, Err(LarkError::MediaTooLarge { limit: 10 })),
            "{result:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "stopped before the job ended"
        );
    }

    #[test]
    fn small_downloads_finish_and_the_caller_can_cancel() {
        let directory = tempfile::tempdir().expect("dir");
        let ok = guarded(directory.path(), 100, &CancelToken::new(), |_| Ok(7));
        assert_eq!(ok.expect("ok"), 7);
        let cancel = CancelToken::new();
        cancel.cancel();
        let cancelled = guarded(directory.path(), 100, &cancel, writer(directory.path(), 1));
        assert!(
            matches!(cancelled, Err(LarkError::Cancelled)),
            "{cancelled:?}"
        );
    }

    #[test]
    fn downloads_report_detected_extension_and_enforce_the_limit() {
        let directory = tempfile::tempdir().expect("dir");
        assert!(read_download(directory.path(), 10).is_err(), "no file");
        fs::write(directory.path().join("download.PNG"), b"12345").expect("file");
        let ok = read_download(directory.path(), 5).expect("download");
        assert_eq!((ok.extension.as_deref(), ok.bytes.len()), (Some("png"), 5));
        assert!(matches!(
            read_download(directory.path(), 4),
            Err(LarkError::MediaTooLarge { limit: 4 })
        ));
        fs::write(directory.path().join("download.jpg"), b"x").expect("second");
        assert!(
            read_download(directory.path(), 100).is_err(),
            "ambiguous output"
        );
    }
}
