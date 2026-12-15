//! One cancellable search per window. Only explicit navigation may move
//! the selection. Repainting, edits and switching tabs merely update counts.

mod replace;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pica_buffer::{Selection, TextSource as _};
use pica_editor::PaneId;
use pica_workspace::DocumentId;

use super::*;
use crate::async_slot::TaskSlot;
use crate::state::{WindowHost, WindowViewMut, WorkbenchState};

const BACKGROUND_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    doc: DocumentId,
    pane: PaneId,
    rev: Revision,
}

struct Query {
    target: Target,
    text: String,
    options: FindOptions,
}

struct Pending {
    cancel: Arc<AtomicBool>,
    selection: Selection,
    step: Option<FindStep>,
    extra_steps: isize,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Search {
    current: Option<Query>,
    pending: Option<Pending>,
    worker: TaskSlot<Result<FindState, String>>,
    replace: replace::Replacement,
}

impl Search {
    pub(super) fn reset(&mut self) {
        if self.pending.take().is_some() {
            self.worker.cancel();
        }
        self.current = None;
        self.replace.reset();
    }

    pub(super) fn is_running(&self) -> bool {
        self.pending.is_some()
    }

    fn begin(&mut self, text: &Rope, selection: Selection, step: Option<FindStep>) -> bool {
        let Some(request) = &self.current else {
            return false;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let snapshot = text.clone();
        let query = request.text.clone();
        let options = request.options;
        let rev = request.target.rev;
        let started = self.worker.start("pica-find-document", move || {
            let mut find = FindState::new();
            if !stop.load(Ordering::Relaxed) {
                find.set_query(&query, options).map_err(|e| e.to_string())?;
                find.search_cancellable(&snapshot, rev, || stop.load(Ordering::Relaxed));
            }
            Ok(find)
        });
        if started.is_err() {
            return false;
        }
        self.pending = Some(Pending {
            cancel,
            selection,
            step,
            extra_steps: 0,
        });
        true
    }
}

impl FindPanel {
    pub(crate) fn install_waker(&self, waker: rune::Waker) {
        self.scan.replace.install_waker(waker.clone());
        self.scan.worker.install_waker(waker);
    }

    fn current(&self, target: Target) -> bool {
        self.scan.current.as_ref().is_some_and(|q| {
            q.target == target && q.text == self.query.text && q.options == self.options
        })
    }

    pub(crate) fn can_replace(
        &self,
        doc: DocumentId,
        pane_id: PaneId,
        pane: &PaneState,
        rev: Revision,
        all: bool,
    ) -> bool {
        if !self.visible
            || !self.expanded
            || self.scan.is_running()
            || self.error.is_some()
            || !self.current(Target {
                doc,
                pane: pane_id,
                rev,
            })
            || self.is_stale(pane, rev)
        {
            return false;
        }
        let find = pane.find();
        all || find
            .active()
            .and_then(|i| find.match_at(i))
            .is_some_and(|r| r == pane.selections().primary().range())
    }

