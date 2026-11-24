//! The workspace sandbox, reached through every path-taking tool.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::{Fixture, fixture};
use pica_mcp::WriteMode;
use serde_json::{Value, json};

/// Every spelling of a path that leads outside the root.
fn escapes(f: &Fixture) -> Vec<String> {
    let outside = f.root.parent().unwrap().join("outside.md");
    let mut paths = vec![
        "../outside.md".to_owned(),
        outside.to_string_lossy().into_owned(),
    ];
    #[cfg(unix)]
    {
        let secret_dir = f.root.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::write(secret_dir.join("secret.md"), "secret").unwrap();
        std::os::unix::fs::symlink(&secret_dir, f.root.join("link")).unwrap();
        paths.push("link/secret.md".to_owned());
        paths.push("link/new.md".to_owned());
    }
    paths
}

fn edit_args(path: &str) -> Value {
    json!({ "path": path, "expected_revision": 0,
            "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] })
}

fn assert_nothing_leaked(f: &Fixture) {
    let outer = f.root.parent().unwrap();
    assert!(!outer.join("outside.md").exists());
    assert!(!f.dir.path().join("a").join("outside.md").exists());
    assert!(!outer.join("elsewhere").join("new.md").exists());
    let secret = outer.join("elsewhere").join("secret.md");
    if secret.exists() {
        assert_eq!(std::fs::read_to_string(secret).unwrap(), "secret");
    }
    assert_eq!(f.read("in.md"), b"inside");
}

#[test]
fn every_path_tool_refuses_to_leave_the_workspace() {
    for mode in [WriteMode::AutoApply, WriteMode::ReviewRequired] {
        let mut f = fixture(mode, &[("in.md", b"inside")]);
        for path in escapes(&f) {
            assert_eq!(
                f.fail("doc_read", json!({ "path": path })).code(),
                "OUTSIDE_WORKSPACE",
                "read {path}"
            );
            assert_eq!(
                f.fail("doc_apply_edits", edit_args(&path)).code(),
                "OUTSIDE_WORKSPACE",
                "edit {path}"
            );
            assert_eq!(
                f.fail(
                    "doc_create",
                    json!({ "path": path, "content": "x", "overwrite": true })
                )
                .code(),
                "OUTSIDE_WORKSPACE",
                "create {path}"
            );
            assert_eq!(
                f.fail(
                    "doc_rename",
                    json!({ "from_path": path, "to_path": "moved.md" })
                )
                .code(),
                "OUTSIDE_WORKSPACE",
                "rename from {path}"
            );
            assert_eq!(
                f.fail(
                    "doc_rename",
                    json!({ "from_path": "in.md", "to_path": path })
                )
                .code(),
                "OUTSIDE_WORKSPACE",
                "rename to {path}"
            );
        }
        assert_eq!(f.server.proposals().count(), 0);
        assert_nothing_leaked(&f);
    }
}

#[test]
fn listing_and_searching_cannot_leave_the_workspace() {
    let mut f = fixture(WriteMode::ReadOnly, &[("in.md", b"inside")]);
    for path in escapes(&f) {
        let code = f
            .fail("workspace_list", json!({ "dir": path }))
            .code()
            .to_owned();
        assert!(
            code == "OUTSIDE_WORKSPACE" || code == "NOT_FOUND" || code == "INVALID_PATH",
            "{path}: {code}"
        );
    }
    let found = f.ok("workspace_search", json!({ "query": "secret" }));
    assert!(found["hits"].as_array().unwrap().is_empty());
    for uri in ["pica://doc/..%2Foutside.md", "pica://doc/%2E%2E/outside.md"] {
        let response = f.rpc("resources/read", json!({ "uri": uri }));
        assert!(response.get("error").is_some(), "{uri}");
    }
}
