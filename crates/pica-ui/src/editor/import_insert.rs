//! Inserting what an import produced: at the place the user meant, even if
//! the document changed while files were being copied.

use std::time::Duration;

use gpui::Context;
use pica_editor::{TrackId, commands};

use super::import::ImportBatch;
use super::{EditorEvent, EditorView};
use crate::i18n;

/// How often a finished import checks whether IME composition has ended.
const COMPOSITION_POLL: Duration = Duration::from_millis(250);

impl EditorView {
    /// Reports every failure, then inserts whatever was imported at the
    /// tracked selection. While an IME composition is active nothing is
    /// inserted; the import waits until it ends.
    pub(super) fn finish_import(
        &mut self,
        batch: ImportBatch,
        track: TrackId,
        cancelled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.marked_range(cx).is_some() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COMPOSITION_POLL).await;
                this.update(cx, |this, cx| {
                    this.finish_import(batch, track, cancelled, cx)
                })
                .ok();
            })
            .detach();
            return;
        }
        for message in batch.failures {
            self.fail(message, cx);
        }
        if cancelled {
            cx.emit(EditorEvent::Notice {
                message: i18n::tr("editor.import_cancelled").to_string(),
            });
        }
        self.insert_at_track(&batch.markdown, track, cx);
    }

    /// Pastes `markdown` at the tracked selection in one transaction, pinned
    /// to the revision seen in this same update, and stops tracking.
    pub(super) fn insert_at_track(
        &mut self,
        markdown: &str,
        track: TrackId,
        cx: &mut Context<Self>,
    ) {
        let (doc, model) = (self.doc, self.model.clone());
        let prepared = {
            let model = model.read(cx);
            model.document(doc).and_then(|document| {
                let selections = document.tracked(track)?.clone();
                let pane = document.pane(self.pane)?;
                let transaction = commands::paste_at(document, pane, &selections, markdown);
                Some((transaction, document.revision()))
            })
        };
        model.update(cx, |model, _| {
            model.configure_document(doc, |document| document.untrack(track));
        });
        if markdown.is_empty() {
            return;
        }
        let Some((transaction, revision)) = prepared else {
            self.fail(
                "The files were saved, but the document was replaced before they could be inserted."
                    .to_owned(),
                cx,
            );
            return;
        };
        let Some(transaction) = transaction else {
            self.fail(
                "The files were saved, but could not be inserted at the captured position."
                    .to_owned(),
                cx,
            );
            return;
        };
        if let Err(error) = self.commit_inner(&transaction, Some(revision), cx) {
            self.fail(format!("Inserting the imported media failed: {error}"), cx);
        }
    }
}
