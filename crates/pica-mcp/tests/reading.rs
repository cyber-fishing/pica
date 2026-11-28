//! Read tools and resources: `doc_read`, `workspace_search`, `workspace_list`,
//! `pica://` resources.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use common::fixture;
use pica_mcp::WriteMode;
use serde_json::json;

const MIXED: &str = "# 标题\r\n你好 🙂 world\r\nthird\r\n";

#[test]
fn doc_read_returns_text_revision_and_exact_range() {
    let mut f = fixture(WriteMode::ReadOnly, &[("notes/mixed.md", MIXED.as_bytes())]);
    let whole = f.ok("doc_read", json!({ "path": "notes/mixed.md" }));
    assert_eq!(whole["path"], "notes/mixed.md");
    assert_eq!(whole["revision"], 1);
    assert_eq!(whole["text"], MIXED);
    assert_eq!(whole["range"], json!({ "start": 0, "end": MIXED.len() }));
    assert_eq!(whole["total_lines"], 4);

    let second = f.ok(
        "doc_read",
        json!({ "path": "notes/mixed.md", "line_range": { "start": 2, "end": 2 } }),
    );
    let (start, end) = (
        second["range"]["start"].as_u64().unwrap() as usize,
        second["range"]["end"].as_u64().unwrap() as usize,
    );
    assert_eq!(second["text"], "你好 🙂 world\r\n");
    assert_eq!(&MIXED[start..end], second["text"].as_str().unwrap());

    let first_two = f.ok(
        "doc_read",
        json!({ "path": "notes/mixed.md", "line_range": { "start": 1, "end": 2 } }),
    );
    assert_eq!(first_two["text"], "# 标题\r\n你好 🙂 world\r\n");
}

#[test]
fn doc_read_clamps_line_ranges() {
    let mut f = fixture(WriteMode::ReadOnly, &[("mixed.md", MIXED.as_bytes())]);
    let clamped = f.ok(
        "doc_read",
        json!({ "path": "mixed.md", "line_range": { "start": 3, "end": 999 } }),
    );
    assert_eq!(clamped["text"], "third\r\n");
    assert_eq!(clamped["range"]["end"], MIXED.len());

    let beyond = f.ok(
        "doc_read",
        json!({ "path": "mixed.md", "line_range": { "start": 50, "end": 60 } }),
    );
    assert_eq!(beyond["text"], "");
    assert_eq!(
        beyond["range"],
        json!({ "start": MIXED.len(), "end": MIXED.len() })
    );

    let inverted = f.fail(
        "doc_read",
        json!({ "path": "mixed.md", "line_range": { "start": 3, "end": 2 } }),
    );
    assert_eq!(inverted.code(), "INVALID_ARGUMENT");

    let zero = f.rpc(
        "tools/call",
        json!({ "name": "doc_read", "arguments": { "path": "mixed.md", "line_range": { "start": 0, "end": 1 } } }),
    );
    assert_eq!(zero["error"]["code"], -32602);
}

#[test]
fn doc_read_reports_missing_files_and_bad_paths() {
    let mut f = fixture(WriteMode::ReadOnly, &[("dir/x.md", b"x")]);
    assert_eq!(
        f.fail("doc_read", json!({ "path": "missing.md" })).code(),
        "NOT_FOUND"
    );
    assert_eq!(
        f.fail("doc_read", json!({ "path": "" })).code(),
        "INVALID_PATH"
    );
    assert_eq!(
        f.fail("doc_read", json!({ "path": "dir" })).code(),
        "INVALID_PATH"
    );
}

#[test]
fn workspace_search_reports_byte_ranges_on_cjk_text() {
    let text = "前言\n这里有 笔记 和 笔记\nlast\n";
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", text.as_bytes()), ("sub/b.md", b"none\n")],
    );
    let result = f.ok("workspace_search", json!({ "query": "笔记" }));
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    for hit in hits {
        assert_eq!(hit["path"], "a.md");
        assert_eq!(hit["line"], 2);
        let (start, end) = (
            hit["range"]["start"].as_u64().unwrap() as usize,
            hit["range"]["end"].as_u64().unwrap() as usize,
        );
        assert_eq!(&text[start..end], "笔记");
        assert_eq!(hit["preview"], "这里有 笔记 和 笔记");
    }
    assert_eq!(result["truncated"], false);
    assert_eq!(result["skipped"], json!([]));
}

