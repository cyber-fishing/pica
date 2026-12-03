//! Copying files and folders from outside the workspace into it.
//!
//! Importing is two steps so the slow one can leave the UI thread:
//! [`WorkspaceSession::plan_import`] validates the destination, measures the
//! sources against a bounded entry and byte budget and snapshots which names
//! are taken; [`ImportPlan::run`] then copies without needing the session.
//! Nothing is ever overwritten (a taken name becomes `name 2.ext`, `name
//! 3.ext`, ...), anything that is not a regular file or a directory (symbolic
//! links, FIFOs, sockets, devices) is skipped rather than followed or opened,
//! and a failed import removes what it created.

use std::collections::HashSet;
use std::fs::Metadata;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use tempfile::Builder;

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::registry::file_id;
use crate::scan::{ScanCancel, ScanProgress};
use crate::session::{WorkspaceSession, shown};

/// The most files and directories one import may create.
pub const MAX_IMPORT_ENTRIES: usize = 10_000;

/// The most bytes one import may copy.
pub const MAX_IMPORT_BYTES: u64 = 1 << 30;

/// The first free name for `name`: `name` itself, else `stem 2.ext`,
/// `stem 3.ext`, ... Directories (and names without a real extension) get the
/// counter appended to the whole name.
fn free_name(name: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !is_dir && !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    let mut counter = 2_u64;
    loop {
        let candidate = match extension {
            Some(extension) => format!("{stem} {counter}.{extension}"),
            None => format!("{stem} {counter}"),
        };
        if !taken(&candidate) {
            return candidate;
        }
        counter += 1;
    }
}

/// One source entry measured for import; directories carry their children.
struct Node {
    source: PathBuf,
    name: String,
    len: u64,
    children: Option<Vec<Node>>,
}

/// What an import will copy, measured before anything is written.
#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
    skipped: Vec<PathBuf>,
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

/// A guarded destination and sources whose measurement can run on a worker.
pub struct ImportRequest {
    root: PathBuf,
    destination: Option<WorkspacePath>,
    directory: PathBuf,
    reserved: HashSet<PathBuf>,
    sources: Vec<PathBuf>,
}

/// A validated, measured import that can run on any thread.
pub struct ImportPlan {
    root: PathBuf,
    total: usize,
    destination: Option<WorkspacePath>,
    directory: PathBuf,
    /// Canonical paths of open documents: their names count as taken even
    /// when the file is missing on disk.
    reserved: HashSet<PathBuf>,
    nodes: Vec<Node>,
    skipped: Vec<PathBuf>,
}

/// What a finished import created and passed over.
#[derive(Debug, Default)]
pub struct ImportOutcome {
    /// The new top-level entries in source order.
    pub created: Vec<WorkspacePath>,
    /// Sources and nested entries that were skipped because they are not
    /// regular files or directories.
    pub skipped: Vec<PathBuf>,
}

impl WorkspaceSession {
    /// Validates an import of `sources` (files or folders anywhere on disk)
    /// into the workspace directory `destination`, or the root when it is
    /// `None`, and measures it. Nothing is written.
    ///
    /// # Errors
    ///
    /// Returns the sandbox errors for `destination`,
    /// [`WorkspaceError::NotAFile`] when it is not a directory,
    /// [`WorkspaceError::InvalidPath`] for a source that is too large, not
    /// valid UTF-8, or an ancestor of the destination, and
    /// [`WorkspaceError::Io`].
    pub fn plan_import(
        &self,
        sources: &[PathBuf],
        destination: Option<&WorkspacePath>,
    ) -> Result<ImportPlan, WorkspaceError> {
        self.import_request(sources, destination)?
            .measure(&ScanCancel::new())
    }

