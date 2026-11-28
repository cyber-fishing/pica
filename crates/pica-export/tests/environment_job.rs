//! The environment seam and the export job, driven by a fake environment: no
//! test here needs a real pandoc.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pica_buffer::{Revision, Rope};
use pica_export::{
    CancelToken, ExportError, ExportFormat, ExportJob, ExportRequest, ExportStage, ExportTheme,
    OutputLayout, PandocCheck, PandocEnvironment, PandocInfo, PandocLocation, PandocSource,
    PandocStatus, PandocVersion, PdfEngine,
};
use pica_markdown::{DialectFlags, SyntaxTree};

type Probe = Box<dyn Fn() -> Result<PandocInfo, ExportError> + Send + Sync>;

/// An environment whose answers are set by the test and whose `run` records
/// the document it was given instead of starting a process.
struct Fake {
    locate: Box<dyn Fn() -> Result<PathBuf, ExportError> + Send + Sync>,
    probe: Probe,
    engines: Vec<PdfEngine>,
    fail_run: Mutex<Option<ExportError>>,
    ran: Mutex<Vec<String>>,
    /// The pandoc timeout of every `run`.
    timeouts: Mutex<Vec<Duration>>,
    /// Makes `run` wait, like a long conversion, until it is cancelled.
    hold: std::sync::atomic::AtomicBool,
    converting: std::sync::atomic::AtomicBool,
}

