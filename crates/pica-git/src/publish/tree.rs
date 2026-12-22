//! The files of a publish: the site to publish, the manifest of what Pica put
//! in the branch before, and the copies into the private work tree.
//!
//! Everything read from the remote (the manifest, the symbolic links of the
//! checked-out tree) is untrusted: a path that is not plain, or a link on the
//! way, never lets a write or a delete leave the work tree.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead as _, BufReader, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

use crate::CancelToken;
use crate::error::GitError;

/// The first line of the manifest file.
const HEADER: &str = "pica-publish 1";
/// The manifest's name: the list of files Pica published, kept in the branch
/// so a later publish knows which files are its own and which are not.
pub(super) const MANIFEST: &str = ".pica-published";
/// A marker of the site folder that is never published.
const SITE_MARKER: &str = ".pica-site";

fn unsafe_path(path: &Path) -> GitError {
    GitError::UnsafePublishPath(path.display().to_string())
}

/// A plain relative path: no `..`, no control chars (`\r`, `\n`, `\0`), no
/// empty/absolute component, and no `.git` segment in any casing or trailing-dot
/// Windows form (`.GIT`, `.git.`).
pub(super) fn is_plain(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.eq_ignore_ascii_case(".git")
                && !part.trim_end_matches('.').eq_ignore_ascii_case(".git")
        })
}

/// Refuses a publish cache directory that already exists as a symlink or
/// non-directory before `git init` or `git clean` can touch it.
pub(super) fn ensure_real_cache_dir(path: &Path) -> Result<(), GitError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            Err(GitError::UnsafePublishCache {
                path: path.to_path_buf(),
                reason: "cache directory is a symlink or not a directory",
            })
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Ok(()),
    }
}

/// Every regular file below `site` (sorted, `/`-separated), except the site
/// export's own marker. A symbolic link, non-UTF-8 name, or other special file
/// is refused: a published site never points outside itself.
pub(super) fn site_files(site: &Path) -> Result<BTreeSet<String>, GitError> {
    fn walk(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) -> Result<(), GitError> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let raw_name = entry.file_name();
            let Some(name) = raw_name.to_str() else {
                return Err(unsafe_path(&entry.path()));
            };
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(&entry.path(), &format!("{relative}/"), out)?;
            } else if kind.is_file() {
                out.insert(relative);
            } else {
                return Err(unsafe_path(&entry.path()));
            }
        }
        Ok(())
    }
    let mut files = BTreeSet::new();
    walk(site, "", &mut files)?;
    files.remove(SITE_MARKER);
    if files.iter().any(|path| !is_plain(path)) {
        return Err(GitError::InvalidPublishTarget(
            "the site holds a file name that cannot be published".to_owned(),
        ));
    }
    Ok(files)
}

/// The paths a previous publish recorded. Lines that are not plain relative
/// paths are ignored, so a hostile branch cannot aim a delete elsewhere.
/// Refuses a symlink or non-regular manifest before reading a single byte.
pub(super) fn read_manifest(root: &Path) -> Result<BTreeSet<String>, GitError> {
    let path = contained(root, MANIFEST)?;
    if target_metadata(&path)?.is_none() {
        return Ok(BTreeSet::new());
    }
    let text = fs::read_to_string(&path)?;
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Ok(BTreeSet::new());
    }
    Ok(lines
        .filter(|line| is_plain(line) && *line != MANIFEST)
        .map(str::to_owned)
        .collect())
}

/// The manifest file's text for `files`.
pub(super) fn manifest_text(files: &BTreeSet<String>) -> String {
    let mut text = format!("{HEADER}\n");
    for file in files {
        text.push_str(file);
        text.push('\n');
    }
    text
}

/// `root/relative`, after checking that no component below `root` is a
/// symbolic link.
pub(super) fn contained(root: &Path, relative: &str) -> Result<PathBuf, GitError> {
    let mut path = root.to_path_buf();
    for part in Path::new(relative).components() {
        let Component::Normal(name) = part else {
            return Err(unsafe_path(Path::new(relative)));
        };
        path.push(name);
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(unsafe_path(&path));
        }
    }
    Ok(path)
}

