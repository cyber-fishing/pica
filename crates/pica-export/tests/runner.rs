//! The pandoc runner, driven by small fake `pandoc` shell scripts. The tests
//! run those scripts; they never need a real pandoc.
#![cfg(unix)]
// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use pica_export::{
    AstOptions, CancelToken, ExecutableProblem, ExportError, ExportFormat, ExportRequest,
    PandocDocument, PandocInfo, PandocLocator, PandocSource, PandocVersion, PdfEngine, probe,
    run_export, stage_export, to_pandoc,
};
use pica_markdown::{DialectFlags, SyntaxTree};
use tempfile::TempDir;

const SECOND: Duration = Duration::from_secs(1);

/// Writes an executable script called `name` into `dir`.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn document(markdown: &str) -> PandocDocument {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    to_pandoc(&tree, markdown, &AstOptions::default())
}

fn info(path: &Path) -> PandocInfo {
    PandocInfo {
        path: path.to_path_buf(),
        version: PandocVersion {
            major: 3,
            minor: 1,
            patch: 9,
        },
    }
}

/// A script that records its arguments (one per line) and its stdin copy,
/// then writes stdin to the `--output=` path.
const RECORDER: &str = r#"d="$(dirname "$0")"
: > "$d/args.txt"
for a in "$@"; do printf '%s\n' "$a" >> "$d/args.txt"; done
out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
cat > "$out""#;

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
        pdf_engine: None,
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

// --- locating ------------------------------------------------------------

#[test]
fn locate_order_is_configured_then_env_then_path() {
    let configured_dir = TempDir::new().unwrap();
    let env_dir = TempDir::new().unwrap();
    let path_dir = TempDir::new().unwrap();
    let configured = script(configured_dir.path(), "mypandoc", "exit 0");
    let from_env = script(env_dir.path(), "envpandoc", "exit 0");
    let on_path = script(path_dir.path(), "pandoc", "exit 0");
    let search_path = std::env::join_paths([path_dir.path()]).unwrap();

    let locator = PandocLocator {
        configured: Some(configured.clone()),
    };
    assert_eq!(
        locator
            .locate_with(Some(from_env.as_os_str()), Some(&search_path))
            .unwrap(),
        configured
    );
    assert_eq!(
        locator
            .locate_detailed_with(Some(from_env.as_os_str()), Some(&search_path))
            .unwrap()
            .source,
        PandocSource::Setting
    );
    let unconfigured = PandocLocator::default();
    assert_eq!(
        unconfigured
            .locate_detailed_with(Some(from_env.as_os_str()), Some(&search_path))
            .unwrap()
            .source,
        PandocSource::Environment
    );
    assert_eq!(
        unconfigured
            .locate_with(Some(from_env.as_os_str()), Some(&search_path))
            .unwrap(),
        from_env
    );
    assert_eq!(
        unconfigured
            .locate_detailed_with(None, Some(&search_path))
            .unwrap()
            .source,
        PandocSource::Path
    );
    assert_eq!(
        unconfigured.locate_with(None, Some(&search_path)).unwrap(),
        on_path
    );
    assert_eq!(
        unconfigured
            .locate_with(Some(OsStr::new("")), Some(&search_path))
            .unwrap(),
        on_path
    );
}