impl Fake {
    fn with_pandoc(major: u32) -> Self {
        Self {
            locate: Box::new(|| Ok(PathBuf::from("/opt/pandoc"))),
            probe: Box::new(move || Ok(info(major))),
            engines: Vec::new(),
            fail_run: Mutex::new(None),
            ran: Mutex::new(Vec::new()),
            timeouts: Mutex::new(Vec::new()),
            hold: std::sync::atomic::AtomicBool::new(false),
            converting: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

fn info(major: u32) -> PandocInfo {
    PandocInfo {
        path: PathBuf::from("/opt/pandoc"),
        version: PandocVersion {
            major,
            minor: 1,
            patch: 9,
        },
    }
}

impl PandocEnvironment for Fake {
    fn locate(&self, _: Option<&Path>) -> Result<PandocLocation, ExportError> {
        Ok(PandocLocation::new((self.locate)()?, PandocSource::Path))
    }

    fn probe(&self, _: &Path, _: Duration) -> Result<PandocInfo, ExportError> {
        (self.probe)()
    }

    fn pdf_engines(&self) -> Vec<PdfEngine> {
        self.engines.clone()
    }

    fn run(&self, _: &PandocInfo, request: &ExportRequest<'_>) -> Result<(), ExportError> {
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

fn check(fake: &Fake) -> PandocStatus {
    PandocStatus::check(fake, TIMEOUT)
}

#[test]
fn missing_pandoc_is_not_found() {
    let mut fake = Fake::with_pandoc(3);
    fake.locate = Box::new(|| Err(ExportError::PandocNotFound));
    assert_eq!(check(&fake), PandocStatus::NotFound);
}

#[test]
fn pandoc_two_is_outdated() {
    let mut fake = Fake::with_pandoc(3);
    fake.probe = Box::new(|| {
        Err(ExportError::UnsupportedVersion {
            found: "2.19.2".to_owned(),
        })
    });
    let detailed = PandocCheck::check(&fake, None, TIMEOUT);
    assert_eq!(
        detailed.status(),
        &PandocStatus::Outdated {
            found: "2.19.2".to_owned()
        }
    );
    let location = detailed
        .location()
        .expect("the failed probe keeps its location");
    assert_eq!(location.path, Path::new("/opt/pandoc"));
    assert_eq!(location.source, PandocSource::Path);
}

#[test]
fn unparsable_version_output_is_outdated() {
    let mut fake = Fake::with_pandoc(3);
    fake.probe = Box::new(|| {
        Err(ExportError::UnsupportedVersion {
            found: "no version output".to_owned(),
        })
    });
    assert!(matches!(check(&fake), PandocStatus::Outdated { .. }));
}

#[test]
fn pandoc_three_is_available_with_its_pdf_engines() {
    let mut fake = Fake::with_pandoc(3);
    fake.engines = vec![PdfEngine::Typst, PdfEngine::Xelatex];
    let status = check(&fake);
    let ready = status.ready().unwrap();
    assert_eq!(ready.info, info(3));
    assert_eq!(ready.pdf_engines, [PdfEngine::Typst, PdfEngine::Xelatex]);
}

#[test]
fn a_silent_pandoc_times_out() {
    let mut fake = Fake::with_pandoc(3);
    fake.probe = Box::new(|| Err(ExportError::Timeout));
    assert_eq!(check(&fake), PandocStatus::TimedOut);
}

#[test]
fn a_pandoc_that_cannot_start_fails() {
    let mut fake = Fake::with_pandoc(3);
    fake.probe = Box::new(|| {
        Err(ExportError::Io {
            context: "starting pandoc".to_owned(),
            source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        })
    });
    assert!(matches!(check(&fake), PandocStatus::Failed { .. }));
}

fn job(source: &str, format: ExportFormat, output: PathBuf) -> ExportJob {
    ExportJob {
        tree: SyntaxTree::parse(source, DialectFlags::pica()),
        source: Rope::from(source),
        revision: Revision::new(7),
        document_dir: output.parent().unwrap().to_path_buf(),
        format,
        theme: ExportTheme::Light,
        standalone: true,
        embed_resources: false,
        pdf_engine: None,
        output,
        layout: OutputLayout::SingleFile,
        timeout: TIMEOUT,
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
    let result = job.run(fake, &info(3), cancel, &mut |stage| {
        stages.borrow_mut().push(stage);
    });
    (result, stages.into_inner())
}

#[test]
fn the_job_exports_the_captured_revision_and_reports_stages() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("笔记 📝.html");
    let captured = job("# 标题 😀\n", ExportFormat::Html, output.clone());
    let fake = Fake::with_pandoc(3);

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
    let fake = Fake::with_pandoc(3);

    run(&fake, &captured, &CancelToken::new()).0.unwrap();

    assert!(fake.ran.lock().unwrap()[0].contains("first"));
}

#[test]
fn pdf_without_an_engine_fails_before_anything_runs() {
    let dir = tempfile::tempdir().unwrap();
    let pdf = job("x\n", ExportFormat::Pdf, dir.path().join("out.pdf"));
    let fake = Fake::with_pandoc(3);

    let (result, stages) = run(&fake, &pdf, &CancelToken::new());

    assert!(matches!(result, Err(ExportError::NoPdfEngine)));
    assert!(stages.is_empty());
    assert!(fake.ran.lock().unwrap().is_empty());
}

#[test]
fn a_failed_export_leaves_an_existing_output_alone() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    std::fs::write(&output, "old").unwrap();
    let fake = Fake::with_pandoc(3);
    *fake.fail_run.lock().unwrap() = Some(ExportError::Failed {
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
    let fake = Fake::with_pandoc(3);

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
    let fake = Fake::with_pandoc(3);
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
    let fake = Fake::with_pandoc(3);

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
    let fake = Fake::with_pandoc(3);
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
    let fake = Fake::with_pandoc(3);
    let cancel = CancelToken::new();
    let mut stages = Vec::new();

    let result = captured.run(&fake, &info(3), &cancel, &mut |stage| {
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
    let fake = Fake::with_pandoc(3);

    run(&fake, &captured, &CancelToken::new()).0.unwrap();

    let timeouts = fake.timeouts.lock().unwrap();
    assert_eq!(timeouts.len(), 1);
    assert!(timeouts[0] <= Duration::from_secs(30));
    assert!(timeouts[0] > Duration::from_secs(1));
}
