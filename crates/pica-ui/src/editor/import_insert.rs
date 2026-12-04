//! Inserting what an import produced: at the place the user meant, even if
//! the document changed while files were being copied.

use std::time::Duration;

use gpui::Context;
use pica_editor::{TrackId, commands};

use super::import::ImportBatch;
use super::{EditorEvent, EditorView};
use crate::i18n;
use crate::task_center::{Completion, TaskHandle};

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
        task: Option<TaskHandle>,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        if epoch != self.note_media_epoch {
            let doc = self.doc;
            self.model.update(cx, |model, _| {
                model.configure_document(doc, |document| document.untrack(track));
            });
            if let Some(task) = task {
                task.finish_simple(
                    Completion::Cancelled,
                    i18n::tr("editor.import_cancelled").to_string(),
                    cx,
                );
            }
            return;
        }
        if self.marked_range(cx).is_some() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COMPOSITION_POLL).await;
                let detached = task.clone();
                let complete = this.update(cx, |this, cx| {
                    this.finish_import(batch, track, cancelled, task, epoch, cx);
                });
                if complete.is_err()
                    && let Some(task) = detached
                {
                    cx.update(|cx| {
                        task.finish(
                            Completion::Cancelled,
                            i18n::tr("editor.import_cancelled").to_string(),
                            Vec::new(),
                            None,
                            cx,
                        )
                    });
                }
            })
            .detach();
            return;
        }
        if let Some(task) = task {
            let cancelled = cancelled || task.is_cancelling(cx);
            let mut warnings = batch.failures;
            let inserted = self.try_insert_at_track(&batch.markdown, track, cx);
            let failed = inserted.is_err() || (batch.markdown.is_empty() && !warnings.is_empty());
            warnings.extend(inserted.err());
            let (outcome, key) = if cancelled {
                (Completion::Cancelled, "editor.import_cancelled")
            } else if failed {
                (Completion::Failed, "tasks.import_failed")
            } else if !warnings.is_empty() {
                (Completion::Succeeded, "tasks.import_partial")
            } else {
                (Completion::Succeeded, "tasks.import_succeeded")
            };
            let message = i18n::tr(key).to_string();
            if task.finish(outcome, message.clone(), warnings, None, cx) {
                cx.emit(EditorEvent::Notice { message });
            }
        } else {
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
    }

    /// Pastes `markdown` at the tracked selection in one transaction, pinned
    /// to the revision seen in this same update, and stops tracking.
    pub(super) fn insert_at_track(
        &mut self,
        markdown: &str,
        track: TrackId,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.try_insert_at_track(markdown, track, cx) {
            self.fail(error, cx);
        }
    }

    fn try_insert_at_track(
        &mut self,
        markdown: &str,
        track: TrackId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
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
            return Ok(());
        }
        let Some((transaction, revision)) = prepared else {
            return Err("The files were saved, but the document was replaced before they could be inserted.".to_owned());
        };
        let Some(transaction) = transaction else {
            return Err(
                "The files were saved, but could not be inserted at the captured position."
                    .to_owned(),
            );
        };
        self.commit_inner(&transaction, Some(revision), cx)
            .map(|_| ())
            .map_err(|error| format!("Inserting the imported media failed: {error}"))
    }
}
