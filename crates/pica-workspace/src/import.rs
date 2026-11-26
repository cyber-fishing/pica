//! Copying files and folders from outside the workspace into it.
//!
//! The destination is sandbox-checked, nothing is ever overwritten (a taken
//! name becomes `name 2.ext`, `name 3.ext`, ...), symbolic links are skipped
//! rather than followed, and a bounded entry and byte budget refuses runaway
//! imports before the first byte is written.

use std::fs::Metadata;
use std::path::{Path, PathBuf};

use tempfile::Builder;

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::{WorkspaceSession, shown};

/// The most files and directories one import may create.
pub const MAX_IMPORT_ENTRIES: usize = 10_000;

/// The most bytes one import may copy.
pub const MAX_IMPORT_BYTES: u64 = 1 << 30;

/// The first free name for `name`: `name` itself, else `stem 2.ext`,
/// `stem 3.ext`, ... Directories (and names without a real extension) get the
/// counter appended to the whole name.
#[must_use]
pub(crate) fn unused_name(name: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !is_dir && !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    (2..)
        .map(|counter| match extension {
            Some(extension) => format!("{stem} {counter}.{extension}"),
            None => format!("{stem} {counter}"),
        })
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_owned())
}

/// What an import will copy, measured before anything is written.
#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
}

impl Budget {
    fn charge(&mut self, bytes: u64, source: &Path) -> Result<(), WorkspaceError> {
        self.entries += 1;
        self.bytes = self.bytes.saturating_add(bytes);
        if self.entries > MAX_IMPORT_ENTRIES || self.bytes > MAX_IMPORT_BYTES {
            return Err(WorkspaceError::InvalidPath {
                path: source.to_path_buf(),
                reason: "too large to import",
            });
        }
        Ok(())
    }
}

impl WorkspaceSession {
    /// Copies each of `sources` (files or folders anywhere on disk) into the
    /// workspace directory `destination`, or the root when it is `None`, and
    /// returns the new top-level entries in source order.
    ///
    /// Sources that are symbolic links, and links inside copied folders, are
    /// skipped. Folders are copied recursively. A folder cannot be imported
    /// into itself or one of its own descendants.
    ///
    /// # Errors
    ///
    /// Returns the sandbox errors for `destination`,
    /// [`WorkspaceError::NotAFile`] when it is not a directory,
    /// [`WorkspaceError::InvalidPath`] for a source that is too large, not
    /// valid UTF-8, or an ancestor of the destination, and
    /// [`WorkspaceError::Io`]. The whole import is measured before the first
    /// write; an I/O failure part-way leaves the entries copied so far.
    pub fn import_external(
        &mut self,
        sources: &[PathBuf],
        destination: Option<&WorkspacePath>,
    ) -> Result<Vec<WorkspacePath>, WorkspaceError> {
        let real = match destination {
            Some(directory) => {
                let real = self.checked_real(directory)?;
                if !real.is_dir() {
                    return Err(WorkspaceError::NotAFile {
                        path: shown(directory),
                    });
                }
                real
            }
            None => self.root.clone(),
        };
        let mut plan = Vec::new();
        let mut budget = Budget::default();
        for source in sources {
            let meta = std::fs::symlink_metadata(source)
                .map_err(|error| WorkspaceError::from_io(source, error))?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let canonical = std::fs::canonicalize(source)
                    .map_err(|error| WorkspaceError::from_io(source, error))?;
                if real.starts_with(&canonical) {
                    return Err(WorkspaceError::InvalidPath {
                        path: source.clone(),
                        reason: "cannot import a folder into itself",
                    });
                }
            }
            measure(source, &meta, &mut budget)?;
            plan.push((source, meta.is_dir()));
        }

        let mut imported = Vec::with_capacity(plan.len());
        for (source, is_dir) in plan {
            let name = entry_name(source)?;
            let created = copy_entry(source, is_dir, &real, name)?;
            let created_name = created
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(name);
            let relative = destination.map_or_else(
                || created_name.to_owned(),
                |directory| format!("{}/{created_name}", directory.as_str()),
            );
            imported.push(self.resolve(&relative)?);
        }
        Ok(imported)
    }
}

