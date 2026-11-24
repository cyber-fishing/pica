//! `pica search`: literal, regex, whole word, limit, JSON shape, CJK.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{run, s, workspace};
use pica_cli::CliError;
use serde_json::Value;

fn fixture() -> tempfile::TempDir {
    workspace(&[
        ("a.md", b"Hello world\nhelloworld\nsay hello\n"),
        ("b/c.md", "你好,世界\n再见 hello\n".as_bytes()),
        ("note.txt", b"hello in a text file\n"),
    ])
}

#[test]
fn literal_search_is_case_insensitive_by_default() {
    let dir = fixture();
    let r = run(&["search", "hello", "--workspace", s(dir.path())]);
    let lines: Vec<_> = r.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "a.md:1: Hello world",
            "a.md:2: helloworld",
            "a.md:3: say hello",
            "b/c.md:2: 再见 hello"
        ]
    );
}

#[test]
fn case_sensitive_and_whole_word() {
    let dir = fixture();
    let r = run(&[
        "search",
        "hello",
        "--case-sensitive",
        "--workspace",
        s(dir.path()),
    ]);
    assert_eq!(r.stdout.lines().count(), 3);
    let r = run(&[
        "search",
        "hello",
        "--whole-word",
        "--workspace",
        s(dir.path()),
    ]);
    let lines: Vec<_> = r.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "a.md:1: Hello world",
            "a.md:3: say hello",
            "b/c.md:2: 再见 hello"
        ]
    );
}

#[test]
fn regex_search() {
    let dir = fixture();
    let r = run(&[
        "search",
        r"hello\w+",
        "--regex",
        "--workspace",
        s(dir.path()),
    ]);
    assert_eq!(r.stdout, "a.md:2: helloworld\n");
}

#[test]
fn invalid_regex_is_a_runtime_error() {
    let dir = fixture();
    let r = run(&["search", "(", "--regex", "--workspace", s(dir.path())]);
    assert!(matches!(r.result.unwrap_err(), CliError::Workspace(_)));
}

#[test]
fn limit_truncates() {
    let dir = fixture();
    let r = run(&[
        "search",
        "hello",
        "--limit",
        "2",
        "--format",
        "json",
        "--workspace",
        s(dir.path()),
    ]);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(json["hits"].as_array().unwrap().len(), 2);
    assert_eq!(json["truncated"], true);
}

#[test]
fn json_shape() {
    let dir = fixture();
    let r = run(&[
        "search",
        "hello",
        "--format",
        "json",
        "--workspace",
        s(dir.path()),
    ]);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(json["truncated"], false);
    assert_eq!(json["skipped"], serde_json::json!([]));
    let hit = &json["hits"][0];
    assert_eq!(hit["path"], "a.md");
    assert_eq!(hit["line"], 1);
    assert_eq!(hit["range"]["start"], 0);
    assert_eq!(hit["range"]["end"], 5);
    assert_eq!(hit["preview"], "Hello world");
}

#[test]
fn cjk_pattern_reports_byte_ranges() {
    let dir = fixture();
    let r = run(&[
        "search",
        "世界",
        "--format",
        "json",
        "--workspace",
        s(dir.path()),
    ]);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    let hit = &json["hits"][0];
    assert_eq!(hit["path"], "b/c.md");
    assert_eq!(hit["line"], 1);
    assert_eq!(hit["range"]["start"], 7);
    assert_eq!(hit["range"]["end"], 13);
    assert_eq!(hit["preview"], "你好,世界");
}
