//! The settings preview is a real editor over a temporary Markdown document.
//! It therefore uses the same CST, display map, math, code and canvas paths as
//! the workbench instead of maintaining a second typography renderer.

use gpui::{App, AppContext, Entity, Window};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

use crate::{EditorView, WorkspaceModel};

const SAMPLE: &str = "# Typography · 河岸手记\n\n潮水退去后，石阶露出了一行水印。我们在渡口停下，记下河面的颜色。\n\nAt low tide, the steps are visible again. The notebook records $e = mc^2$ as inline math.\n\n`fn main()` and **strong text** share the same line.\n";

pub(super) struct TypographyPreview {
    pub editor: Entity<EditorView>,
    _directory: tempfile::TempDir,
    _model: Entity<WorkspaceModel>,
    _document: DocumentId,
}

impl TypographyPreview {
    pub fn new(window: &mut Window, cx: &mut App) -> Result<Self, String> {
        let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
        std::fs::write(directory.path().join("preview.md"), SAMPLE)
            .map_err(|error| error.to_string())?;
        let mut session = WorkspaceSession::open(directory.path(), WorkspaceConfig::default())
            .map_err(|error| error.to_string())?;
        let path = session
            .resolve("preview.md")
            .map_err(|error| error.to_string())?;
        let document = session
            .open_document(&path)
            .map_err(|error| error.to_string())?;
        let model = cx.new(|_| WorkspaceModel::new(session));
        let editor =
            EditorView::open(&model, document, window, cx).map_err(|error| error.to_string())?;
        Ok(Self {
            editor,
            _directory: directory,
            _model: model,
            _document: document,
        })
    }
}
