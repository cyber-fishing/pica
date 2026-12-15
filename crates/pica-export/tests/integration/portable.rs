//! The portable directory strategy, driven by a fake environment that records
//! what pandoc would have been given: no test here needs a real pandoc.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use pica_buffer::{Revision, Rope};
use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportRequest,
    ExportTheme, OutputLayout, ReadyRuntime, RuntimeStatus,
};
use pica_markdown::{DialectFlags, SyntaxTree};

/// Writes the AST JSON where pandoc would write the document and remembers
/// the stylesheets it was given.
#[derive(Default)]
struct Fake {
    stylesheets: Mutex<Vec<PathBuf>>,
    fail: Mutex<Option<ExportError>>,
}

impl ExportEnvironment for Fake {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(runtime())
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        if let Some(error) = self.fail.lock().unwrap().take() {
            return Err(error);
        }
        assert!(
            !request.embed_resources,
            "a portable export links, never embeds"
        );
        *self.stylesheets.lock().unwrap() = request.stylesheets.to_vec();
        std::fs::write(request.output, request.document.to_json()).unwrap();
        Ok(())
    }
}

fn runtime() -> ReadyRuntime {
    ReadyRuntime::for_tests("/opt/export-runtime")
}

fn wav(data: usize) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend((data as u32).to_le_bytes());
    out.extend(vec![0x80_u8; data]);
    out
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

fn mp4() -> Vec<u8> {
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0_u8; 12]);
    let mdia = boxed(b"mdia", &boxed(b"hdlr", &hdlr));
    [
        boxed(b"ftyp", b"isom\0\0\0\0isom"),
        boxed(b"moov", &boxed(b"trak", &mdia)),
    ]
    .concat()
}

/// A valid 1x1 PNG.
fn png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xFF, 0xFF, 0x3F, 0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

/// A workspace: `notes/笔记.md` next to media kept in the folder `媒体 🙂/`
/// at the workspace root, and a directory for outputs.
struct Workspace {
    dir: tempfile::TempDir,
}

impl Workspace {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        std::fs::create_dir_all(dir.path().join("媒体 🙂")).unwrap();
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.dir.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn out(&self, name: &str) -> PathBuf {
        self.root().join("out").join(name)
    }

    fn job(&self, markdown: &str, format: ExportFormat, output: PathBuf) -> ExportJob {
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        ExportJob {
            tree: SyntaxTree::parse(markdown, DialectFlags::pica()),
            source: Rope::from(markdown),
            revision: Revision::new(4),
            document_dir: self.root().join("notes"),
            resource_root: Some(self.root()),
            format,
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: true,
            output,
            layout: OutputLayout::PortableDirectory {
                file_name: format!("笔记.{}", extension(format)),
                resource_root: self.root(),
            },
            timeout: Duration::from_secs(60),
            custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
            workspace_glossary: Vec::new(),
            glossary_mode: pica_export::GlossaryExportMode::default(),
        }
    }
}

fn extension(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Html => "html",
        ExportFormat::Markdown => "md",
        _ => "txt",
    }
}

fn run(fake: &Fake, job: &ExportJob) -> Result<pica_export::ExportReport, ExportError> {
    job.run(fake, &runtime(), &CancelToken::new(), &mut |_| {})
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

const MIXED: &str = "# 混合\n\n![图 🙂](../媒体%20🙂/图.png)\n\n![讲座](../媒体%20🙂/讲座.wav)\n\n![演示](../媒体%20🙂/演示.mp4)\n";

fn mixed_workspace() -> Workspace {
    let ws = Workspace::new();
    ws.write("媒体 🙂/图.png", &png());
    ws.write("媒体 🙂/讲座.wav", &wav(64));
    ws.write("媒体 🙂/演示.mp4", &mp4());
    ws
}

/// Every `assets/…` URL a document refers to.
fn asset_urls(json: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find("assets/pica-") {
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '.' | '_')))
            .unwrap();
        urls.push(tail[..end].to_owned());
        rest = &tail[end..];
    }
    urls.sort();
    urls.dedup();
    urls
}

