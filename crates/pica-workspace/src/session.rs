//! The workspace session: sandboxed paths, the document registry, the file
//! tree and file operations over one root folder.

use std::path::{Path, PathBuf};

use pica_editor::DocumentSession;
use pica_markdown::{DiagnosticSet, DialectFlags, LintConfig, diagnostics_with_lints};

use crate::diagnostics_cache::WorkspaceDiagnosticsCache;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
pub use crate::registry::DocumentId;
use crate::registry::{FileId, Registry, file_id};
use crate::staged_open::OpenStart;
use crate::watch::FileWatcher;
use crate::{sandbox, tree};

/// How a workspace presents and parses its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceConfig {
    /// List dot-files and dot-directories (`.git` is always hidden).
    pub show_hidden: bool,
    /// Hide entries matched by `.gitignore` files and `.git/info/exclude`.
    pub respect_gitignore: bool,
    /// Markdown dialect used to parse opened documents.
    pub dialect: DialectFlags,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            show_hidden: false,
            respect_gitignore: true,
            dialect: DialectFlags::pica(),
        }
    }
}

/// What a file tree entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A directory.
    Directory,
    /// A `.md` or `.markdown` file.
    Markdown,
    /// A read-only PDF resource.
    Pdf,
    /// Any other file.
    Other,
}

/// One entry of a directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    /// The entry's path in the workspace.
    pub path: WorkspacePath,
    /// The file name.
    pub name: String,
    /// What it is.
    pub kind: EntryKind,
}

/// The workspace-shared Markdown lint configuration file.
pub const LINT_CONFIG_FILE: &str = ".pica-lint.toml";

/// A folder workspace: a sandboxed root, its open documents and file operations.
pub struct WorkspaceSession {
    pub(crate) root: PathBuf,
    pub(crate) config: WorkspaceConfig,
    lint: LintConfig,
    pub(crate) registry: Registry,
    pub(crate) watcher: FileWatcher,
    pub(crate) diagnostics_cache: WorkspaceDiagnosticsCache,
}

/// Lists a workspace's openable files without borrowing its session, so the
/// walk can run on a background thread.
#[derive(Clone, Debug)]
pub struct FileLister {
    root: PathBuf,
    config: WorkspaceConfig,
}

impl FileLister {
    /// Lists one folder using the interactive tree's visibility rules on a worker thread.
    ///
    /// # Errors
    /// Returns the sandbox or directory I/O error if the folder is no longer available.
    pub fn folder(
        &self,
        dir: Option<&WorkspacePath>,
        show_gitignored: bool,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        self.folder_with_config(dir, &self.config, show_gitignored)
    }

    /// Lists one folder using the browser's compiled display rules.
    ///
    /// # Errors
    /// Returns the sandbox or directory I/O error if the folder is no longer available.
    pub fn folder_for_browser(
        &self,
        dir: Option<&WorkspacePath>,
        rules: &crate::FolderViewRules,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        // A successful import supplies the browser's Git rules. The ordinary
        // prefilter would remove entries before an imported rule can be disabled.
        let config = WorkspaceConfig {
            respect_gitignore: self.config.respect_gitignore && !rules.imported_gitignore,
            ..self.config
        };
        let mut entries = self.folder_with_config(dir, &config, rules.show_gitignored)?;
        entries.retain(|entry| rules.admits(&entry.path, entry.kind == EntryKind::Directory));
        Ok(entries)
    }

    fn folder_with_config(
        &self,
        dir: Option<&WorkspacePath>,
        config: &WorkspaceConfig,
        show_gitignored: bool,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        let real = match dir {
            Some(path) => sandbox::check_real(&self.root, path, &shown(path))?,
            None => self.root.clone(),
        };
        tree::list_dir(&self.root, config, dir, &real, show_gitignored)
            .map_err(|error| WorkspaceError::from_io(real, error))
    }

