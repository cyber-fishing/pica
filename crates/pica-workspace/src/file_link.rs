//! Markdown links to workspace files, for files dropped onto a document.

use std::path::Path;

use crate::path::WorkspacePath;
use crate::rename::{encode_path, relative_path};
use crate::session::WorkspaceSession;

impl WorkspaceSession {
    /// The Markdown link `[file name](relative/destination)` from `document`
    /// to the regular file at `source`, with the destination relative to the
    /// document's folder and percent-encoded the way the workspace index
    /// decodes it. `None` when `source` is not a regular file inside the
    /// workspace sandbox.
    #[must_use]
    pub fn file_link(&self, document: &WorkspacePath, source: &Path) -> Option<String> {
        if !source.is_file() {
            return None;
        }
        let target = self.resolve(source.to_str()?).ok()?;
        let relative = relative_path(document.parent().as_ref(), Some(&target));
        let label = target
            .file_name()
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]");
        Some(format!("[{label}]({})", encode_path(&relative)))
    }
}

#[cfg(test)]
mod tests {
    use crate::{WorkspaceConfig, WorkspaceSession};

    #[test]
    fn links_are_relative_encoded_and_labelled_with_the_file_name() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("笔记")).expect("folder");
        std::fs::create_dir_all(dir.path().join("文件")).expect("folder");
        std::fs::write(dir.path().join("文件/报告 [1] 🙂.pdf"), b"x").expect("file");
        std::fs::write(dir.path().join("笔记/同级 (2).md"), b"x").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("笔记/a.md").expect("document");
        let link = |relative: &str| session.file_link(&document, &dir.path().join(relative));
        assert_eq!(
            link("文件/报告 [1] 🙂.pdf").as_deref(),
            Some("[报告 \\[1\\] 🙂.pdf](../文件/报告%20%5B1%5D%20🙂.pdf)")
        );
        assert_eq!(
            link("笔记/同级 (2).md").as_deref(),
            Some("[同级 (2).md](同级%20%282%29.md)")
        );
        assert_eq!(link("文件"), None, "directories are not linked");
    }

    #[test]
    fn files_outside_the_workspace_are_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("a.txt"), b"x").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("a.md").expect("document");
        assert_eq!(
            session.file_link(&document, &outside.path().join("a.txt")),
            None
        );
    }
}