#[test]
fn invalid_configured_paths_fall_back_but_invalid_env_does_not() {
    let dir = TempDir::new().unwrap();
    let on_path = script(dir.path(), "pandoc", "exit 0");
    let search_path = std::env::join_paths([dir.path()]).unwrap();
    for configured in [dir.path().join("nope"), dir.path().to_path_buf()] {
        let locator = PandocLocator {
            configured: Some(configured.clone()),
        };
        assert_eq!(
            locator.locate_with(None, Some(&search_path)).unwrap(),
            on_path
        );
        let detailed = locator
            .locate_detailed_with_fallback_dirs(None, Some(&search_path), &[])
            .unwrap();
        assert_eq!(detailed.source, PandocSource::Path);
        assert_eq!(
            detailed.ignored_configured.unwrap().path,
            configured,
            "the rejected setting stays visible"
        );
        assert!(matches!(
            locator.locate_detailed_with_fallback_dirs(
                Some(dir.path().join("missing-env").as_os_str()),
                None,
                &[],
            ),
            Err(ExportError::PandocNotFound)
        ));
    }
    // Without the executable bit a PATH entry does not count.
    fs::set_permissions(&on_path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        PandocLocator::default().locate_with_fallback_dirs(None, Some(&search_path), &[]),
        Err(ExportError::PandocNotFound)
    ));
    assert!(matches!(
        PandocLocator::default().locate_with_fallback_dirs(None, None, &[]),
        Err(ExportError::PandocNotFound)
    ));
    let missing = PandocLocator {
        configured: Some(dir.path().join("nope")),
    };
    assert!(matches!(
        missing.locate_detailed_with_fallback_dirs(None, None, &[]),
        Err(ExportError::PandocNotFound)
    ));
    assert_eq!(
        pica_export::validate_executable(&on_path)
            .unwrap_err()
            .problem,
        ExecutableProblem::NotExecutable
    );
}

#[test]
fn locate_searches_explicit_fallback_dirs_after_path() {
    let path_dir = TempDir::new().unwrap();
    let fallback_dir = TempDir::new().unwrap();
    let on_path = script(path_dir.path(), "pandoc", "exit 0");
    let fallback = script(fallback_dir.path(), "pandoc", "exit 0");
    let search_path = std::env::join_paths([path_dir.path()]).unwrap();
    let fallbacks = [fallback_dir.path().to_path_buf()];
    assert_eq!(
        PandocLocator::default()
            .locate_with_fallback_dirs(None, Some(&search_path), &fallbacks)
            .unwrap(),
        on_path
    );
    fs::remove_file(&on_path).unwrap();
    assert_eq!(
        PandocLocator::default()
            .locate_with_fallback_dirs(None, Some(&search_path), &fallbacks)
            .unwrap(),
        fallback
    );
    fs::set_permissions(&fallback, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        PandocLocator::default().locate_with_fallback_dirs(None, Some(&search_path), &fallbacks,),
        Err(ExportError::PandocNotFound)
    ));
}

#[test]
fn user_level_fallbacks_find_pandoc_and_pdf_engines_with_a_minimal_path() {
    let home = TempDir::new().unwrap();
    let bin = home.path().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let pandoc = script(&bin, "pandoc", "exit 0");
    script(&bin, "typst", "exit 0");
    let empty_path = std::env::join_paths(Vec::<&Path>::new()).unwrap();
    let fallbacks = pica_export::fallback_dirs_for_home(Some(home.path().as_os_str()));
    let fallbacks = &fallbacks[..4];
    let located = PandocLocator::default()
        .locate_detailed_with_fallback_dirs(None, Some(&empty_path), fallbacks)
        .unwrap();
    assert_eq!(located.path, pandoc);
    assert_eq!(located.source, PandocSource::Fallback);
    assert_eq!(
        PdfEngine::available_with_fallback_dirs(&empty_path, fallbacks),
        [PdfEngine::Typst]
    );
}

/// `locate()` reads the process environment; the environment of this test
/// process is never modified, a child copy of the test binary is started with
/// the variables set instead.
#[test]
fn locate_reads_the_process_environment() {
    const MARKER: &str = "PICA_EXPORT_LOCATE_CHILD";
    if let Some(expected) = std::env::var_os("PICA_EXPORT_EXPECT") {
        assert_eq!(
            PandocLocator::default().locate().unwrap(),
            PathBuf::from(expected)
        );
        return;
    }
    let env_dir = TempDir::new().unwrap();
    let path_dir = TempDir::new().unwrap();
    let from_env = script(env_dir.path(), "envpandoc", "exit 0");
    let on_path = script(path_dir.path(), "pandoc", "exit 0");
    let run_child = |pandoc_var: Option<&Path>, expected: &Path| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "locate_reads_the_process_environment",
                "--nocapture",
            ])
            .env(MARKER, "1")
            .env("PICA_EXPORT_EXPECT", expected)
            .env("PATH", path_dir.path());
        match pandoc_var {
            Some(path) => command.env("PANDOC", path),
            None => command.env_remove("PANDOC"),
        };
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_child(Some(&from_env), &from_env);
    run_child(None, &on_path);
}

