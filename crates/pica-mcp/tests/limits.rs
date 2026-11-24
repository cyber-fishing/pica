//! Resource limits, the document cache and the lifecycle guard.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::io::BufReader;

use common::{fixture, fixture_with};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::{ServerConfig, WriteMode};
use serde_json::{Value, json};

fn config(mode: WriteMode) -> ServerConfig {
    ServerConfig {
        mode,
        ..ServerConfig::default()
    }
}

#[test]
fn the_defaults_are_the_documented_limits() {
    let defaults = ServerConfig::default();
    assert_eq!(defaults.max_pending_proposals, 256);
    assert_eq!(defaults.max_payload_bytes, 8 << 20);
    assert_eq!(defaults.max_line_bytes, 32 << 20);
    assert_eq!(defaults.max_cached_documents, 64);
}

#[test]
fn too_many_pending_proposals_are_refused_until_some_are_resolved() {
    let mut f = fixture_with(
        ServerConfig {
            max_pending_proposals: 2,
            ..config(WriteMode::ReviewRequired)
        },
        &[],
    );
    for name in ["a.md", "b.md"] {
        f.ok("doc_create", json!({ "path": name, "content": "x" }));
    }
    let full = f.fail("doc_create", json!({ "path": "c.md", "content": "x" }));
    assert_eq!(full.code(), "TOO_MANY_PROPOSALS");
    assert_eq!(f.server.proposals().count(), 2);
    let first = f.server.proposals().next().unwrap().id;
    f.server.reject_proposal(first).unwrap();
    f.ok("doc_create", json!({ "path": "c.md", "content": "x" }));
}

#[test]
fn the_payload_limit_counts_all_text_arguments_of_a_call() {
    let mut f = fixture_with(
        ServerConfig {
            max_payload_bytes: 100,
            ..config(WriteMode::AutoApply)
        },
        &[("a.md", b"abc\n\n| h |\n|---|\n| c |\n")],
    );
    let revision = f.revision("a.md");
    let big = "x".repeat(60);
    let one = json!([{ "range": { "start": 0, "end": 0 }, "replacement": big }]);
    f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": revision, "edits": one }),
    );
    let revision = f.revision("a.md");
    let two = json!([
        { "range": { "start": 0, "end": 0 }, "replacement": big },
        { "range": { "start": 1, "end": 1 }, "replacement": big },
    ]);
    let before = f.read("a.md");
    let reply = f.fail(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": revision, "edits": two }),
    );
    assert_eq!(reply.code(), "INVALID_ARGUMENT");
    assert!(reply.content["message"].as_str().unwrap().contains("100"));
    let content = f.fail(
        "doc_create",
        json!({ "path": "n.md", "content": "y".repeat(101) }),
    );
    assert_eq!(content.code(), "INVALID_ARGUMENT");
    let cell = f.fail(
        "doc_edit_table",
        json!({ "path": "a.md", "expected_revision": revision, "table_index": 0,
                "op": { "type": "set_cell", "row": 1, "column": 0, "text": "z".repeat(101) } }),
    );
    assert_eq!(cell.code(), "INVALID_ARGUMENT");
    assert_eq!(f.read("a.md"), before);
    assert!(!f.root.join("n.md").exists());
}

fn serve(max_line_bytes: usize, input: &[u8], capacity: usize) -> Vec<Value> {
    let mut f = fixture_with(
        ServerConfig {
            max_line_bytes,
            ..config(WriteMode::ReadOnly)
        },
        &[],
    );
    let mut output = Vec::new();
    f.server
        .serve(BufReader::with_capacity(capacity, input), &mut output)
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn an_overlong_line_is_drained_unbuffered_and_answered_with_one_parse_error() {
    let ping = |id: u32| format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"ping\"}}");
    let mut input = Vec::new();
    input.extend(ping(1).bytes());
    input.push(b'\n');
    input.extend(std::iter::repeat_n(b'x', 200_000));
    input.push(b'\n');
    input.extend(ping(2).bytes());
    input.push(b'\n');
    // An overlong last line without a terminator is answered too.
    input.extend(std::iter::repeat_n(b'y', 5_000));
    for capacity in [7, 4096] {
        let replies = serve(256, &input, capacity);
        assert_eq!(replies.len(), 4, "{replies:?}");
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[1]["error"]["code"], -32700);
        assert_eq!(replies[1]["id"], Value::Null);
        assert_eq!(replies[2]["id"], 2, "serving continues");
        assert_eq!(replies[3]["error"]["code"], -32700);
    }
}

#[test]
fn a_line_of_exactly_the_limit_is_served() {
    let line = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let padded = format!("{line}{}\n", " ".repeat(64 - line.len()));
    assert_eq!(padded.len(), 65, "64 bytes plus the newline");
    assert_eq!(serve(64, padded.as_bytes(), 16)[0]["id"], 1);
    let too_long = format!("{line}{}\n", " ".repeat(65 - line.len()));
    assert_eq!(
        serve(64, too_long.as_bytes(), 16)[0]["error"]["code"],
        -32700
    );
}

