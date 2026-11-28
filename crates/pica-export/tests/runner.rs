//! The export runner, driven by a fake runtime tree of small shell scripts.
//! The tests run those scripts; they never need a real Pandoc or Typst.
#![cfg(unix)]
// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use pica_export::testing::{FakeRuntime, RECORDER, TYPST_RECORDER};
use pica_export::{
    AstOptions, CancelToken, ExportError, ExportFormat, ExportRequest, PandocDocument, run_export,
    stage_export, to_pandoc,
};
use pica_markdown::{DialectFlags, SyntaxTree};
use tempfile::TempDir;

const SECOND: Duration = Duration::from_secs(1);

fn document(markdown: &str) -> PandocDocument {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    to_pandoc(&tree, markdown, &AstOptions::default())
}

fn request<'a>(
    document: &'a PandocDocument,
    output: &'a Path,
    format: ExportFormat,
) -> ExportRequest<'a> {
    ExportRequest {
        document,
        format,
        output,
        standalone: false,
        resource_paths: &[],
        stylesheets: &[],
        embed_resources: false,
        staging_root: None,
        metadata: &[],
        // Only a budget for starting a fresh script under heavy machine load
        // (exec of a new file can stall for seconds); tests of timeouts set
        // their own.
        timeout: 60 * SECOND,
        cancel: None,
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn passes_an_exact_argument_array_and_streams_json_on_stdin() {
    let out_root = TempDir::new().unwrap();
    let out_dir = out_root.path().join("out dir");
    fs::create_dir(&out_dir).unwrap();
    let output = out_dir.join("my file.html");
    let fake = FakeRuntime::new(RECORDER, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("# Hi 中文\n");
    let resources = [PathBuf::from("/res one"), PathBuf::from("/two")];
    let stylesheets = [
        PathBuf::from("/themes/dark.css"),
        PathBuf::from("/two/print.css"),
    ];
    let metadata = [
        ("title".to_owned(), "A \"quoted\" title".to_owned()),
        (
            "evil".to_owned(),
            "$(touch pwned); `touch pwned`; & | > x".to_owned(),
        ),
    ];
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.standalone = true;
    req.resource_paths = &resources;
    req.stylesheets = &stylesheets;
    req.embed_resources = true;
    req.metadata = &metadata;
    run_export(&ready, &req).unwrap();

    let args = fs::read_to_string(tools.as_path().join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args.len(), 11, "{args:?}");
    assert_eq!(args[0], "--from=json");
    assert_eq!(args[1], "--to=html5");
    let temp = args[2].strip_prefix("--output=").unwrap();
    assert!(temp.starts_with(out_dir.to_str().unwrap()), "{temp}");
    assert!(temp.ends_with("my file.html"), "{temp}");
    assert_ne!(Path::new(temp), output);
    assert_eq!(
        args[3],
        format!("--data-dir={}", ready.root().join("pandoc-data").display())
    );
    assert_eq!(args[4], "--standalone");
    assert_eq!(args[5], "--resource-path=/res one:/two");
    assert_eq!(args[6], "--css=/themes/dark.css");
    assert_eq!(args[7], "--css=/two/print.css");
    assert_eq!(args[8], "--embed-resources");
    assert_eq!(args[9], "--metadata=title=A \"quoted\" title");
    assert_eq!(
        args[10],
        "--metadata=evil=$(touch pwned); `touch pwned`; & | > x"
    );

    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
    assert_eq!(files_in(&out_dir), ["my file.html"]);
    assert!(!Path::new("pwned").exists());
    assert!(!out_dir.join("pwned").exists());
    assert!(!tools.as_path().join("pwned").exists());
}

#[test]
fn staged_export_leaves_the_target_untouched_before_publish() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(RECORDER, TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("# 新内容 中文\n");
    let output = out.path().join("笔记 📄.html");
    fs::write(&output, "原始内容").unwrap();

    let staged = stage_export(&ready, &request(&doc, &output, ExportFormat::Html)).unwrap();

    assert_eq!(fs::read_to_string(&output).unwrap(), "原始内容");
    let names = files_in(out.path());
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(
        names
            .iter()
            .any(|name| name.starts_with(".pica-") && name.ends_with("笔记 📄.html")),
        "{names:?}"
    );

    drop(staged);
    assert_eq!(fs::read_to_string(&output).unwrap(), "原始内容");
    assert_eq!(files_in(out.path()), ["笔记 📄.html"]);
}

#[test]
fn successful_pandoc_without_an_output_does_not_publish_an_empty_file() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new("cat > /dev/null\nexit 0", TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("# untouched\n");
    let output = out.path().join("existing.html");
    fs::write(&output, "previous output").unwrap();

    let error = stage_export(&ready, &request(&doc, &output, ExportFormat::Html))
        .expect_err("a missing Pandoc output must fail");

    assert!(matches!(error, ExportError::Io { .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");
    assert_eq!(files_in(out.path()), ["existing.html"]);
}

#[test]
fn publish_new_refuses_an_existing_target_without_changing_it() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(RECORDER, TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("replacement\n");
    let output = out.path().join("现有文档.html");
    let original = b"original bytes: \x00\xff";
    fs::write(&output, original).unwrap();

    let staged = stage_export(&ready, &request(&doc, &output, ExportFormat::Html)).unwrap();
    let error = staged.publish_new().unwrap_err();

    assert!(
        matches!(error, ExportError::OutputExists { ref path } if path == &output),
        "{error:?}"
    );
    assert_eq!(fs::read(&output).unwrap(), original);
    assert_eq!(files_in(out.path()), ["现有文档.html"]);
}

#[test]
fn ordinary_publish_replaces_an_existing_target() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(RECORDER, TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("replacement\n");
    let output = out.path().join("a.html");
    fs::write(&output, "previous output").unwrap();

    stage_export(&ready, &request(&doc, &output, ExportFormat::Html))
        .unwrap()
        .publish()
        .unwrap();

    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
    assert_eq!(files_in(out.path()), ["a.html"]);
}

#[test]
fn publish_new_creates_a_missing_target() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(RECORDER, TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("new output\n");
    let output = out.path().join("新文档.html");

    stage_export(&ready, &request(&doc, &output, ExportFormat::Html))
        .unwrap()
        .publish_new()
        .unwrap();

    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
    assert_eq!(files_in(out.path()), ["新文档.html"]);
}

#[test]
fn metadata_that_cannot_be_an_argument_is_rejected() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(RECORDER, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    for key in ["", "a=b"] {
        let metadata = [(key.to_owned(), "v".to_owned())];
        let mut req = request(&doc, &output, ExportFormat::Html);
        req.metadata = &metadata;
        assert!(matches!(
            run_export(&ready, &req),
            Err(ExportError::Io { .. })
        ));
    }
    assert!(!tools.as_path().join("args.txt").exists());
}

#[test]
fn nonzero_exit_reports_status_and_stderr_and_leaves_no_files() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(
        r#"out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
echo partial > "$out"
echo "boom: bad thing" >&2
exit 3"#,
        TYPST_RECORDER,
    )
    .unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    fs::write(&output, "previous good output").unwrap();
    match run_export(&ready, &request(&doc, &output, ExportFormat::Html)) {
        Err(ExportError::Failed {
            tool,
            status,
            stderr,
        }) => {
            assert_eq!(tool, "pandoc");
            assert_eq!(status, Some(3));
            assert!(stderr.contains("boom: bad thing"), "{stderr}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous good output");
    assert_eq!(files_in(out.path()), ["a.html"]);
}

#[test]
fn stderr_is_bounded_to_64_kib() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(
        "head -c 300000 /dev/zero | tr '\\0' 'e' >&2\nexit 1",
        TYPST_RECORDER,
    )
    .unwrap();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    match run_export(&ready, &request(&doc, &output, ExportFormat::Html)) {
        Err(ExportError::Failed { stderr, .. }) => assert_eq!(stderr.len(), 64 * 1024),
        other => panic!("{other:?}"),
    }
}

/// A script that records its pid and then hangs (`exec`, so the pid stays
/// the same and killing it leaves nothing behind).
const HANG: &str = r#"echo $$ > "$(dirname "$0")/pid"
exec sleep 30"#;

fn assert_process_gone(tools: &Path) {
    let pid = fs::read_to_string(tools.join("pid")).unwrap();
    let alive = Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap()
        .status
        .success();
    assert!(!alive, "child {} is still running", pid.trim());
}

#[test]
fn timeout_kills_the_child_and_leaves_no_files() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(HANG, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.timeout = Duration::from_millis(1500);
    // On a busy machine the first exec of a fresh script can take longer than
    // the timeout; retry until the script has actually started once.
    let started = Instant::now();
    for _ in 0..10 {
        let result = run_export(&ready, &req);
        assert!(matches!(result, Err(ExportError::Timeout)), "{result:?}");
        if tools.as_path().join("pid").exists() {
            break;
        }
    }
    assert!(started.elapsed() < 30 * SECOND);
    assert_process_gone(tools.as_path());
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn cancellation_kills_the_child_and_leaves_no_files() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(HANG, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let token = CancelToken::new();
    let remote = token.clone();
    let pid_file = tools.as_path().join("pid");
    let canceller = std::thread::spawn(move || {
        // Cancel once the script is running.
        let deadline = Instant::now() + 20 * SECOND;
        while !pid_file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        remote.cancel();
    });
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.cancel = Some(&token);
    let started = Instant::now();
    let result = run_export(&ready, &req);
    canceller.join().unwrap();
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert!(started.elapsed() < 10 * SECOND);
    assert!(token.is_cancelled());
    assert_process_gone(tools.as_path());
    assert!(files_in(out.path()).is_empty());
}

/// A fake pandoc that starts a background writer on its output path (a
/// grandchild) and then waits for it.
const SPAWNS_WRITER: &str = r#"d="$(dirname "$0")"
out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
( while :; do echo x >> "$out"; sleep 0.05; done ) &
echo $! > "$d/gpid"
wait"#;

fn pid_alive(pid_file: &Path) -> bool {
    let pid = fs::read_to_string(pid_file).unwrap();
    Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn timeout_kills_grandchildren_and_leaves_no_temp_file() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(SPAWNS_WRITER, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.timeout = Duration::from_millis(1500);
    for _ in 0..10 {
        let result = run_export(&ready, &req);
        assert!(matches!(result, Err(ExportError::Timeout)), "{result:?}");
        if tools.as_path().join("gpid").exists() {
            break;
        }
    }
    let gpid = tools.as_path().join("gpid");
    assert!(gpid.exists(), "the fake pandoc never started its writer");
    assert!(!pid_alive(&gpid), "the grandchild survived the timeout");
    // A surviving writer would recreate the temp file; give it time to.
    std::thread::sleep(Duration::from_millis(300));
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn cancellation_kills_grandchildren() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(SPAWNS_WRITER, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let token = CancelToken::new();
    let remote = token.clone();
    let gpid = tools.as_path().join("gpid");
    let watched = gpid.clone();
    let canceller = std::thread::spawn(move || {
        let deadline = Instant::now() + 20 * SECOND;
        while !watched.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        remote.cancel();
    });
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.cancel = Some(&token);
    let result = run_export(&ready, &req);
    canceller.join().unwrap();
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert!(
        !pid_alive(&gpid),
        "the grandchild survived the cancellation"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn an_already_cancelled_token_prevents_the_spawn() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(HANG, TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let token = CancelToken::new();
    token.cancel();
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.cancel = Some(&token);
    assert!(matches!(
        run_export(&ready, &req),
        Err(ExportError::Cancelled)
    ));
    assert!(!tools.as_path().join("pid").exists());
}

fn big_document() -> PandocDocument {
    let line = "a".repeat(100);
    let body: String = (0..50_000).map(|_| format!("{line}\n")).collect();
    let doc = document(&format!("```\n{body}```\n"));
    assert!(doc.to_json().len() > 5_000_000);
    doc
}

#[test]
fn a_five_megabyte_document_does_not_deadlock_a_slow_reader() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(
        r#"out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
sleep 1
cat > "$out""#,
        TYPST_RECORDER,
    )
    .unwrap();
    let ready = fake.ready().unwrap();
    let doc = big_document();
    let output = out.path().join("a.html");
    // A deadlock never finishes, so a generous budget still catches one
    // while leaving room for a loaded machine to stream 5 MB.
    let request = ExportRequest {
        timeout: 120 * SECOND,
        ..request(&doc, &output, ExportFormat::Html)
    };
    run_export(&ready, &request).unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
}

#[test]
fn a_child_that_never_reads_a_large_document_still_times_out() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new(HANG, TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = big_document();
    let output = out.path().join("a.html");
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.timeout = Duration::from_millis(400);
    assert!(matches!(
        run_export(&ready, &req),
        Err(ExportError::Timeout)
    ));
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn a_child_that_exits_without_reading_stdin_is_not_an_io_error() {
    let out = TempDir::new().unwrap();
    let fake = FakeRuntime::new("echo nope >&2\nexit 2", TYPST_RECORDER).unwrap();
    let ready = fake.ready().unwrap();
    let doc = big_document();
    let output = out.path().join("a.html");
    assert!(matches!(
        run_export(&ready, &request(&doc, &output, ExportFormat::Html)),
        Err(ExportError::Failed {
            status: Some(2),
            ..
        })
    ));
}

#[test]
fn formats_map_to_writers_and_extensions() {
    let all = [
        (ExportFormat::Html, "html5", "html"),
        (ExportFormat::Docx, "docx", "docx"),
        (ExportFormat::Epub, "epub", "epub"),
        (ExportFormat::Odt, "odt", "odt"),
        (ExportFormat::Rtf, "rtf", "rtf"),
        (ExportFormat::Latex, "latex", "tex"),
        (ExportFormat::Typst, "typst", "typ"),
        (ExportFormat::Pptx, "pptx", "pptx"),
        (ExportFormat::Pdf, "pdf", "pdf"),
        (ExportFormat::Plain, "plain", "txt"),
        (ExportFormat::Markdown, "markdown", "md"),
    ];
    for (format, writer, extension) in all {
        assert_eq!(format.as_pandoc_writer(), writer);
        assert_eq!(format.default_extension(), extension);
        assert_eq!(ExportFormat::from_extension(extension), Some(format));
    }
    assert_eq!(
        ExportFormat::from_extension("HTM"),
        Some(ExportFormat::Html)
    );
    assert_eq!(
        ExportFormat::from_extension("latex"),
        Some(ExportFormat::Latex)
    );
    assert_eq!(ExportFormat::from_extension("exe"), None);
}

// --- the bundled two-stage PDF pipeline -------------------------------------

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn pdf_is_pandoc_to_typst_source_then_the_bundled_typst() {
    let fake = FakeRuntime::recording().unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let out = TempDir::new().unwrap();
    let staging = TempDir::new().unwrap();
    let doc = document("# 标题 😀\n");
    let output = out.path().join("文档 一.pdf");
    let mut req = request(&doc, &output, ExportFormat::Pdf);
    req.staging_root = Some(staging.path());
    req.embed_resources = true;
    let stylesheets = [PathBuf::from("/themes/dark.css")];
    req.stylesheets = &stylesheets;
    run_export(&ready, &req).unwrap();

    let pandoc = lines(&tools.join("args.txt"));
    let source = staging.path().join("pica-document.typ");
    assert_eq!(pandoc[0], "--from=json");
    assert_eq!(pandoc[1], "--to=typst");
    assert_eq!(pandoc[2], format!("--output={}", source.display()));
    assert_eq!(
        pandoc[3],
        format!("--data-dir={}", ready.root().join("pandoc-data").display())
    );
    assert_eq!(pandoc[4], "--standalone");
    assert_eq!(
        pandoc.len(),
        5,
        "html-only options never reach a PDF: {pandoc:?}"
    );
    assert_eq!(fs::read_to_string(&source).unwrap(), doc.to_json());

    let typst = lines(&tools.join("typst-args.txt"));
    assert_eq!(typst[0], "compile");
    assert_eq!(typst[1], "--format=pdf");
    assert_eq!(typst[2], format!("--root={}", staging.path().display()));
    assert_eq!(
        typst[3],
        format!("--font-path={}", ready.root().join("fonts").display())
    );
    assert_eq!(typst[4], "--ignore-system-fonts");
    assert!(typst[5].starts_with("--package-path="));
    assert!(typst[6].starts_with("--package-cache-path="));
    assert_eq!(typst[7], source.display().to_string());
    assert_eq!(typst.len(), 9);
    assert!(typst[8].contains(".pica-") && typst[8].ends_with("文档 一.pdf"));
    assert_ne!(Path::new(&typst[8]), output);

    assert_eq!(fs::read(&output).unwrap(), b"%PDF-fake");
    assert_eq!(files_in(out.path()), ["文档 一.pdf"]);
}

#[test]
fn both_children_get_an_empty_private_environment() {
    let fake = FakeRuntime::recording().unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let out = TempDir::new().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.pdf");
    run_export(&ready, &request(&doc, &output, ExportFormat::Pdf)).unwrap();
    let real_home = std::env::var_os("HOME").unwrap_or_default();

    // The second tool overwrote env.txt; run Pandoc alone for its own.
    let typst_env = lines(&tools.join("env.txt"));
    let html = out.path().join("a.html");
    run_export(&ready, &request(&doc, &html, ExportFormat::Html)).unwrap();
    let pandoc_env = lines(&tools.join("env.txt"));

    for (name, env, typst) in [("typst", typst_env, true), ("pandoc", pandoc_env, false)] {
        let get = |key: &str| {
            env.iter()
                .find_map(|line| line.strip_prefix(&format!("{key}=")).map(str::to_owned))
        };
        let keys: Vec<&str> = env
            .iter()
            .filter_map(|line| line.split_once('=').map(|(key, _)| key))
            .collect();
        for key in &keys {
            let allowed = [
                "HOME",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "TMPDIR",
                "TEMP",
                "TMP",
                "PATH",
                "LANG",
                "TYPST_PACKAGE_PATH",
                "TYPST_PACKAGE_CACHE_PATH",
                "HTTPS_PROXY",
                "HTTP_PROXY",
                "ALL_PROXY",
                // Added by `/usr/bin/env` and the shell themselves.
                "PWD",
                "SHLVL",
                "_",
                "OLDPWD",
            ];
            assert!(allowed.contains(key), "{name} inherited {key}");
        }
        let home = get("HOME").unwrap();
        assert_ne!(home.as_bytes(), real_home.as_encoded_bytes(), "{name}");
        assert!(home.contains(".pica-export-env-"), "{name}: {home}");
        assert!(!Path::new(&home).starts_with(out.path()));
        assert_eq!(
            get("PATH").unwrap(),
            ready.root().join("bin").display().to_string()
        );
        assert_eq!(get("TYPST_PACKAGE_PATH").is_some(), typst, "{name}");
        assert_eq!(get("TYPST_PACKAGE_CACHE_PATH").is_some(), typst, "{name}");
        // Every child, Pandoc included, gets the dead proxy.
        for proxy in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            assert_eq!(get(proxy).unwrap(), "http://127.0.0.1:9", "{name}");
        }
        if typst {
            let packages = get("TYPST_PACKAGE_PATH").unwrap();
            let cache = get("TYPST_PACKAGE_CACHE_PATH").unwrap();
            assert_ne!(packages, cache);
            assert!(packages.contains(".pica-export-env-"));
        }
    }
    // Children run in a private empty directory, not next to the output.
    let cwd = fs::read_to_string(tools.join("cwd.txt")).unwrap();
    assert!(cwd.contains(".pica-export-env-"), "{cwd}");
}

#[test]
fn a_failing_typst_reports_itself_and_leaves_the_target_alone() {
    let fake = FakeRuntime::new(RECORDER, "echo 'error: file not found' >&2\nexit 1").unwrap();
    let ready = fake.ready().unwrap();
    let out = TempDir::new().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.pdf");
    fs::write(&output, "previous").unwrap();
    match run_export(&ready, &request(&doc, &output, ExportFormat::Pdf)) {
        Err(ExportError::Failed {
            tool,
            status,
            stderr,
        }) => {
            assert_eq!(tool, "typst");
            assert_eq!(status, Some(1));
            assert!(stderr.contains("file not found"), "{stderr}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous");
    assert_eq!(files_in(out.path()), ["a.pdf"]);
}

#[test]
fn a_failing_pandoc_stops_a_pdf_before_typst_starts() {
    let fake = FakeRuntime::new("echo bad >&2\nexit 4", TYPST_RECORDER).unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let out = TempDir::new().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.pdf");
    assert!(matches!(
        run_export(&ready, &request(&doc, &output, ExportFormat::Pdf)),
        Err(ExportError::Failed {
            tool: "pandoc",
            status: Some(4),
            ..
        })
    ));
    assert!(!tools.join("typst-args.txt").exists());
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn one_deadline_covers_both_pdf_stages() {
    let fake = FakeRuntime::new(
        "sleep 0.7\nout=\"\"\nfor a in \"$@\"; do case \"$a\" in --output=*) out=\"${a#--output=}\";; esac; done\ncat > \"$out\"",
        "exec sleep 30",
    ).unwrap();
    let ready = fake.ready().unwrap();
    let out = TempDir::new().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.pdf");
    let mut req = request(&doc, &output, ExportFormat::Pdf);
    req.timeout = Duration::from_millis(1500);
    let started = Instant::now();
    let result = run_export(&ready, &req);
    assert!(matches!(result, Err(ExportError::Timeout)), "{result:?}");
    assert!(started.elapsed() < 10 * SECOND, "typst got a fresh timeout");
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn a_tool_that_vanished_after_verification_is_a_runtime_error() {
    let fake = FakeRuntime::recording().unwrap();
    let ready = fake.ready().unwrap();
    fs::remove_file(fake.bin().join("pandoc")).unwrap();
    let out = TempDir::new().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    assert!(matches!(
        run_export(&ready, &request(&doc, &output, ExportFormat::Html)),
        Err(ExportError::RuntimeUnavailable { .. })
    ));
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn typst_shown_in_a_code_block_is_not_a_package_import() {
    let fake = FakeRuntime::new(
        r#"out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
cat > /dev/null
printf '```\n#import "@preview/cetz:0.3.0": canvas\n```\n' > "$out""#,
        TYPST_RECORDER,
    )
    .unwrap();
    let tools = fake.bin();
    let ready = fake.ready().unwrap();
    let out = TempDir::new().unwrap();
    let doc = document("```typst\n#import \"@preview/cetz:0.3.0\": canvas\n```\n");
    let json = doc.to_json();
    assert!(
        json.contains("CodeBlock") && !json.contains("\"RawBlock\""),
        "{json}"
    );
    let output = out.path().join("a.pdf");
    run_export(&ready, &request(&doc, &output, ExportFormat::Pdf)).unwrap();
    assert!(tools.join("typst-args.txt").exists());
    assert!(output.exists());
}

#[test]
fn the_converter_never_emits_raw_typst() {
    for markdown in [
        "```{=typst}\n#import \"@preview/a:1\"\n```\n",
        "`#import \"@preview/a:1\"`{=typst}\n",
    ] {
        assert!(
            !document(markdown)
                .to_json()
                .to_lowercase()
                .contains("[\"typst\","),
            "{markdown}"
        );
    }
}
