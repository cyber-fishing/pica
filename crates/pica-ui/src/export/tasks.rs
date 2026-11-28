//! The panel's background work: the runtime check and the export itself.
//!
//! An export is bound to the document revision it captured. It keeps running
//! when the user switches tabs and only stops when the user cancels it, the
//! panel closes or the application quits.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use futures::StreamExt as _;
use gpui::{App, AppContext as _, Context, Window};
use pica_export::{ExportError, ExportJob, ExportReport, ExportStage};

use super::messages;
use super::options::portable_file_name;
use super::panel::ExportPanel;
use super::state::{Failure, Run};
use super::target::ExportTarget;
use crate::components::{ToastKind, toast, toast_with_action};
use crate::i18n;

/// How long one export may run.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);

/// What the background export reports to the panel.
enum Progress {
    Stage(ExportStage),
    Done(Result<ExportReport, ExportError>),
}

/// Opens when the background job has returned, so a quitting application can
/// wait until the converter processes are gone.
#[derive(Default)]
pub(super) struct Latch {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Latch {
    fn open(&self) {
        if let Ok(mut done) = self.done.lock() {
            *done = true;
            self.changed.notify_all();
        }
    }

    /// Waits until the latch is open or `timeout` passes.
    pub(super) fn wait(&self, timeout: Duration) {
        let Ok(done) = self.done.lock() else {
            return;
        };
        drop(
            self.changed
                .wait_timeout_while(done, timeout, |done| !*done),
        );
    }
}

impl ExportPanel {
    /// Verifies the bundled runtime again (Retry): every digest and version
    /// is recomputed instead of reusing the cached result.
    pub fn recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.verify_runtime(true, window, cx);
    }

    /// Verifies the runtime in the background. The first check of a process
    /// hashes every installed file; later ones reuse that unless `force`.
    pub(super) fn verify_runtime(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.state.begin_check();
        let environment = self.environment.clone();
        let work = cx.background_spawn(async move {
            if force {
                environment.recheck()
            } else {
                environment.status()
            }
        });
        self.check_task = cx.spawn_in(window, async move |this, cx| {
            let status = work.await;
            this.update(cx, |this, cx| {
                if this.state.finish_check(generation, status) {
                    cx.notify();
                }
            })
            .ok();
        });
        cx.notify();
    }

    /// Captures the document as it is now and runs the export in the
    /// background. Editing and tab switches may go on; the output is exactly
    /// this revision of this document.
    pub(super) fn begin_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocker().is_some() {
            return;
        }
        let (Ok(target), Some(ready)) = (&self.target, self.ready()) else {
            return;
        };
        let Some(job) = self.capture(target, cx) else {
            self.state.reject(Failure::DocumentClosed);
            cx.notify();
            return;
        };
        let runtime = ready.clone();
        let doc = target.doc;
        let Some((generation, cancel)) = self.state.begin_run(target.name(), job.revision) else {
            return;
        };
        self.run_doc = Some(doc);
        let finished = Arc::new(Latch::default());
        self.finished = Some(finished.clone());
        let environment = self.environment.clone();
        let (sender, mut receiver) = futures::channel::mpsc::unbounded();
        let work = cx.background_spawn(async move {
            let stages = sender.clone();
            let result = job.run(&*environment, &runtime, &cancel, &mut |stage| {
                stages.unbounded_send(Progress::Stage(stage)).ok();
            });
            finished.open();
            sender.unbounded_send(Progress::Done(result)).ok();
        });
        self.run_task = cx.spawn_in(window, async move |this, cx| {
            let _work = work;
            while let Some(progress) = receiver.next().await {
                this.update_in(cx, |this, window, cx| {
                    this.apply(generation, progress, window, cx);
                })
                .ok();
            }
        });
        cx.notify();
    }

    /// Freezes the target's text, syntax tree and revision into a job.
    fn capture(&self, target: &ExportTarget, cx: &App) -> Option<ExportJob> {
        let model = target.model.read(cx);
        let document = model.document(target.doc)?;
        Some(ExportJob {
            tree: document.syntax().clone(),
            source: document.text().clone(),
            revision: document.revision(),
            document_dir: target.directory(),
            format: self.options.format,
            theme: self.options.theme,
            standalone: self.options.effective_standalone(),
            embed_resources: self.options.effective_embed(),
            output: self.output.clone(),
            layout: if self.options.effective_portable() {
                pica_export::OutputLayout::PortableDirectory {
                    file_name: portable_file_name(&target.stem(), self.options.format),
                    resource_root: model.session().root().to_path_buf(),
                }
            } else {
                pica_export::OutputLayout::SingleFile
            },
            timeout: EXPORT_TIMEOUT,
        })
    }

    fn apply(
        &mut self,
        generation: u64,
        progress: Progress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match progress {
            Progress::Stage(stage) => {
                if self.state.set_stage(generation, stage) {
                    cx.notify();
                }
            }
            Progress::Done(result) => {
                if !self.state.finish_run(generation, result) {
                    return;
                }
                self.announce(window, cx);
                cx.notify();
            }
        }
    }

    /// Tells the user, outside the panel, how the export ended.
    fn announce(&self, window: &mut Window, cx: &mut App) {
        match self.state.run() {
            Run::Succeeded(report) => {
                let output = report.output.clone();
                toast_with_action(
                    window,
                    cx,
                    ToastKind::Success,
                    messages::success_message(report),
                    i18n::tr("export.reveal"),
                    move |_, cx| cx.reveal_path(&output),
                );
            }
            Run::Failed(Failure::Cancelled) => {
                toast(
                    window,
                    cx,
                    ToastKind::Info,
                    messages::failure_message(&Failure::Cancelled),
                );
            }
            Run::Failed(failure) => {
                toast(
                    window,
                    cx,
                    ToastKind::Error,
                    messages::failure_message(failure),
                );
            }
            Run::Idle | Run::Running { .. } => {}
        }
    }

    /// Cancels the running export and waits, for a short while, until its
    /// converter processes are gone and its temporary file removed. For quitting.
    pub fn cancel_and_wait(&mut self, timeout: Duration) {
        self.state.cancel();
        if let Some(finished) = &self.finished {
            finished.wait(timeout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_ends_when_the_latch_opens() {
        let latch = Arc::new(Latch::default());
        let opener = latch.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            opener.open();
        });
        let started = std::time::Instant::now();
        latch.wait(Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
        thread.join().unwrap();
    }

    #[test]
    fn waiting_is_bounded_when_it_never_opens() {
        let latch = Latch::default();
        let started = std::time::Instant::now();
        latch.wait(Duration::from_millis(30));
        assert!(started.elapsed() >= Duration::from_millis(30));
    }
}
