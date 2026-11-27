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
    /// A portable export's folder exists and is not empty, or is a file:
    /// exporting there would merge into it.
    Occupied,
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

/// Looks at the folder a portable export would create: absent or empty is
/// fine, anything else is occupied.
pub(crate) fn inspect_directory(output: &Path) -> OutputCheck {
    match pica_export::ensure_free(output) {
        Err(pica_export::ExportError::OutputExists { .. }) => OutputCheck::Occupied,
        // Anything else is for the export itself to report.
        Ok(()) | Err(_) => OutputCheck::Free,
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

    #[test]
    fn a_portable_folder_is_free_only_when_absent_or_empty() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("导出 📦");
        assert_eq!(inspect_directory(&folder), OutputCheck::Free);
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(inspect_directory(&folder), OutputCheck::Free);
        std::fs::write(folder.join("x"), "1").unwrap();
        assert_eq!(inspect_directory(&folder), OutputCheck::Occupied);
        let file = dir.path().join("file");
        std::fs::write(&file, "1").unwrap();
        assert_eq!(inspect_directory(&file), OutputCheck::Occupied);
    }
}
