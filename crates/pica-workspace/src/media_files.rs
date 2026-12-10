//! A thread-safe handle on a workspace's media files: listing and storing
//! downloaded files, and resolving a note's media links for upload. Every
//! operation re-validates against the workspace sandbox right before touching
//! the disk, like the other file APIs. Upload resolution only ever yields a
//! listed image, audio or video file: never a hidden, ignored or other file.

use std::path::{Component, Path, PathBuf};

use crate::asset::is_importable_media_path;
use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::sandbox;
use crate::session::{WorkspaceConfig, WorkspaceSession, shown};
use crate::tree;
use crate::uri::decode_link_component_lossy;

/// Owned, `Send` access to media files below one workspace root.
#[derive(Clone, Debug)]
pub struct MediaFiles {
    root: PathBuf,
    note_dir: Vec<String>,
    config: WorkspaceConfig,
}

impl WorkspaceSession {
    /// A media handle for the note at `note`; link destinations are resolved
    /// relative to its directory.
    #[must_use]
    pub fn media_files(&self, note: &WorkspacePath) -> MediaFiles {
        MediaFiles {
            // Uploads ignore the tree's display choices: hidden and ignored
            // files are never sent anywhere.
            config: WorkspaceConfig {
                show_hidden: false,
                respect_gitignore: true,
                ..self.config
            },
            root: self.root().to_path_buf(),
            note_dir: note
                .parent()
                .map(|parent| parent.components().map(str::to_owned).collect())
                .unwrap_or_default(),
        }
    }
}

