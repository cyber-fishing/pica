//! The binary's usage handling: help, unknown subcommands, exit codes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use std::process::Command;

fn pica(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pica"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn help_succeeds_and_lists_every_command() {
    let out = pica(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    for command in [
        "status", "open", "ui", "doc", "proposal", "call", "check", "format", "export", "search",
    ] {
        assert!(text.contains(command), "{text}");
    }
    assert!(
        !text.contains("\n  mcp "),
        "legacy mcp subcommand removed: {text}"
    );
}

#[test]
fn unknown_subcommand_is_a_usage_error() {
    let out = pica(&["frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
    assert!(out.stdout.is_empty());
}

#[test]
fn missing_subcommand_is_a_usage_error() {
    let out = pica(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
}

#[test]
fn runtime_errors_are_one_line_without_a_backtrace() {
    let out = pica(&["check", "--workspace", "/definitely/not/a/dir"]);
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8(out.stderr).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.starts_with("pica: "), "{text}");
}

#[test]
fn check_exit_code_one_when_errors_are_found() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad.md"), "```\nx\n").unwrap();
    let out = pica(&["check", "--workspace", dir.path().to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stdout).unwrap().contains("VMD001"));
}
