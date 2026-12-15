//! The export job, driven by a fake environment: no test here needs a real
//! Pandoc or Typst.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pica_buffer::{Revision, Rope};
use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportRequest,
    ExportStage, ExportTheme, OutputLayout, ReadyRuntime, RuntimeStatus,
};
use pica_markdown::{DialectFlags, SyntaxTree};

/// An environment whose `run` records the document it was given instead of
/// starting a process.
struct Fake {
    fail_run: Mutex<Option<ExportError>>,
    ran: Mutex<Vec<String>>,
    /// The conversion timeout of every `run`.
    timeouts: Mutex<Vec<Duration>>,
    /// Makes `run` wait, like a long conversion, until it is cancelled.
    hold: std::sync::atomic::AtomicBool,
    converting: std::sync::atomic::AtomicBool,
}

impl Fake {
    fn new() -> Self {
        Self {
            fail_run: Mutex::new(None),
            ran: Mutex::new(Vec::new()),
            timeouts: Mutex::new(Vec::new()),
            hold: std::sync::atomic::AtomicBool::new(false),
            converting: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

fn runtime() -> ReadyRuntime {
    ReadyRuntime::for_tests("/opt/export-runtime")
}

impl ExportEnvironment for Fake {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(runtime())
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        self.timeouts.lock().unwrap().push(request.timeout);
        if self.hold.load(Ordering::SeqCst) {
            self.converting.store(true, Ordering::SeqCst);
            let cancel = request.cancel.expect("the job passes its cancel token");
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            return Err(ExportError::Cancelled);
        }
        if let Some(error) = self.fail_run.lock().unwrap().take() {
            return Err(error);
        }
        let json = request.document.to_json();
        self.ran.lock().unwrap().push(json.clone());
        std::fs::write(request.output, json).unwrap();
        Ok(())
    }
}

const TIMEOUT: Duration = Duration::from_secs(1);

fn job(source: &str, format: ExportFormat, output: PathBuf) -> ExportJob {
    ExportJob {
        tree: SyntaxTree::parse(source, DialectFlags::pica()),
        source: Rope::from(source),
        revision: Revision::new(7),
        document_dir: output.parent().unwrap().to_path_buf(),
        resource_root: None,
        format,
        theme: ExportTheme::Light,
        standalone: true,
        embed_resources: false,
        output,
        layout: OutputLayout::SingleFile,
        timeout: TIMEOUT,
        custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
        workspace_glossary: Vec::new(),
        glossary_mode: pica_export::GlossaryExportMode::default(),
    }
}

fn run(
    fake: &Fake,
    job: &ExportJob,
    cancel: &CancelToken,
) -> (
    Result<pica_export::ExportReport, ExportError>,
    Vec<ExportStage>,
) {
    let stages = RefCell::new(Vec::new());
    let result = job.run(fake, &runtime(), cancel, &mut |stage| {
        stages.borrow_mut().push(stage);
    });
    (result, stages.into_inner())
}

#[test]
fn the_job_exports_the_captured_revision_and_reports_stages() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("笔记 📝.html");
    let captured = job("# 标题 😀\n", ExportFormat::Html, output.clone());
    let fake = Fake::new();

    let (result, stages) = run(&fake, &captured, &CancelToken::new());

    let report = result.unwrap();
    assert_eq!(report.revision, Revision::new(7));
    assert_eq!(report.output, output);
    assert!(report.bytes > 0);
    assert_eq!(stages, [ExportStage::Preparing, ExportStage::Converting]);
    assert!(fake.ran.lock().unwrap()[0].contains("标题"));
}

#[test]
fn the_job_sends_exactly_the_captured_text() {
    let dir = tempfile::tempdir().unwrap();
    let captured = job(
        "first revision\n",
        ExportFormat::Plain,
        dir.path().join("o.txt"),
    );
    let fake = Fake::new();

    run(&fake, &captured, &CancelToken::new()).0.unwrap();

    assert!(fake.ran.lock().unwrap()[0].contains("first"));
}

#[test]
fn a_failed_export_leaves_an_existing_output_alone() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    std::fs::write(&output, "old").unwrap();
    let fake = Fake::new();
    *fake.fail_run.lock().unwrap() = Some(ExportError::Failed {
        tool: "pandoc",
        status: Some(64),
        stderr: "boom".to_owned(),
    });