impl MediaFiles {
    /// Names of the regular files directly inside the workspace-relative
    /// `directory`; empty when it does not exist.
    ///
    /// # Errors
    ///
    /// Returns the sandbox errors for `directory` and [`WorkspaceError::Io`].
    pub fn names(&self, directory: &str) -> Result<Vec<String>, WorkspaceError> {
        let path = sandbox::resolve(&self.root, directory)?;
        let real = sandbox::check_real(&self.root, &path, &shown(&path))?;
        let entries = match std::fs::read_dir(&real) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(WorkspaceError::from_io(shown(&path), error)),
        };
        Ok(entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect())
    }

    /// Atomically stores `bytes` as `directory/name`, creating `directory`.
    /// An existing entry is never replaced.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::InvalidPath`] for a name that is not one plain
    /// file name, [`WorkspaceError::AlreadyExists`], the sandbox errors and
    /// [`WorkspaceError::Io`].
    pub fn store(&self, directory: &str, name: &str, bytes: &[u8]) -> Result<(), WorkspaceError> {
        let invalid = |reason: &'static str| WorkspaceError::InvalidPath {
            path: PathBuf::from(name),
            reason,
        };
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return Err(invalid("media name must be one plain file name"));
        }
        let target = sandbox::resolve(&self.root, &format!("{directory}/{name}"))?;
        let real = sandbox::check_real(&self.root, &target, &shown(&target))?;
        if std::fs::symlink_metadata(&real).is_ok() {
            return Err(WorkspaceError::AlreadyExists {
                path: shown(&target),
            });
        }
        if let Some(parent) = real.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| WorkspaceError::from_io(shown(&target), error))?;
        }
        let real = sandbox::check_real(&self.root, &target, &shown(&target))?;
        write_atomic(&real, bytes)
    }

    /// The media file a note-relative Markdown `destination` refers to, or
    /// `None` for URLs, anchors, missing files, symlinks leaving the
    /// workspace, hidden or git-ignored entries, and anything that is not a
    /// regular image, audio or video file.
    #[must_use]
    pub fn resolve(&self, destination: &str) -> Option<PathBuf> {
        if destination.contains("://") || destination.starts_with(['#', '/']) {
            return None;
        }
        let decoded = decode_link_component_lossy(destination);
        let mut parts = self.note_dir.clone();
        for component in Path::new(&decoded).components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
                Component::ParentDir => {
                    parts.pop()?;
                }
                Component::CurDir => {}
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        let relative = parts.join("/");
        let path = sandbox::resolve(&self.root, &relative).ok()?;
        if !is_importable_media_path(Path::new(&relative))
            || (!crate::is_managed_media_path(&path)
                && !tree::is_listed(&self.root, &self.config, &path).ok()?)
        {
            return None;
        }
        let real = sandbox::check_real(&self.root, &path, &shown(&path)).ok()?;
        std::fs::metadata(&real).ok()?.is_file().then_some(real)
    }

    /// Resolves a Markdown image or media `destination` for local in-editor preview,
    /// strictly inside the workspace sandbox.
    ///
    /// Unlike [`Self::resolve`] (which filters strictly for external uploads), local
    /// preview:
    /// - accepts note-relative paths (`./fig.png`, `../assets/fig.svg`) **and**
    ///   workspace-root-relative paths (`/assets/fig.png` resolved strictly under
    ///   `self.root`, never the OS filesystem root);
    /// - defers format classification to content probing (ADR 0004) so `.svg` and
    ///   other valid local assets preview cleanly without premature extension rejection;
    /// - still refuses URLs, `//` protocol-relative paths, fragments, backslashes,
    ///   NUL bytes, `..` traversal above the workspace root, symlinks escaping the
    ///   workspace, and non-files.
    #[must_use]
    pub fn resolve_local_preview(&self, destination: &str) -> Option<PathBuf> {
        let stripped = destination.split(['#', '?']).next().unwrap_or(destination);
        if stripped.is_empty()
            || stripped.contains("://")
            || stripped.starts_with("//")
            || stripped.starts_with('#')
            || stripped.contains(['\\', '\0'])
        {
            return None;
        }
        let head = stripped
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("");
        if head.contains(':') {
            return None;
        }
        let decoded = decode_link_component_lossy(stripped);
        let (mut parts, raw_rel) = if let Some(from_root) = decoded.strip_prefix('/') {
            (Vec::new(), from_root)
        } else {
            (self.note_dir.clone(), decoded.as_str())
        };
        for component in Path::new(raw_rel).components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
                Component::ParentDir => {
                    parts.pop()?;
                }
                Component::CurDir => {}
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        let relative = parts.join("/");
        let path = sandbox::resolve(&self.root, &relative).ok()?;
        let real = sandbox::check_real(&self.root, &path, &shown(&path)).ok()?;
        std::fs::metadata(&real).ok()?.is_file().then_some(real)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::session::WorkspaceConfig;

    fn handle(dir: &Path, note: &str) -> (WorkspaceSession, MediaFiles) {
        let session = WorkspaceSession::open(dir, WorkspaceConfig::default()).expect("session");
        let note = session.resolve(note).expect("note path");
        let files = session.media_files(&note);
        (session, files)
    }

    #[test]
    fn store_lists_and_never_overwrites_cjk_emoji_and_spaced_names() {
        let dir = tempfile::tempdir().expect("dir");
        let (_session, files) = handle(dir.path(), "笔记/a.md");
        assert!(files.names("assets/feishu/doc1").expect("names").is_empty());
        files
            .store("assets/feishu/doc1", "演示 视频 🙂.tok.mp4", b"v")
            .expect("store");
        assert_eq!(
            files.names("assets/feishu/doc1").expect("names"),
            ["演示 视频 🙂.tok.mp4"]
        );
        let again = files.store("assets/feishu/doc1", "演示 视频 🙂.tok.mp4", b"w");
        assert!(
            matches!(again, Err(WorkspaceError::AlreadyExists { .. })),
            "{again:?}"
        );
        assert_eq!(
            fs::read(dir.path().join("assets/feishu/doc1/演示 视频 🙂.tok.mp4")).expect("file"),
            b"v"
        );
    }

    #[test]
    fn hostile_names_and_directories_are_rejected() {
        let dir = tempfile::tempdir().expect("dir");
        let (_session, files) = handle(dir.path(), "a.md");
        for name in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            assert!(
                matches!(
                    files.store("assets", name, b"x"),
                    Err(WorkspaceError::InvalidPath { .. })
                ),
                "{name:?}"
            );
        }
        assert!(files.store("../outside", "a.png", b"x").is_err());
        assert!(
            !dir.path()
                .parent()
                .expect("parent")
                .join("outside")
                .exists()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_asset_directory_cannot_escape_the_workspace() {
        let dir = tempfile::tempdir().expect("dir");
        let outside = tempfile::tempdir().expect("outside");
        fs::create_dir_all(dir.path().join("assets")).expect("assets");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("assets/feishu")).expect("link");
        let (_session, files) = handle(dir.path(), "a.md");
        assert!(files.store("assets/feishu/doc1", "a.png", b"x").is_err());
        assert!(files.names("assets/feishu").is_err());
        assert!(
            fs::read_dir(outside.path())
                .expect("outside")
                .next()
                .is_none()
        );
    }

    #[test]
    fn resolve_follows_note_relative_encoded_links_inside_the_workspace() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir_all(dir.path().join("笔记 本")).expect("notes");
        fs::create_dir_all(dir.path().join("assets")).expect("assets");
        fs::write(dir.path().join("assets/封面 🙂.png"), b"x").expect("image");
        fs::write(dir.path().join("笔记 本/near.png"), b"x").expect("near");
        let (_session, files) = handle(dir.path(), "笔记 本/a.md");
        let canonical = fs::canonicalize(dir.path()).expect("canonical");
        assert_eq!(
            files.resolve("../assets/封面 🙂.png"),
            Some(canonical.join("assets/封面 🙂.png"))
        );
        assert_eq!(
            files.resolve("../assets/%E5%B0%81%E9%9D%A2%20%F0%9F%99%82.png"),
            Some(canonical.join("assets/封面 🙂.png"))
        );
        assert_eq!(
            files.resolve("./near.png"),
            Some(canonical.join("笔记 本/near.png"))
        );
        for refused in [
            "../../etc/passwd",
            "../assets",
            "missing.png",
            "https://x/a.png",
            "#a",
            "/abs.png",
        ] {
            assert_eq!(files.resolve(refused), None, "{refused}");
        }
    }

    #[test]
    fn only_listed_media_files_resolve_for_upload() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir_all(dir.path().join(".secret")).expect("hidden dir");
        fs::create_dir_all(dir.path().join("build 🙂")).expect("ignored dir");
        fs::write(dir.path().join(".gitignore"), "build 🙂/\n*.tmp.png\n").expect("ignore");
        for name in [
            ".env",
            "notes.txt",
            "report.pdf",
            ".hidden.png",
            ".secret/a.png",
            "build 🙂/out.png",
            "x.tmp.png",
            "ok 图.PNG",
            "clip.mov",
            "voice.m4a",
        ] {
            fs::write(dir.path().join(name), b"x").expect("file");
        }
        let config = WorkspaceConfig {
            show_hidden: true,
            respect_gitignore: false,
            ..WorkspaceConfig::default()
        };
        let session = WorkspaceSession::open(dir.path(), config).expect("session");
        let files = session.media_files(&session.resolve("a.md").expect("note"));
        let resolved: Vec<&str> = [
            ".env",
            "notes.txt",
            "report.pdf",
            ".hidden.png",
            ".secret/a.png",
            "build 🙂/out.png",
            "x.tmp.png",
            "ok 图.PNG",
            "clip.mov",
            "voice.m4a",
        ]
        .into_iter()
        .filter(|name| files.resolve(name).is_some())
        .collect();
        assert_eq!(
            resolved,
            ["ok 图.PNG", "clip.mov", "voice.m4a"],
            "even a workspace that shows hidden and ignored files never uploads them"
        );
    }

    #[test]
    fn resolve_local_preview_supports_svg_and_workspace_root_without_escaping_sandbox() {
        let dir = tempfile::tempdir().expect("dir");
        fs::create_dir_all(dir.path().join("docs/sub")).expect("docs");
        fs::create_dir_all(dir.path().join("assets")).expect("assets");
        fs::write(dir.path().join("assets/diagram.svg"), b"<svg/>").expect("svg");
        fs::write(dir.path().join("assets/photo 1.png"), b"png").expect("png");
        let (_session, files) = handle(dir.path(), "docs/sub/note.md");
        let canonical = fs::canonicalize(dir.path()).expect("canonical");
        assert_eq!(
            files.resolve_local_preview("/assets/diagram.svg"),
            Some(canonical.join("assets/diagram.svg"))
        );
        assert_eq!(
            files.resolve_local_preview("../../assets/photo%201.png?v=1"),
            Some(canonical.join("assets/photo 1.png"))
        );
        for refused in [
            "../../../etc/passwd",
            "/etc/passwd",
            "//example.com/a.png",
            "https://example.com/a.png",
            "file:///etc/passwd",
            "#heading",
            "",
        ] {
            assert_eq!(files.resolve_local_preview(refused), None, "{refused}");
        }
    }
}
