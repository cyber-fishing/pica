//! Files dropped from the desktop. Images go through the asset pipeline;
//! every other file inside the workspace becomes a Markdown link. Both kinds
//! of one drop are inserted by a single transaction.

use std::path::{Path, PathBuf};

use gpui::Context;

use super::{EditorEvent, EditorView};
use crate::i18n;

/// Extensions the asset store accepts, compared ASCII case-insensitively.
const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Whether `path` names an image the asset pipeline imports.
pub(crate) fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

impl EditorView {
    /// Inserts what was dropped at the caret: images are imported, other
    /// files inside the workspace are linked relative to this document, and
    /// anything else is reported and skipped.
    pub(crate) fn drop_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        let (images, others): (Vec<_>, Vec<_>) =
            paths.into_iter().partition(|path| is_image_path(path));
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
            let name = path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            let message = i18n::text(
                "editor_drop.skipped",
                &[("name".to_owned(), name.clone())],
                &format!("{name} is not a file inside the workspace; skipped."),
            );
            cx.emit(EditorEvent::OperationFailed {
                message: message.to_string(),
            });
        }
        self.import_files(images, links, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_paths_ignore_case_and_need_an_extension() {
        assert!(is_image_path(Path::new("/x/截图 🙂.PNG")));
        assert!(is_image_path(Path::new("a.jpeg")));
        assert!(!is_image_path(Path::new("notes.pdf")));
        assert!(!is_image_path(Path::new("png")));
        assert!(!is_image_path(Path::new("logo.svg")));
    }
}