    let (result, _) = run(
        &fake,
        &job("x\n", ExportFormat::Html, output.clone()),
        &CancelToken::new(),
    );

    assert!(matches!(result, Err(ExportError::Failed { .. })));
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "old");
}

#[test]
fn a_cancelled_job_never_reaches_pandoc() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    let cancel = CancelToken::new();
    cancel.cancel();
    let fake = Fake::new();

    let (result, _) = run(
        &fake,
        &job("x\n", ExportFormat::Html, output.clone()),
        &cancel,
    );

    assert!(matches!(result, Err(ExportError::Cancelled)));
    assert!(fake.ran.lock().unwrap().is_empty());
    assert!(!output.exists());
}

#[test]
fn cancelling_during_conversion_stops_the_job_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    let captured = job("x\n", ExportFormat::Html, output.clone());
    let fake = Fake::new();
    fake.hold.store(true, Ordering::SeqCst);
    let cancel = CancelToken::new();

    let result = std::thread::scope(|scope| {
        let running = scope.spawn(|| run(&fake, &captured, &cancel));
        while !fake.converting.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        cancel.cancel();
        running.join().unwrap()
    });

    assert!(matches!(result.0, Err(ExportError::Cancelled)));
    assert_eq!(result.1, [ExportStage::Preparing, ExportStage::Converting]);
    assert!(!output.exists());
}

fn many_diagrams(count: usize) -> String {
    "```mermaid\nflowchart LR\n  A --> B --> C\n```\n\n".repeat(count)
}

#[test]
fn a_spent_deadline_stops_the_job_before_it_prepares_anything() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    let mut captured = job(&many_diagrams(3), ExportFormat::Html, output.clone());
    captured.timeout = Duration::ZERO;
    let fake = Fake::new();

    let (result, stages) = run(&fake, &captured, &CancelToken::new());

    assert!(matches!(result, Err(ExportError::Timeout)));
    assert_eq!(stages, [ExportStage::Preparing]);
    assert!(fake.ran.lock().unwrap().is_empty());
    assert!(!output.exists());
}

#[test]
fn the_deadline_covers_preparation_of_many_diagrams() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.docx");
    let mut captured = job(&many_diagrams(400), ExportFormat::Docx, output.clone());
    captured.timeout = Duration::from_millis(50);
    let fake = Fake::new();
    let started = std::time::Instant::now();

    let (result, stages) = run(&fake, &captured, &CancelToken::new());

    assert!(matches!(result, Err(ExportError::Timeout)));
    assert_eq!(stages, [ExportStage::Preparing]);
    // Generous: rendering all 400 diagrams takes far longer than this.
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(fake.ran.lock().unwrap().is_empty());
    assert!(!output.exists());
}

#[test]
fn cancelling_during_preparation_stops_before_pandoc() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.docx");
    let captured = job(&many_diagrams(50), ExportFormat::Docx, output.clone());
    let fake = Fake::new();
    let cancel = CancelToken::new();
    let mut stages = Vec::new();

    let result = captured.run(&fake, &runtime(), &cancel, &mut |stage| {
        stages.push(stage);
        cancel.cancel();
    });

    assert!(matches!(result, Err(ExportError::Cancelled)));
    assert_eq!(stages, [ExportStage::Preparing]);
    assert!(fake.ran.lock().unwrap().is_empty());
    assert!(!output.exists());
}

#[test]
fn pandoc_only_gets_the_time_preparation_left() {
    let dir = tempfile::tempdir().unwrap();
    let mut captured = job("x\n", ExportFormat::Html, dir.path().join("out.html"));
    captured.timeout = Duration::from_secs(30);
    let fake = Fake::new();

    run(&fake, &captured, &CancelToken::new()).0.unwrap();

    let timeouts = fake.timeouts.lock().unwrap();
    assert_eq!(timeouts.len(), 1);
    assert!(timeouts[0] <= Duration::from_secs(30));
    assert!(timeouts[0] > Duration::from_secs(1));
}