    /// Loads the folder browser's display-only rules. Call on a worker.
    #[must_use]
    pub fn folder_view_rules(&self, show_gitignored: bool) -> crate::FolderViewRules {
        crate::FolderViewRules::read(&self.root, show_gitignored)
    }

    /// Returns the bytes and identity of a single disk version for a deliberate comparison.
    ///
    /// # Errors
    /// Returns a workspace error if the path is inaccessible or no longer a regular workspace file.
    pub fn comparison_bytes(
        &self,
        path: &WorkspacePath,
    ) -> Result<(Vec<u8>, crate::RecoveryBase), WorkspaceError> {
        self.comparison_bytes_cancellable(path, &crate::ScanCancel::new())
    }

    /// Reads a disk version, checking cancellation between chunks.
    ///
    /// # Errors
    ///
    /// Returns cancellation, sandbox or file I/O errors.
    pub fn comparison_bytes_cancellable(
        &self,
        path: &WorkspacePath,
        cancel: &crate::ScanCancel,
    ) -> Result<(Vec<u8>, crate::RecoveryBase), WorkspaceError> {
        use std::io::Read as _;
        if cancel.is_cancelled() {
            return Err(WorkspaceError::Cancelled);
        }
        let display = shown(path);
        let real = sandbox::check_real(&self.root, path, &display)?;
        let (mut file, metadata) = crate::disk::open_regular(&real, &display)?;
        let mut bytes = Vec::new();
        let mut chunk = [0; 32 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err(WorkspaceError::Cancelled);
            }
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(size) => bytes.extend_from_slice(&chunk[..size]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(WorkspaceError::from_io(&display, error)),
            }
        }
        let base = crate::RecoveryBase::of(&bytes, Some(&metadata));
        Ok((bytes, base))
    }

    /// Reads at most 8 KiB from a listed Markdown file for a card preview.
    ///
    /// # Errors
    /// Returns an error if the path escapes the root or no longer names a regular file.
    pub fn markdown_prefix(&self, path: &WorkspacePath) -> Result<String, WorkspaceError> {
        use std::io::Read as _;
        let real = sandbox::check_real(&self.root, path, &shown(path))?;
        let (file, _) = crate::disk::open_regular(&real, &shown(path))?;
        let mut bytes = Vec::new();
        file.take(8192)
            .read_to_end(&mut bytes)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        // The byte budget can split a multibyte character in a valid note.
        if let Err(err) = std::str::from_utf8(&bytes)
            && err.error_len().is_none()
        {
            bytes.truncate(err.valid_up_to());
        }
        Ok(String::from_utf8(bytes)
            .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()))
    }

    /// Every Markdown and PDF file the file tree lists, sorted by path.
    /// Unreadable entries are skipped.
    #[must_use]
    pub fn list(&self) -> Vec<WorkspacePath> {
        self.list_cancellable(&crate::ScanCancel::new())
    }

    /// Lists files until the directory walk is stopped.
    #[must_use]
    pub fn list_cancellable(&self, cancel: &crate::ScanCancel) -> Vec<WorkspacePath> {
        tree::listed_files_cancellable(&self.root, &self.config, cancel)
    }
}

/// A workspace path as a display path for error values.
pub(crate) fn shown(path: &WorkspacePath) -> PathBuf {
    PathBuf::from(path.as_str())
}

impl WorkspaceSession {
    /// Opens the workspace at `root`, which must be an existing directory. The
    /// root is canonicalised once.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`], [`WorkspaceError::NotAFile`] (not
    /// a directory), [`WorkspaceError::InvalidLintConfig`] for invalid TOML,
    /// schema, versions or parameters, or the sandbox and I/O errors of the
    /// workspace root and `.pica-lint.toml`.
    pub fn open(root: &Path, config: WorkspaceConfig) -> Result<Self, WorkspaceError> {
        let canonical =
            std::fs::canonicalize(root).map_err(|error| WorkspaceError::from_io(root, error))?;
        if !canonical.is_dir() {
            return Err(WorkspaceError::NotAFile { path: canonical });
        }
        let lint = load_lint_config(&canonical)?;
        let watcher = FileWatcher::start(&canonical);
        Ok(Self {
            root: canonical,
            config,
            lint,
            registry: Registry::default(),
            watcher,
            diagnostics_cache: WorkspaceDiagnosticsCache::new(),
        })
    }