    /// Captures the destination, open names and sources before walking any directories.
    ///
    /// # Errors
    ///
    /// Returns the sandbox or directory errors for the destination.
    pub fn import_request(
        &self,
        sources: &[PathBuf],
        destination: Option<&WorkspacePath>,
    ) -> Result<ImportRequest, WorkspaceError> {
        let directory = match destination {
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
        Ok(ImportRequest {
            root: self.root.clone(),
            destination: destination.cloned(),
            directory,
            reserved: self
                .registry
                .iter()
                .map(|(_, open)| open.canonical.clone())
                .collect(),
            sources: sources.to_vec(),
        })
    }

    /// The first free name for `name` in `directory` (`None` is the root):
    /// `name` itself, else `stem 2.ext`, `stem 3.ext`, ... A name is taken when
    /// anything exists there or a document is open for it.
    ///
    /// # Errors
    ///
    /// Returns the sandbox errors for `directory`.
    pub fn free_name(
        &self,
        directory: Option<&WorkspacePath>,
        name: &str,
        is_dir: bool,
    ) -> Result<String, WorkspaceError> {
        let real = match directory {
            Some(directory) => self.checked_real(directory)?,
            None => self.root.clone(),
        };
        let reserved: HashSet<PathBuf> = self
            .registry
            .iter()
            .map(|(_, open)| open.canonical.clone())
            .collect();
        Ok(free_name(name, is_dir, |candidate| {
            is_taken(&real, &reserved, candidate)
        }))
    }
}

impl ImportRequest {
    /// Measures the sources and copies them with cancellation and entry progress.
    ///
    /// # Errors
    ///
    /// Returns discovery, copy and cancellation errors.
    pub fn run(
        self,
        cancel: &ScanCancel,
        mut progress: impl FnMut(ScanProgress),
    ) -> Result<ImportOutcome, WorkspaceError> {
        progress(ScanProgress::Discovering);
        self.measure(cancel)?.run_with_progress(cancel, progress)
    }

    fn measure(self, cancel: &ScanCancel) -> Result<ImportPlan, WorkspaceError> {
        let mut budget = Budget::default();
        let mut nodes = Vec::new();
        for source in &self.sources {
            check_cancelled(cancel)?;
            let meta = std::fs::symlink_metadata(source)
                .map_err(|error| WorkspaceError::from_io(source, error))?;
            if meta.is_dir() {
                let canonical = std::fs::canonicalize(source)
                    .map_err(|error| WorkspaceError::from_io(source, error))?;
                if self.directory.starts_with(&canonical) {
                    return Err(WorkspaceError::InvalidPath {
                        path: source.clone(),
                        reason: "cannot import a folder into itself",
                    });
                }
            }
            if let Some(node) = measure(source, &meta, &mut budget, cancel)? {
                nodes.push(node);
            }
        }
        Ok(ImportPlan {
            root: self.root,
            total: budget.entries,
            destination: self.destination,
            directory: self.directory,
            reserved: self.reserved,
            nodes,
            skipped: budget.skipped,
        })
    }
}

impl ImportPlan {
    /// The entries the import will skip, known before it runs.
    #[must_use]
    pub fn skipped(&self) -> &[PathBuf] {
        &self.skipped
    }

    /// Copies everything. On failure the top-level entries this import created
    /// are removed again and the error is returned.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::Io`] or the other file-system errors of the
    /// copy.
    pub fn run(self) -> Result<ImportOutcome, WorkspaceError> {
        self.run_with_progress(&ScanCancel::new(), |_| {})
    }

