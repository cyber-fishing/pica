//! `pica check`: diagnostics, columns, JSON shape, exit codes, sandbox.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use crate::common::{run, s, workspace};
use pica_cli::{CliError, Outcome};
use serde_json::Value;

const UNCLOSED: &str = "# T\n\n```rust\nfn main() {}\n";

#[test]
fn clean_file_prints_nothing_and_succeeds() {
    let dir = workspace(&[("ok.md", b"# Title\n\nbody\n")]);
    let r = run(&["check", "--workspace", s(dir.path())]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert_eq!(r.stdout, "");
}

#[test]
fn default_style_lints_are_warnings_and_share_the_workspace_configuration() {
    let dir = workspace(&[("lint.md", "中文😀 \n\n\n- one\n* two\n".as_bytes())]);
    let r = run(&["check", "--workspace", s(dir.path()), "--format", "json"]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    let codes: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["code"].as_str().unwrap())
        .collect();
    for code in ["VML001", "VML002", "VML003"] {
        assert!(codes.contains(&code), "{codes:?}");
    }
    assert!(
        json.as_array()
            .unwrap()
            .iter()
            .all(|item| item["severity"] == "warning")
    );

    let configured = workspace(&[
        ("lint.md", "中文😀 \n\n\n\n- one\n* two\n".as_bytes()),
        (
            ".pica-lint.toml",
            b"version = 1\n[rules]\ntrailing_whitespace = \"error\"\nmixed_list_markers = \"off\"\n[options]\nmax_consecutive_blank_lines = 3\n",
        ),
    ]);
    let r = run(&[
        "check",
        "--workspace",
        s(configured.path()),
        "--format",
        "json",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Problems);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1, "{json}");
    assert_eq!(json[0]["code"], "VML001");
    assert_eq!(json[0]["severity"], "error");
    assert_eq!(json[0]["fixes"][0], "remove_trailing_whitespace");
}

#[test]
fn an_invalid_shared_lint_configuration_is_not_silently_replaced() {
    let dir = workspace(&[
        ("ok.md", b"fine\n"),
        (".pica-lint.toml", b"version = 1\nunknown = true\n"),
    ]);
    let r = run(&["check", "--workspace", s(dir.path())]);
    let error = r.result.unwrap_err();
    assert!(matches!(error, CliError::Workspace(_)));
    let message = error.one_line();
    assert!(message.contains(".pica-lint.toml"), "{message}");
    assert!(message.contains("unknown"), "{message}");
    assert_eq!(r.stdout, "");
}

#[test]
fn unclosed_fence_is_an_error_with_exit_one() {
    let dir = workspace(&[("bad.md", UNCLOSED.as_bytes())]);
    let r = run(&["check", "--workspace", s(dir.path()), "bad.md"]);
    assert_eq!(r.result.unwrap(), Outcome::Problems);
    let line = r.stdout.lines().next().unwrap();
    assert!(line.starts_with("bad.md:3:1: error[VMD001]: "), "{line}");
    assert_eq!(r.stdout.lines().count(), 1);
}

#[test]
fn warnings_alone_do_not_fail() {
    let dir = workspace(&[("w.md", b"see [a][missing]\n")]);
    let r = run(&["check", "--workspace", s(dir.path())]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert!(
        r.stdout.contains("w.md:1:5: warning[VMD101]: "),
        "{}",
        r.stdout
    );
}

#[test]
fn columns_count_scalar_values_not_bytes_or_utf16() {
    // Two CJK characters (3 bytes each) and one emoji (4 bytes, 2 UTF-16 units).
    let dir = workspace(&[("u.md", "中文😀 [a][missing]\n".as_bytes())]);
    let r = run(&["check", "--workspace", s(dir.path())]);
    assert!(
        r.stdout.starts_with("u.md:1:5: warning[VMD101]: "),
        "{}",
        r.stdout
    );
}

#[test]
fn crlf_files_report_one_based_lines_and_columns() {
    let dir = workspace(&[("c.md", "中\r\n😀 x\r\n[a][missing]\r\n".as_bytes())]);
    let r = run(&["check", "--workspace", s(dir.path())]);
    assert!(
        r.stdout.starts_with("c.md:3:1: warning[VMD101]: "),
        "{}",
        r.stdout
    );

    let dir = workspace(&[("c.md", "a\r\n你好😀[a][missing]\r\n".as_bytes())]);
    let r = run(&["check", "--workspace", s(dir.path()), "--format", "json"]);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(json[0]["line"], 2);
    assert_eq!(json[0]["column"], 4);
    assert_eq!(json[0]["range"]["start"], 3 + 3 + 3 + 4);
}

#[test]
fn json_has_the_documented_shape() {
    let dir = workspace(&[("bad.md", UNCLOSED.as_bytes())]);
    let r = run(&["check", "--workspace", s(dir.path()), "--format", "json"]);
    assert_eq!(r.result.unwrap(), Outcome::Problems);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    let item = &json.as_array().unwrap()[0];
    assert_eq!(item["path"], "bad.md");
    assert_eq!(item["code"], "VMD001");
    assert_eq!(item["severity"], "error");
    assert!(item["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert!(item["range"]["start"].is_u64() && item["range"]["end"].is_u64());
    assert_eq!(item["line"], 3);
    assert_eq!(item["column"], 1);
    let fixes = item["fixes"].as_array().unwrap();
    assert!(!fixes.is_empty());
    assert!(fixes.iter().all(Value::is_string));
}

#[test]
fn json_of_a_clean_workspace_is_an_empty_array() {
    let dir = workspace(&[("ok.md", b"fine\n")]);
    let r = run(&["check", "--workspace", s(dir.path()), "--format", "json"]);
    assert_eq!(r.stdout.trim(), "[]");
}

#[test]
fn output_is_sorted_by_path_then_offset() {
    let dir = workspace(&[
        ("b.md", b"[x][one]\n\n[y][two]\n"),
        ("a/z.md", b"[x][one]\n"),
        ("a.md", b"[x][one]\n"),
    ]);
    let r = run(&["check", "--workspace", s(dir.path())]);
    let prefixes: Vec<_> = r
        .stdout
        .lines()
        .map(|l| l.split(':').take(2).collect::<Vec<_>>().join(":"))
        .collect();
    assert_eq!(prefixes, ["a.md:1", "a/z.md:1", "b.md:1", "b.md:3"]);
}

#[test]
fn absolute_paths_inside_the_workspace_are_accepted() {
    let dir = workspace(&[("bad.md", UNCLOSED.as_bytes())]);
    let abs = dir.path().canonicalize().unwrap().join("bad.md");
    let r = run(&["check", "--workspace", s(dir.path()), s(&abs)]);
    assert_eq!(r.result.unwrap(), Outcome::Problems);
    assert!(r.stdout.starts_with("bad.md:"), "{}", r.stdout);
}

#[test]
fn paths_outside_the_workspace_are_refused() {
    let dir = workspace(&[("ok.md", b"x\n")]);
    let other = workspace(&[("secret.md", b"x\n")]);
    let outside = other.path().join("secret.md");
    for target in [s(&outside), "../secret.md"] {
        let r = run(&["check", "--workspace", s(dir.path()), target]);
        let error = r.result.unwrap_err();
        assert!(matches!(error, CliError::Workspace(_)), "{error}");
        assert_eq!(r.stdout, "");
    }
}

#[test]
fn missing_file_is_a_runtime_error() {
    let dir = workspace(&[]);
    let r = run(&["check", "--workspace", s(dir.path()), "nope.md"]);
    assert!(r.result.is_err());
}

#[test]
fn check_fix_pads_short_table_with_trailing_space_and_fixes_other_files_issue_622() {
    let dir = workspace(&[
        ("bad.md", b"| a | b |\n|---|---|\n| 1 | \n"),
        ("ok.md", b"hello \n"),
    ]);
    let r = run(&["check", "--fix", "--workspace", s(dir.path())]);
    assert_eq!(r.result.unwrap(), Outcome::Success, "{}", r.stdout);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bad.md")).unwrap(),
        "| a | b |\n|---|---|\n| 1 | |\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("ok.md")).unwrap(),
        "hello\n"
    );
}

#[test]
fn check_fix_closes_unclosed_bracket_math_with_closing_bracket_issue_621() {
    let dir = workspace(&[("math.md", b"text\n\n\\[\nx^2 + 1\n")]);
    let r = run(&["check", "--fix", "--workspace", s(dir.path()), "math.md"]);
    assert_eq!(r.result.unwrap(), Outcome::Success, "{}", r.stdout);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("math.md")).unwrap(),
        "text\n\n\\[\nx^2 + 1\n\\]\n"
    );
}

#[test]
fn check_reports_vmd203_for_missing_html_img_src_issue_623() {
    let dir = workspace(&[("note.md", b"<img src=\"missing.png\">\n")]);
    let r = run(&["check", "--workspace", s(dir.path()), "--format", "json"]);
    assert_eq!(r.result.unwrap(), Outcome::Success, "{}", r.stdout);
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    let arr = json.as_array().unwrap();
    assert_eq!(arr.len(), 1, "{json}");
    assert_eq!(arr[0]["code"], "VMD203");
    assert_eq!(arr[0]["path"], "note.md");
}
