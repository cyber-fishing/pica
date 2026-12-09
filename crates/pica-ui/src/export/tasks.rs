//! The panel's background work: the runtime check and the export itself.
//!
//! An export is bound to the document revision it captured. It keeps running
//! when the user switches tabs or closes the panel. The task center owns the
//! progress and the file action.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Window};
use pica_export::{ExportError, ExportJob, ExportReport, ExportStage};

use super::messages;
use super::options::portable_file_name;
use super::panel::{ExportEvent, ExportPanel};
use super::state::{Failure, Run};
use super::target::ExportTarget;
use crate::components::{ToastKind, toast, toast_with_action};
use crate::i18n;
use crate::task_center::work::{self, ProgressReporter};
use crate::task_center::{Completion, Phase, Progress, ResultAction, Scope, TaskHandle, TaskKind};

/// How long one export may run.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);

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
        if !self.is_retired() && crate::shell::export_host::PLUGIN.enabled(cx) {
            self.verify_runtime(true, window, cx);
        }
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
        let Some(center) = target.tasks.upgrade() else {
            return;
        };
        let Some((generation, cancel)) = self.state.begin_run(target.name(), job.revision) else {
            return;
        };
        let title = job
            .output
            .file_name()
            .map_or_else(|| target.name(), |name| name.to_string_lossy().into_owned());
        let mut task = center.update(cx, |center, cx| {
            center.begin(TaskKind::Export, Scope::Document(target.doc), title, cx)
        });
        let stop = cancel.clone();
        task.enter(
            Phase::Running,
            stage_label(ExportStage::Preparing),
            Some(Box::new(move || stop.cancel())),
            cx,
        );
        self.active = Some(task.clone());
        let finished = Arc::new(Latch::default());
        self.finished = Some(finished.clone());
        let environment = self.environment.clone();
        let work = move |report: &dyn ProgressReporter<ExportStage>| {
            let result = job.run(&*environment, &runtime, &cancel, &mut |stage| {
                report.report(stage)
            });
            finished.open();
            result
        };
        let work = work::spawn(cx.background_executor().clone(), work);
        self.run_task = cx.spawn_in(window, async move |this, cx| {
            let result = work
                .observe(|stage| {
                    let _ = this.update(cx, |panel, cx| {
                        panel.state.set_stage(generation, stage);
                        task.report(stage_label(stage), cx);
                    });
                })
                .await;
            let _ = this.update_in(cx, |panel, window, cx| {
                finish_task(task, &result, cx);
                if panel.state.finish_run(generation, result) {
                    panel.active = None;
                    panel.finished = None;
                    panel.announce(window, cx);
                    cx.emit(ExportEvent::Finished);
                    cx.notify();
                }
            });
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

    /// Tells the user, outside the panel and task center, how the export ended.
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
            Run::Idle | Run::Running { .. } | Run::Rejected(_) => {}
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

fn stage_label(stage: ExportStage) -> Progress {
    Progress::Label(match stage {
        ExportStage::Preparing => "export.task_preparing",
        ExportStage::Converting => "export.task_converting",
    })
}

fn finish_task(task: TaskHandle, result: &Result<ExportReport, ExportError>, cx: &mut App) {
    let (completion, message, warnings, action) = match result {
        Ok(report) => (
            Completion::Succeeded,
            String::new(),
            report.skipped.clone(),
            Some(ResultAction::reveal(report.output.clone())),
        ),
        Err(ExportError::Cancelled) => (Completion::Cancelled, String::new(), Vec::new(), None),
        Err(error) => (
            Completion::Failed,
            messages::failure_message(&Failure::from(error)).to_string(),
            Vec::new(),
            None,
        ),
    };
    task.finish(completion, message, warnings, action, cx);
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