    fn run_with_progress(
        self,
        cancel: &ScanCancel,
        mut report: impl FnMut(ScanProgress),
    ) -> Result<ImportOutcome, WorkspaceError> {
        check_cancelled(cancel)?;
        if let Some(destination) = &self.destination {
            let real = crate::sandbox::check_real(&self.root, destination, &shown(destination))?;
            if real != self.directory {
                return Err(WorkspaceError::InvalidPath {
                    path: shown(destination),
                    reason: "import destination changed",
                });
            }
        }
        let mut done = 0;
        report(ScanProgress::Files {
            done,
            total: self.total,
        });
        let mut progress = || {
            done += 1;
            report(ScanProgress::Files {
                done,
                total: self.total,
            });
        };
        let mut created = Vec::new();
        let mut top_level = Vec::with_capacity(self.nodes.len());
        let mut failure = None;
        for node in &self.nodes {
            match copy_node(
                node,
                &self.directory,
                &self.reserved,
                &mut created,
                cancel,
                &mut progress,
            ) {
                Ok(target) => top_level.push(target),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = failure.or_else(|| check_cancelled(cancel).err()) {
            for (path, original) in created.iter().rev() {
                rollback_entry(&self.root, path, original);
            }
            return Err(error);
        }
        let created = top_level
            .iter()
            .map(|path| self.workspace_path(path))
            .collect();
        Ok(ImportOutcome {
            created,
            skipped: self.skipped,
        })
    }

    fn workspace_path(&self, created: &Path) -> WorkspacePath {
        let name = created
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        WorkspacePath::from_normalized(self.destination.as_ref().map_or_else(
            || name.to_owned(),
            |directory| format!("{}/{name}", directory.as_str()),
        ))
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

/// Charges `source` and everything under it against the budget. Entries that
/// are neither regular files nor directories are recorded as skipped.
fn measure(
    source: &Path,
    meta: &Metadata,
    budget: &mut Budget,
    cancel: &ScanCancel,
) -> Result<Option<Node>, WorkspaceError> {
    check_cancelled(cancel)?;
    if !meta.is_file() && !meta.is_dir() {
        budget.skipped.push(source.to_path_buf());
        return Ok(None);
    }
    let name = entry_name(source)?.to_owned();
    if meta.is_file() {
        budget.charge(meta.len(), source)?;
        return Ok(Some(Node {
            source: source.to_path_buf(),
            name,
            len: meta.len(),
            children: None,
        }));
    }
    budget.charge(0, source)?;
    let mut children = Vec::new();
    for child in read_dir(source)? {
        let child = child.map_err(|error| WorkspaceError::from_io(source, error))?;
        let path = child.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|error| WorkspaceError::from_io(&path, error))?;
        if let Some(node) = measure(&path, &meta, budget, cancel)? {
            children.push(node);
        }
    }
    Ok(Some(Node {
        source: source.to_path_buf(),
        name,
        len: 0,
        children: Some(children),
    }))
}

fn read_dir(path: &Path) -> Result<std::fs::ReadDir, WorkspaceError> {
    std::fs::read_dir(path).map_err(|error| WorkspaceError::from_io(path, error))
}

fn is_taken(directory: &Path, reserved: &HashSet<PathBuf>, name: &str) -> bool {
    let path = directory.join(name);
    path.symlink_metadata().is_ok() || reserved.contains(&path)
}

/// Copies one measured node into `directory` under the first free variant of
/// its name and recording each created entry for cancellation or rollback.
fn copy_node(
    node: &Node,
    directory: &Path,
    reserved: &HashSet<PathBuf>,
    created: &mut Vec<(PathBuf, Metadata)>,
    cancel: &ScanCancel,
    progress: &mut impl FnMut(),
) -> Result<PathBuf, WorkspaceError> {
    check_cancelled(cancel)?;
    let is_dir = node.children.is_some();
    let mut candidate = free_name(&node.name, is_dir, |taken| {
        is_taken(directory, reserved, taken)
    });
    let target = loop {
        check_cancelled(cancel)?;
        let target = directory.join(&candidate);
        let claimed = match &node.children {
            Some(_) => std::fs::create_dir(&target)
                .map(|()| true)
                .or_else(already_exists),
            None => copy_file(node, directory, &target, cancel),
        };
        let claimed = claimed.map_err(|error| {
            if cancel.is_cancelled() {
                WorkspaceError::Cancelled
            } else {
                WorkspaceError::from_io(&target, error)
            }
        })?;
        if claimed {
            break target;
        }
        candidate = free_name(&node.name, is_dir, |taken| {
            taken == candidate || is_taken(directory, reserved, taken)
        });
    };
    if let Ok(metadata) = target.symlink_metadata() {
        created.push((target.clone(), metadata));
    }
    progress();
    for child in node.children.iter().flatten() {
        copy_node(child, &target, &HashSet::new(), created, cancel, progress)?;
    }
    Ok(target)
}

/// Roll back only entries the import still owns. Removing an empty directory
/// preserves files that another writer has placed there during the import.
fn rollback_entry(root: &Path, path: &Path, original: &Metadata) {
    if !path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .is_some_and(|parent| parent.starts_with(root))
    {
        return;
    }
    let Ok(current) = path.symlink_metadata() else {
        return;
    };
    if current.file_type() != original.file_type() || file_id(&current) != file_id(original) {
        return;
    }
    if original.is_dir() {
        let _ = std::fs::remove_dir(path);
    } else if original.is_file()
        && current.len() == original.len()
        && current.modified().ok() == original.modified().ok()
    {
        let _ = std::fs::remove_file(path);
    }
}

fn already_exists(error: std::io::Error) -> std::io::Result<bool> {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        Ok(false)
    } else {
        Err(error)
    }
}

/// Copies one file next to `target` and renames it into place without
/// replacing anything, reading at most the measured length. `Ok(false)` means
/// the name was taken meanwhile. The temporary file is removed on every
/// failure path when it drops.
fn copy_file(
    node: &Node,
    directory: &Path,
    target: &Path,
    cancel: &ScanCancel,
) -> std::io::Result<bool> {
    let input = std::fs::File::open(&node.source)?;
    let permissions = input.metadata()?.permissions();
    let mut temp = Builder::new()
        .prefix(".pica-import-")
        .suffix(".tmp")
        .tempfile_in(directory)?;
    let mut input = input.take(node.len);
    let mut buffer = [0; 32 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(std::io::Error::other("operation cancelled"));
        }
        let len = input.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        temp.write_all(&buffer[..len])?;
    }
    temp.as_file().set_permissions(permissions)?;
    match temp.persist_noclobber(target) {
        Ok(_) => Ok(true),
        Err(error) => already_exists(error.error),
    }
}

fn check_cancelled(cancel: &ScanCancel) -> Result<(), WorkspaceError> {
    if cancel.is_cancelled() {
        return Err(WorkspaceError::Cancelled);
    }
    Ok(())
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

    #[test]
    fn cancellation_during_copy_rolls_back_the_entries_created_by_the_import() {
        let (dir, session) = workspace();
        let outside = outside();
        let first = outside.path().join("first.md");
        let second = outside.path().join("second.md");
        std::fs::write(&first, "first").expect("source");
        std::fs::write(&second, "second").expect("source");
        let cancel = ScanCancel::new();
        let result = session
            .import_request(&[first, second], None)
            .expect("request")
            .run(&cancel, |progress| {
                if matches!(progress, ScanProgress::Files { done: 1, total: 2 }) {
                    assert!(dir.path().join("first.md").is_file());
                    cancel.cancel();
                }
            });
        assert!(matches!(result, Err(WorkspaceError::Cancelled)));
        assert!(!dir.path().join("first.md").exists());
        assert!(!dir.path().join("second.md").exists());
        assert!(dir.path().join("文档 notes/报告 🙂.md").is_file());
    }

    #[test]
    fn cancelling_an_import_preserves_new_files_from_other_writers() {
        let (dir, session) = workspace();
        let outside = outside();
        let source = outside.path().join("folder");
        std::fs::create_dir(&source).expect("source folder");
        std::fs::write(source.join("a.md"), "source").expect("source file");
        let cancel = ScanCancel::new();
        let result = session
            .import_request(&[source], None)
            .expect("request")
            .run(&cancel, |stage| {
                if matches!(stage, ScanProgress::Files { done: 2, .. }) {
                    std::fs::write(dir.path().join("folder/new.md"), "other writer")
                        .expect("added file");
                    cancel.cancel();
                }
            });
        assert!(matches!(result, Err(WorkspaceError::Cancelled)));
        assert_eq!(
            std::fs::read(dir.path().join("folder/new.md")).expect("preserved"),
            b"other writer"
        );
        assert!(!dir.path().join("folder/a.md").exists());
    }

    fn outside() -> tempfile::TempDir {
        tempfile::tempdir().expect("outside dir")
    }

    fn import(
        session: &WorkspaceSession,
        sources: &[PathBuf],
        destination: Option<&WorkspacePath>,
    ) -> Result<ImportOutcome, WorkspaceError> {
        session.plan_import(sources, destination)?.run()
    }

    fn names(outcome: &ImportOutcome) -> Vec<&str> {
        outcome.created.iter().map(WorkspacePath::as_str).collect()
    }

    fn leftovers(directory: &Path) -> Vec<String> {
        std::fs::read_dir(directory)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with(".pica-import-"))
            .collect()
    }

