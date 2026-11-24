//! `pica mcp` end to end over the real binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;

fn call(id: u64, name: &str, arguments: &Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
        .to_string()
}

fn edit_call(expected_revision: u64) -> String {
    call(
        3,
        "doc_apply_edits",
        &json!({"path":"a.md","expected_revision":expected_revision,
                "edits":[{"range":{"start":0,"end":1},"replacement":"X"}]}),
    )
}

/// Runs the binary with `lines` on stdin; returns the exit code and stdout lines.
fn session(args: &[&str], lines: &[String]) -> (Option<i32>, Vec<Value>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pica"))
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for line in lines {
            writeln!(stdin, "{line}").unwrap();
        }
    } // Dropping stdin closes it.
    let out = child.wait_with_output().unwrap();
    let replies = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (
        out.status.code(),
        replies,
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn initialize_list_and_read_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "# Hi\n").unwrap();
    let lines = [
        INIT.to_owned(),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
        call(3, "doc_read", &json!({"path":"a.md"})),
    ];
    let (code, replies, _) = session(&["--workspace", dir.path().to_str().unwrap()], &lines);
    assert_eq!(code, Some(0));
    assert_eq!(replies.len(), 3);
    assert!(
        replies[0]["result"].get("serverInfo").is_some(),
        "{}",
        replies[0]
    );
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "doc_read"));
    let text: Value =
        serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["text"], "# Hi\n");
}

#[test]
fn writes_are_refused_by_default_and_the_file_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "# Hi\n").unwrap();
    let lines = [INIT.to_owned(), edit_call(1)];
    let (code, replies, _) = session(&["--workspace", dir.path().to_str().unwrap()], &lines);
    assert_eq!(code, Some(0));
    assert_eq!(replies[1]["result"]["isError"], true, "{}", replies[1]);
    assert_eq!(
        replies[1]["result"]["structuredContent"]["code"],
        "WRITE_FORBIDDEN"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.md")).unwrap(),
        "# Hi\n"
    );
}

#[test]
fn auto_apply_mode_writes_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "# Hi\n").unwrap();
    // All lines are written before any reply is read, so the edit cannot take
    // its revision from the read. The read's reply is asserted to carry the
    // same token the edit sends.
    let lines = [
        INIT.to_owned(),
        call(2, "doc_read", &json!({"path":"a.md"})),
        edit_call(1),
    ];
    let args = [
        "--workspace",
        dir.path().to_str().unwrap(),
        "--mode",
        "auto-apply",
    ];
    let (code, replies, _) = session(&args, &lines);
    assert_eq!(code, Some(0));
    let read: Value =
        serde_json::from_str(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(read["revision"], 1, "{read}");
    assert_eq!(replies[2]["result"]["isError"], false, "{}", replies[2]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.md")).unwrap(),
        "X Hi\n"
    );
}

#[test]
fn a_missing_workspace_is_a_usage_error_with_clean_stdout() {
    let (code, replies, stderr) = session(&["--workspace", "/definitely/not/a/dir"], &[]);
    assert_eq!(code, Some(2));
    assert!(replies.is_empty());
    assert_eq!(stderr.lines().count(), 1);
}