// --- probing -------------------------------------------------------------

#[test]
fn probe_accepts_pandoc_3_and_parses_the_version() {
    let dir = TempDir::new().unwrap();
    let fake = script(
        dir.path(),
        "pandoc",
        "echo 'pandoc 3.1.9'; echo 'Features: +server'",
    );
    let found = probe(&fake, 30 * SECOND).unwrap();
    assert_eq!(found.path, fake);
    assert_eq!(
        found.version,
        PandocVersion {
            major: 3,
            minor: 1,
            patch: 9
        }
    );
    let short = script(dir.path(), "pandoc2", "echo 'pandoc 3.2'");
    assert_eq!(
        probe(&short, 30 * SECOND).unwrap().version.to_string(),
        "3.2.0"
    );
    let nightly = script(dir.path(), "pandoc3", "echo 'pandoc 4.0.1-nightly'");
    assert_eq!(probe(&nightly, 30 * SECOND).unwrap().version.major, 4);
}

#[test]
fn probe_rejects_pandoc_2_and_garbage() {
    let dir = TempDir::new().unwrap();
    let old = script(dir.path(), "old", "echo 'pandoc 2.19.2'");
    match probe(&old, 30 * SECOND) {
        Err(ExportError::UnsupportedVersion { found }) => assert_eq!(found, "2.19.2"),
        other => panic!("{other:?}"),
    }
    for (name, body) in [
        ("garbage", "echo 'hello world'"),
        ("silent", "exit 0"),
        ("notnumber", "echo 'pandoc latest'"),
        ("other", "echo 'typst 3.0.0'"),
    ] {
        let fake = script(dir.path(), name, body);
        assert!(
            matches!(
                probe(&fake, 30 * SECOND),
                Err(ExportError::UnsupportedVersion { .. })
            ),
            "{name}"
        );
    }
}

#[test]
fn probe_reports_missing_and_hanging_executables() {
    let dir = TempDir::new().unwrap();
    assert!(matches!(
        probe(&dir.path().join("absent"), SECOND),
        Err(ExportError::PandocNotFound)
    ));
    let hang = script(dir.path(), "hang", "exec sleep 30");
    let started = Instant::now();
    assert!(matches!(
        probe(&hang, Duration::from_millis(200)),
        Err(ExportError::Timeout)
    ));
    assert!(started.elapsed() < 10 * SECOND);
}

// --- running -------------------------------------------------------------

#[test]
fn passes_an_exact_argument_array_and_streams_json_on_stdin() {
    let tools = TempDir::new().unwrap();
    let out_root = TempDir::new().unwrap();
    let out_dir = out_root.path().join("out dir");
    fs::create_dir(&out_dir).unwrap();
    let output = out_dir.join("my file.html");
    let fake = script(tools.path(), "pandoc", RECORDER);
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
    run_export(&info(&fake), &req).unwrap();

    let args = fs::read_to_string(tools.path().join("args.txt")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args.len(), 10, "{args:?}");
    assert_eq!(args[0], "--from=json");
    assert_eq!(args[1], "--to=html5");
    let temp = args[2].strip_prefix("--output=").unwrap();
    assert!(temp.starts_with(out_dir.to_str().unwrap()), "{temp}");
    assert!(temp.ends_with("my file.html"), "{temp}");
    assert_ne!(Path::new(temp), output);
    assert_eq!(args[3], "--standalone");
    assert_eq!(args[4], "--resource-path=/res one:/two");
    assert_eq!(args[5], "--css=/themes/dark.css");
    assert_eq!(args[6], "--css=/two/print.css");
    assert_eq!(args[7], "--embed-resources");
    assert_eq!(args[8], "--metadata=title=A \"quoted\" title");
    assert_eq!(
        args[9],
        "--metadata=evil=$(touch pwned); `touch pwned`; & | > x"
    );

    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
    assert_eq!(files_in(&out_dir), ["my file.html"]);
    assert!(!Path::new("pwned").exists());
    assert!(!out_dir.join("pwned").exists());
    assert!(!tools.path().join("pwned").exists());
}