    #[test]
    fn free_names_count_up_before_the_extension() {
        let none = |_: &str| false;
        assert_eq!(free_name("a.md", false, none), "a.md");
        let taken = |name: &str| matches!(name, "报告 🙂.md" | "报告 🙂 2.md");
        assert_eq!(free_name("报告 🙂.md", false, taken), "报告 🙂 3.md");
        assert_eq!(free_name("dir.d", true, |n| n == "dir.d"), "dir.d 2");
        assert_eq!(free_name(".env", false, |n| n == ".env"), ".env 2");
        assert_eq!(free_name("README", false, |n| n == "README"), "README 2");
    }

    #[test]
    fn the_session_free_name_counts_existing_files_and_open_documents() {
        let (dir, mut session) = workspace();
        let into = session.resolve("文档 notes").expect("dir");
        assert_eq!(
            session
                .free_name(Some(&into), "报告 🙂.md", false)
                .expect("name"),
            "报告 🙂 2.md"
        );
        let open = session.resolve("文档 notes/报告 🙂.md").expect("path");
        session.open_document(&open).expect("open");
        std::fs::remove_file(dir.path().join("文档 notes/报告 🙂.md")).expect("remove");
        assert_eq!(
            session
                .free_name(Some(&into), "报告 🙂.md", false)
                .expect("name"),
            "报告 🙂 2.md",
            "an open document keeps its name even if the file is gone"
        );
        assert_eq!(
            session.free_name(None, "Untitled.md", false).expect("name"),
            "Untitled.md"
        );
        std::fs::write(dir.path().join("未命名.md"), "").expect("file");
        std::fs::write(dir.path().join("未命名 2.md"), "").expect("file");
        assert_eq!(
            session.free_name(None, "未命名.md", false).expect("name"),
            "未命名 3.md"
        );
    }

