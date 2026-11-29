//! The files of a publish: the site to publish, the manifest of what Pica put
//! in the branch before, and the copies into the private work tree.
//!
//! Everything read from the remote (the manifest, the symbolic links of the
//! checked-out tree) is untrusted: a path that is not plain, or a link on the
//! way, never lets a write or a delete leave the work tree.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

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

/// A plain relative path: no `..`, no empty, absolute or `.git` component.
pub(super) fn is_plain(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && part != ".git")
}

/// Every regular file below `site` (sorted, `/`-separated), except the site
/// export's own marker. A symbolic link or other special file is refused: a
/// published site never points outside itself.
pub(super) fn site_files(site: &Path) -> Result<BTreeSet<String>, GitError> {
    fn walk(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) -> Result<(), GitError> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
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
pub(super) fn read_manifest(root: &Path) -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(root.join(MANIFEST)) else {
        return BTreeSet::new();
    };
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return BTreeSet::new();
    }
    lines
        .filter(|line| is_plain(line) && *line != MANIFEST)
        .map(str::to_owned)
        .collect()
}

/// The manifest file's text for `files`.
fn manifest_text(files: &BTreeSet<String>) -> String {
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
/// every site file is copied in, and a new manifest is written. Files the
/// manifest does not list are never touched, except that a site file with the
/// same path replaces them.
pub(super) fn apply(root: &Path, site: &Path, files: &BTreeSet<String>) -> Result<(), GitError> {
    for stale in read_manifest(root).difference(files) {
        let path = contained(root, stale)?;
        match fs::remove_file(&path) {
            Ok(()) => prune_empty_parents(root, &path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    fs::create_dir_all(root)?;
    for file in files {
        let target = contained(root, file)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if target.is_dir() {
            return Err(unsafe_path(&target));
        }
        fs::copy(site.join(file), &target)?;
    }
    fs::write(contained(root, MANIFEST)?, manifest_text(files))?;
    Ok(())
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
        let listed: Vec<String> = read_manifest(root.path()).into_iter().collect();
        assert_eq!(listed, ["ok.html", "sub/dir/x.html"]);
        fs::write(root.path().join(MANIFEST), "no header\nok.html\n").expect("manifest");
        assert!(read_manifest(root.path()).is_empty());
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
        apply(root.path(), site.path(), &files).expect("apply");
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
            read_manifest(root.path()).into_iter().collect::<Vec<_>>(),
            ["keep.html", "笔记/n.html"]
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
        let error = apply(root.path(), site.path(), &files);
        assert!(
            matches!(error, Err(GitError::UnsafePublishPath(_))),
            "{error:?}"
        );
        assert!(!outside.path().join("x.html").exists());
    }
}
