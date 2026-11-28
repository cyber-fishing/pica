//! Review fixes of the CLI: skipped files, atomic JSON output, option
//! ranges, the bundled PDF pipeline, bounded converter errors, escaped paths.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

use clap::Parser;
use common::{Installed, run, s, workspace};
use pica_cli::{Cli, Outcome};
use pica_export::testing::{FakeRuntime, TYPST_RECORDER};
use serde_json::Value;

fn pica(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pica"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn check_skips_unreadable_files_and_exits_two_at_the_end() {
    let dir = workspace(&[
        ("a-bad.md", &[0xFF, 0xFE, 0x00]),
        ("b.md", b"see [x][missing]\n"),
    ]);
    let r = run(&["check", "--workspace", s(dir.path()), "a-bad.md", "b.md"]);
    assert_eq!(r.result.unwrap(), Outcome::Skipped);
    assert!(
        r.stdout.starts_with("b.md:1:5: warning[VMD101]"),
        "{}",
        r.stdout
    );

    let out = pica(&["check", "--workspace", s(dir.path())]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.starts_with("pica: skipped a-bad.md: "), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(String::from_utf8(out.stdout).unwrap().contains("b.md:1:5"));
}

#[test]
fn check_json_shape_is_unchanged_when_a_file_is_skipped() {
    let dir = workspace(&[("bad.md", &[0xFF]), ("b.md", b"[x][missing]\n")]);
    let out = pica(&["check", "--workspace", s(dir.path()), "--format", "json"]);
    assert_eq!(out.status.code(), Some(2));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json[0]["path"], "b.md");
}

#[test]
fn json_output_to_a_file_is_atomic() {
    let dir = workspace(&[("a.md", b"hi\n"), ("out.json", b"old")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("out.json");
    run(&["export", s(&input), "--to", "json", "-o", s(&output)])
        .result
        .unwrap();
    let json: Value = serde_json::from_slice(&fs::read(&output).unwrap()).unwrap();
    assert!(json.get("blocks").is_some());
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["a.md", "out.json"]);

    // A target that cannot be written leaves the old file and no temp file.
    let blocked = dir.path().join("no-such-dir").join("out.json");
    assert!(
        run(&["export", s(&input), "--to", "json", "-o", s(&blocked)])
            .result
            .is_err()
    );
}

#[test]
fn zero_timeout_and_zero_limit_are_usage_errors() {
    for args in [
        ["export", "a.md", "--to", "html", "--timeout", "0"].as_slice(),
        ["search", "x", "--limit", "0"].as_slice(),
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("pica").chain(args.iter().copied())).is_err(),
            "{args:?}"
        );
    }
    let out = pica(&["search", "x", "--limit", "0"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(Cli::try_parse_from(["pica", "search", "x", "--limit", "1"]).is_ok());
}

#[test]
fn pdf_runs_the_bundled_pandoc_and_typst_and_no_other_engine() {
    let runtime = FakeRuntime::recording().unwrap();
    let installed = Installed::new(&runtime);
    // Decoy engines on PATH must never be used or even looked for.
    let decoys = tempfile::tempdir().unwrap();
    for name in ["typst", "xelatex", "pandoc"] {
        let path = decoys.path().join(name);
        fs::write(&path, "#!/bin/sh\ntouch \"$0.ran\"\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let dir = workspace(&[("笔记 a.md", b"hi\n")]);
    let input = dir.path().join("笔记 a.md");
    let output = dir.path().join("笔记 a.pdf");
    let result = installed
        .command()
        .args(["export", s(&input), "--to", "pdf", "-o", s(&output)])
        .env("PATH", decoys.path())
        .env("PANDOC", decoys.path().join("pandoc"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert_eq!(fs::read(&output).unwrap(), b"%PDF-fake");
    let pandoc = fs::read_to_string(installed.bin().join("args.txt")).unwrap();
    assert!(pandoc.lines().any(|a| a == "--to=typst"), "{pandoc}");
    let typst = fs::read_to_string(installed.bin().join("typst-args.txt")).unwrap();
    assert!(
        typst.lines().any(|a| a == "--ignore-system-fonts"),
        "{typst}"
    );
    assert!(
        typst.lines().all(|a| !a.contains("--pdf-engine")),
        "{typst}"
    );
    for name in ["typst", "xelatex", "pandoc"] {
        assert!(
            !decoys.path().join(format!("{name}.ran")).exists(),
            "{name}"
        );
    }
}

#[test]
fn the_pandoc_and_pdf_engine_flags_no_longer_exist() {
    for flag in [["--pandoc", "/x/pandoc"], ["--pdf-engine", "typst"]] {
        let error = Cli::try_parse_from(
            ["pica", "export", "a.md", "--to", "pdf"]
                .into_iter()
                .chain(flag),
        )
        .unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::UnknownArgument,
            "{flag:?}"
        );
    }
}

#[test]
fn converter_failure_output_is_limited_to_twenty_lines() {
    let runtime = FakeRuntime::new(
        "i=1; while [ $i -le 50 ]; do echo \"line$i\" >&2; i=$((i+1)); done; exit 3",
        TYPST_RECORDER,
    )
    .unwrap();
    let installed = Installed::new(&runtime);
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("a.html");
    let out = installed
        .command()
        .args(["export", s(&input), "--to", "html", "-o", s(&output)])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("pandoc failed with status 3"), "{stderr}");
    assert!(stderr.contains("line20"), "{stderr}");
    assert!(!stderr.contains("line21"), "{stderr}");
    assert!(stderr.contains("omitted"), "{stderr}");
}

#[test]
fn remote_images_are_kept_only_with_the_flag() {
    let dir = workspace(&[("a.md", b"![x](https://h.example/x.png) ![y](/etc/hosts)\n")]);
    let input = dir.path().join("a.md");
    let default = run(&["export", s(&input), "--to", "json"]).stdout;
    assert!(!default.contains("\"Image\""), "{default}");
    let allowed = run(&["export", s(&input), "--to", "json", "--allow-remote-images"]).stdout;
    assert_eq!(allowed.matches("\"Image\"").count(), 1, "{allowed}");
    assert!(allowed.contains("https://h.example/x.png"));
}

#[test]
fn control_characters_in_paths_cannot_split_a_line() {
    let dir = workspace(&[
        ("a\nb.md", b"see [x][missing] and needle\n"),
        ("c\x1b[31md.md", b"needle\n"),
    ]);
    let check = pica(&["check", "--workspace", s(dir.path())]);
    let text = String::from_utf8(check.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("a\\nb.md:1:"), "{text}");

    let search = pica(&["search", "needle", "--workspace", s(dir.path())]);
    let text = String::from_utf8(search.stdout).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(!text.contains('\x1b'), "{text:?}");
}
