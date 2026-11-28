//! Saving edited documents without a save command, quietly.
//!
//! Autosave runs the same reconcile-then-atomic-write path as an explicit
//! save, but it never overwrites a file that changed on disk (only an
//! explicit save may), reports a failure once instead of on every tick, and
//! leaves documents alone while an input method is composing in them, while a
//! save/discard prompt about them is open, and while they hold a restored crash
//! draft nobody has edited yet.
//!
//! The write itself runs in the background (see `save_flow`): the timer, the
//! focus sweeps and the guards before a prompt only decide when to start it,
//! and the guards wait for it to finish.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::Duration;

use gpui::Context;
use pica_settings::{AutoSaveMode, FilesSettings};
use pica_workspace::{DocumentId, WorkspaceError};

use super::disk::Reconciled;
use super::save_commands::{conflict_notice, save_notice};
use super::save_flow::{Origin, Written};
use super::{NoticeKind, NoticeSeverity, WorkbenchView};

/// Per-document debounce: the latest timer armed for a document is the only
/// one allowed to fire.
struct Debounce<K> {
    next: u64,
    armed: HashMap<K, u64>,
}

impl<K> Default for Debounce<K> {
    fn default() -> Self {
        Self {
            next: 0,
            armed: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq> Debounce<K> {
    /// Arms a new timer for `key`, cancelling the previous one.
    fn arm(&mut self, key: K) -> u64 {
        self.next += 1;
        self.armed.insert(key, self.next);
        self.next
    }

    /// Cancels the armed timer of `key`, if any.
    fn cancel(&mut self, key: &K) {
        self.armed.remove(key);
    }

    /// Whether the timer `token` is still the latest one for `key`; consumes
    /// it when it is.
    fn fire(&mut self, key: &K, token: u64) -> bool {
        if self.armed.get(key) == Some(&token) {
            self.armed.remove(key);
            true
        } else {
            false
        }
    }
}

/// The failure last shown per key, so an unchanged failure is reported once.
struct Failures<K, F> {
    shown: HashMap<K, F>,
}

impl<K, F> Default for Failures<K, F> {
    fn default() -> Self {
        Self {
            shown: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq, F: PartialEq> Failures<K, F> {
    /// Whether `failure` differs from the one last shown for `key`;
    /// remembers it.
    fn is_new(&mut self, key: K, failure: F) -> bool {
        if self.shown.get(&key) == Some(&failure) {
            return false;
        }
        self.shown.insert(key, failure);
        true
    }
}

/// What kind of failure a save hit. The message is not the identity: it names
/// a scratch file that is different on every attempt.
#[derive(PartialEq, Eq)]
struct FailureKind {
    error: std::mem::Discriminant<WorkspaceError>,
    io: Option<std::io::ErrorKind>,
}

impl FailureKind {
    fn of(error: &WorkspaceError) -> Self {
        Self {
            error: std::mem::discriminant(error),
            io: match error {
                WorkspaceError::Io { source, .. } => Some(source.kind()),
                _ => None,
            },
        }
    }
}

/// Which pane and document had the focus when the last sweep looked.
type FocusTarget = (usize, Option<DocumentId>);

/// Autosave bookkeeping of one workbench.
#[derive(Default)]
pub(crate) struct AutoSave {
    debounce: Debounce<DocumentId>,
    failures: Failures<DocumentId, FailureKind>,
    focus: Option<FocusTarget>,
    /// Documents with a prompt open, and how many.
    prompts: HashMap<DocumentId, usize>,
    /// Restored drafts: `false` until the restore's own change event passed,
    /// `true` while waiting for the first real edit.
    restored: HashMap<DocumentId, bool>,
}

impl AutoSave {
    /// A document was written (by anyone): a later failure is news again.
    pub(super) fn saved(&mut self, doc: DocumentId) {
        self.failures.shown.remove(&doc);
        self.restored.remove(&doc);
    }

    /// Forgets every timer and failure; used when another workspace opens.
    pub(super) fn reset(&mut self) {
        self.debounce.armed.clear();
        self.failures.shown.clear();
        self.focus = None;
        self.prompts.clear();
        self.restored.clear();
    }

    /// A prompt about `docs` opened: nothing may be written until it closes.
    fn hold(&mut self, docs: &[DocumentId]) {
        for doc in docs {
            *self.prompts.entry(*doc).or_default() += 1;
            self.debounce.cancel(doc);
        }
    }

    fn release(&mut self, docs: &[DocumentId]) {
        for doc in docs {
            if let Some(count) = self.prompts.get_mut(doc) {
                *count -= 1;
                if *count == 0 {
                    self.prompts.remove(doc);
                }
            }
        }
    }

    /// A change event arrived for `doc`: whether it is a real edit.
    fn is_edit(&mut self, doc: DocumentId) -> bool {
        match self.restored.get(&doc).copied() {
            Some(false) => {
                self.restored.insert(doc, true);
                false
            }
            Some(true) => {
                self.restored.remove(&doc);
                true
            }
            None => true,
        }
    }

    /// Records the focus target; whether it differs from the previous one.
    fn moved(&mut self, target: FocusTarget) -> bool {
        self.focus.replace(target) != Some(target)
    }
}

/// What one autosave attempt did.
#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    /// Written, or nothing to write.
    Done,
    /// An input method is composing in the document; try again later.
    Composing,
    /// Not written: the file changed on disk, or the write failed.
    Kept,
}

impl WorkbenchView {
    fn files_settings(&self, cx: &gpui::App) -> FilesSettings {
        self.settings_manager.read(cx).settings().files.clone()
    }

    /// Restarts the idle timer of a document that just changed.
    pub(super) fn schedule_autosave(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        if !self.autosave.is_edit(doc) {
            return;
        }
        self.arm_autosave(doc, cx);
    }

    fn arm_autosave(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        let files = self.files_settings(cx);
        if files.auto_save != AutoSaveMode::AfterDelay {
            return;
        }
        let delay = Duration::from_millis(u64::from(files.auto_save_delay_ms));
        let token = self.autosave.debounce.arm(doc);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                if !this.autosave.debounce.fire(&doc, token) {
                    return;
                }
                let mode = this.files_settings(cx).auto_save;
                if mode == AutoSaveMode::AfterDelay
                    && this.autosave_document(doc, cx) == Attempt::Composing
                {
                    this.arm_autosave(doc, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts saving every document with unsaved edits unless autosave is off.
    /// Used when focus leaves; the writes run in the background.
    pub(super) fn autosave_all(&mut self, cx: &mut Context<Self>) {
        if self.files_settings(cx).auto_save == AutoSaveMode::Off {
            return;
        }
        for (doc, _) in self.dirty_documents(cx) {
            self.autosave_document(doc, cx);
        }
    }

    /// Settles every write and, unless autosave is off, saves every document
    /// with unsaved edits and waits for it. Used before asking about unsaved
    /// work and on quit, where the answer must be final.
    pub(super) fn autosave_all_now(&mut self, cx: &mut Context<Self>) {
        self.wait_for_all_writes(cx);
        if self.files_settings(cx).auto_save == AutoSaveMode::Off {
            return;
        }
        for (doc, _) in self.dirty_documents(cx) {
            self.autosave_document_now(doc, cx);
        }
    }

    /// A restored crash draft is unsaved by design: it waits for a real edit.
    pub(super) fn autosave_skip_restored(&mut self, doc: DocumentId) {
        self.autosave.restored.insert(doc, false);
    }

    /// Saves `docs` and waits before a prompt would ask about them; the
    /// prompt then only covers what could not be saved.
    pub(super) fn autosave_before_prompt(&mut self, docs: &[DocumentId], cx: &mut Context<Self>) {
        let enabled = self.files_settings(cx).auto_save != AutoSaveMode::Off;
        for doc in docs {
            if enabled {
                self.autosave_document_now(*doc, cx);
            } else if let Some(written) = self.wait_for_write(*doc, cx) {
                self.after_write(*doc, written, cx);
            }
        }
    }

    /// A prompt about `docs` is open: autosave leaves them alone.
    pub(super) fn hold_autosave(&mut self, docs: &[DocumentId]) {
        self.autosave.hold(docs);
    }

    /// The prompt closed: documents still unsaved get their timer back.
    pub(super) fn release_autosave(&mut self, docs: &[DocumentId], cx: &mut Context<Self>) {
        self.autosave.release(docs);
        let unsaved = self.dirty_documents(cx);
        for doc in docs {
            if unsaved.iter().any(|(dirty, _)| dirty == doc) {
                self.arm_autosave(*doc, cx);
            }
        }
    }

    /// Saving was just switched on: documents already dirty start their timer.
    pub(super) fn autosave_enabled(&mut self, previous: AutoSaveMode, cx: &mut Context<Self>) {
        if previous == AutoSaveMode::AfterDelay
            || self.files_settings(cx).auto_save != AutoSaveMode::AfterDelay
        {
            return;
        }
        for (doc, _) in self.dirty_documents(cx) {
            self.arm_autosave(doc, cx);
        }
    }

    /// The window lost focus: save whatever is unsaved.
    pub(super) fn autosave_on_deactivation(&mut self, cx: &mut Context<Self>) {
        self.autosave_all(cx);
    }

    /// The active pane or tab may have changed: in focus-change mode, save
    /// when it did.
    pub(super) fn autosave_on_focus_move(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let target = (open.active_pane, open.active_document());
        if self.autosave.moved(target)
            && self.files_settings(cx).auto_save == AutoSaveMode::OnFocusChange
        {
            self.autosave_all(cx);
        }
    }

    fn autosave_document(&mut self, doc: DocumentId, cx: &mut Context<Self>) -> Attempt {
        let Some(open) = self.open.as_ref() else {
            return Attempt::Done;
        };
        if self.autosave.prompts.contains_key(&doc) || self.autosave.restored.contains_key(&doc) {
            return Attempt::Kept;
        }
        let model = open.model.read(cx);
        let saveable = model.document(doc).is_some_and(|d| d.is_dirty())
            && model.session().document_path(doc).is_some();
        if !saveable {
            return Attempt::Done;
        }
        let composing = open.panes.iter().any(|pane| {
            pane.editors
                .get(&doc)
                .is_some_and(|editor| editor.read(cx).marked_range(cx).is_some())
        });
        if composing {
            return Attempt::Composing;
        }
        let name = self.file_name(doc, cx);
        if matches!(self.reconcile(doc, cx), Reconciled::Conflict) {
            if self.mark_conflict(doc, &name, cx) {
                let notice = conflict_notice(&name);
                self.report_document(
                    doc,
                    NoticeKind::Conflict,
                    NoticeSeverity::Warning,
                    notice.clone(),
                    notice,
                    cx,
                );
            }
            return Attempt::Kept;
        }
        match self.launch_write(doc, Origin::Autosave, cx) {
            Ok(()) => Attempt::Done,
            Err(error) => {
                self.report_write_failure(doc, Origin::Autosave, &error, cx);
                Attempt::Kept
            }
        }
    }

    /// [`WorkbenchView::autosave_document`], then waits for the write.
    fn autosave_document_now(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        if let Some(written) = self.wait_for_write(doc, cx) {
            self.after_write(doc, written, cx);
        }
        self.autosave_document(doc, cx);
        if let Some(written) = self.wait_for_write(doc, cx) {
            self.after_write(doc, written, cx);
        }
    }

    /// A background write finished: report a failure, or start what was asked
    /// for while it ran. Edits made meanwhile are still unsaved and get their
    /// timer back.
    pub(super) fn after_write(
        &mut self,
        doc: DocumentId,
        written: Written,
        cx: &mut Context<Self>,
    ) {
        match written.result {
            Ok(()) => {
                let unsaved = self
                    .dirty_documents(cx)
                    .iter()
                    .any(|(dirty, _)| *dirty == doc);
                if !unsaved {
                    return;
                }
                if written.again {
                    self.save_in_background(doc, cx);
                } else {
                    self.arm_autosave(doc, cx);
                }
            }
            Err(WorkspaceError::UnknownDocument(_)) => {}
            Err(error) => self.report_write_failure(doc, written.origin, &error, cx),
        }
    }

    /// Shows why `doc` was not written. A file that changed under the write is
    /// a conflict; any other failure is a save failure, which autosave reports
    /// once until it changes.
    pub(super) fn report_write_failure(
        &mut self,
        doc: DocumentId,
        origin: Origin,
        error: &WorkspaceError,
        cx: &mut Context<Self>,
    ) {
        let name = self.file_name(doc, cx);
        if matches!(error, WorkspaceError::DiskChanged { .. }) {
            if self.mark_conflict(doc, &name, cx) || origin == Origin::Explicit {
                let notice = conflict_notice(&name);
                self.report_document(
                    doc,
                    NoticeKind::Conflict,
                    NoticeSeverity::Warning,
                    notice.clone(),
                    notice,
                    cx,
                );
            }
        } else if origin == Origin::Explicit
            || self.autosave.failures.is_new(doc, FailureKind::of(error))
        {
            self.report_document(
                doc,
                NoticeKind::Save,
                NoticeSeverity::Error,
                save_notice(error),
                error.to_string(),
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_timer_of_a_key_fires() {
        let mut debounce = Debounce::default();
        let first = debounce.arm("a");
        let second = debounce.arm("a");
        let other = debounce.arm("b");
        assert!(!debounce.fire(&"a", first), "superseded by a newer edit");
        assert!(debounce.fire(&"a", second));
        assert!(!debounce.fire(&"a", second), "a timer fires once");
        assert!(debounce.fire(&"b", other), "keys are independent");
    }

    #[test]
    fn a_failure_is_new_once_until_it_changes() {
        let mut failures = Failures::default();
        assert!(failures.is_new(1, "磁盘已满 🙂"));
        assert!(!failures.is_new(1, "磁盘已满 🙂"));
        assert!(failures.is_new(1, "read-only"));
        assert!(failures.is_new(2, "read-only"), "keys are independent");
        failures.shown.remove(&1);
        assert!(failures.is_new(1, "read-only"));
    }

    #[test]
    fn focus_moves_are_detected_once() {
        let mut autosave = AutoSave::default();
        assert!(autosave.moved((0, None)));
        assert!(!autosave.moved((0, None)));
        assert!(autosave.moved((1, None)));
    }
}