#[test]
fn workspace_search_options_limit_and_errors() {
    let mut f = fixture(WriteMode::ReadOnly, &[("a.md", b"Foo foo FOO food\n")]);
    let insensitive = f.ok("workspace_search", json!({ "query": "foo" }));
    assert_eq!(insensitive["hits"].as_array().unwrap().len(), 4);
    let sensitive = f.ok(
        "workspace_search",
        json!({ "query": "foo", "case_sensitive": true }),
    );
    assert_eq!(sensitive["hits"].as_array().unwrap().len(), 2);
    let word = f.ok(
        "workspace_search",
        json!({ "query": "foo", "whole_word": true }),
    );
    assert_eq!(word["hits"].as_array().unwrap().len(), 3);
    let regex = f.ok(
        "workspace_search",
        json!({ "query": "fo+d", "regex": true }),
    );
    assert_eq!(regex["hits"].as_array().unwrap().len(), 1);

    let limited = f.ok("workspace_search", json!({ "query": "foo", "limit": 2 }));
    assert_eq!(limited["hits"].as_array().unwrap().len(), 2);
    assert_eq!(limited["truncated"], true);

    assert_eq!(
        f.fail("workspace_search", json!({ "query": "(", "regex": true }))
            .code(),
        "INVALID_ARGUMENT"
    );
    for limit in [0, 501] {
        let response = f.rpc(
            "tools/call",
            json!({ "name": "workspace_search", "arguments": { "query": "a", "limit": limit } }),
        );
        assert_eq!(response["error"]["code"], -32602, "limit {limit}");
    }
}

#[test]
fn workspace_search_sees_unsaved_in_memory_edits() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"alpha\n")]);
    let revision = f.revision("a.md");
    f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": revision,
                "edits": [{ "range": { "start": 0, "end": 5 }, "replacement": "omega" }] }),
    );
    // Make the disk stale: only the in-memory text may be searched.
    std::fs::write(f.root.join("a.md"), "alpha\n").unwrap();
    assert_eq!(
        f.ok("workspace_search", json!({ "query": "omega" }))["hits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        f.ok("workspace_search", json!({ "query": "alpha" }))["hits"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn workspace_list_lists_children() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[
            ("z.md", b""),
            ("notes/a.md", b""),
            ("notes/deep/b.md", b""),
            ("pic.png", b""),
        ],
    );
    let root = f.ok("workspace_list", json!({}));
    assert_eq!(
        root["entries"],
        json!([
            { "path": "notes", "name": "notes", "kind": "directory" },
            { "path": "pic.png", "name": "pic.png", "kind": "other" },
            { "path": "z.md", "name": "z.md", "kind": "markdown" },
        ])
    );
    let notes = f.ok("workspace_list", json!({ "dir": "notes" }));
    assert_eq!(
        notes["entries"],
        json!([
            { "path": "notes/deep", "name": "deep", "kind": "directory" },
            { "path": "notes/a.md", "name": "a.md", "kind": "markdown" },
        ])
    );
    assert_eq!(
        f.fail("workspace_list", json!({ "dir": "nope" })).code(),
        "NOT_FOUND"
    );
}

#[test]
fn resources_list_templates_and_read() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[
            ("a.md", b"# A\n"),
            ("笔记/说明 1.md", "你好\r\n".as_bytes()),
            ("x.txt", b""),
        ],
    );
    let list = f.rpc("resources/list", json!({}));
    let uris: Vec<&str> = list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert_eq!(uris, ["pica://workspace/info", "pica://workspace/tree"]);
    for resource in list["result"]["resources"].as_array().unwrap() {
        assert_eq!(resource["mimeType"], "application/json");
        assert!(resource["name"].is_string());
    }

    let templates = f.rpc("resources/templates/list", json!({}));
    let listed = templates["result"]["resourceTemplates"].as_array().unwrap();
    let template = listed
        .iter()
        .find(|t| t["uriTemplate"] == "pica://doc/{path}")
        .unwrap();
    assert_eq!(template["mimeType"], "text/markdown");
    assert_eq!(listed.len(), 5);

    let tree = f.rpc("resources/read", json!({ "uri": "pica://workspace/tree" }));
    let content = &tree["result"]["contents"][0];
    assert_eq!(content["uri"], "pica://workspace/tree");
    assert_eq!(content["mimeType"], "application/json");
    let tree: serde_json::Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        tree,
        json!({ "markdown_files": ["a.md", "笔记/说明 1.md"] })
    );

    let doc = f.rpc("resources/read", json!({ "uri": "pica://doc/a.md" }));
    assert_eq!(doc["result"]["contents"][0]["text"], "# A\n");
    assert_eq!(doc["result"]["contents"][0]["mimeType"], "text/markdown");

    let encoded = f.rpc(
        "resources/read",
        json!({ "uri": "pica://doc/%E7%AC%94%E8%AE%B0/%E8%AF%B4%E6%98%8E%201.md" }),
    );
    assert_eq!(encoded["result"]["contents"][0]["text"], "你好\r\n");
    assert_eq!(
        encoded["result"]["contents"][0]["uri"],
        "pica://doc/%E7%AC%94%E8%AE%B0/%E8%AF%B4%E6%98%8E%201.md"
    );
}