    #[test]
    fn files_are_copied_and_never_overwrite() {
        let (dir, session) = workspace();
        let source = outside();
        let file = source.path().join("报告 🙂.md");
        std::fs::write(&file, "new").expect("source");

        let into = session.resolve("文档 notes").expect("dir");
        let first = import(&session, std::slice::from_ref(&file), Some(&into)).expect("import");
        assert_eq!(names(&first), ["文档 notes/报告 🙂 2.md"]);
        let second = import(&session, std::slice::from_ref(&file), Some(&into)).expect("import");
        assert_eq!(names(&second), ["文档 notes/报告 🙂 3.md"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("文档 notes/报告 🙂.md")).expect("old"),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("文档 notes/报告 🙂 2.md")).expect("copy"),
            "new"
        );
        assert!(leftovers(&dir.path().join("文档 notes")).is_empty());
    }

    #[test]
    fn an_open_document_with_a_missing_file_is_not_replaced() {
        let (dir, mut session) = workspace();
        let open = session.resolve("文档 notes/报告 🙂.md").expect("path");
        session.open_document(&open).expect("open");
        std::fs::remove_file(dir.path().join("文档 notes/报告 🙂.md")).expect("remove");
        let source = outside();
        let file = source.path().join("报告 🙂.md");
        std::fs::write(&file, "new").expect("source");
        let into = session.resolve("文档 notes").expect("dir");
        let outcome = import(&session, &[file], Some(&into)).expect("import");
        assert_eq!(names(&outcome), ["文档 notes/报告 🙂 2.md"]);
        assert!(!dir.path().join("文档 notes/报告 🙂.md").exists());
    }

    #[test]
    fn folders_copy_recursively_and_skip_symlinks() {
        let (dir, session) = workspace();
        let source = outside();
        let folder = source.path().join("资料 box");
        std::fs::create_dir_all(folder.join("sub dir")).expect("tree");
        std::fs::write(folder.join("sub dir/a.txt"), "a").expect("file");
        std::fs::write(folder.join("b.md"), "b").expect("file");
        #[cfg(unix)]
        std::os::unix::fs::symlink(source.path(), folder.join("link")).expect("link");

        let outcome = import(&session, &[folder], None).expect("import");
        assert_eq!(names(&outcome), ["资料 box"]);
        assert!(dir.path().join("资料 box/sub dir/a.txt").is_file());
        assert!(dir.path().join("资料 box/b.md").is_file());
        assert!(!dir.path().join("资料 box/link").exists());
        #[cfg(unix)]
        assert_eq!(outcome.skipped.len(), 1);
    }

    #[test]
    fn a_taken_folder_name_gets_a_counter() {
        let (dir, session) = workspace();
        let source = outside();
        let folder = source.path().join("文档 notes");
        std::fs::create_dir(&folder).expect("folder");
        std::fs::write(folder.join("x.md"), "x").expect("file");
        let outcome = import(&session, &[folder], None).expect("import");
        assert_eq!(names(&outcome), ["文档 notes 2"]);
        assert!(dir.path().join("文档 notes 2/x.md").is_file());
    }