    /// Opens a workspace session without starting a recursive OS file watcher.
    ///
    /// Suitable for short-lived metadata/site scans that do not poll [`Self::poll_file_watch`].
    ///
    /// # Errors
    ///
    /// Same as [`Self::open`].
    pub fn open_unwatched(root: &Path, config: WorkspaceConfig) -> Result<Self, WorkspaceError> {
        let canonical =
            std::fs::canonicalize(root).map_err(|error| WorkspaceError::from_io(root, error))?;
        if !canonical.is_dir() {
            return Err(WorkspaceError::NotAFile { path: canonical });
        }
        let lint = load_lint_config(&canonical)?;
        let watcher = FileWatcher::disabled(&canonical);
        Ok(Self {
            root: canonical,
            config,
            lint,
            registry: Registry::default(),
            watcher,
            diagnostics_cache: WorkspaceDiagnosticsCache::new(),
        })
    }

    /// Shared cross-scan `(mtime, size)` + reverse-asset diagnostics cache.
    #[must_use]
    pub fn diagnostics_cache(&self) -> WorkspaceDiagnosticsCache {
        self.diagnostics_cache.clone()
    }

    /// The canonical absolute root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Opens a workspace-scoped [`crate::SidecarStore`] bound to this session's
    /// canonical root directory.
    ///
    /// # Errors
    ///
    /// Returns [`crate::SidecarError`] if `device_id` is invalid or the root
    /// directory is no longer accessible.
    pub fn sidecar_store(
        &self,
        device_id: impl Into<String>,
    ) -> Result<crate::SidecarStore, crate::SidecarError> {
        crate::SidecarStore::open(&self.root, device_id)
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &WorkspaceConfig {
        &self.config
    }

    /// The validated `.pica-lint.toml`, or the shared defaults when it is absent.
    #[must_use]
    pub fn lint_config(&self) -> &LintConfig {
        &self.lint
    }

    /// Structural/semantic diagnostics and this workspace's configured lints.
    /// Interactive callers can run [`crate::AnalysisSnapshot::check_with_lints`]
    /// on a background executor to include embedded-language and filesystem checks.
    #[must_use]
    pub fn diagnostics(&self, document: &DocumentSession) -> DiagnosticSet {
        diagnostics_with_lints(document.syntax(), document.text(), &self.lint)
    }

    /// The sandbox gate. Accepts a workspace-relative path, or an absolute path
    /// inside the root. The target need not exist; its deepest existing
    /// ancestor is canonicalised instead.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::OutsideWorkspace`] for paths whose real
    /// location is outside the root (including through symlinks) and
    /// [`WorkspaceError::InvalidPath`] for empty paths, NUL bytes, `..` after a
    /// normal component, or unresolvable symlinks.
    pub fn resolve(&self, path: &str) -> Result<WorkspacePath, WorkspaceError> {
        sandbox::resolve(&self.root, path)
    }

    /// The lexical absolute filesystem path of `path`: root joined with its
    /// components. This is pure and **not** a sandbox check; operations use
    /// [`WorkspaceSession::checked_real`] instead.
    #[must_use]
    pub fn absolute(&self, path: &WorkspacePath) -> PathBuf {
        path.components()
            .fold(self.root.clone(), |absolute, part| absolute.join(part))
    }

    /// Re-validates `path` and returns its current sandboxed real filesystem
    /// location. The target may not exist yet; its deepest existing ancestor is
    /// checked. Callers must still handle ordinary filesystem races and I/O.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::OutsideWorkspace`] when the real target leaves
    /// the root, or the sandbox's path/I/O errors.
    pub fn sandboxed_real_path(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        self.checked_real(path)
    }

    /// Lists the immediate children of `dir` (`None` for the root): directories
    /// first, then files, each sorted case-insensitively.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`] or [`WorkspaceError::NotAFile`] when
    /// `dir` is missing or not a directory.
    pub fn list_dir(&self, dir: Option<&WorkspacePath>) -> Result<Vec<TreeEntry>, WorkspaceError> {
        self.list_dir_impl(dir, false)
    }

    /// Lists the immediate children for the interactive Files tree. When
    /// `show_gitignored` is true, ignored non-hidden entries may be displayed
    /// without changing [`WorkspaceSession::is_listed`], the discovery gate
    /// used by search, export and MCP. `.git` and the configured hidden
    /// rules still apply, and only this directory is read.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`] or [`WorkspaceError::NotAFile`] when
    /// `dir` is missing or not a directory.
    pub fn list_dir_for_tree(
        &self,
        dir: Option<&WorkspacePath>,
        show_gitignored: bool,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        self.list_dir_impl(dir, show_gitignored)
    }

    fn list_dir_impl(
        &self,
        dir: Option<&WorkspacePath>,
        show_gitignored: bool,
    ) -> Result<Vec<TreeEntry>, WorkspaceError> {
        let real = match dir {
            None => self.root.clone(),
            Some(dir) => {
                let (real, _) = self.identify(dir)?;
                if !real.is_dir() {
                    return Err(WorkspaceError::NotAFile { path: shown(dir) });
                }
                real
            }
        };
        Ok(
            tree::list_dir(&self.root, &self.config, dir, &real, show_gitignored)
                .unwrap_or_default(),
        )
    }

    /// Every Markdown file in the workspace, sorted by path.
    ///
    /// # Errors
    ///
    /// Currently infallible: unreadable directories are skipped.
    pub fn markdown_files(&self) -> Result<Vec<WorkspacePath>, WorkspaceError> {
        Ok(tree::markdown_files(&self.root, &self.config))
    }

    /// Every file of any kind the tree lists (so `.gitignore`, hidden files
    /// and `.pica-*` are respected), sorted by path.
    ///
    /// # Errors
    ///
    /// Currently infallible: unreadable directories are skipped.
    pub fn listed_files(&self) -> Result<Vec<WorkspacePath>, WorkspaceError> {
        Ok(tree::listed_files(&self.root, &self.config))
    }

    /// A detached lister of the files a click in the tree opens (Markdown and
    /// PDF), for walking a large workspace off the calling thread.
    #[must_use]
    pub fn file_lister(&self) -> FileLister {
        FileLister {
            root: self.root.clone(),
            config: self.config,
        }
    }

    /// Whether `path` belongs to the default listed-document set under this
    /// workspace's configuration: the path and every directory above it must
    /// pass the rules `list_dir` and `markdown_files` apply (hidden entries,
    /// `.gitignore` files at any depth with `!negation`, `.git/info/exclude`,
    /// `.git` itself). A path that does not exist yet is judged by the rules
    /// alone; an existing entry must also be one the tree shows (not a link
    /// leaving the workspace or a special file).
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::Io`] when the file system cannot be inspected.
    pub fn is_listed(&self, path: &WorkspacePath) -> Result<bool, WorkspaceError> {
        tree::is_listed(&self.root, &self.config, path)
    }

    /// Checks an explicit desktop open of an existing file. Git ignores only
    /// affect discovery. Hidden entries, internal directories and targets
    /// outside the workspace remain subject to the workspace's checks.
    ///
    /// # Errors
    ///
    /// Returns the sandbox or filesystem error if the path cannot be checked.
    pub fn is_explicit_open_target(&self, path: &WorkspacePath) -> Result<bool, WorkspaceError> {
        let real = self.checked_real(path)?;
        tree::is_explicit_open_target(&self.root, &self.config, path, &real)
    }

    /// Re-validates `path` against the file system right now and returns the
    /// real path to operate on (the use-time sandbox check).
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::OutsideWorkspace`] when the path's real
    /// location left the root since it was resolved.
    pub(crate) fn checked_real(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        sandbox::check_real(&self.root, path, &shown(path))
    }