#[test]
fn staged_export_leaves_the_target_untouched_before_publish() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("# 新内容 中文\n");
    let output = out.path().join("笔记 📄.html");
    fs::write(&output, "原始内容").unwrap();

    let staged = stage_export(&info(&fake), &request(&doc, &output, ExportFormat::Html)).unwrap();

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
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", "cat > /dev/null\nexit 0");
    let doc = document("# untouched\n");
    let output = out.path().join("existing.html");
    fs::write(&output, "previous output").unwrap();

    let error = stage_export(&info(&fake), &request(&doc, &output, ExportFormat::Html))
        .expect_err("a missing Pandoc output must fail");

    assert!(matches!(error, ExportError::Io { .. }), "{error:?}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");
    assert_eq!(files_in(out.path()), ["existing.html"]);
}

#[test]
fn publish_new_refuses_an_existing_target_without_changing_it() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("replacement\n");
    let output = out.path().join("现有文档.html");
    let original = b"original bytes: \x00\xff";
    fs::write(&output, original).unwrap();

    let staged = stage_export(&info(&fake), &request(&doc, &output, ExportFormat::Html)).unwrap();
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
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("replacement\n");
    let output = out.path().join("a.html");
    fs::write(&output, "previous output").unwrap();

    stage_export(&info(&fake), &request(&doc, &output, ExportFormat::Html))
        .unwrap()
        .publish()
        .unwrap();

    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
    assert_eq!(files_in(out.path()), ["a.html"]);
}

#[test]
fn publish_new_creates_a_missing_target() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("new output\n");
    let output = out.path().join("新文档.html");

    stage_export(&info(&fake), &request(&doc, &output, ExportFormat::Html))
        .unwrap()
        .publish_new()
        .unwrap();

    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
    assert_eq!(files_in(out.path()), ["新文档.html"]);
}

#[test]
fn pdf_passes_the_engine_and_other_formats_do_not() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("x\n");
    let pdf_output = out.path().join("a.pdf");
    let mut req = request(&doc, &pdf_output, ExportFormat::Pdf);
    req.pdf_engine = Some(PdfEngine::Typst);
    run_export(&info(&fake), &req).unwrap();
    let args = fs::read_to_string(tools.path().join("args.txt")).unwrap();
    assert!(args.lines().any(|line| line == "--to=pdf"));
    assert!(args.lines().any(|line| line == "--pdf-engine=typst"));
    assert!(pdf_output.is_file());

    let docx_output = out.path().join("a.docx");
    let mut req = request(&doc, &docx_output, ExportFormat::Docx);
    req.pdf_engine = Some(PdfEngine::Typst);
    run_export(&info(&fake), &req).unwrap();
    let args = fs::read_to_string(tools.path().join("args.txt")).unwrap();
    assert!(args.lines().any(|line| line == "--to=docx"));
    assert!(!args.contains("--pdf-engine"));
}

#[test]
fn pdf_without_an_engine_fails_before_spawning() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("x\n");
    let output = out.path().join("a.pdf");
    let result = run_export(&info(&fake), &request(&doc, &output, ExportFormat::Pdf));
    assert!(matches!(result, Err(ExportError::NoPdfEngine)));
    assert!(!tools.path().join("args.txt").exists());
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn metadata_that_cannot_be_an_argument_is_rejected() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", RECORDER);
    let doc = document("x\n");
    let output = out.path().join("a.html");
    for key in ["", "a=b"] {
        let metadata = [(key.to_owned(), "v".to_owned())];
        let mut req = request(&doc, &output, ExportFormat::Html);
        req.metadata = &metadata;
        assert!(matches!(
            run_export(&info(&fake), &req),
            Err(ExportError::Io { .. })
        ));
    }
    assert!(!tools.path().join("args.txt").exists());
}

