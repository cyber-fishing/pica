//! `pica export`: the JSON AST and the missing-pandoc failure.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{run, s, workspace};
use pica_cli::CliError;
use serde_json::Value;

#[test]
fn json_goes_to_stdout() {
    let dir = workspace(&[("a.md", "# 标题\n\n你好 *world*\n".as_bytes())]);
    let input = dir.path().join("a.md");
    let r = run(&["export", s(&input), "--to", "json"]);
    r.result.unwrap();
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert!(json.get("pandoc-api-version").is_some());
    assert!(!json["blocks"].as_array().unwrap().is_empty());
    assert_eq!(r.stdout.lines().count(), 1);
}

#[test]
fn json_to_a_file_leaves_stdout_empty() {
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("out.json");
    let r = run(&["export", s(&input), "--to", "json", "-o", s(&output)]);
    r.result.unwrap();
    assert_eq!(r.stdout, "");
    let json: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert!(json.get("blocks").is_some());
}

#[test]
fn missing_pandoc_is_a_helpful_runtime_error() {
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("a.html");
    let missing = dir.path().join("no-such-pandoc");
    let r = run(&[
        "export",
        s(&input),
        "--to",
        "html",
        "-o",
        s(&output),
        "--pandoc",
        s(&missing),
    ]);
    let error = r.result.unwrap_err();
    assert!(matches!(error, CliError::Export(_)));
    assert!(error.one_line().contains("--pandoc"), "{error}");
    assert!(error.one_line().contains("PANDOC"), "{error}");
    assert!(!output.exists());
}

#[test]
fn other_formats_need_an_output_path() {
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let r = run(&["export", s(&input), "--to", "docx"]);
    let error = r.result.unwrap_err();
    assert!(error.one_line().contains("--output"), "{error}");
}

#[test]
fn unreadable_input_is_a_runtime_error() {
    let dir = workspace(&[]);
    let input = dir.path().join("none.md");
    let r = run(&["export", s(&input), "--to", "json"]);
    assert!(matches!(r.result.unwrap_err(), CliError::Io { .. }));
}