fn entry_name(source: &Path) -> Result<&str, WorkspaceError> {
    source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| WorkspaceError::InvalidPath {
            path: source.to_path_buf(),
            reason: "name is not valid UTF-8",
        })
}

/// Charges `source` and everything under it against the budget.
fn measure(source: &Path, meta: &Metadata, budget: &mut Budget) -> Result<(), WorkspaceError> {
    entry_name(source)?;
    if !meta.is_dir() {
        return budget.charge(meta.len(), source);
    }
    budget.charge(0, source)?;
    for child in read_dir(source)? {
        let child = child.map_err(|error| WorkspaceError::from_io(source, error))?;
        let path = child.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|error| WorkspaceError::from_io(&path, error))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        measure(&path, &meta, budget)?;
    }
    Ok(())
}

fn read_dir(path: &Path) -> Result<std::fs::ReadDir, WorkspaceError> {
    std::fs::read_dir(path).map_err(|error| WorkspaceError::from_io(path, error))
}

/// Copies `source` into `directory` under the first free variant of `name` and
/// returns the real path created.
fn copy_entry(
    source: &Path,
    is_dir: bool,
    directory: &Path,
    name: &str,
) -> Result<PathBuf, WorkspaceError> {
    let mut candidate = unused_name(name, is_dir, |taken| {
        std::fs::symlink_metadata(directory.join(taken)).is_ok()
    });
    loop {
        let target = directory.join(&candidate);
        let claimed = if is_dir {
            std::fs::create_dir(&target)
                .map(|()| true)
                .or_else(already_exists)
        } else {
            copy_file(source, directory, &target)
        };
        if claimed.map_err(|error| WorkspaceError::from_io(&target, error))? {
            break;
        }
        candidate = unused_name(name, is_dir, |taken| {
            taken == candidate || directory.join(taken).symlink_metadata().is_ok()
        });
    }
    let target = directory.join(&candidate);
    if is_dir {
        for child in read_dir(source)? {
            let child = child.map_err(|error| WorkspaceError::from_io(source, error))?;
            let path = child.path();
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|error| WorkspaceError::from_io(&path, error))?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let child_name = entry_name(&path)?;
            copy_entry(&path, meta.is_dir(), &target, child_name)?;
        }
    }
    Ok(target)
}

fn already_exists(error: std::io::Error) -> std::io::Result<bool> {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        Ok(false)
    } else {
        Err(error)
    }
}

