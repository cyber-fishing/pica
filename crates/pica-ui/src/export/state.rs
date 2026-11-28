//! The panel's task bookkeeping: the pandoc check and the single export, each
//! guarded by a generation number so a stale result can never be written back.
//! No window is needed to test any of it.

use pica_buffer::Revision;
use pica_export::{
    CancelToken, ExportError, ExportFormat, ExportReport, ExportStage, PandocCheck, PandocStatus,
};

use super::target::Unavailable;

/// Why an export did not produce a file, in a form the panel can word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Stopped by the user.
    Cancelled,
    /// Pandoc did not finish in time.
    Timeout,
    /// PDF output without an engine.
    NoPdfEngine,
    /// A Mermaid diagram could not be rendered.
    Mermaid {
        /// Zero-based index among the diagrams.
        index: usize,
        /// The renderer's diagnostic.
        message: String,
    },
    /// Pandoc exited unsuccessfully.
    Pandoc {
        /// The exit code, `None` when pandoc was killed by a signal.
        status: Option<i32>,
        /// What pandoc wrote to standard error.
        stderr: String,
    },
    /// The chosen output is the source document itself.
    OutputIsSource,
    /// The chosen output is a directory.
    OutputIsDirectory,
    /// A portable export's folder already has content.
    OutputOccupied,
    /// The document was closed before the export could start.
    DocumentClosed,
    /// Anything else: pandoc disappeared, the folder is not writable, …
    Other(String),
}

impl From<&ExportError> for Failure {
    fn from(error: &ExportError) -> Self {
        match error {
            ExportError::Cancelled => Self::Cancelled,
            ExportError::Timeout => Self::Timeout,
            ExportError::NoPdfEngine => Self::NoPdfEngine,
            ExportError::OutputExists { .. } => Self::OutputOccupied,
            ExportError::Mermaid { index, message } => Self::Mermaid {
                index: *index,
                message: message.clone(),
            },
            ExportError::Failed { status, stderr } => Self::Pandoc {
                status: *status,
                stderr: stderr.clone(),
            },
            other => Self::Other(other.to_string()),
        }
    }
}

/// Progress of the pandoc check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// Pandoc is being looked for.
    Checking,
    /// The check finished with this result.
    Done(PandocStatus),
}

/// The export, if any.
#[derive(Clone, Debug)]
pub enum Run {
    /// Nothing was exported yet, or the outcome was forgotten.
    Idle,
    /// An export of `revision` is running.
    Running {
        /// The name of the document being exported.
        name: String,
        /// The revision being exported.
        revision: Revision,
        /// Where the export is.
        stage: ExportStage,
    },
    /// The last export wrote a file.
    Succeeded(ExportReport),
    /// The last export did not write a file.
    Failed(Failure),
}

/// What keeps the Export button disabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    /// There is no exportable document.
    Target(Unavailable),
    /// Pandoc is still being checked.
    Checking,
    /// Pandoc is missing, too old or broken.
    Pandoc,
    /// PDF output needs an engine and none is installed.
    NoPdfEngine,
    /// An export is already running.
    Busy,
}

pub(crate) struct ExportState {
    check_generation: u64,
    run_generation: u64,
    check: Check,
    details: Option<PandocCheck>,
    run: Run,
    cancel: Option<CancelToken>,
}

impl ExportState {
    pub(crate) fn new() -> Self {
        Self {
            check_generation: 0,
            run_generation: 0,
            check: Check::Checking,
            details: None,
            run: Run::Idle,
            cancel: None,
        }
    }

    pub(crate) fn check(&self) -> &Check {
        &self.check
    }

    pub(crate) fn details(&self) -> Option<&PandocCheck> {
        self.details.as_ref()
    }