#[test]
fn a_mixed_document_moves_to_a_place_without_the_workspace_and_stays_whole() {
    let ws = mixed_workspace();
    let fake = Fake::default();
    let output = ws.out("发布 📦");
    let report = run(&fake, &ws.job(MIXED, ExportFormat::Html, output.clone())).unwrap();
    assert_eq!(report.output, output);
    assert_eq!(report.assets, 4, "png, wav, mp4 and the theme");
    assert!(report.skipped.is_empty());
    assert_eq!(
        names(&ws.root().join("out")),
        ["发布 📦"],
        "no staging left"
    );

    // Move the directory to a place that has never seen the workspace.
    let elsewhere = tempfile::tempdir().unwrap();
    let moved = elsewhere.path().join("moved");
    std::fs::rename(&output, &moved).unwrap();
    drop(ws);

    let html = std::fs::read_to_string(moved.join("笔记.html")).unwrap();
    assert!(!html.contains(".."), "no climbing paths: {html}");
    let urls = asset_urls(&html);
    assert_eq!(urls.len(), 3, "{urls:?}");
    assert_eq!(
        names(&moved.join("assets")).len(),
        4,
        "three media and the theme"
    );
    let theme = fake.stylesheets.lock().unwrap()[0].clone();
    assert!(moved.join(&theme).is_file(), "{theme:?}");
    for url in &urls {
        assert!(moved.join(url).is_file(), "{url} is next to the document");
        assert!(!url.contains("%20") && !url.contains(' '));
    }
    assert!(html.contains("<video controls"), "{html}");
    assert!(html.contains("<audio controls"), "{html}");
    assert_eq!(
        theme.parent(),
        Some(Path::new("assets")),
        "linked relatively"
    );
    for kind in ["png", "wav", "mp4"] {
        assert_eq!(
            urls.iter().filter(|url| url.ends_with(kind)).count(),
            1,
            "{kind}"
        );
    }
}

#[test]
fn identical_bytes_under_different_names_and_repeated_references_copy_once() {
    let ws = Workspace::new();
    ws.write("媒体 🙂/a.png", &png());
    ws.write("媒体 🙂/b copy.png", &png());
    let markdown = "![](../媒体%20🙂/a.png)\n\n![again](../媒体%20🙂/a.png)\n\n![](../媒体%20🙂/b%20copy.png)\n";
    let output = ws.out("dup");
    let report = run(
        &Fake::default(),
        &ws.job(markdown, ExportFormat::Markdown, output.clone()),
    )
    .unwrap();
    assert_eq!(report.assets, 1);
    assert_eq!(names(&output.join("assets")).len(), 1);
    let doc = std::fs::read_to_string(output.join("笔记.md")).unwrap();
    assert_eq!(asset_urls(&doc).len(), 1);
}

#[test]
fn source_formats_link_audio_and_video_to_the_copied_files() {
    let ws = mixed_workspace();
    let output = ws.out("md");
    run(
        &Fake::default(),
        &ws.job(MIXED, ExportFormat::Markdown, output.clone()),
    )
    .unwrap();
    let doc = std::fs::read_to_string(output.join("笔记.md")).unwrap();
    assert!(!doc.contains("<video"), "{doc}");
    let urls = asset_urls(&doc);
    assert_eq!(urls.len(), 3, "{urls:?}");
    assert!(urls.iter().any(|url| url.ends_with(".mp4")));
    assert!(urls.iter().all(|url| output.join(url).is_file()));
}

