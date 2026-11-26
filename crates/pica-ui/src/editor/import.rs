//! Importing images and inserting references to them: pasted bytes, picked
//! or dropped files, and the links of other dropped files. The work runs off
//! the UI thread and ends in one revision-pinned transaction, so one import
//! is one Undo step.

use std::path::PathBuf;

use gpui::Context;
use pica_buffer::{Revision, SelectionSet};
use pica_editor::commands;
use pica_workspace::{AssetStore, WorkspacePath};

use super::EditorView;
use crate::settings::SettingsManager;

/// What an import produced: Markdown to insert and one message per image
/// that could not be imported. Failures never cancel the Markdown.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ImportBatch {
    markdown: String,
    failures: Vec<String>,
}

impl ImportBatch {
    pub(super) fn inserted(markdown: String) -> Self {
        Self {
            markdown,
            failures: Vec::new(),
        }
    }

    pub(super) fn failed(message: String) -> Self {
        Self {
            markdown: String::new(),
            failures: vec![message],
        }
    }
}

/// Imports `sources` with `store` (or reports why there is none) and puts
/// the ready-made `links` first, separated by blank lines.
fn import_batch(
    store: Result<&AssetStore, String>,
    document: &WorkspacePath,
    sources: &[PathBuf],
    links: Vec<String>,
) -> ImportBatch {
    let mut parts = links;
    let mut failures = Vec::new();
    for source in sources {
        let name = source
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let imported = match &store {
            Ok(store) => store
                .import_file(document, source)
                .map(|asset| asset.markdown)
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.clone()),
        };
        match imported {
            Ok(markdown) => parts.push(markdown),
            Err(error) => failures.push(format!("Cannot import image {name}: {error}")),
        }
    }
    ImportBatch {
        markdown: parts.join("\n\n"),
        failures,
    }
}

impl EditorView {
    /// Imports image files chosen in a picker or dropped onto the editor. All
    /// files are validated and stored off the UI thread, then their references
    /// are inserted by one revision-pinned transaction and one Undo step.
    pub fn import_image_files(&mut self, sources: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.import_files(sources, Vec::new(), cx);
    }

    /// Like [`Self::import_image_files`], inserting the ready-made Markdown
    /// `links` of other dropped files in the same transaction. The links go
    /// in even when an image fails or the asset store is unavailable.
    pub(super) fn import_files(
        &mut self,
        sources: Vec<PathBuf>,
        links: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if (sources.is_empty() && links.is_empty()) || self.marked_range(cx).is_some() {
            return;
        }
        self.spawn_asset_import(
            move |store, document| import_batch(store, document, &sources, links),
            cx,
        );
    }

    pub(super) fn spawn_asset_import(
        &mut self,
        work: impl FnOnce(Result<&AssetStore, String>, &WorkspacePath) -> ImportBatch + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let selections = self.selections(cx);
        let directory = SettingsManager::global(cx).map_or_else(
            || "assets".to_owned(),
            |manager| manager.read(cx).settings().files.asset_directory.clone(),
        );
        let (store, path, revision) = {
            let model = self.model.read(cx);
            let Some(document) = model.document(self.doc) else {
                return;
            };
            let Some(path) = model.session().document_path(self.doc).cloned() else {
                return;
            };
            let store = model
                .session()
                .asset_store(&directory)
                .map_err(|error| error.to_string());
            (store, path, document.revision())
        };
        cx.spawn(async move |this, cx| {
            let batch = cx
                .background_executor()
                .spawn(async move { work(store.as_ref().map_err(Clone::clone), &path) })
                .await;
            this.update(cx, |this, cx| {
                this.finish_import(batch, revision, selections, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reports every failure, then inserts whatever was imported.
    fn finish_import(
        &mut self,
        batch: ImportBatch,
        revision: Revision,
        selections: SelectionSet,
        cx: &mut Context<Self>,
    ) {
        for message in batch.failures {
            self.fail(message, cx);
        }
        if !batch.markdown.is_empty() {
            self.finish_image_paste(Ok(batch.markdown), revision, selections, cx);
        }
    }

    pub(super) fn finish_image_paste(
        &mut self,
        result: Result<String, pica_workspace::AssetError>,
        revision: Revision,
        selections: SelectionSet,
        cx: &mut Context<Self>,
    ) {
        let markdown = match result {
            Ok(markdown) => markdown,
            Err(error) => {
                self.fail(format!("Cannot import image: {error}"), cx);
                return;
            }
        };
        let transaction = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return;
            };
            if document.revision() != revision {
                self.fail(
                    "The image was saved, but the document changed before it could be inserted. Try again.".to_owned(),
                    cx,
                );
                return;
            }
            let Some(pane) = document.pane(self.pane) else {
                return;
            };
            commands::paste_at(document, pane, &selections, &markdown)
        };
        let Some(transaction) = transaction else {
            self.fail(
                "The image could not be inserted at the captured selection.".to_owned(),
                cx,
            );
            return;
        };
        if let Err(error) = self.commit_inner(&transaction, Some(revision), cx) {
            self.fail(format!("Image insertion failed: {error}"), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::new(4, 3)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode PNG");
        bytes
    }

    fn workspace() -> (tempfile::TempDir, WorkspaceSession, WorkspacePath) {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("笔记.md").expect("document");
        (dir, session, document)
    }

    #[test]
    fn a_bad_image_is_reported_but_links_and_good_images_are_kept() {
        let (_dir, session, document) = workspace();
        let sources = tempfile::tempdir().expect("sources");
        let good = sources.path().join("好 图.png");
        let bad = sources.path().join("坏 🙂.png");
        std::fs::write(&good, png()).expect("good");
        std::fs::write(&bad, b"not an image").expect("bad");
        let store = session.asset_store("assets").expect("store");
        let batch = import_batch(
            Ok(&store),
            &document,
            &[bad, good],
            vec!["[a.pdf](a.pdf)".to_owned()],
        );
        assert!(
            batch
                .markdown
                .starts_with("[a.pdf](a.pdf)\n\n![](assets/pica-")
        );
        assert_eq!(batch.failures.len(), 1);
        assert!(
            batch.failures[0].contains("坏 🙂.png"),
            "{:?}",
            batch.failures
        );
    }

    #[test]
    fn links_survive_an_unavailable_asset_store() {
        let (_dir, _session, document) = workspace();
        let links = vec!["[a.pdf](a.pdf)".to_owned()];
        let batch = import_batch(Err("no store".to_owned()), &document, &[], links.clone());
        assert_eq!(batch, ImportBatch::inserted("[a.pdf](a.pdf)".to_owned()));
        let batch = import_batch(
            Err("no store".to_owned()),
            &document,
            &[PathBuf::from("/x/图.png")],
            links,
        );
        assert_eq!(batch.markdown, "[a.pdf](a.pdf)");
        assert_eq!(batch.failures, ["Cannot import image 图.png: no store"]);
    }
}