    #[test]
    fn a_folder_cannot_be_imported_into_itself() {
        let (dir, session) = workspace();
        let into = session.resolve("文档 notes").expect("dir");
        let error = import(&session, &[dir.path().to_path_buf()], Some(&into)).expect_err("loop");
        assert!(matches!(error, WorkspaceError::InvalidPath { .. }));
    }

    #[test]
    fn the_destination_must_be_an_existing_workspace_directory() {
        let (_dir, session) = workspace();
        let source = outside();
        let file = source.path().join("a.md");
        std::fs::write(&file, "a").expect("source");
        let file_target = session.resolve("文档 notes/报告 🙂.md").expect("file");
        assert!(matches!(
            import(&session, std::slice::from_ref(&file), Some(&file_target)),
            Err(WorkspaceError::NotAFile { .. })
        ));
        let missing = session.resolve("missing").expect("path");
        assert!(import(&session, std::slice::from_ref(&file), Some(&missing)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_skipped_and_reported() {
        let (_dir, session) = workspace();
        let source = outside();
        let target = source.path().join("t.md");
        std::fs::write(&target, "t").expect("target");
        let link = source.path().join("l.md");
        std::os::unix::fs::symlink(&target, &link).expect("link");
        let outcome = import(&session, std::slice::from_ref(&link), None).expect("import");
        assert!(outcome.created.is_empty());
        assert_eq!(outcome.skipped, [link]);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_skipped_instead_of_blocking_on_open() {
        let (dir, session) = workspace();
        let source = outside();
        let fifo = source.path().join("pipe 管道");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(status.success());
        let folder = source.path().join("folder");
        std::fs::create_dir(&folder).expect("folder");
        let nested = folder.join("nested-fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&nested)
                .status()
                .expect("mkfifo")
                .success()
        );
        std::fs::write(folder.join("ok.txt"), "ok").expect("file");

        let outcome = import(&session, &[fifo.clone(), folder], None).expect("import");
        assert_eq!(names(&outcome), ["folder"]);
        assert!(outcome.skipped.contains(&fifo));
        assert!(outcome.skipped.contains(&nested));
        assert!(dir.path().join("folder/ok.txt").is_file());
        assert!(!dir.path().join("folder/nested-fifo").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_import_removes_what_it_created() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, session) = workspace();
        let source = outside();
        let folder = source.path().join("half");
        std::fs::create_dir(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), "a").expect("file");
        let locked = folder.join("z-locked.txt");
        std::fs::write(&locked, "z").expect("file");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        if std::fs::File::open(&locked).is_ok() {
            return; // running as root: permissions do not apply
        }
        let fine = source.path().join("fine.md");
        std::fs::write(&fine, "fine").expect("file");

        let error = import(&session, &[fine, folder], None).expect_err("unreadable file");
        assert!(matches!(error, WorkspaceError::Io { .. }));
        assert!(!dir.path().join("half").exists());
        assert!(!dir.path().join("fine.md").exists());
        assert!(leftovers(dir.path()).is_empty());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    }

    #[test]
    fn a_file_that_grows_after_measuring_is_copied_only_up_to_its_measured_length() {
        let (dir, session) = workspace();
        let source = outside();
        let file = source.path().join("grow.txt");
        std::fs::write(&file, "12345").expect("file");
        let plan = session
            .plan_import(std::slice::from_ref(&file), None)
            .expect("plan");
        std::fs::write(&file, "1234567890").expect("grow");
        plan.run().expect("run");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("grow.txt")).expect("copy"),
            "12345"
        );
    }

    #[test]
    fn oversized_folders_are_refused_before_any_write() {
        let (dir, session) = workspace();
        let source = outside();
        let folder = source.path().join("big");
        std::fs::create_dir(&folder).expect("folder");
        for index in 0..=MAX_IMPORT_ENTRIES {
            std::fs::write(folder.join(format!("{index}.txt")), "").expect("file");
        }
        assert!(session.plan_import(&[folder], None).is_err());
        assert!(!dir.path().join("big").exists());
    }
}