#[test]
fn only_the_first_initialize_counts() {
    let mut f = fixture(WriteMode::ReviewRequired, &[]);
    let second = f.rpc(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "host-user", "version": "9" } }),
    );
    assert_eq!(second["error"]["code"], -32600, "{second}");
    f.ok("doc_create", json!({ "path": "n.md", "content": "x" }));
    assert_eq!(f.server.proposals().next().unwrap().client, "test-agent");
}

fn read_all(f: &mut common::Fixture, names: &[&str]) {
    for name in names {
        f.ok("doc_read", json!({ "path": name }));
    }
}

fn open_names(f: &common::Fixture) -> Vec<String> {
    let mut names: Vec<String> = f
        .server
        .workspace()
        .open_documents()
        .map(|(_, path)| path.to_string())
        .collect();
    names.sort();
    names
}

const FIVE: [(&str, &[u8]); 5] = [
    ("a.md", b"# a\n"),
    ("b.md", b"# b\n"),
    ("c.md", b"# c\n"),
    ("d.md", b"# d\n"),
    ("e.md", b"# e\n"),
];

#[test]
fn the_server_closes_its_least_recently_used_clean_documents() {
    let mut f = fixture_with(
        ServerConfig {
            max_cached_documents: 2,
            ..config(WriteMode::ReadOnly)
        },
        &FIVE,
    );
    read_all(&mut f, &["a.md", "b.md", "c.md", "d.md", "e.md"]);
    assert_eq!(open_names(&f), ["d.md", "e.md"]);
    // Touching an older document makes it recent.
    read_all(&mut f, &["d.md", "a.md"]);
    assert_eq!(open_names(&f), ["a.md", "d.md"]);
}

#[test]
fn a_stale_token_after_eviction_is_a_conflict_never_a_wrong_write() {
    let mut f = fixture_with(
        ServerConfig {
            max_cached_documents: 2,
            ..config(WriteMode::AutoApply)
        },
        &FIVE,
    );
    let token = f.revision("a.md");
    read_all(&mut f, &["b.md", "c.md", "d.md"]);
    assert!(
        !open_names(&f).contains(&"a.md".to_owned()),
        "a.md was evicted"
    );
    let stale = f.fail(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": token,
                "edits": [{ "range": { "start": 0, "end": 1 }, "replacement": "X" }] }),
    );
    assert_eq!(stale.code(), "REVISION_CONFLICT");
    assert_eq!(f.read("a.md"), b"# a\n");
}

#[test]
fn documents_with_pending_proposals_unsaved_edits_panes_or_a_host_owner_survive() {
    let mut files = FIVE.to_vec();
    files.push(("f.md", b"# f\n"));
    let mut f = fixture_with(
        ServerConfig {
            max_cached_documents: 1,
            ..config(WriteMode::ReviewRequired)
        },
        &files,
    );
    // The host opened e.md itself: never closed by the server.
    let workspace = f.server.workspace_mut();
    let host_path = workspace.resolve("e.md").unwrap();
    workspace.open_document(&host_path).unwrap();

    // A pending proposal pins a.md.
    let token = f.revision("a.md");
    f.ok(
        "doc_apply_edits",
        json!({ "path": "a.md", "expected_revision": token,
                "edits": [{ "range": { "start": 0, "end": 0 }, "replacement": "x" }] }),
    );
    // Unsaved edits pin b.md; a pane pins c.md.
    f.revision("b.md");
    let workspace = f.server.workspace_mut();
    let b = workspace
        .find_open(&workspace.resolve("b.md").unwrap())
        .unwrap();
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "y")]);
    workspace
        .document_mut(b)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
    f.revision("c.md");
    let workspace = f.server.workspace_mut();
    let c = workspace
        .find_open(&workspace.resolve("c.md").unwrap())
        .unwrap();
    workspace.document_mut(c).unwrap().attach_pane();

    // d.md is clean and unpinned: it is the most recent now, then it is not.
    read_all(&mut f, &["d.md"]);
    assert!(
        open_names(&f).contains(&"d.md".to_owned()),
        "the newest is spared"
    );
    read_all(&mut f, &["f.md"]);
    let open = open_names(&f);
    for pinned in ["a.md", "b.md", "c.md", "e.md", "f.md"] {
        assert!(
            open.contains(&pinned.to_owned()),
            "{pinned} was closed: {open:?}"
        );
    }
    assert!(
        !open.contains(&"d.md".to_owned()),
        "d.md is evictable: {open:?}"
    );
    // The pending proposal still applies.
    let id = f.server.proposals().next().unwrap().id;
    f.server.accept_proposal(id).unwrap();
    assert_eq!(f.read("a.md"), b"x# a\n");
}