    /// Like [`WorkspaceSession::checked_real`] but the final component is not
    /// followed: the directory entry itself.
    pub(crate) fn checked_entry(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        sandbox::check_entry(&self.root, path, &shown(path))
    }

    /// Canonical real path and file identity of an existing entry, verified to
    /// lie inside the root.
    pub(crate) fn identify(
        &self,
        path: &WorkspacePath,
    ) -> Result<(PathBuf, Option<FileId>), WorkspaceError> {
        let canonical = self.checked_real(path)?;
        let metadata = std::fs::metadata(&canonical)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        Ok((canonical, file_id(&metadata)))
    }

    /// Opens the file, or returns the id of the document already open for the
    /// same file however it is spelled (symlink, hard link, letter case).
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`], [`WorkspaceError::NotAFile`],
    /// [`WorkspaceError::Decode`] (invalid UTF-8) or [`WorkspaceError::Io`].
    pub fn open_document(&mut self, path: &WorkspacePath) -> Result<DocumentId, WorkspaceError> {
        match self.begin_open(path)? {
            OpenStart::Ready(id) => Ok(id),
            OpenStart::Load(staged) => self.finish_open(staged.load()?),
        }
    }

    /// The id of the document open for the file at `path`, if any.
    #[must_use]
    pub fn find_open(&self, path: &WorkspacePath) -> Option<DocumentId> {
        let (canonical, id) = self.identify(path).ok()?;
        self.registry.lookup(&canonical, id)
    }

    /// An open document.
    #[must_use]
    pub fn document(&self, id: DocumentId) -> Option<&DocumentSession> {
        self.registry.get(id).map(|open| &open.session)
    }

    /// An open document, mutably.
    #[must_use]
    pub fn document_mut(&mut self, id: DocumentId) -> Option<&mut DocumentSession> {
        self.registry.get_mut(id).map(|open| &mut open.session)
    }

    /// The path an open document is addressed by.
    #[must_use]
    pub fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.registry.get(id).map(|open| &open.path)
    }

    /// All open documents in open order.
    pub fn open_documents(&self) -> impl Iterator<Item = (DocumentId, &WorkspacePath)> + '_ {
        self.registry.iter().map(|(id, open)| (id, &open.path))
    }

    /// Closes a document, discarding unsaved edits, and returns its session.
    pub fn close_document(&mut self, id: DocumentId) -> Option<DocumentSession> {
        self.registry.remove(id).map(|open| open.session)
    }
}

/// Loads the one fixed, workspace-shared configuration through the same sandbox
/// as document I/O. Absence means defaults; malformed content never falls back.
fn load_lint_config(root: &Path) -> Result<LintConfig, WorkspaceError> {
    let shown = Path::new(LINT_CONFIG_FILE);
    let path = sandbox::resolve(root, LINT_CONFIG_FILE)?;
    let real = sandbox::check_real(root, &path, shown)?;
    let input = match std::fs::read_to_string(real) {
        Ok(input) => input,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LintConfig::default());
        }
        Err(error) => return Err(WorkspaceError::from_io(shown, error)),
    };
    let config: LintConfig =
        toml::from_str(&input).map_err(|error| WorkspaceError::InvalidLintConfig {
            path: shown.to_path_buf(),
            reason: error.to_string(),
        })?;
    config
        .validate()
        .map_err(|error| WorkspaceError::InvalidLintConfig {
            path: shown.to_path_buf(),
            reason: error.to_string(),
        })?;
    Ok(config)
}