#[test]
fn nonzero_exit_reports_status_and_stderr_and_leaves_no_files() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(
        tools.path(),
        "pandoc",
        r#"out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
echo partial > "$out"
echo "boom: bad thing" >&2
exit 3"#,
    );
    let doc = document("x\n");
    let output = out.path().join("a.html");
    fs::write(&output, "previous good output").unwrap();
    match run_export(&info(&fake), &request(&doc, &output, ExportFormat::Html)) {
        Err(ExportError::Failed { status, stderr }) => {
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
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(
        tools.path(),
        "pandoc",
        "head -c 300000 /dev/zero | tr '\\0' 'e' >&2\nexit 1",
    );
    let doc = document("x\n");
    let output = out.path().join("a.html");
    match run_export(&info(&fake), &request(&doc, &output, ExportFormat::Html)) {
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
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", HANG);
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.timeout = Duration::from_millis(1500);
    // On a busy machine the first exec of a fresh script can take longer than
    // the timeout; retry until the script has actually started once.
    let started = Instant::now();
    for _ in 0..10 {
        let result = run_export(&info(&fake), &req);
        assert!(matches!(result, Err(ExportError::Timeout)), "{result:?}");
        if tools.path().join("pid").exists() {
            break;
        }
    }
    assert!(started.elapsed() < 30 * SECOND);
    assert_process_gone(tools.path());
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn cancellation_kills_the_child_and_leaves_no_files() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", HANG);
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let token = CancelToken::new();
    let remote = token.clone();
    let pid_file = tools.path().join("pid");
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
    let result = run_export(&info(&fake), &req);
    canceller.join().unwrap();
    assert!(matches!(result, Err(ExportError::Cancelled)), "{result:?}");
    assert!(started.elapsed() < 10 * SECOND);
    assert!(token.is_cancelled());
    assert_process_gone(tools.path());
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
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", SPAWNS_WRITER);
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.timeout = Duration::from_millis(1500);
    for _ in 0..10 {
        let result = run_export(&info(&fake), &req);
        assert!(matches!(result, Err(ExportError::Timeout)), "{result:?}");
        if tools.path().join("gpid").exists() {
            break;
        }
    }
    let gpid = tools.path().join("gpid");
    assert!(gpid.exists(), "the fake pandoc never started its writer");
    assert!(!pid_alive(&gpid), "the grandchild survived the timeout");
    // A surviving writer would recreate the temp file; give it time to.
    std::thread::sleep(Duration::from_millis(300));
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn cancellation_kills_grandchildren() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", SPAWNS_WRITER);
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let token = CancelToken::new();
    let remote = token.clone();
    let gpid = tools.path().join("gpid");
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
    let result = run_export(&info(&fake), &req);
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
fn tex_file_access_is_restricted_through_the_environment() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let body = format!(
        "printf '%s %s' \"$openin_any\" \"$openout_any\" > \"$(dirname \"$0\")/env.txt\"\n{RECORDER}"
    );
    let fake = script(tools.path(), "pandoc", &body);
    let doc = document("x\n");
    let output = out.path().join("a.pdf");
    run_export(&info(&fake), &request(&doc, &output, ExportFormat::Html)).unwrap();
    assert_eq!(
        fs::read_to_string(tools.path().join("env.txt")).unwrap(),
        "p p"
    );
}

#[test]
fn an_already_cancelled_token_prevents_the_spawn() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", HANG);
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let token = CancelToken::new();
    token.cancel();
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.cancel = Some(&token);
    assert!(matches!(
        run_export(&info(&fake), &req),
        Err(ExportError::Cancelled)
    ));
    assert!(!tools.path().join("pid").exists());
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
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(
        tools.path(),
        "pandoc",
        r#"out=""
for a in "$@"; do case "$a" in --output=*) out="${a#--output=}";; esac; done
sleep 1
cat > "$out""#,
    );
    let doc = big_document();
    let output = out.path().join("a.html");
    // A deadlock never finishes, so a generous budget still catches one
    // while leaving room for a loaded machine to stream 5 MB.
    let request = ExportRequest {
        timeout: 120 * SECOND,
        ..request(&doc, &output, ExportFormat::Html)
    };
    run_export(&info(&fake), &request).unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), doc.to_json());
}

