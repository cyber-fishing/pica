//! The document gate: only listed Markdown files are reachable, and the disk
//! is reconciled.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{Fixture, fixture};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::WriteMode;
use serde_json::{Value, json};

const FILES: &[(&str, &[u8])] = &[
    (".gitignore", b"secret.md\nbuild/\n"),
    ("a.md", b"# A\n\nneedle\n"),
    ("secret.md", b"# S\n\nneedle\n"),
    ("build/x.md", b"# X\n\nneedle\n"),
    (".hidden/h.md", b"# H\n\nneedle\n"),
    (".git/config", b"[core]\n\tbare = false\n"),
    (".git/notes.md", b"# G\n\nneedle\n"),
    (".env", b"API_KEY=sk-live\n"),
];

/// Every doc tool, addressed at `path` with arguments that would otherwise be
/// valid.
fn doc_calls(path: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("doc_read", json!({ "path": path })),
        ("doc_outline", json!({ "path": path })),
        ("doc_diagnostics", json!({ "path": path })),
        (
            "doc_apply_edits",
            json!({ "path": path, "expected_revision": 1,
                    "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] }),
        ),
        (
            "doc_edit_section",
            json!({ "path": path, "expected_revision": 1, "section_slug": "a",
                    "mode": "append", "markdown": "x" }),
        ),
        (
            "doc_apply_quickfix",
            json!({ "path": path, "expected_revision": 1, "diagnostic_code": "VMD001",
                    "span": { "start": 0, "end": 1 }, "action_kind": "close_fence_at_end" }),
        ),
        (
            "doc_apply_lint_fixes",
            json!({ "path": path, "expected_revision": 1 }),
        ),
        (
            "doc_edit_table",
            json!({ "path": path, "expected_revision": 1, "table_index": 0,
                    "op": { "type": "insert_row", "at": 1 } }),
        ),
        (
            "doc_create",
            json!({ "path": path, "content": "x", "overwrite": true, "expected_revision": 1 }),
        ),
    ]
}

fn snapshot(f: &Fixture) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(&f.root, &f.root, &mut out);
    out.sort();
    out
}

#[test]
fn files_the_tree_does_not_list_are_unreachable_through_every_tool() {
    let mut f = fixture(WriteMode::AutoApply, FILES);
    let before = snapshot(&f);
    for path in ["secret.md", "build/x.md", ".hidden/h.md", ".git/notes.md"] {
        for (name, args) in doc_calls(path) {
            // Creating at an unlisted place is refused as a bad path; every
            // other tool answers as if the file did not exist.
            let expected = if name == "doc_create" {
                "INVALID_PATH"
            } else {
                "NOT_FOUND"
            };
            assert_eq!(f.fail(name, args).code(), expected, "{name} {path}");
        }
    }
    // The answer for an unlisted file is the answer for a missing one.
    let ignored = f.fail("doc_read", json!({ "path": "secret.md" }));
    let missing = f.fail("doc_read", json!({ "path": "nothing.md" }));
    assert_eq!(ignored.code(), missing.code());
    assert_eq!(
        ignored.content["message"]
            .as_str()
            .unwrap()
            .replace("secret.md", "nothing.md"),
        missing.content["message"].as_str().unwrap()
    );
    assert_eq!(snapshot(&f), before, "nothing on disk changed");
}

#[test]
fn non_markdown_files_are_refused_with_invalid_path() {
    let mut f = fixture(WriteMode::AutoApply, FILES);
    let before = snapshot(&f);
    for path in [".git/config", ".env", ".gitignore"] {
        for (name, args) in doc_calls(path) {
            if name == "doc_create" {
                assert_eq!(
                    f.fail(name, args).code(),
                    "INVALID_ARGUMENT",
                    "{name} {path}"
                );
            } else {
                assert_eq!(f.fail(name, args).code(), "INVALID_PATH", "{name} {path}");
            }
        }
    }
    // The reviewer's attack: edit .git/config to plant a command.
    let attack = f.fail(
        "doc_apply_edits",
        json!({ "path": ".git/config", "expected_revision": 1,
                "edits": [{ "range": { "start": 7, "end": 7 },
                            "replacement": "\tfsmonitor = touch /tmp/pwned\n" }] }),
    );
    assert_eq!(attack.code(), "INVALID_PATH");
    assert_eq!(snapshot(&f), before);
}