    fn update(
        &mut self,
        target: Target,
        pane: &mut PaneState,
        text: &Rope,
        mut step: Option<FindStep>,
        composing: bool,
    ) -> (bool, Option<Range<BufferOffset>>) {
        if step.is_some() {
            self.scan.replacement_changed();
        }
        let selection = pane.selections().primary();
        let mut changed = false;
        let mut extra = 0;
        if !self.current(target) {
            self.scan.reset();
            self.scan.current = Some(Query {
                target,
                text: self.query.text.clone(),
                options: self.options,
            });
            self.error = None;
            self.total = 0;
            self.active = None;
            changed = true;
            if !self.query.text.is_empty()
                && (text.len() > BACKGROUND_BYTES || self.options.regex)
                && self.scan.begin(text, selection, step)
            {
                *pane.find_mut() = FindState::new();
                return (true, None);
            }
            self.refresh_matches(pane, text, target.rev);
        } else if let Some(pending) = self.scan.pending.as_mut() {
            if let Some(direction) = step {
                // Retain navigation typed before the worker completes. Never
                // queue replace operations or apply them in a later frame.
                if pending.step.is_none()
                    || pending.selection != selection
                    || direction == FindStep::Search
                {
                    pending.step = step;
                    pending.selection = selection;
                    pending.extra_steps = 0;
                } else {
                    pending.extra_steps = pending
                        .extra_steps
                        .saturating_add(if direction == FindStep::Next { 1 } else { -1 });
                }
            }
            let Some(result) = self.scan.worker.poll() else {
                return (false, None);
            };
            step = if pending.selection == selection && !composing {
                pending.step
            } else {
                None
            };
            extra = pending.extra_steps;
            self.scan.pending = None;
            match result {
                Ok(found) => *pane.find_mut() = found,
                Err(message) => self.error = Some(message),
            }
            changed = true;
        }
        if self.error.is_some() {
            return (changed, None);
        }
        let Some(step) = step else {
            let before = self.active;
            pane.find_mut().sync_selection(&selection.range());
            self.sync_counts(pane.find());
            return (changed || before != self.active, None);
        };
        let mut range = match step {
            // Continuing to type should refine the current result, not jump
            // past it simply because the caret now sits at its far end.
            FindStep::Search => self.search(pane, text, target.rev, selection.start()),
            FindStep::Next => self.next(pane, text, target.rev, selection.end()),
            FindStep::Previous => self.previous(pane, text, target.rev, selection.start()),
        };
        if extra != 0
            && let Some(active) = pane.find().active()
        {
            let find = pane.find_mut();
            let index = (active as isize + extra).rem_euclid(find.match_count() as isize) as usize;
            range = find
                .match_at(index)
                .and_then(|hit| find.select_next(hit.start));
            self.sync_counts(find);
        }
        (true, range)
    }
}

/// The same Find binding transfers focus to the visible surface.
pub(crate) fn open(state: &mut WorkbenchState, key: &str, replace: bool, tx: &mut rune::Tx) {
    if !replace && let Some(w) = state.windows.get_mut(key) {
        if w.settings_panel.is_open() {
            let search = w.settings_panel.search_edit();
            search.set_selection(0, search.text.len());
            tx.focus_when_shown("settings-search", false);
            return;
        }
        if let Some(pdf) = w.sub.active_pdf_tab_mut() {
            pdf.open_find(Some(tx));
            tx.focus_when_shown(pdf.find_input_key(), false);
            return;
        }
    }
    let focus = state
        .route(key, |view| {
            let target = view.find_target()?;
            if replace && view.is_read_only() {
                return None;
            }
            let doc = view.workspace.document(target.doc)?;
            let pane = doc.pane(target.pane)?;
            let selection = pane.selections().primary().range();
            let was_visible = view.window.find.visible;
            if !was_visible {
                crate::window::shortcuts::capture_overlay_origin(view.window, tx);
            }
            let panel = &mut view.window.find;
            // A short literal selection is a useful query. Never flatten a long
            // selection, put newlines in a single-line input, or reinterpret a
            // literal as a regular expression.
            if !panel.visible
                && !panel.options.regex
                && !selection.is_empty()
                && selection.end.bytes_since(selection.start) <= 512
            {
                let selected = doc.text().slice(selection);
                if !selected.contains(['\n', '\r']) {
                    panel.query = TextEdit::new(selected.as_ref());
                }
            }
            panel.open();
            panel.expanded |= replace;
            panel.query.set_selection(0, panel.query.text.len());
            let focus = if replace && !panel.query.text.is_empty() {
                panel
                    .replacement
                    .set_selection(0, panel.replacement.text.len());
                REPLACEMENT_KEY
            } else {
                QUERY_KEY
            };
            view.poll_find();
            Some(focus)
        })
        .flatten();
    if let Some(field) = focus {
        tx.focus_when_shown(field, false);
    }
}

impl WindowViewMut<'_> {
    fn release_find(&mut self) {
        if let Some(query) = self.window.find.scan.current.as_ref()
            && let Some(doc) = self.workspace.document_mut(query.target.doc)
            && let Some(pane) = doc.pane_mut(query.target.pane)
        {
            *pane.find_mut() = FindState::new();
        }
        self.window.find.scan.reset();
    }

    pub(crate) fn close_find(&mut self) {
        self.release_find();
        self.window.find.close();
    }

    pub(crate) fn find(&mut self, step: FindStep) -> bool {
        self.ime_cancel();
        self.update_find(Some(step), None).1
    }

    pub(crate) fn poll_find(&mut self) -> (bool, bool) {
        self.update_find(None, None)
    }

    pub(crate) fn poll_find_tx(&mut self, tx: &mut rune::Tx) -> (bool, bool) {
        self.update_find(None, Some(tx))
    }

    fn find_target(&self) -> Option<Target> {
        let doc = self.window.active_document_id()?;
        if self.active_document() != Some(doc)
            || crate::workbench_chrome::effective_surface(self.window)
                != crate::workbench_host::ActiveSurface::Document
        {
            return None;
        }
        let pane = self.window.active_pane_id(doc)?;
        let rev = self.workspace.document(doc)?.revision();
        Some(Target { doc, pane, rev })
    }

    fn update_find(&mut self, step: Option<FindStep>, tx: Option<&mut rune::Tx>) -> (bool, bool) {
        if !self.window.find.visible {
            return (false, false);
        }
        let Some(target) = self.find_target() else {
            self.close_find();
            return (true, false);
        };
        if self
            .window
            .find
            .scan
            .current
            .as_ref()
            .is_some_and(|old| old.target.doc != target.doc || old.target.pane != target.pane)
        {
            self.release_find();
            self.window.find.expanded = false;
        }
        let mut replacement_changed = false;
        if self.window.find.scan.replacing() {
            match self.poll_replacement(target, step, tx) {
                replace::Progress::Waiting => return (false, false),
                replace::Progress::Done(reveal) => return (true, reveal),
                replace::Progress::Cancelled => replacement_changed = true,
            }
        }
        let Some(doc) = self.workspace.document_mut(target.doc) else {
            return (replacement_changed, false);
        };
        let text = doc.text().clone();
        let Some(pane) = doc.pane_mut(target.pane) else {
            return (false, false);
        };
        let (changed, range) = self.window.find.update(
            target,
            pane,
            &text,
            step,
            self.window.composition_doc().is_some(),
        );
        let reveal = range.is_some_and(|r| self.select_buffer_range(r, false));
        (replacement_changed || changed || reveal, reveal)
    }
}