#[test]
fn missing_escaping_and_symlinked_targets_are_skipped_and_never_copied() {
    let ws = Workspace::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.png"), png()).unwrap();
    ws.write("notes/ok.png", &png());
    let escape = format!(
        "../../{}/secret.png",
        outside.path().file_name().unwrap().to_string_lossy()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("secret.png"),
        ws.root().join("notes/link.png"),
    )
    .unwrap();
    let markdown =
        format!("![ok](ok.png)\n\n![gone](missing.png)\n\n![out]({escape})\n\n![link](link.png)\n");
    let output = ws.out("neg");
    let report = run(
        &Fake::default(),
        &ws.job(&markdown, ExportFormat::Markdown, output.clone()),
    )
    .unwrap();
    assert_eq!(report.assets, 1, "only the contained image");
    let skipped_count = if cfg!(unix) { 3 } else { 2 };
    assert_eq!(report.skipped.len(), skipped_count, "{:?}", report.skipped);
    assert_eq!(names(&output.join("assets")).len(), 1);
    let doc = std::fs::read_to_string(output.join("笔记.md")).unwrap();
    assert!(!doc.contains("secret"), "{doc}");
}

#[test]
fn a_target_directory_with_content_is_never_merged_into() {
    let ws = mixed_workspace();
    let occupied = ws.out("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("mine.txt"), "keep").unwrap();
    let error = run(
        &Fake::default(),
        &ws.job(MIXED, ExportFormat::Html, occupied.clone()),
    )
    .unwrap_err();
    assert!(matches!(error, ExportError::OutputExists { .. }), "{error}");
    assert_eq!(names(&occupied), ["mine.txt"]);
    assert_eq!(
        names(&ws.root().join("out")),
        ["occupied"],
        "no staging left"
    );

    let file = ws.out("a file");
    std::fs::write(&file, "keep").unwrap();
    assert!(matches!(
        run(
            &Fake::default(),
            &ws.job(MIXED, ExportFormat::Html, file.clone())
        ),
        Err(ExportError::OutputExists { .. })
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");

    let empty = ws.out("empty");
    std::fs::create_dir_all(&empty).unwrap();
    run(
        &Fake::default(),
        &ws.job(MIXED, ExportFormat::Html, empty.clone()),
    )
    .unwrap();
    assert!(empty.join("笔记.html").is_file());
}

#[test]
fn failure_and_cancellation_leave_no_directory_and_no_staging() {
    let ws = mixed_workspace();
    let fake = Fake::default();
    *fake.fail.lock().unwrap() = Some(ExportError::Timeout);
    let output = ws.out("failed");
    let error = run(&fake, &ws.job(MIXED, ExportFormat::Html, output.clone())).unwrap_err();
    assert!(matches!(error, ExportError::Timeout));
    assert!(names(&ws.root().join("out")).is_empty());

    let cancel = CancelToken::new();
    cancel.cancel();
    let job = ws.job(MIXED, ExportFormat::Html, output);
    let error = job
        .run(&Fake::default(), &runtime(), &cancel, &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, ExportError::Cancelled));
    assert!(names(&ws.root().join("out")).is_empty());
}

#[test]
fn a_large_video_is_streamed_and_one_over_budget_is_skipped() {
    let ws = Workspace::new();
    let big = ws.root().join("媒体 🙂/big.mp4");
    let mut bytes = mp4();
    ws.write("媒体 🙂/big.mp4", &bytes);
    bytes.resize(24 * 1024 * 1024, 0);
    std::fs::write(&big, &bytes).unwrap();
    let huge = ws.root().join("媒体 🙂/huge.mp4");
    ws.write("媒体 🙂/huge.mp4", &mp4());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&huge)
        .unwrap()
        .set_len(pica_media::MAX_VIDEO_BYTES + 1)
        .unwrap();
    let markdown = "![big](../媒体%20🙂/big.mp4)\n\n![huge](../媒体%20🙂/huge.mp4)\n";
    let output = ws.out("big");
    let report = run(
        &Fake::default(),
        &ws.job(markdown, ExportFormat::Markdown, output.clone()),
    )
    .unwrap();
    assert_eq!(report.assets, 1);
    assert_eq!(report.skipped, ["../媒体%20🙂/huge.mp4"]);
    let stored = names(&output.join("assets"));
    assert_eq!(stored.len(), 1);
    assert_eq!(
        std::fs::metadata(output.join("assets").join(&stored[0]))
            .unwrap()
            .len(),
        bytes.len() as u64
    );
}

#[test]
fn container_formats_have_no_portable_directory() {
    assert!(pica_export::supports_portable_directory(ExportFormat::Html));
    for format in [ExportFormat::Pdf, ExportFormat::Docx, ExportFormat::Epub] {
        assert!(!pica_export::supports_portable_directory(format));
        let ws = Workspace::new();
        let output = ws.out("x");
        let error = run(&Fake::default(), &ws.job("text", format, output.clone())).unwrap_err();
        assert!(!output.exists(), "{error}");
    }
}

#[test]
fn the_document_file_name_cannot_escape_the_directory() {
    let ws = Workspace::new();
    for name in ["../x.html", "a/b.html", "", "..", "a\\b"] {
        let mut job = ws.job("text", ExportFormat::Html, ws.out("n"));
        job.layout = OutputLayout::PortableDirectory {
            file_name: name.to_owned(),
            resource_root: ws.root(),
        };
        assert!(run(&Fake::default(), &job).is_err(), "{name:?}");
        assert!(!ws.out("n").exists());
    }
}

#[test]
fn staging_directories_of_a_dead_export_next_to_the_output_are_swept() {
    let ws = mixed_workspace();
    let out = ws.root().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let stale = out.join(".pica-export-AbC123");
    std::fs::create_dir_all(stale.join("assets")).unwrap();
    std::fs::write(stale.join("assets/half.mp4"), "partial").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(7200);
    std::fs::File::open(&stale)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let lookalike = out.join(".pica-export-mine");
    std::fs::create_dir_all(&lookalike).unwrap();
    std::fs::File::open(&lookalike)
        .unwrap()
        .set_modified(old)
        .unwrap();
    run(
        &Fake::default(),
        &ws.job(MIXED, ExportFormat::Html, ws.out("fresh")),
    )
    .unwrap();
    assert!(!stale.exists(), "the dead run's staging is gone");
    assert!(lookalike.exists(), "only the exact staging name pattern");
}

#[test]
fn an_oversized_resource_leaves_no_partial_file_in_the_published_assets() {
    let ws = Workspace::new();
    ws.write("媒体 🙂/huge.mp4", &mp4());
    std::fs::OpenOptions::new()
        .write(true)
        .open(ws.root().join("媒体 🙂/huge.mp4"))
        .unwrap()
        .set_len(pica_media::MAX_VIDEO_BYTES + 1)
        .unwrap();
    ws.write("媒体 🙂/unknown.bin", b"unrecognised content");
    std::fs::OpenOptions::new()
        .write(true)
        .open(ws.root().join("媒体 🙂/unknown.bin"))
        .unwrap()
        .set_len(pica_media::MAX_IMAGE_BYTES + 1)
        .unwrap();
    ws.write("媒体 🙂/ok.png", &png());
    let output = ws.out("budget");
    let report = run(
        &Fake::default(),
        &ws.job(
            "![](../媒体%20🙂/huge.mp4)\n\n![](../媒体%20🙂/unknown.bin)\n\n![](../媒体%20🙂/ok.png)\n",
            ExportFormat::Markdown,
            output.clone(),
        ),
    )
    .unwrap();
    assert_eq!(
        report.skipped,
        ["../媒体%20🙂/huge.mp4", "../媒体%20🙂/unknown.bin"]
    );
    assert_eq!(names(&output.join("assets")).len(), 1);
    assert!(
        names(&output.join("assets"))
            .iter()
            .all(|name| !name.starts_with(".pica-part"))
    );
}