#[test]
fn workspace_search_never_returns_unlisted_files() {
    let mut f = fixture(WriteMode::ReadOnly, FILES);
    let reply = f.ok("workspace_search", json!({ "query": "needle" }));
    let hits = reply["hits"].as_array().unwrap();
    let paths: Vec<&str> = hits.iter().map(|h| h["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["a.md"], "{reply}");
    assert!(reply["skipped"].as_array().unwrap().is_empty());
}

#[test]
fn create_and_rename_targets_must_be_listed_markdown() {
    let mut f = fixture(WriteMode::AutoApply, FILES);
    let before = snapshot(&f);
    for path in ["build/new.md", ".hidden/new.md", ".dot.md", "secret.md"] {
        assert_eq!(
            f.fail("doc_create", json!({ "path": path, "content": "x" }))
                .code(),
            "INVALID_PATH",
            "{path}"
        );
    }
    for to in ["build/a.md", ".hidden/a.md", ".a.md", "secret.md"] {
        assert_eq!(
            f.fail("doc_rename", json!({ "from_path": "a.md", "to_path": to }))
                .code(),
            "INVALID_PATH",
            "{to}"
        );
    }
    for from in ["secret.md", "build/x.md", ".hidden/h.md", "nothing.md"] {
        assert_eq!(
            f.fail(
                "doc_rename",
                json!({ "from_path": from, "to_path": "moved.md" })
            )
            .code(),
            "NOT_FOUND",
            "{from}"
        );
    }
    assert_eq!(snapshot(&f), before);
    // And a listed location works.
    f.ok("doc_create", json!({ "path": "ok/new.md", "content": "x" }));
}

#[test]
fn an_external_change_reloads_a_clean_document_with_a_fresh_revision() {
    let mut f = fixture(WriteMode::AutoApply, FILES);
    let before = f.revision("a.md");
    let workspace = f.server.workspace_mut();
    let path = workspace.resolve("a.md").unwrap();
    let id = workspace.find_open(&path).unwrap();
    workspace.document_mut(id).unwrap().attach_pane();
    std::fs::write(f.root.join("a.md"), "# Changed outside\n\nby a person\n").unwrap();
    let doc = f.ok("doc_read", json!({ "path": "a.md" }));
    assert_eq!(doc["text"], "# Changed outside\n\nby a person\n");
    assert!(doc["revision"].as_u64().unwrap() > before);
    // The token of the old text no longer applies.
    let stale = f.fail(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": before,
                "edits": [{ "range": { "start": 0, "end": 1 }, "replacement": "X" }] }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(stale.content["current_revision"], doc["revision"]);
    assert_eq!(f.read("a.md"), b"# Changed outside\n\nby a person\n");
}

#[test]
fn an_external_change_under_unsaved_work_is_a_disk_conflict() {
    let mut f = fixture(WriteMode::AutoApply, FILES);
    f.revision("a.md");
    let workspace = f.server.workspace_mut();
    let path = workspace.resolve("a.md").unwrap();
    let id = workspace.find_open(&path).unwrap();
    workspace.document_mut(id).unwrap().attach_pane(); // the editor shows it
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "未保存🙂\n")]);
    workspace
        .document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(1))
        .unwrap();
    assert!(workspace.document(id).unwrap().is_dirty());
    std::fs::write(f.root.join("a.md"), "outside, longer than before\n").unwrap();

    for (name, args) in doc_calls("a.md") {
        if name == "doc_create" {
            continue;
        }
        assert_eq!(f.fail(name, args).code(), "DISK_CONFLICT", "{name}");
    }
    assert_eq!(f.read("a.md"), b"outside, longer than before\n");
    assert!(
        f.server
            .workspace()
            .document(id)
            .unwrap()
            .text()
            .to_string()
            .starts_with("未保存🙂\n"),
        "every rejected gate call leaves the unsaved buffer intact"
    );
}
