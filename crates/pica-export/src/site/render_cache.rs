//! A disposable cache of standalone HTML conversions. Builds still resolve the
//! current site's links and resources, then identify the exact converter input.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _, Write};
use std::path::Path;
use std::time::SystemTime;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::pandoc::ExportRequest;
use crate::runtime::ReadyRuntime;

mod workspace;
use workspace::{RECEIPTS, WorkspaceCache, is_plain_directory};

// Bump when the HTML invocation changes in a way the input does not capture.
const FORMAT: &[u8] = b"pica-site-html-v1\0";
const ENTRY_BYTES: u64 = 2 * 1024 * 1024;
const TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const TOTAL_ENTRIES: usize = 8192;

pub(super) struct RenderCache<'a> {
    directory: Cow<'a, Path>,
    workspace: Option<WorkspaceCache>,
    inserted: Cell<bool>,
    workspace_inserted: Cell<bool>,
}

impl<'a> RenderCache<'a> {
    pub(super) fn new(directory: &'a Path) -> Self {
        Self {
            directory: Cow::Borrowed(directory),
            workspace: None,
            inserted: Cell::new(false),
            workspace_inserted: Cell::new(false),
        }
    }

    pub(super) fn for_workspace(root: &Path, directory: &Path) -> Option<Self> {
        let root = root.canonicalize().ok()?;
        // A caller-provided application directory must not make workspace files
        // authoritative cache receipts, including through a symbolic link.
        let target = super::output::resolve_target(directory).ok()?;
        if target.starts_with(&root) {
            return None;
        }
        fs::create_dir_all(&target).ok()?;
        let directory = target.canonicalize().ok()?;
        if directory.starts_with(&root) {
            return None;
        }
        Some(Self {
            workspace: WorkspaceCache::prepare(&root),
            directory: Cow::Owned(directory),
            inserted: Cell::new(false),
            workspace_inserted: Cell::new(false),
        })
    }

    fn name(&self, identity: [u8; 32], input: &impl Serialize) -> Option<String> {
        let mut hash = Sha256::new();
        hash.update(FORMAT);
        hash.update(identity);
        serde_json::to_writer(HashWriter(&mut hash), input).ok()?;
        let mut name = String::with_capacity(69);
        for byte in hash.finalize() {
            write!(&mut name, "{byte:02x}").ok()?;
        }
        name.push_str(".html");
        Some(name)
    }

    fn restore(&self, name: &str, output: &Path) -> bool {
        let receipts = self.directory.join(RECEIPTS);
        if let Some(workspace) = &self.workspace
            && workspace.restore(name, &receipts, output).is_some()
        {
            return true;
        }
        let path = self.directory.join(name);
        let restored = Self::restore_trusted(&path, output);
        if restored {
            self.store_workspace(name, output);
        }
        restored
    }

    fn restore_trusted(path: &Path, output: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.is_file()
                && (1..=ENTRY_BYTES).contains(&metadata.len())
                && output
                    .parent()
                    .is_some_and(|parent| fs::create_dir_all(parent).is_ok())
                && fs::copy(path, output).is_ok()
        })
    }

    fn store_workspace(&self, name: &str, output: &Path) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let receipts = self.directory.join(RECEIPTS);
        let Some(stored) = workspace.store(name, &receipts, output) else {
            return false;
        };
        self.workspace_inserted.set(true);
        stored
    }

    fn store(&self, name: &str, output: &Path) -> io::Result<()> {
        if self.store_workspace(name, output) {
            return Ok(());
        }
        let file = fs::File::open(output)?;
        if !(1..=ENTRY_BYTES).contains(&file.metadata()?.len()) {
            return Ok(());
        }
        fs::create_dir_all(&self.directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.directory)?;
        let bytes = io::copy(&mut file.take(ENTRY_BYTES + 1), &mut temp)?;
        if (1..=ENTRY_BYTES).contains(&bytes) {
            temp.persist(self.directory.join(name))?;
            self.inserted.set(true);
        }
        Ok(())
    }
}