/// Makes `root` hold exactly the previous publish's foreign files plus the
/// site: files the manifest lists but the site no longer has are deleted,
/// changed site files are copied in, and the manifest is updated. Files the
/// manifest does not list are never touched, except that a site file with the
/// same path replaces them.
pub(super) fn apply(
    root: &Path,
    site: &Path,
    files: &BTreeSet<String>,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    for stale in read_manifest(root)?.difference(files) {
        check_cancelled(cancel)?;
        let path = contained(root, stale)?;
        match fs::remove_file(&path) {
            Ok(()) => prune_empty_parents(root, &path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    fs::create_dir_all(root)?;
    for file in files {
        check_cancelled(cancel)?;
        let target = contained(root, file)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if target.is_dir() {
            return Err(unsafe_path(&target));
        }
        copy_if_changed(&site.join(file), &target, cancel)?;
    }
    write_if_changed(
        &contained(root, MANIFEST)?,
        manifest_text(files).as_bytes(),
        cancel,
    )
}

pub(super) fn copy_if_changed(
    source: &Path,
    target: &Path,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    if let Some(old) = target_metadata(target)? {
        let new = fs::metadata(source)?;
        if old.len() == new.len()
            && same_git_mode(&old, &new)
            && same_bytes(fs::File::open(source)?, fs::File::open(target)?, cancel)?
        {
            return Ok(());
        }
    }
    check_cancelled(cancel)?;
    fs::copy(source, target)?;
    Ok(())
}

pub(super) fn write_if_changed(
    target: &Path,
    bytes: &[u8],
    cancel: &CancelToken,
) -> Result<(), GitError> {
    if target_metadata(target)?.is_some_and(|old| old.len() == bytes.len() as u64)
        && same_bytes(bytes, fs::File::open(target)?, cancel)?
    {
        return Ok(());
    }
    check_cancelled(cancel)?;
    fs::write(target, bytes)?;
    Ok(())
}

fn target_metadata(path: &Path) -> Result<Option<fs::Metadata>, GitError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(unsafe_path(path)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn same_git_mode(old: &fs::Metadata, new: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    // Git's regular-file modes differ only by the owner's executable bit.
    old.permissions().mode() & 0o100 == new.permissions().mode() & 0o100
}

#[cfg(not(unix))]
fn same_git_mode(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    true
}

pub(super) fn check_cancelled(cancel: &CancelToken) -> Result<(), GitError> {
    if cancel.is_cancelled() {
        Err(GitError::Cancelled)
    } else {
        Ok(())
    }
}

fn same_bytes(left: impl Read, right: impl Read, cancel: &CancelToken) -> Result<bool, GitError> {
    let mut left = BufReader::new(left);
    let mut right = BufReader::new(right);
    loop {
        check_cancelled(cancel)?;
        let a = left.fill_buf()?;
        let b = right.fill_buf()?;
        let matched = a.len().min(b.len());
        if matched == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..matched] != b[..matched] {
            return Ok(false);
        }
        left.consume(matched);
        right.consume(matched);
    }
}

/// Removes the empty directories above `path`, up to but excluding `root`.
pub(super) fn prune_empty_parents(root: &Path, path: &Path) {
    let mut current = path.parent();
    while let Some(dir) = current.filter(|dir| *dir != root && dir.starts_with(root)) {
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, relative: &str, text: &str) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    #[test]
    fn the_site_listing_skips_the_marker_and_refuses_links() {
        let site = tempfile::tempdir().expect("site");
        write(site.path(), "a/页 面.html", "x");
        write(site.path(), ".pica-site", "m");
        write(site.path(), ".nojekyll", "");
        let files = site_files(site.path()).expect("files");
        assert_eq!(
            files.iter().map(String::as_str).collect::<Vec<_>>(),
            [".nojekyll", "a/页 面.html"]
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", site.path().join("link")).expect("link");
            assert!(matches!(
                site_files(site.path()),
                Err(GitError::UnsafePublishPath(_))
            ));
        }
    }

    #[test]
    fn hostile_manifest_lines_are_dropped() {
        let root = tempfile::tempdir().expect("root");
        let text = format!(
            "{HEADER}\nok.html\n../escape\n/abs\na//b\n.git/config\nsub/dir/x.html\n{MANIFEST}\n"
        );
        fs::write(root.path().join(MANIFEST), text).expect("manifest");
        let listed: Vec<String> = read_manifest(root.path())
            .expect("read manifest")
            .into_iter()
            .collect();
        assert_eq!(listed, ["ok.html", "sub/dir/x.html"]);
        fs::write(root.path().join(MANIFEST), "no header\nok.html\n").expect("manifest");
        assert!(
            read_manifest(root.path())
                .expect("read manifest")
                .is_empty()
        );
    }

    #[test]
    fn apply_removes_only_managed_files_and_prunes_empty_folders() {
        let root = tempfile::tempdir().expect("root");
        let site = tempfile::tempdir().expect("site");
        write(root.path(), "CNAME", "example.org");
        write(root.path(), "old/gone.html", "x");
        write(root.path(), "keep.html", "old");
        fs::write(
            root.path().join(MANIFEST),
            manifest_text(&["keep.html".to_owned(), "old/gone.html".to_owned()].into()),
        )
        .expect("manifest");
        write(site.path(), "keep.html", "new");
        write(site.path(), "笔记/n.html", "n");
        let files = site_files(site.path()).expect("files");
        apply(root.path(), site.path(), &files, &CancelToken::new()).expect("apply");
        assert_eq!(
            fs::read_to_string(root.path().join("CNAME")).expect("cname"),
            "example.org"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("keep.html")).expect("keep"),
            "new"
        );
        assert!(
            !root.path().join("old").exists(),
            "emptied folder is removed"
        );
        assert!(root.path().join("笔记/n.html").is_file());
        assert_eq!(
            read_manifest(root.path())
                .expect("read manifest")
                .into_iter()
                .collect::<Vec<_>>(),
            ["keep.html", "笔记/n.html"]
        );
    }

    #[test]
    fn staging_leaves_unchanged_file_and_manifest_timestamps_alone() {
        let root = tempfile::tempdir().expect("root");
        let site = tempfile::tempdir().expect("site");
        write(site.path(), "unchanged.html", "same");
        write(site.path(), "changed.html", "after");
        write(root.path(), "unchanged.html", "same");
        write(root.path(), "changed.html", "prior");
        let files = site_files(site.path()).expect("files");
        let manifest = root.path().join(MANIFEST);
        fs::write(&manifest, manifest_text(&files)).expect("manifest");
        let unchanged = root.path().join("unchanged.html");
        for path in [&manifest, &unchanged] {
            let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000);
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("file")
                .set_times(fs::FileTimes::new().set_modified(old))
                .expect("timestamp");
        }
        let modified = |path: &Path| fs::metadata(path).expect("file").modified().expect("mtime");
        let before = (modified(&manifest), modified(&unchanged));
        apply(root.path(), site.path(), &files, &CancelToken::new()).expect("apply");
        assert_eq!((modified(&manifest), modified(&unchanged)), before);
        assert_eq!(
            fs::read_to_string(root.path().join("changed.html")).expect("changed"),
            "after"
        );
    }

    #[cfg(unix)]
    #[test]
    fn equal_content_with_a_changed_executable_bit_is_copied() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().expect("root");
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::write(&source, "same").expect("source");
        fs::write(&target, "same").expect("target");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).expect("source mode");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("target mode");
        copy_if_changed(&source, &target, &CancelToken::new()).expect("copy");
        assert_ne!(
            fs::metadata(target).expect("target").permissions().mode() & 0o100,
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_work_tree_never_redirects_a_write() {
        let outside = tempfile::tempdir().expect("outside");
        let root = tempfile::tempdir().expect("root");
        let site = tempfile::tempdir().expect("site");
        std::os::unix::fs::symlink(outside.path(), root.path().join("docs")).expect("link");
        write(site.path(), "docs/x.html", "x");
        let files = site_files(site.path()).expect("files");
        let error = apply(root.path(), site.path(), &files, &CancelToken::new());
        assert!(
            matches!(error, Err(GitError::UnsafePublishPath(_))),
            "{error:?}"
        );
        assert!(!outside.path().join("x.html").exists());
    }
}
