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

#[test]
fn a_complete_search_exits_zero_and_a_truncated_one_exits_three() {
    let dir = fixture();
    let complete = run(&["search", "hello", "--workspace", s(dir.path())]);
    assert_eq!(complete.result.unwrap(), pica_cli::Outcome::Success);

    for format in ["text", "json"] {
        let cut = run(&[
            "search",
            "hello",
            "--limit",
            "2",
            "--format",
            format,
            "--workspace",
            s(dir.path()),
        ]);
        assert!(!cut.stdout.is_empty());
        assert_eq!(cut.result.unwrap(), pica_cli::Outcome::Incomplete);
    }
    assert_eq!(
        pica_cli::Outcome::Incomplete.exit_code(),
        std::process::ExitCode::from(3)
    );
}

#[cfg(unix)]
#[test]
fn skipped_files_make_the_search_incomplete_and_stay_listed() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture();
    let locked = dir.path().join("锁 住.md");
    std::fs::write(&locked, "hello\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        return; // running as a user that ignores file modes
    }
    let r = run(&[
        "search",
        "hello",
        "--format",
        "json",
        "--workspace",
        s(dir.path()),
    ]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(json["skipped"], serde_json::json!(["锁 住.md"]));
    assert!(!json["hits"].as_array().unwrap().is_empty());
    assert_eq!(r.result.unwrap(), pica_cli::Outcome::Incomplete);
}

#[test]
fn control_characters_in_a_hit_are_escaped_in_text_output() {
    let dir = workspace(&[(
        "evil.md",
        b"hello \x1b[31mred\x1b[0m \x00 \x07 \x7f \xc2\x9b end\n",
    )]);
    let r = run(&["search", "hello", "--workspace", s(dir.path())]);
    assert!(
        !r.stdout.chars().any(|c| c.is_control() && c != '\n'),
        "{:?}",
        r.stdout
    );
    assert!(r.stdout.contains("\\u{1b}[31mred"));
    assert_eq!(r.stdout.lines().count(), 1);

    let json = run(&[
        "search",
        "hello",
        "--format",
        "json",
        "--workspace",
        s(dir.path()),
    ]);
    assert!(!json.stdout.chars().any(|c| c.is_control() && c != '\n'));
}
