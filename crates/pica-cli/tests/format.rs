//! The headless formatter uses the desktop rules and preserves original bytes.

#![allow(clippy::unwrap_used)] // Integration fixtures should fail loudly.

mod common;

use common::{run, s, workspace};
use pica_cli::Outcome;

#[test]
fn preview_check_and_write_share_the_same_format_and_preserve_bom_and_crlf() {
    let original = "\u{feff}---\r\ntitle: 中文 🙂\r\n---\r\n\r\n#   标题\r\n\r\n```text\r\n#   raw  \r\n```\r\n";
    let expected = original.replace("#   标题", "# 标题");
    let name = "笔记 🙂.markdown";
    let dir = workspace(&[(name, original.as_bytes())]);
    let path = dir.path().join(name);
    let root = s(dir.path());
    let preview = run(&["format", "--workspace", root, name]);
    assert_eq!(preview.result.unwrap(), Outcome::Success);
    assert_eq!(preview.stdout, expected);
    let check = run(&["format", "--workspace", root, "--check", name]);
    assert_eq!(check.result.unwrap(), Outcome::Problems);
    assert_eq!(check.stdout, format!("{name}\n"));
    assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes());
    let write = run(&["format", "--workspace", root, "--write", name]);
    assert_eq!(write.result.unwrap(), Outcome::Success);
    assert!(write.stdout.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), expected.as_bytes());
    assert_eq!(
        run(&["format", "--workspace", root, "--check", name])
            .result
            .unwrap(),
        Outcome::Success
    );
}

#[test]
fn non_markdown_and_outside_paths_are_rejected_before_writes() {
    let unformatted = b"#  unformatted\n";
    let dir = workspace(&[("a.md", unformatted), ("b.txt", unformatted)]);
    let root = s(dir.path());
    for bad in ["b.txt", "../b.md"] {
        let attempt = run(&["format", "--workspace", root, "--write", "a.md", bad]);
        assert!(attempt.result.is_err());
        assert_eq!(std::fs::read(dir.path().join("a.md")).unwrap(), unformatted);
    }
}
