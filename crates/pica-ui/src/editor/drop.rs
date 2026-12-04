//! Files dropped from the desktop. Images, audio and video go through the asset pipeline;
//! every other file inside the workspace becomes a Markdown link. Both kinds
//! of one drop are inserted by a single transaction.

use std::path::{Path, PathBuf};

use gpui::Context;

use super::{EditorEvent, EditorView};
use crate::i18n;

impl EditorView {
    /// Inserts what was dropped at the caret: media files are imported, other
    /// files inside the workspace are linked relative to this document, and
    /// anything else is reported and skipped.
    pub(crate) fn drop_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        if !self.is_markdown(cx) {
            // Plain-source documents have nothing to import or link into;
            // the workbench opens the files as resources instead.
            cx.emit(EditorEvent::FilesDropped { paths });
            return;
        }
        let (media, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| {
            self.note_media_enabled && pica_workspace::is_importable_media_path(path)
        });
        let mut links = Vec::new();
        let mut skipped = Vec::new();
        {
            let model = self.model.read(cx);
            let document = model.session().document_path(self.doc);
            for path in others {
                match document.and_then(|document| model.session().file_link(document, &path)) {
                    Some(link) => links.push(link),
                    None => skipped.push(path),
                }
            }
        }
        for path in skipped {
            cx.emit(EditorEvent::OperationFailed {
                message: skipped_drop_message(&path),
            });
        }
        self.import_files(media, links, cx);
    }
}

/// The file name of a dropped path, as notices show it.
pub(crate) fn dropped_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The notice for a dropped file that does not lie inside the workspace.
pub(crate) fn skipped_drop_message(path: &Path) -> String {
    let name = dropped_name(path);
    i18n::text(
        "editor_drop.skipped",
        &[("name".to_owned(), name.clone())],
        &format!("{name} is not a file inside the workspace; skipped."),
    )
    .to_string()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{dropped_name, skipped_drop_message};

    #[test]
    fn the_skipped_notice_names_the_file_whatever_its_script() {
        for name in ["陌生 🙂.wav", "a b.md", "笔记.pdf"] {
            let path = Path::new("/elsewhere").join(name);
            assert_eq!(dropped_name(&path), name);
            assert!(skipped_drop_message(&path).contains(name));
        }
        assert_eq!(dropped_name(Path::new("/")), "");
    }
}