/// Copies one file next to `target` and renames it into place without
/// replacing anything. `Ok(false)` means the name was taken meanwhile.
fn copy_file(source: &Path, directory: &Path, target: &Path) -> std::io::Result<bool> {
    let mut input = std::fs::File::open(source)?;
    let mut temp = Builder::new()
        .prefix(".pica-import-")
        .suffix(".tmp")
        .tempfile_in(directory)?;
    std::io::copy(&mut input, &mut temp)?;
    temp.as_file()
        .set_permissions(input.metadata()?.permissions())?;
    match temp.persist_noclobber(target) {
        Ok(_) => Ok(true),
        Err(error) => already_exists(error.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WorkspaceConfig;

    fn workspace() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("workspace dir");
        std::fs::create_dir(dir.path().join("文档 notes")).expect("dir");
        std::fs::write(dir.path().join("文档 notes/报告 🙂.md"), "old").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        (dir, session)
    }

    fn outside() -> tempfile::TempDir {
        tempfile::tempdir().expect("outside dir")
    }

    #[test]
    fn unused_names_count_up_before_the_extension() {
        let none = |_: &str| false;
        assert_eq!(unused_name("a.md", false, none), "a.md");
        let taken = |name: &str| matches!(name, "报告 🙂.md" | "报告 🙂 2.md");
        assert_eq!(unused_name("报告 🙂.md", false, taken), "报告 🙂 3.md");
        assert_eq!(unused_name("dir.d", true, |n| n == "dir.d"), "dir.d 2");
        assert_eq!(unused_name(".env", false, |n| n == ".env"), ".env 2");
        assert_eq!(unused_name("README", false, |n| n == "README"), "README 2");
    }

    #[test]
    fn files_are_copied_and_never_overwrite() {
        let (dir, mut session) = workspace();
        let source = outside();
        let file = source.path().join("报告 🙂.md");
        std::fs::write(&file, "new").expect("source");

        let into = session.resolve("文档 notes").expect("dir");
        let first = session
            .import_external(std::slice::from_ref(&file), Some(&into))
            .expect("import");
        assert_eq!(first[0].as_str(), "文档 notes/报告 🙂 2.md");
        let second = session
            .import_external(std::slice::from_ref(&file), Some(&into))
            .expect("import");
        assert_eq!(second[0].as_str(), "文档 notes/报告 🙂 3.md");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("文档 notes/报告 🙂.md")).expect("old"),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("文档 notes/报告 🙂 2.md")).expect("copy"),
            "new"
        );
        assert!(
            std::fs::read_dir(dir.path().join("文档 notes"))
                .expect("list")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".pica-import-"))
        );
    }

    #[test]
    fn folders_copy_recursively_and_skip_symlinks() {
        let (dir, mut session) = workspace();
        let source = outside();
        let folder = source.path().join("资料 box");
        std::fs::create_dir_all(folder.join("sub dir")).expect("tree");
        std::fs::write(folder.join("sub dir/a.txt"), "a").expect("file");
        std::fs::write(folder.join("b.md"), "b").expect("file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(source.path(), folder.join("link")).expect("link");

        let imported = session.import_external(&[folder], None).expect("import");
        assert_eq!(imported[0].as_str(), "资料 box");
        assert!(dir.path().join("资料 box/sub dir/a.txt").is_file());
        assert!(dir.path().join("资料 box/b.md").is_file());
        assert!(!dir.path().join("资料 box/link").exists());
    }

    #[test]
    fn a_taken_folder_name_gets_a_counter() {
        let (dir, mut session) = workspace();
        let source = outside();
        let folder = source.path().join("文档 notes");
        std::fs::create_dir(&folder).expect("folder");
        std::fs::write(folder.join("x.md"), "x").expect("file");
        let imported = session.import_external(&[folder], None).expect("import");
        assert_eq!(imported[0].as_str(), "文档 notes 2");
        assert!(dir.path().join("文档 notes 2/x.md").is_file());
    }

    #[test]
    fn a_folder_cannot_be_imported_into_itself() {
        let (dir, mut session) = workspace();
        let into = session.resolve("文档 notes").expect("dir");
        let error = session
            .import_external(&[dir.path().to_path_buf()], Some(&into))
            .expect_err("ancestor");
        assert!(matches!(error, WorkspaceError::InvalidPath { .. }));
    }

    #[test]
    fn the_destination_must_be_an_existing_workspace_directory() {
        let (_dir, mut session) = workspace();
        let source = outside();
        let file = source.path().join("a.md");
        std::fs::write(&file, "a").expect("source");
        let file_target = session.resolve("文档 notes/报告 🙂.md").expect("file");
        assert!(matches!(
            session.import_external(std::slice::from_ref(&file), Some(&file_target)),
            Err(WorkspaceError::NotAFile { .. })
        ));
        let missing = session.resolve("missing").expect("path");
        assert!(
            session
                .import_external(std::slice::from_ref(&file), Some(&missing))
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_top_level_symlink_source_is_skipped() {
        let (_dir, mut session) = workspace();
        let source = outside();
        let target = source.path().join("t.md");
        std::fs::write(&target, "t").expect("target");
        let link = source.path().join("l.md");
        std::os::unix::fs::symlink(&target, &link).expect("link");
        let imported = session.import_external(&[link], None).expect("import");
        assert!(imported.is_empty());
    }

    #[test]
    fn oversized_folders_are_refused_before_any_write() {
        let (dir, mut session) = workspace();
        let source = outside();
        let folder = source.path().join("big");
        std::fs::create_dir(&folder).expect("folder");
        for index in 0..=MAX_IMPORT_ENTRIES {
            std::fs::write(folder.join(format!("{index}.txt")), "").expect("file");
        }
        assert!(session.import_external(&[folder], None).is_err());
        assert!(!dir.path().join("big").exists());
    }
}