    pub(crate) fn run(&self) -> &Run {
        &self.run
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self.run, Run::Running { .. })
    }

    /// Starts a check; every earlier check becomes stale.
    pub(crate) fn begin_check(&mut self) -> u64 {
        self.check_generation += 1;
        self.check = Check::Checking;
        self.details = None;
        self.check_generation
    }

    /// Stores the result of check `generation`; `false` when it is stale.
    #[cfg(test)]
    pub(crate) fn finish_check(&mut self, generation: u64, status: PandocStatus) -> bool {
        self.finish_detailed_check(generation, PandocCheck::from_status(status))
    }

    /// Stores a result with its path, source and fallback warning.
    pub(crate) fn finish_detailed_check(&mut self, generation: u64, check: PandocCheck) -> bool {
        if generation != self.check_generation {
            return false;
        }
        self.check = Check::Done(check.status().clone());
        self.details = Some(check);
        true
    }

    /// Starts the one export, unless one is running. Returns its generation
    /// and the token that cancels it.
    pub(crate) fn begin_run(
        &mut self,
        name: String,
        revision: Revision,
    ) -> Option<(u64, CancelToken)> {
        if self.is_running() {
            return None;
        }
        self.run_generation += 1;
        let cancel = CancelToken::new();
        self.cancel = Some(cancel.clone());
        self.run = Run::Running {
            name,
            revision,
            stage: ExportStage::Preparing,
        };
        Some((self.run_generation, cancel))
    }

    /// Notes the stage of export `generation`; `false` when it is stale.
    pub(crate) fn set_stage(&mut self, generation: u64, new_stage: ExportStage) -> bool {
        match &mut self.run {
            Run::Running { stage, .. } if generation == self.run_generation => {
                *stage = new_stage;
                true
            }
            _ => false,
        }
    }

    /// Stores the outcome of export `generation`; `false` when it is stale.
    pub(crate) fn finish_run(
        &mut self,
        generation: u64,
        result: Result<ExportReport, ExportError>,
    ) -> bool {
        if generation != self.run_generation || !self.is_running() {
            return false;
        }
        self.cancel = None;
        self.run = match result {
            Ok(report) => Run::Succeeded(report),
            Err(error) => Run::Failed(Failure::from(&error)),
        };
        true
    }

    /// Asks the running export to stop; its result still arrives (as
    /// [`Failure::Cancelled`]) through [`finish_run`](Self::finish_run).
    pub(crate) fn cancel(&self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }

    /// Records that an export could not even start. A running export is left
    /// alone.
    pub(crate) fn reject(&mut self, failure: Failure) {
        if !self.is_running() {
            self.run = Run::Failed(failure);
        }
    }

    /// Forgets the outcome of the previous export, keeping a running one.
    pub(crate) fn clear_outcome(&mut self) {
        if !self.is_running() {
            self.run = Run::Idle;
        }
    }

    /// Why the Export button is disabled, if it is.
    pub(crate) fn blocker(
        &self,
        target: Result<(), Unavailable>,
        format: ExportFormat,
    ) -> Option<Blocker> {
        if let Err(reason) = target {
            return Some(Blocker::Target(reason));
        }
        if self.is_running() {
            return Some(Blocker::Busy);
        }
        match &self.check {
            Check::Checking => Some(Blocker::Checking),
            Check::Done(PandocStatus::Available(ready)) => (format == ExportFormat::Pdf
                && ready.pdf_engines.is_empty())
            .then_some(Blocker::NoPdfEngine),
            Check::Done(_) => Some(Blocker::Pandoc),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pica_export::{PandocInfo, PandocReady, PandocVersion, PdfEngine};

    use super::*;

    fn ready(engines: &[PdfEngine]) -> PandocStatus {
        PandocStatus::Available(PandocReady {
            info: PandocInfo {
                path: PathBuf::from("/opt/pandoc"),
                version: PandocVersion {
                    major: 3,
                    minor: 1,
                    patch: 9,
                },
            },
            pdf_engines: engines.to_vec(),
        })
    }

    fn report(revision: u64) -> ExportReport {
        ExportReport {
            output: PathBuf::from("/o/a.html"),
            revision: Revision::new(revision),
            bytes: 10,
            portable: false,
            assets: 0,
            skipped: Vec::new(),
        }
    }

    #[test]
    fn a_new_check_makes_the_old_one_stale() {
        let mut state = ExportState::new();
        let first = state.begin_check();
        let second = state.begin_check();
        assert!(!state.finish_check(first, PandocStatus::NotFound));
        assert_eq!(state.check(), &Check::Checking);
        assert!(state.finish_check(second, ready(&[])));
        assert!(matches!(
            state.check(),
            Check::Done(PandocStatus::Available(_))
        ));
    }

    #[test]
    fn only_one_export_runs_at_a_time() {
        let mut state = ExportState::new();
        assert!(
            state
                .begin_run("a.md".to_owned(), Revision::new(1))
                .is_some()
        );
        assert!(
            state
                .begin_run("b.md".to_owned(), Revision::new(2))
                .is_none()
        );
        assert_eq!(
            state.blocker(Ok(()), ExportFormat::Html),
            Some(Blocker::Busy)
        );
    }

    #[test]
    fn forgetting_the_outcome_keeps_a_running_export() {
        let mut state = ExportState::new();
        let (generation, _) = state
            .begin_run("a.md".to_owned(), Revision::new(3))
            .unwrap();
        state.clear_outcome();
        assert!(state.is_running());
        assert!(state.finish_run(generation, Ok(report(3))));
        state.clear_outcome();
        assert!(matches!(state.run(), Run::Idle));
    }

    #[test]
    fn a_late_result_of_an_older_export_is_stale() {
        let mut state = ExportState::new();
        let (old, _) = state
            .begin_run("a.md".to_owned(), Revision::new(1))
            .unwrap();
        assert!(state.finish_run(old, Ok(report(1))));
        let (new, _) = state
            .begin_run("b.md".to_owned(), Revision::new(2))
            .unwrap();
        assert!(!state.finish_run(old, Ok(report(1))));
        assert!(!state.set_stage(old, ExportStage::Converting));
        assert!(state.is_running());
        assert!(state.finish_run(new, Ok(report(2))));
        assert!(matches!(state.run(), Run::Succeeded(r) if r.revision == Revision::new(2)));
    }

    #[test]
    fn cancel_asks_the_job_to_stop_and_its_result_reports_it() {
        let mut state = ExportState::new();
        let (generation, cancel) = state
            .begin_run("a.md".to_owned(), Revision::new(1))
            .unwrap();
        state.cancel();
        assert!(cancel.is_cancelled());
        assert!(state.finish_run(generation, Err(ExportError::Cancelled)));
        assert!(matches!(state.run(), Run::Failed(Failure::Cancelled)));
    }

    #[test]
    fn errors_map_to_failures() {
        assert_eq!(Failure::from(&ExportError::Timeout), Failure::Timeout);
        assert_eq!(
            Failure::from(&ExportError::OutputExists {
                path: PathBuf::from("/o/out")
            }),
            Failure::OutputOccupied
        );
        assert_eq!(
            Failure::from(&ExportError::NoPdfEngine),
            Failure::NoPdfEngine
        );
        assert_eq!(
            Failure::from(&ExportError::Failed {
                status: Some(2),
                stderr: "bad".to_owned()
            }),
            Failure::Pandoc {
                status: Some(2),
                stderr: "bad".to_owned()
            }
        );
        assert!(matches!(
            Failure::from(&ExportError::PandocNotFound),
            Failure::Other(_)
        ));
    }

    #[test]
    fn the_button_waits_for_a_usable_pandoc() {
        let mut state = ExportState::new();
        let html = ExportFormat::Html;
        assert_eq!(state.blocker(Ok(()), html), Some(Blocker::Checking));
        let generation = state.begin_check();
        state.finish_check(generation, PandocStatus::NotFound);
        assert_eq!(state.blocker(Ok(()), html), Some(Blocker::Pandoc));
        let generation = state.begin_check();
        state.finish_check(generation, ready(&[]));
        assert_eq!(state.blocker(Ok(()), html), None);
    }

    #[test]
    fn pdf_needs_an_engine() {
        let mut state = ExportState::new();
        let generation = state.begin_check();
        state.finish_check(generation, ready(&[]));
        assert_eq!(
            state.blocker(Ok(()), ExportFormat::Pdf),
            Some(Blocker::NoPdfEngine)
        );
        let generation = state.begin_check();
        state.finish_check(generation, ready(&[PdfEngine::Typst]));
        assert_eq!(state.blocker(Ok(()), ExportFormat::Pdf), None);
    }

    #[test]
    fn an_unavailable_target_blocks_first() {
        let state = ExportState::new();
        assert_eq!(
            state.blocker(Err(Unavailable::Pdf), ExportFormat::Html),
            Some(Blocker::Target(Unavailable::Pdf))
        );
    }
}
