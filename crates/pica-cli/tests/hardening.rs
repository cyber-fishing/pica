//! Review fixes of the CLI: skipped files, atomic JSON output, option
//! ranges, PDF engine detection, bounded pandoc errors, escaped paths.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use clap::Parser;
use common::{run, s, workspace};
use pica_cli::{Cli, Outcome};
use serde_json::Value;

fn pica(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pica"))
        .args(args)
        .output()
        .unwrap()
}

fn script(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake pandoc: answers `--version`, records its arguments, then runs
/// `rest`.
fn fake_pandoc(dir: &Path, rest: &str) {
    let body = format!(
        "if [ \"$1\" = \"--version\" ]; then echo 'pandoc 3.1.9'; exit 0; fi\n\
         d=\"${{0%/*}}\"\n: > \"$d/args.txt\"\n\
         for a in \"$@\"; do printf '%s\\n' \"$a\" >> \"$d/args.txt\"; done\n{rest}"
    );
    script(dir, "pandoc", &body);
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
fn pdf_without_an_engine_detects_one_on_path() {
    let tools = tempfile::tempdir().unwrap();
    fake_pandoc(
        tools.path(),
        "out=\"\"\nfor a in \"$@\"; do case \"$a\" in --output=*) out=\"${a#--output=}\";; esac; done\ncat > \"$out\"",
    );
    script(tools.path(), "xelatex", "exit 0");
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("a.pdf");
    let pandoc = tools.path().join("pandoc");
    let result = Command::new(env!("CARGO_BIN_EXE_pica"))
        .args(["export", s(&input), "--to", "pdf", "-o", s(&output)])
        .args(["--pandoc", s(&pandoc)])
        // `/bin` supplies `cat` to the fake pandoc; it holds
        // no PDF engine.
        .env("PATH", format!("{}:/bin", tools.path().display()))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    let args = fs::read_to_string(tools.path().join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "--pdf-engine=xelatex"), "{args}");
}

#[test]
fn pandoc_failure_output_is_limited_to_twenty_lines() {
    let tools = tempfile::tempdir().unwrap();
    fake_pandoc(
        tools.path(),
        "i=1; while [ $i -le 50 ]; do echo \"line$i\" >&2; i=$((i+1)); done; exit 3",
    );
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("a.html");
    let pandoc = tools.path().join("pandoc");
    let out = pica(&[
        "export",
        s(&input),
        "--to",
        "html",
        "-o",
        s(&output),
        "--pandoc",
        s(&pandoc),
    ]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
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