impl Drop for RenderCache<'_> {
    fn drop(&mut self) {
        if self.inserted.get() {
            trim(&self.directory, ".html", TOTAL_BYTES, TOTAL_ENTRIES);
        }
        if self.workspace_inserted.get() {
            if let Some(directory) = self.workspace.as_ref().and_then(WorkspaceCache::directory) {
                trim(directory, ".html", TOTAL_BYTES, TOTAL_ENTRIES);
            }
            // Receipts are small, and may be shared by several workspaces.
            let receipts = self.directory.join(RECEIPTS);
            if is_plain_directory(&receipts) {
                trim(&receipts, ".sha256", 2 * 1024 * 1024, 65_536);
            }
        }
    }
}

fn regular_file(path: &Path, min: u64, max: u64) -> Option<fs::File> {
    let valid =
        |metadata: fs::Metadata| metadata.is_file() && (min..=max).contains(&metadata.len());
    if !valid(fs::symlink_metadata(path).ok()?) {
        return None;
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()
        .map(fs::File::from)?
    };
    #[cfg(not(unix))]
    let file = fs::File::open(path).ok()?;
    valid(file.metadata().ok()?).then_some(file)
}

/// Hashes shared layout input once instead of serializing it per document.
pub(super) fn fingerprint(input: &impl Serialize) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    serde_json::to_writer(HashWriter(&mut hash), input).ok()?;
    Some(hash.finalize().into())
}

pub(super) struct Entry<'a> {
    cache: &'a RenderCache<'a>,
    name: String,
}

pub(super) fn entry<'a>(
    cache: Option<&'a RenderCache<'a>>,
    environment: &dyn ExportEnvironment,
    runtime: &ReadyRuntime,
    input: &impl Serialize,
) -> Option<Entry<'a>> {
    let cache = cache?;
    let identity = environment.html_cache_fingerprint(runtime)?;
    Some(Entry {
        cache,
        name: cache.name(identity, input)?,
    })
}

/// Runs a site HTML conversion or copies its previous output. The caller's
/// staging directory always receives its own file. Cache I/O is best effort.
pub(super) fn render(
    cache: Option<&RenderCache<'_>>,
    environment: &dyn ExportEnvironment,
    runtime: &ReadyRuntime,
    request: &ExportRequest<'_>,
) -> Result<(), ExportError> {
    let entry = entry(
        cache,
        environment,
        runtime,
        &(
            request.stylesheets,
            request.metadata,
            request.document.as_value(),
        ),
    );
    render_entry(entry, request.output, || environment.run(runtime, request))
}

pub(super) fn render_entry(
    entry: Option<Entry<'_>>,
    output: &Path,
    convert: impl FnOnce() -> Result<(), ExportError>,
) -> Result<(), ExportError> {
    if let Some(entry) = &entry
        && entry.cache.restore(&entry.name, output)
    {
        return Ok(());
    }
    convert()?;
    if let Some(entry) = entry {
        let _ = entry.cache.store(&entry.name, output);
    }
    Ok(())
}

fn trim(directory: &Path, suffix: &str, max_bytes: u64, max_entries: usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut entries: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let stem = name.to_str()?.strip_suffix(suffix)?;
            if stem.len() != 64 || !stem.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            Some((
                metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                metadata.len(),
                entry.path(),
            ))
        })
        .collect();
    let mut bytes = entries.iter().map(|entry| entry.1).sum::<u64>();
    let mut count = entries.len();
    if bytes <= max_bytes && count <= max_entries {
        return;
    }
    entries.sort_unstable();
    for (_, size, path) in entries {
        if bytes <= max_bytes && count <= max_entries {
            break;
        }
        if fs::remove_file(path).is_ok() {
            bytes -= size;
            count -= 1;
        }
    }
}

struct HashWriter<'a>(&'a mut Sha256);

impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_accounts_for_size_and_leaves_unrelated_files_alone() {
        let directory = tempfile::tempdir().expect("cache directory");
        let old = directory.path().join(format!("{}.html", "a".repeat(64)));
        let new = directory.path().join(format!("{}.html", "b".repeat(64)));
        let other = directory.path().join("other.txt");
        for (path, secs) in [(&old, 10), (&new, 20), (&other, 30)] {
            fs::write(path, b"data").expect("cache entry");
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("entry")
                .set_times(
                    fs::FileTimes::new().set_modified(
                        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs),
                    ),
                )
                .expect("timestamp");
        }

        trim(directory.path(), ".html", 4, 10);
        assert!(!old.exists());
        assert!(new.exists() && other.exists());
    }
}
