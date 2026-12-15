//! Prepare a large replacement and its incremental parse on an immutable
//! snapshot. Nothing in the live document changes until a guarded publish.

use super::*;
use pica_buffer::SelectionSet;
use pica_editor::{PreparedBulk, ReplaceError};
use pica_markdown::SyntaxTree;

type ResultBatch = Result<Option<PreparedBulk>, ReplaceError>;

impl FindEdit {
    fn count(&self) -> usize {
        match self.scope {
            ReplaceScope::All => self.find.match_count(),
            ReplaceScope::Active => 1,
        }
    }

    fn background(&self) -> bool {
        self.text.len() > BACKGROUND_BYTES
            || self.count() > 2048
            || self.count().saturating_mul(self.replacement.len()) > BACKGROUND_BYTES
            || (self.find.options().regex && self.replacement.contains('$'))
    }

    pub(crate) fn prepare(&self, syntax: &SyntaxTree, cancelled: impl Fn() -> bool) -> ResultBatch {
        // Bound new replacement bytes independently of how much source
        // text is preserved. Large existing notes can still shrink in place.
        let limit = self
            .text
            .len()
            .max(pica_workspace::MAX_RESOURCE_TEXT_BYTES as usize);
        let edit = self.find.replace_batch_cancellable(
            &self.text,
            &self.replacement,
            self.scope,
            limit,
            &cancelled,
        )?;
        if cancelled() {
            return Err(ReplaceError::Cancelled);
        }
        Ok(edit.map(|change| PreparedBulk::new(syntax, change)))
    }
}

struct Guard {
    cancel: Arc<AtomicBool>,
    target: Target,
    selection: SelectionSet,
    replacement: Arc<str>,
    count: usize,
    all: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Replacement {
    pending: Option<Guard>,
    worker: TaskSlot<ResultBatch>,
    // Zero reports an unchanged batch. The text input clears this on edit,
    // so feedback does not have to retain a second copy of the replacement.
    completed: Option<usize>,
}

impl Replacement {
    pub(super) fn install_waker(&self, waker: rune::Waker) {
        self.worker.install_waker(waker);
    }

    pub(super) fn reset(&mut self) {
        if self.pending.take().is_some() {
            self.worker.cancel();
        }
        self.completed = None;
    }
}

impl Search {
    pub(in crate::find) fn replacing(&self) -> bool {
        self.replace.pending.is_some()
    }

    pub(in crate::find) fn replaced(&self) -> Option<usize> {
        self.replace.completed
    }

    pub(in crate::find) fn replacement_changed(&mut self) {
        self.replace.reset();
    }
}

pub(super) enum Progress {
    Waiting,
    Cancelled,
    Done(bool),
}

impl WindowViewMut<'_> {
    /// An outdated click may navigate but must never edit a different hit.
    #[cfg(test)]
    pub(crate) fn replace_match(&mut self, all: bool) -> bool {
        self.replace_match_inner(all, None)
    }

    /// An outdated click may navigate but must never edit a different hit.
    pub(crate) fn replace_match_tx(&mut self, all: bool, tx: &mut rune::Tx) -> bool {
        self.replace_match_inner(all, Some(tx))
    }

    fn replace_match_inner(&mut self, all: bool, tx: Option<&mut rune::Tx>) -> bool {
        if self.is_read_only() || self.window.find.scan.replacing() {
            return false;
        }
        self.window.caret_affinity = None;
        self.ime_cancel();
        let Some(target) = self.find_target() else {
            return false;
        };
        let Some(doc) = self.workspace.document_mut(target.doc) else {
            return false;
        };
        let text = doc.text().clone();
        let Some(pane) = doc.pane_mut(target.pane) else {
            return false;
        };
        let panel = &mut self.window.find;
        if !panel.can_replace(target.doc, target.pane, pane, target.rev, all) {
            return self.find(FindStep::Search);
        }
        let scope = if all {
            ReplaceScope::All
        } else {
            ReplaceScope::Active
        };
        let Some(edit) = panel.replacement_request(pane, &text, target.rev, scope) else {
            return false;
        };
        let guard = Guard {
            target: Target {
                rev: edit.revision,
                ..target
            },
            cancel: Arc::new(AtomicBool::new(false)),
            selection: pane.selections().clone(),
            replacement: edit.replacement.clone(),
            count: edit.count(),
            all,
        };
        panel.scan.replace.completed = None;
        if !edit.background() {
            let result = edit.prepare(doc.syntax(), || false);
            return self.publish_replacement(guard, result, tx);
        }
        let syntax = doc.syntax().clone();
        let stop = guard.cancel.clone();
        if panel
            .scan
            .replace
            .worker
            .start("pica-replace-document", move || {
                edit.prepare(&syntax, || stop.load(Ordering::Relaxed))
            })
            .is_ok()
        {
            panel.scan.replace.pending = Some(guard);
        } else {
            self.replacement_error("find.replace_failed", tx);
        }
        false
    }

    pub(super) fn poll_replacement(
        &mut self,
        target: Target,
        step: Option<FindStep>,
        tx: Option<&mut rune::Tx>,
    ) -> Progress {
        let panel = &self.window.find;
        let Some(guard) = panel.scan.replace.pending.as_ref() else {
            return Progress::Cancelled;
        };
        let valid = guard.target == target
            && panel.expanded
            && panel.current(target)
            && panel.replacement.text == guard.replacement.as_ref()
            && step.is_none()
            && self.window.composition_doc().is_none()
            && !self.is_read_only()
            && self
                .workspace
                .document(target.doc)
                .and_then(|d| d.pane(target.pane))
                .is_some_and(|p| p.selections() == &guard.selection);
        let task = &mut self.window.find.scan.replace;
        if !valid {
            task.reset();
            return Progress::Cancelled;
        }
        let Some(result) = task.worker.poll() else {
            return Progress::Waiting;
        };
        let Some(guard) = task.pending.take() else {
            return Progress::Cancelled;
        };
        Progress::Done(self.publish_replacement(guard, result, tx))
    }

    fn publish_replacement(
        &mut self,
        guard: Guard,
        result: ResultBatch,
        tx: Option<&mut rune::Tx>,
    ) -> bool {
        let target = guard.target;
        let batch = match result {
            Ok(Some(edit)) => edit,
            Ok(None) => {
                // Replacing one identical hit should still advance the caret.
                if !guard.all && self.window.find.total > 1 {
                    return self.find(FindStep::Next);
                }
                self.window.find.scan.replace.completed = Some(0);
                return false;
            }
            Err(ReplaceError::Cancelled) => return false,
            Err(ReplaceError::TooLarge) => {
                return self.replacement_error("find.replacement_too_large", tx);
            }
            Err(ReplaceError::Invalid(_)) => {
                return self.replacement_error("find.replace_failed", tx);
            }
        };
        let Some(doc) = self.workspace.document_mut(target.doc) else {
            return false;
        };
        if doc
            .commit_bulk(Some(target.pane), batch, target.rev)
            .is_err()
        {
            return self.replacement_error("find.replace_failed", tx);
        }
        self.note_document_mutated(target.doc);
        let reveal = self.find(FindStep::Next);
        self.window.find.scan.replace.completed = Some(guard.count);
        reveal
    }

    fn replacement_error(&mut self, key: &str, tx: Option<&mut rune::Tx>) -> bool {
        let toasts = &mut self.window.sub.toasts;
        let now = tx
            .as_deref()
            .map_or_else(|| toasts.last_clock(), rune::Tx::clock);
        toasts.push_error(crate::i18n::tr(key), now, tx);
        false
    }
}
