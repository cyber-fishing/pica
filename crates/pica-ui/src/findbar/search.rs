//! Background matching for the find bar.
//!
//! Typing is debounced, the scan runs on the background executor over a
//! copy-on-write [`Rope`](pica_buffer::Rope) snapshot, and a generation token
//! plus the snapshot's revision decide whether a result may be published: a
//! newer request or an edit in the meantime discards it (and an edit starts
//! the scan over). The old matches stay visible while "Searching…" shows.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{Context, Window};
use pica_buffer::Revision;
use pica_editor::FindJob;

use super::FindBar;
use crate::i18n;
use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind};

/// How long typing must pause before the document is searched.
pub const DEBOUNCE: Duration = Duration::from_millis(120);

/// What to do with the new matches once they are current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Followup {
    Select { past_selection: bool },
    Previous,
    Replace,
    ReplaceAll,
}

impl FindBar {
    /// Searches after a pause in typing. While an input-method composition is
    /// in progress the search waits, and it still runs for the committed
    /// query afterwards.
    pub(super) fn schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.abandon();
        self.searching = true;
        let generation = self.generation;
        self.debounce = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(DEBOUNCE).await;
                let ready = this.update_in(cx, |this, window, cx| {
                    if this.generation != generation {
                        return None;
                    }
                    let composing = this
                        .query
                        .update(cx, |field, cx| field.is_composing(window, cx));
                    if composing {
                        return Some(false);
                    }
                    this.run(
                        Some(Followup::Select {
                            past_selection: false,
                        }),
                        cx,
                    );
                    Some(true)
                });
                if !matches!(ready, Ok(Some(false))) {
                    return;
                }
            }
        }));
    }

    /// Stops any pending or running search; its result will not publish.
    pub(super) fn abandon(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.debounce = None;
        self.scan = false;
        self.cancel.store(true, Ordering::Relaxed);
        self.searching = false;
    }

    /// Searches the target document now with the current query; `followup`
    /// runs once the matches are published.
    pub(super) fn run(&mut self, followup: Option<Followup>, cx: &mut Context<Self>) {
        self.abandon();
        self.followup = followup;
        let query = self.query.read(cx).value(cx).to_string();
        let options = self.options;
        let started = self.with_find(cx, |find, text, revision| {
            if query.is_empty() {
                find.begin_query("", options).ok();
                find.search(text, revision);
                return Ok(None);
            }
            find.begin_query(&query, options)
                .map(|job| Some((job, text.clone(), revision)))
        });
        self.error = None;
        match started {
            Some(Ok(Some((job, text, revision)))) => self.spawn_scan(job, text, revision, cx),
            Some(Ok(None)) => self.followup = None,
            Some(Err(error)) => {
                self.error = Some(error.to_string().into());
                self.followup = None;
            }
            None => self.followup = None,
        }
        cx.notify();
    }

    fn spawn_scan(
        &mut self,
        job: FindJob,
        text: pica_buffer::Rope,
        revision: Revision,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        self.searching = true;
        let stop = cancel.clone();
        let title = self.target.as_ref().map(|target| target.doc);
        let task = title.and_then(|doc| {
            TaskHandle::start(
                self.model.read(cx).task_center(),
                TaskKind::Search,
                Scope::Document(doc),
                i18n::tr("tasks.document_search").to_string(),
                Progress::Indeterminate,
                move || stop.store(true, Ordering::Relaxed),
                cx,
            )
        });
        let worker_cancel = cancel.clone();
        self.scan = true;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { job.scan(&text, || worker_cancel.load(Ordering::Relaxed)) })
                .await;
            let cancelled = cancel.load(Ordering::Relaxed);
            if let Some(task) = task {
                let outcome = if cancelled {
                    Completion::Cancelled
                } else {
                    Completion::Succeeded
                };
                cx.update(|cx| task.finish_simple(outcome, String::new(), cx));
            }
            this.update(cx, |this, cx| {
                this.finish(
                    generation,
                    revision,
                    if cancelled { None } else { found },
                    cx,
                )
            })
            .ok();
        })
        .detach();
    }

    /// Publishes a finished scan if it is still the newest request and ran on
    /// the document's current text; otherwise searches again after an edit.
    fn finish(
        &mut self,
        generation: u64,
        revision: Revision,
        found: Option<Vec<std::ops::Range<pica_buffer::BufferOffset>>>,
        cx: &mut Context<Self>,
    ) {
        if self.generation != generation {
            return;
        }
        let Some(found) = found else {
            self.scan = false;
            self.searching = false;
            self.followup = None;
            cx.notify();
            return;
        };
        let published = self
            .with_find(cx, |find, _, current| {
                (current == revision).then(|| find.publish(found, revision))
            })
            .flatten();
        if published.is_none() {
            let followup = self.followup;
            self.run(followup, cx);
            return;
        }
        self.searching = false;
        self.scan = false;
        match self.followup.take() {
            Some(Followup::Select { past_selection }) => self.select(past_selection, cx),
            Some(Followup::Previous) => self.previous(cx),
            Some(Followup::Replace) => self.replace(cx),
            Some(Followup::ReplaceAll) => self.replace_all(cx),
            None => cx.notify(),
        }
    }

    /// Whether the matches are searched for the document's current text and
    /// the current query. If not, a search is started (or kept running) and
    /// `followup` is queued to run when it publishes.
    pub(super) fn require_current(&mut self, followup: Followup, cx: &mut Context<Self>) -> bool {
        let Some(current) = self.with_find(cx, |find, _, revision| {
            find.searched_revision() == Some(revision)
        }) else {
            return false;
        };
        if current && !self.searching {
            return true;
        }
        if self.scan {
            self.followup = Some(followup);
        } else {
            self.run(Some(followup), cx);
        }
        false
    }
}
