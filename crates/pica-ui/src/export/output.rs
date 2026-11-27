//! Checks on the file an export would write.

use std::path::{Path, PathBuf};

/// What writing to a path would do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputCheck {
    /// The path is free.
    Free,
    /// A file is there and the export would replace it.
    Replaces,
    /// The path is the source document itself.
    IsSource,
    /// The path is a directory.
    IsDirectory,
}

/// Looks at `output` before an export writes it. Symlinks and `..` cannot
/// hide the source: both paths are resolved first.
pub(crate) fn inspect(output: &Path, source: &Path) -> OutputCheck {
    if resolve(output) == resolve(source) {
        return OutputCheck::IsSource;
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_dir() => OutputCheck::IsDirectory,
        Ok(_) => OutputCheck::Replaces,
        Err(_) => OutputCheck::Free,
    }
}

/// The canonical form of a path whose last component may not exist yet.
fn resolve(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    match (
        path.parent().and_then(|dir| dir.canonicalize().ok()),
        path.file_name(),
    ) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_name_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("笔记.md");
        std::fs::write(&source, "x").unwrap();
        assert_eq!(
            inspect(&dir.path().join("笔记 📝.html"), &source),
            OutputCheck::Free
        );
    }

    #[test]
    fn an_existing_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a b.md");
        let existing = dir.path().join("a b.html");
        std::fs::write(&source, "x").unwrap();
        std::fs::write(&existing, "old").unwrap();
        assert_eq!(inspect(&existing, &source), OutputCheck::Replaces);
    }

    #[test]
    fn the_source_is_never_an_output() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("周报.md");
        std::fs::write(&source, "x").unwrap();
        assert_eq!(inspect(&source, &source), OutputCheck::IsSource);
        let roundabout = dir.path().join("sub/../周报.md");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert_eq!(inspect(&roundabout, &source), OutputCheck::IsSource);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_source_is_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.md");
        std::fs::write(&source, "x").unwrap();
        let link = dir.path().join("link.html");
        std::os::unix::fs::symlink(&source, &link).unwrap();
        assert_eq!(inspect(&link, &source), OutputCheck::IsSource);
    }

    #[test]
    fn a_directory_is_not_an_output() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.md");
        std::fs::write(&source, "x").unwrap();
        assert_eq!(inspect(dir.path(), &source), OutputCheck::IsDirectory);
    }
}