#[test]
fn a_child_that_never_reads_a_large_document_still_times_out() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", HANG);
    let doc = big_document();
    let output = out.path().join("a.html");
    let mut req = request(&doc, &output, ExportFormat::Html);
    req.timeout = Duration::from_millis(400);
    assert!(matches!(
        run_export(&info(&fake), &req),
        Err(ExportError::Timeout)
    ));
    assert!(files_in(out.path()).is_empty());
}

#[test]
fn a_child_that_exits_without_reading_stdin_is_not_an_io_error() {
    let tools = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let fake = script(tools.path(), "pandoc", "echo nope >&2\nexit 2");
    let doc = big_document();
    let output = out.path().join("a.html");
    assert!(matches!(
        run_export(&info(&fake), &request(&doc, &output, ExportFormat::Html)),
        Err(ExportError::Failed {
            status: Some(2),
            ..
        })
    ));
}

#[test]
fn a_missing_pandoc_is_reported_as_not_found() {
    let out = TempDir::new().unwrap();
    let doc = document("x\n");
    let output = out.path().join("a.html");
    let ghost = info(&out.path().join("no-such-pandoc"));
    assert!(matches!(
        run_export(&ghost, &request(&doc, &output, ExportFormat::Html)),
        Err(ExportError::PandocNotFound)
    ));
    assert!(files_in(out.path()).is_empty());
}

// --- formats and engines ---------------------------------------------------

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

#[test]
fn pdf_engine_detection_follows_the_preference_order() {
    let dir = TempDir::new().unwrap();
    let search = std::env::join_paths([dir.path()]).unwrap();
    let detect = || PdfEngine::detect_with_fallback_dirs(&search, &[]);
    assert_eq!(detect(), None);
    script(dir.path(), "weasyprint", "exit 0");
    assert_eq!(detect(), Some(PdfEngine::Weasyprint));
    script(dir.path(), "xelatex", "exit 0");
    assert_eq!(detect(), Some(PdfEngine::Xelatex));
    script(dir.path(), "lualatex", "exit 0");
    assert_eq!(detect(), Some(PdfEngine::Xelatex));
    script(dir.path(), "typst", "exit 0");
    assert_eq!(detect(), Some(PdfEngine::Typst));
    assert_eq!(
        PdfEngine::available_with_fallback_dirs(&search, &[]),
        [
            PdfEngine::Typst,
            PdfEngine::Xelatex,
            PdfEngine::Lualatex,
            PdfEngine::Weasyprint,
        ]
    );

    let lua_dir = TempDir::new().unwrap();
    let lua_search = std::env::join_paths([lua_dir.path()]).unwrap();
    script(lua_dir.path(), "weasyprint", "exit 0");
    script(lua_dir.path(), "lualatex", "exit 0");
    assert_eq!(
        PdfEngine::detect_with_fallback_dirs(&lua_search, &[]),
        Some(PdfEngine::Lualatex)
    );
    assert_eq!(PdfEngine::Lualatex.executable_name(), "lualatex");
}

#[test]
fn pdf_engine_detection_uses_explicit_fallback_dirs() {
    let path_dir = TempDir::new().unwrap();
    let fallback_dir = TempDir::new().unwrap();
    let search = std::env::join_paths([path_dir.path()]).unwrap();
    let fallbacks = [fallback_dir.path().to_path_buf()];
    let engine = script(fallback_dir.path(), "weasyprint", "exit 0");
    assert_eq!(
        PdfEngine::detect_with_fallback_dirs(&search, &fallbacks),
        Some(PdfEngine::Weasyprint)
    );
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        PdfEngine::detect_with_fallback_dirs(&search, &fallbacks),
        None
    );
}