#[test]
fn info_resource_reflects_mode_and_open_documents() {
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"abc")]);
    let read_info = |f: &mut common::Fixture| -> serde_json::Value {
        let response = f.rpc("resources/read", json!({ "uri": "pica://workspace/info" }));
        serde_json::from_str(response["result"]["contents"][0]["text"].as_str().unwrap()).unwrap()
    };
    let info = read_info(&mut f);
    assert_eq!(info["mode"], "auto_apply");
    assert_eq!(
        info["root"],
        f.server.workspace().root().to_string_lossy().as_ref()
    );
    assert_eq!(info["open_documents"], json!([]));

    f.revision("a.md");
    assert_eq!(
        read_info(&mut f)["open_documents"],
        json!([{ "path": "a.md", "revision": 1, "dirty": false }])
    );

    // The open document is read from memory, not from disk.
    f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": 1,
                "edits": [{ "range": { "start": 3, "end": 3 }, "replacement": "d" }] }),
    );
    let doc = f.rpc("resources/read", json!({ "uri": "pica://doc/a.md" }));
    assert_eq!(doc["result"]["contents"][0]["text"], "abcd");
    assert_eq!(
        read_info(&mut f)["open_documents"],
        json!([{ "path": "a.md", "revision": 2, "dirty": false }])
    );
}

#[test]
fn bad_resource_uris_are_reported() {
    let mut f = fixture(WriteMode::ReadOnly, &[("a.md", b"x")]);
    let unknown = f.rpc("resources/read", json!({ "uri": "pica://nothing" }));
    assert_eq!(unknown["error"]["code"], -32002);
    assert_eq!(unknown["error"]["message"], "resource not found");
    assert_eq!(unknown["error"]["data"]["uri"], "pica://nothing");

    let missing = f.rpc("resources/read", json!({ "uri": "pica://doc/missing.md" }));
    assert_eq!(missing["error"]["code"], -32002);
    assert_eq!(missing["error"]["data"]["uri"], "pica://doc/missing.md");

    for uri in [
        "pica://doc/a%2.md",
        "pica://doc/%zz",
        "pica://doc/%FF.md",
        "pica://doc/../x.md",
    ] {
        let response = f.rpc("resources/read", json!({ "uri": uri }));
        assert_eq!(response["error"]["code"], -32602, "{uri}");
    }
    assert_eq!(f.rpc("resources/read", json!({}))["error"]["code"], -32602);
}

/// Roughly 2.5 MiB of multi-byte text, so a page boundary lands inside a
/// character unless the server backs off to a boundary.
fn large_document() -> String {
    "你好 🙂 world\r\n".repeat(120_000)
}

#[test]
fn doc_read_pages_a_large_document_on_character_boundaries() {
    let text = large_document();
    let mut f = fixture(WriteMode::ReadOnly, &[("large 文档.md", text.as_bytes())]);
    let mut rebuilt = String::new();
    let mut offset = 0_u64;
    let mut pages = 0;
    loop {
        let page = f.ok(
            "doc_read",
            json!({ "path": "large 文档.md", "byte_offset": offset }),
        );
        let body = page["text"].as_str().unwrap();
        assert!(body.len() <= 1 << 20, "a page stays within the budget");
        assert_eq!(page["range"]["start"], offset);
        rebuilt.push_str(body);
        pages += 1;
        if page["truncated"] == false {
            assert!(page["next_offset"].is_null());
            break;
        }
        offset = page["next_offset"].as_u64().unwrap();
    }
    assert!(pages > 1);
    assert_eq!(rebuilt, text);
}

#[test]
fn doc_read_rejects_a_byte_offset_inside_a_character_or_range() {
    let mut f = fixture(WriteMode::ReadOnly, &[("mixed.md", MIXED.as_bytes())]);
    let inside = MIXED.find('标').unwrap() + 1;
    for offset in [inside, MIXED.len() + 1] {
        let failure = f.fail(
            "doc_read",
            json!({ "path": "mixed.md", "byte_offset": offset }),
        );
        assert_eq!(failure.code(), "INVALID_ARGUMENT");
    }
    let small = f.ok("doc_read", json!({ "path": "mixed.md" }));
    assert_eq!(small["truncated"], false);
}

#[test]
fn an_oversized_document_resource_is_a_small_error_pointing_at_doc_read() {
    let text = large_document();
    let mut f = fixture(WriteMode::ReadOnly, &[("large.md", text.as_bytes())]);
    let reply = f.rpc("resources/read", json!({ "uri": "pica://doc/large.md" }));
    assert_eq!(reply["error"]["code"], -32602);
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("doc_read")
    );
    assert!(reply["error"]["message"].as_str().unwrap().len() < 200);
}
