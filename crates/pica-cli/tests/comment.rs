//! End-to-end integration tests for Issue #504 CLI:
//! - `pica comment list|add|reply|resolve|reopen|delete` with `--json` & `--dry-run`
//! - Zero `.md` byte mutation (SHA-256 invariant C-1..C-4)
//! - Auto-extraction of 32-char prefix/suffix context (including CJK & emoji)
//! - External edit relocation (`exact` -> `fuzzy` -> `orphaned`) without losing threads
//! - Agent attribution via env fingerprints (`CLAUDECODE`, `GEMINI_CLI`, etc.)
//! - Single-file zero-pollution contract (no `.pica-meta/` or `.pica-comments/` created)
//! - Stale sidecar cleanup in `pica clean` (`--dry-run`, `--sidecars`, and full clean)

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::{run, s, workspace};
use pica_cli::{CliError, Outcome};
use pica_sync::sha256_hex;
use pica_workspace::{
    BlockPresentation, SELECTOR_CONTEXT_CHARS, SIDECAR_COMMENTS_DIR, SIDECAR_META_DIR, SidecarStore,
};
use serde_json::Value;

fn file_sha256(path: &Path) -> String {
    sha256_hex(&fs::read(path).unwrap())
}

fn snapshot_tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn comment_full_lifecycle_preserves_markdown_sha256_and_json_schema() {
    let before = "这是一段非常非常长的前导上下文内容用来验证三十二字符截断边界🙂🚀";
    let quote = "核心批注目标";
    let after = "后续说明文字同样超过三十二个Unicode字符以确保不会切坏UTF8边界✨🎉";
    let doc_content = format!("# Architecture\r\n\r\n{before}{quote}{after}\r\n");

    let dir = workspace(&[("notes/spec.md", doc_content.as_bytes())]);
    let doc_path = dir.path().join("notes/spec.md");
    let orig_sha256 = file_sha256(&doc_path);
    let ws = s(dir.path());

    // 1. `add` auto-extracts 32-char prefix/suffix on CJK+emoji boundaries and writes only sidecar.
    let add = run(&[
        "comment",
        "add",
        "notes/spec.md",
        "--exact",
        quote,
        "--block-path",
        "heading:Architecture/p[0]",
        "--body",
        "Check this wording.",
        "--author",
        "Alice",
        "--client",
        "ReviewBot",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(add.result.unwrap(), Outcome::Success);
    let add_json: Value = serde_json::from_str(&add.stdout).unwrap();
    assert_eq!(add_json["action"], "add");
    assert_eq!(add_json["dry_run"], false);
    assert_eq!(add_json["saved"], true);
    assert_eq!(add_json["doc"], "notes/spec.md");
    assert!(
        add_json["sidecar_path"]
            .as_str()
            .unwrap()
            .starts_with(".pica-comments/")
    );
    let thread_id = add_json["thread"]["id"].as_str().unwrap().to_owned();
    assert!(thread_id.starts_with("cmt-"), "{thread_id}");
    assert_eq!(add_json["thread"]["status"], "open");
    assert_eq!(add_json["thread"]["author"], "Alice");
    assert_eq!(add_json["thread"]["agent"], "ReviewBot");
    assert_eq!(add_json["thread"]["body"], "Check this wording.");
    assert_eq!(add_json["thread"]["selector"]["exact"], quote);
    assert_eq!(
        add_json["thread"]["selector"]["prefix"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        SELECTOR_CONTEXT_CHARS
    );
    assert_eq!(
        add_json["thread"]["selector"]["suffix"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        SELECTOR_CONTEXT_CHARS
    );
    assert_eq!(
        add_json["thread"]["selector"]["block_path"],
        "heading:Architecture/p[0]"
    );
    assert_eq!(add_json["thread"]["anchor"]["status"], "exact");
    assert_eq!(add_json["thread"]["anchor"]["start_line"], 3);
    assert_eq!(add_json["thread"]["anchor"]["end_line"], 3);
    assert_eq!(add_json["thread"]["anchor"]["matched_text"], quote);
    assert_eq!(file_sha256(&doc_path), orig_sha256);

    // 2. `list` returns the thread with live relocated anchor and respects `--status`.
    let list_open = run(&[
        "comment",
        "list",
        "notes/spec.md",
        "--status",
        "open",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(list_open.result.unwrap(), Outcome::Success);
    let list_json: Value = serde_json::from_str(&list_open.stdout).unwrap();
    assert_eq!(list_json["doc"], "notes/spec.md");
    assert_eq!(list_json["status_filter"], "open");
    assert_eq!(list_json["total"], 1);
    assert_eq!(list_json["open_count"], 1);
    assert_eq!(list_json["resolved_count"], 0);
    assert_eq!(list_json["orphaned_count"], 0);
    assert_eq!(list_json["count"], 1);
    assert_eq!(list_json["threads"][0]["id"], thread_id);
    assert_eq!(list_json["threads"][0]["anchor"]["status"], "exact");

    let list_resolved_empty = run(&[
        "comment",
        "list",
        "notes/spec.md",
        "--status",
        "resolved",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(list_resolved_empty.result.unwrap(), Outcome::Success);
    let empty_json: Value = serde_json::from_str(&list_resolved_empty.stdout).unwrap();
    assert_eq!(empty_json["total"], 1);
    assert_eq!(empty_json["count"], 0);

    // Text mode output renders cleanly too.
    let list_text = run(&["comment", "list", "notes/spec.md", "--workspace", ws]);
    assert_eq!(list_text.result.unwrap(), Outcome::Success);
    assert!(list_text.stdout.contains(&thread_id));
    assert!(list_text.stdout.contains("L3 (exact)"));

    // 3. `reply` appends to the thread without touching `.md`.
    let reply = run(&[
        "comment",
        "reply",
        "notes/spec.md",
        "--thread",
        &thread_id,
        "--body",
        "Updated wording in next draft.",
        "--author",
        "Bob",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(reply.result.unwrap(), Outcome::Success);
    let reply_json: Value = serde_json::from_str(&reply.stdout).unwrap();
    assert_eq!(reply_json["action"], "reply");
    assert_eq!(reply_json["dry_run"], false);
    assert_eq!(reply_json["saved"], true);
    assert_eq!(reply_json["thread_id"], thread_id);
    assert!(
        reply_json["reply"]["id"]
            .as_str()
            .unwrap()
            .starts_with("rep-")
    );
    assert_eq!(reply_json["reply"]["author"], "Bob");
    assert_eq!(
        reply_json["reply"]["body"],
        "Updated wording in next draft."
    );
    assert_eq!(reply_json["thread"]["replies"].as_array().unwrap().len(), 1);
    assert_eq!(file_sha256(&doc_path), orig_sha256);

    // 4. `resolve` transitions `open` -> `resolved`.
    let resolve = run(&[
        "comment",
        "resolve",
        "notes/spec.md",
        "--thread",
        &thread_id,
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(resolve.result.unwrap(), Outcome::Success);
    let resolve_json: Value = serde_json::from_str(&resolve.stdout).unwrap();
    assert_eq!(resolve_json["action"], "resolve");
    assert_eq!(resolve_json["previous_status"], "open");
    assert_eq!(resolve_json["status"], "resolved");
    assert_eq!(resolve_json["thread"]["status"], "resolved");
    assert_eq!(file_sha256(&doc_path), orig_sha256);

    let list_resolved = run(&[
        "comment",
        "list",
        "notes/spec.md",
        "--status",
        "resolved",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(list_resolved.result.unwrap(), Outcome::Success);
    let resolved_json: Value = serde_json::from_str(&list_resolved.stdout).unwrap();
    assert_eq!(resolved_json["count"], 1);
    assert_eq!(resolved_json["resolved_count"], 1);
    assert_eq!(resolved_json["open_count"], 0);

    // 5. `reopen` transitions `resolved` -> `open`.
    let reopen = run(&[
        "comment",
        "reopen",
        "notes/spec.md",
        "--thread",
        &thread_id,
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(reopen.result.unwrap(), Outcome::Success);
    let reopen_json: Value = serde_json::from_str(&reopen.stdout).unwrap();
    assert_eq!(reopen_json["action"], "reopen");
    assert_eq!(reopen_json["previous_status"], "resolved");
    assert_eq!(reopen_json["status"], "open");
    assert_eq!(reopen_json["thread"]["status"], "open");
    assert_eq!(file_sha256(&doc_path), orig_sha256);

    // 6. `delete` tombstones the thread so `list` returns zero live threads.
    let delete = run(&[
        "comment",
        "delete",
        "notes/spec.md",
        "--thread",
        &thread_id,
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(delete.result.unwrap(), Outcome::Success);
    let delete_json: Value = serde_json::from_str(&delete.stdout).unwrap();
    assert_eq!(delete_json["action"], "delete");
    assert_eq!(delete_json["dry_run"], false);
    assert_eq!(delete_json["saved"], true);
    assert_eq!(delete_json["deleted"], true);
    assert_eq!(delete_json["thread_id"], thread_id);
    assert_eq!(file_sha256(&doc_path), orig_sha256);

    let list_after = run(&[
        "comment",
        "list",
        "notes/spec.md",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(list_after.result.unwrap(), Outcome::Success);
    let after_json: Value = serde_json::from_str(&list_after.stdout).unwrap();
    assert_eq!(after_json["total"], 0);
    assert_eq!(after_json["count"], 0);
    assert_eq!(file_sha256(&doc_path), orig_sha256);
}

#[test]
fn comment_dry_run_performs_zero_filesystem_mutations() {
    let dir = workspace(&[("doc.md", b"# Title\n\nAlpha target phrase for review.\n")]);
    let ws = s(dir.path());
    let comments_dir = dir.path().join(SIDECAR_COMMENTS_DIR);

    // 1. `add --dry-run --json` creates NOTHING on disk.
    let add_dry = run(&[
        "comment",
        "add",
        "doc.md",
        "--exact",
        "target phrase",
        "--body",
        "Preview only",
        "--workspace",
        ws,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(add_dry.result.unwrap(), Outcome::Success);
    let dry_json: Value = serde_json::from_str(&add_dry.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["saved"], false);
    assert_eq!(dry_json["thread"]["selector"]["exact"], "target phrase");
    assert_eq!(
        dry_json["thread"]["selector"]["prefix"],
        "# Title\n\nAlpha "
    );
    assert_eq!(dry_json["thread"]["selector"]["suffix"], " for review.\n");
    assert_eq!(dry_json["thread"]["anchor"]["status"], "exact");
    assert!(!comments_dir.exists(), ".pica-comments must not be created");

    // 2. Create one real thread, snapshot `.pica-comments/`, then test dry-run on all mutations.
    let add_real = run(&[
        "comment",
        "add",
        "doc.md",
        "--exact",
        "target phrase",
        "--body",
        "Persisted comment",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(add_real.result.unwrap(), Outcome::Success);
    let thread_id = serde_json::from_str::<Value>(&add_real.stdout).unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before_snapshot = snapshot_tree(&comments_dir);
    assert!(!before_snapshot.is_empty());

    let reply_dry = run(&[
        "comment",
        "reply",
        "doc.md",
        "--thread",
        &thread_id,
        "--body",
        "Dry reply",
        "--workspace",
        ws,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(reply_dry.result.unwrap(), Outcome::Success);
    let reply_dry_json: Value = serde_json::from_str(&reply_dry.stdout).unwrap();
    assert_eq!(reply_dry_json["dry_run"], true);
    assert_eq!(reply_dry_json["saved"], false);
    assert_eq!(
        reply_dry_json["thread"]["replies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let resolve_dry = run(&[
        "comment",
        "resolve",
        "doc.md",
        "--thread",
        &thread_id,
        "--workspace",
        ws,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(resolve_dry.result.unwrap(), Outcome::Success);
    let resolve_dry_json: Value = serde_json::from_str(&resolve_dry.stdout).unwrap();
    assert_eq!(resolve_dry_json["dry_run"], true);
    assert_eq!(resolve_dry_json["saved"], false);
    assert_eq!(resolve_dry_json["status"], "resolved");

    let reopen_dry = run(&[
        "comment",
        "reopen",
        "doc.md",
        "--thread",
        &thread_id,
        "--workspace",
        ws,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(reopen_dry.result.unwrap(), Outcome::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&reopen_dry.stdout).unwrap()["saved"],
        false
    );

    let delete_dry = run(&[
        "comment",
        "delete",
        "doc.md",
        "--thread",
        &thread_id,
        "--workspace",
        ws,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(delete_dry.result.unwrap(), Outcome::Success);
    let delete_dry_json: Value = serde_json::from_str(&delete_dry.stdout).unwrap();
    assert_eq!(delete_dry_json["dry_run"], true);
    assert_eq!(delete_dry_json["saved"], false);
    assert_eq!(delete_dry_json["deleted"], true);

    // Every sidecar file byte is unchanged!
    assert_eq!(snapshot_tree(&comments_dir), before_snapshot);

    // Missing thread ID still fails validation even under `--dry-run`.
    let missing_dry = run(&[
        "comment",
        "reply",
        "doc.md",
        "--thread",
        "cmt-does-not-exist",
        "--body",
        "Nope",
        "--workspace",
        ws,
        "--dry-run",
        "--json",
    ]);
    assert!(matches!(
        missing_dry.result,
        Err(CliError::CommandFailed { ref code, .. }) if code == "COMMENT_NOT_FOUND"
    ));
}

#[test]
fn comment_relocates_across_external_edits_exact_fuzzy_and_orphaned() {
    let orig = "Intro text before the target sentence.\n\nThe quick brown fox jumps over the lazy dog. Trailing context here.\n";
    let dir = workspace(&[("article.md", orig.as_bytes())]);
    let doc_path = dir.path().join("article.md");
    let ws = s(dir.path());

    let add = run(&[
        "comment",
        "add",
        "article.md",
        "--exact",
        "The quick brown fox",
        "--body",
        "Verify animal color.",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(add.result.unwrap(), Outcome::Success);
    let add_json: Value = serde_json::from_str(&add.stdout).unwrap();
    let thread_id = add_json["thread"]["id"].as_str().unwrap().to_owned();
    let orig_byte_start = add_json["thread"]["anchor"]["byte_start"].as_u64().unwrap();
    assert_eq!(add_json["thread"]["anchor"]["start_line"], 3);

    // 1. External edit inserts lines before quote -> exact relocation with shifted byte & line range.
    let shifted = format!("# Added Heading\n\nExtra paragraph line 1.\nExtra line 2.\n\n{orig}");
    fs::write(&doc_path, &shifted).unwrap();
    let list_exact = run(&["comment", "list", "article.md", "--workspace", ws, "--json"]);
    assert_eq!(list_exact.result.unwrap(), Outcome::Success);
    let exact_json: Value = serde_json::from_str(&list_exact.stdout).unwrap();
    assert_eq!(exact_json["threads"][0]["id"], thread_id);
    assert_eq!(exact_json["threads"][0]["anchor"]["status"], "exact");
    let shifted_start = exact_json["threads"][0]["anchor"]["byte_start"]
        .as_u64()
        .unwrap();
    assert!(shifted_start > orig_byte_start);
    assert_eq!(exact_json["threads"][0]["anchor"]["start_line"], 8);
    assert_eq!(
        exact_json["threads"][0]["anchor"]["matched_text"],
        "The quick brown fox"
    );

    // 2. External edit mutates a word inside the quote -> fuzzy relocation with score & updated slice.
    let fuzzy_doc = shifted.replace("The quick brown fox", "The quick red fox");
    fs::write(&doc_path, &fuzzy_doc).unwrap();
    let list_fuzzy = run(&["comment", "list", "article.md", "--workspace", ws, "--json"]);
    assert_eq!(list_fuzzy.result.unwrap(), Outcome::Success);
    let fuzzy_json: Value = serde_json::from_str(&list_fuzzy.stdout).unwrap();
    assert_eq!(fuzzy_json["threads"][0]["id"], thread_id);
    assert_eq!(fuzzy_json["threads"][0]["anchor"]["status"], "fuzzy");
    assert!(
        fuzzy_json["threads"][0]["anchor"]["score"]
            .as_f64()
            .unwrap()
            >= 0.58
    );
    assert_eq!(
        fuzzy_json["threads"][0]["anchor"]["matched_text"],
        "The quick red fox"
    );
    assert_eq!(fuzzy_json["threads"][0]["anchor"]["start_line"], 8);

    // 3. External edit deletes quoted section completely -> orphaned, but thread data stays intact.
    fs::write(
        &doc_path,
        "# Rewritten\n\nCompletely unrelated Rust compiler notes.\n",
    )
    .unwrap();
    let list_orphaned = run(&["comment", "list", "article.md", "--workspace", ws, "--json"]);
    assert_eq!(list_orphaned.result.unwrap(), Outcome::Success);
    let orphaned_json: Value = serde_json::from_str(&list_orphaned.stdout).unwrap();
    assert_eq!(orphaned_json["count"], 1);
    assert_eq!(orphaned_json["orphaned_count"], 1);
    assert_eq!(orphaned_json["threads"][0]["id"], thread_id);
    assert_eq!(orphaned_json["threads"][0]["body"], "Verify animal color.");
    assert_eq!(
        orphaned_json["threads"][0]["selector"]["exact"],
        "The quick brown fox"
    );
    assert_eq!(orphaned_json["threads"][0]["anchor"]["status"], "orphaned");
    assert!(orphaned_json["threads"][0]["anchor"]["byte_start"].is_null());
    assert!(orphaned_json["threads"][0]["anchor"]["start_line"].is_null());
}

#[test]
fn comment_auto_attributes_agent_from_env_when_client_omitted() {
    let dir = workspace(&[("note.md", b"# Note\n\nKey design paragraph.\n")]);
    let ws = s(dir.path());
    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let all_agent_vars = [
        "CLAUDECODE",
        "CODEX_SANDBOX",
        "CURSOR_TRACE_ID",
        "GEMINI_CLI",
        "OPENCODE",
        "AIDER_MODEL",
    ];

    let make_cmd = || {
        let mut cmd = Command::new(pica_bin);
        for var in all_agent_vars {
            cmd.env_remove(var);
        }
        cmd
    };

    // 1. `CLAUDECODE=1` auto-populates both `agent` and default `author` when `--client` is omitted.
    let out = make_cmd()
        .env("CLAUDECODE", "1")
        .args([
            "comment",
            "add",
            "note.md",
            "--exact",
            "Key design paragraph",
            "--body",
            "Automated review note.",
            "--workspace",
            ws,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let added: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(added["thread"]["agent"], "Claude Code");
    assert_eq!(added["thread"]["author"], "Claude Code");
    let thread_id = added["thread"]["id"].as_str().unwrap().to_owned();

    // 2. `GEMINI_CLI=1` on `reply` preserves explicit `--author` while setting `agent`.
    let out = make_cmd()
        .env("GEMINI_CLI", "1")
        .args([
            "comment",
            "reply",
            "note.md",
            "--thread",
            &thread_id,
            "--body",
            "Second opinion.",
            "--author",
            "Lead Reviewer",
            "--workspace",
            ws,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let replied: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(replied["reply"]["author"], "Lead Reviewer");
    assert_eq!(replied["reply"]["agent"], "Gemini CLI");

    // 3. Explicit `--client` overrides env fingerprint.
    let out = make_cmd()
        .env("CLAUDECODE", "1")
        .args([
            "comment",
            "reply",
            "note.md",
            "--thread",
            &thread_id,
            "--body",
            "Explicit client override.",
            "--client",
            "CustomReviewer",
            "--workspace",
            ws,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let override_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(override_json["reply"]["agent"], "CustomReviewer");
    assert_eq!(override_json["reply"]["author"], "CustomReviewer");

    // 4. Clean env without `--client` leaves `agent` null.
    let out = make_cmd()
        .args([
            "comment",
            "reply",
            "note.md",
            "--thread",
            &thread_id,
            "--body",
            "Human reply.",
            "--author",
            "Human",
            "--workspace",
            ws,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let human_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(human_json["reply"]["author"], "Human");
    assert!(human_json["reply"]["agent"].is_null());
}

#[test]
fn comment_single_file_guard_refuses_standalone_and_outside_paths_without_pollution() {
    let tmp = tempfile::tempdir().unwrap();
    let host_dir = tmp.path().join("downloads");
    let ws_dir = tmp.path().join("workspace");
    fs::create_dir_all(&host_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let standalone_md = host_dir.join("standalone.md");
    fs::write(&standalone_md, "# Loose Note\n\nStandalone text.\n").unwrap();
    let standalone_sha = file_sha256(&standalone_md);
    let standalone_s = s(&standalone_md);
    let ws_s = s(&ws_dir);

    // 1. Standalone absolute `.md` without `--workspace` -> rejected.
    let err_add = run(&[
        "comment",
        "add",
        standalone_s,
        "--exact",
        "Standalone text",
        "--body",
        "Should be rejected",
        "--json",
    ]);
    assert!(matches!(
        err_add.result,
        Err(CliError::CommandFailed { ref code, .. }) if code == "SINGLE_FILE_DISALLOWED"
    ));

    let err_list = run(&["comment", "list", standalone_s, "--json"]);
    assert!(matches!(
        err_list.result,
        Err(CliError::CommandFailed { ref code, .. }) if code == "SINGLE_FILE_DISALLOWED"
    ));

    // 2. Passing a file path as `--workspace` -> rejected.
    let err_ws_file = run(&[
        "comment",
        "add",
        "standalone.md",
        "--workspace",
        standalone_s,
        "--exact",
        "Standalone text",
        "--body",
        "Should be rejected",
        "--json",
    ]);
    assert!(matches!(
        err_ws_file.result,
        Err(CliError::CommandFailed { ref code, .. }) if code == "SINGLE_FILE_DISALLOWED"
    ));

    // 3. Relative traversal outside `--workspace` -> rejected.
    let err_rel_escape = run(&[
        "comment",
        "add",
        "../downloads/standalone.md",
        "--workspace",
        ws_s,
        "--exact",
        "Standalone text",
        "--body",
        "Should be rejected",
        "--json",
    ]);
    assert!(matches!(
        err_rel_escape.result,
        Err(CliError::CommandFailed { ref code, .. }) if code == "PATH_OUTSIDE_WORKSPACE"
    ));

    // 4. Absolute path outside `--workspace` -> rejected.
    let err_abs_escape = run(&[
        "comment",
        "add",
        standalone_s,
        "--workspace",
        ws_s,
        "--exact",
        "Standalone text",
        "--body",
        "Should be rejected",
        "--json",
    ]);
    assert!(matches!(
        err_abs_escape.result,
        Err(CliError::CommandFailed { ref code, .. }) if code == "PATH_OUTSIDE_WORKSPACE"
    ));

    // Zero sidecar pollution anywhere and `.md` untouched!
    assert!(!host_dir.join(SIDECAR_COMMENTS_DIR).exists());
    assert!(!host_dir.join(SIDECAR_META_DIR).exists());
    assert!(!ws_dir.join(SIDECAR_COMMENTS_DIR).exists());
    assert!(!ws_dir.join(SIDECAR_META_DIR).exists());
    assert_eq!(file_sha256(&standalone_md), standalone_sha);
}

#[test]
fn comment_merges_multi_device_threads_deterministically() {
    let dir = workspace(&[(
        "shared.md",
        b"# Shared\n\nAlpha sentence.\nBeta sentence.\n",
    )]);
    let ws = s(dir.path());

    let add_a = run(&[
        "comment",
        "--workspace",
        ws,
        "--device-id",
        "dev-alpha",
        "--json",
        "add",
        "shared.md",
        "--exact",
        "Alpha sentence",
        "--body",
        "From device alpha",
        "--author",
        "Alice",
    ]);
    assert_eq!(add_a.result.unwrap(), Outcome::Success);
    let thread_a = serde_json::from_str::<Value>(&add_a.stdout).unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let add_b = run(&[
        "comment",
        "--workspace",
        ws,
        "--device-id",
        "dev-beta",
        "--json",
        "add",
        "shared.md",
        "--exact",
        "Beta sentence",
        "--body",
        "From device beta",
        "--author",
        "Bob",
    ]);
    assert_eq!(add_b.result.unwrap(), Outcome::Success);

    // Device beta replies to device alpha's thread.
    let reply_b = run(&[
        "comment",
        "--workspace",
        ws,
        "--device-id",
        "dev-beta",
        "--json",
        "reply",
        "shared.md",
        "--thread",
        &thread_a,
        "--body",
        "Reply from beta",
        "--author",
        "Bob",
    ]);
    assert_eq!(reply_b.result.unwrap(), Outcome::Success);

    // Listing from a third device sees both threads and the cross-device reply merged.
    let listed = run(&[
        "comment",
        "--workspace",
        ws,
        "--device-id",
        "dev-gamma",
        "--json",
        "list",
        "shared.md",
    ]);
    assert_eq!(listed.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&listed.stdout).unwrap();
    assert_eq!(v["total"], 2);
    let threads = v["threads"].as_array().unwrap();
    let alpha_thread = threads.iter().find(|t| t["id"] == thread_a).unwrap();
    assert_eq!(alpha_thread["replies"].as_array().unwrap().len(), 1);
    assert_eq!(alpha_thread["replies"][0]["body"], "Reply from beta");
}

#[test]
fn clean_removes_stale_sidecars_in_dry_run_and_apply_while_preserving_live_docs() {
    let dir = workspace(&[
        ("keep.md", b"# Keep\n\nLive content stays.\n"),
        ("stale.md", b"# Stale\n\nSoon deleted.\n"),
        ("stale2.md", b"# Stale 2\n\nAlso deleted.\n"),
    ]);
    fs::create_dir_all(dir.path().join("empty_folder/nested")).unwrap();
    let ws = s(dir.path());

    // Create comment sidecars via CLI + presentation meta sidecars via SidecarStore.
    for (doc, quote) in [
        ("keep.md", "Live content stays"),
        ("stale.md", "Soon deleted"),
        ("stale2.md", "Also deleted"),
    ] {
        let r = run(&[
            "comment",
            "add",
            doc,
            "--exact",
            quote,
            "--body",
            "Review note",
            "--workspace",
            ws,
            "--device-id",
            "dev-cli",
            "--json",
        ]);
        assert_eq!(r.result.unwrap(), Outcome::Success);
    }

    let mut store = SidecarStore::open(dir.path(), "dev-cli").unwrap();
    let overlay = BlockPresentation {
        code_wrap: Some(true),
        folded: Some(true),
    };
    for doc in ["keep.md", "stale.md", "stale2.md"] {
        store
            .set_block_presentation(doc, "fold:fenced_code:abc#0", overlay.clone())
            .unwrap();
    }
    let stale_comment_file = store.comments_file_path("stale.md").unwrap();
    let stale2_comment_file = store.comments_file_path("stale2.md").unwrap();
    let keep_comment_file = store.comments_file_path("keep.md").unwrap();
    assert!(stale_comment_file.is_file());
    assert!(stale2_comment_file.is_file());
    assert!(keep_comment_file.is_file());

    // Delete `stale.md` only first and test `pica clean --sidecars` dry-run + apply.
    fs::remove_file(dir.path().join("stale.md")).unwrap();

    let sidecar_dry = run(&[
        "clean",
        "--workspace",
        ws,
        "--sidecars",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(sidecar_dry.result.unwrap(), Outcome::Success);
    let sd_json: Value = serde_json::from_str(&sidecar_dry.stdout).unwrap();
    assert_eq!(sd_json["dry_run"], true);
    assert_eq!(sd_json["removed_dirs"].as_array().unwrap().len(), 0);
    assert_eq!(sd_json["sidecars"]["dry_run"], true);
    assert_eq!(
        sd_json["sidecars"]["removed_meta_docs"],
        serde_json::json!(["stale.md"])
    );
    assert_eq!(
        sd_json["sidecars"]["removed_comment_docs"],
        serde_json::json!(["stale.md"])
    );
    assert_eq!(sd_json["sidecars"]["removed_meta_entries"], 1);
    assert_eq!(sd_json["sidecars"]["removed_comment_files"], 1);
    assert!(stale_comment_file.is_file());
    assert!(dir.path().join("empty_folder/nested").is_dir());

    let sidecar_apply = run(&["clean", "--workspace", ws, "--sidecars", "--json"]);
    assert_eq!(sidecar_apply.result.unwrap(), Outcome::Success);
    let sa_json: Value = serde_json::from_str(&sidecar_apply.stdout).unwrap();
    assert_eq!(sa_json["dry_run"], false);
    assert_eq!(sa_json["removed_dirs"].as_array().unwrap().len(), 0);
    assert_eq!(sa_json["sidecars"]["removed_meta_entries"], 1);
    assert_eq!(sa_json["sidecars"]["removed_comment_files"], 1);
    assert!(!stale_comment_file.exists());
    // `--sidecars` leaves empty folders alone and preserves live documents.
    assert!(dir.path().join("empty_folder/nested").is_dir());
    assert!(keep_comment_file.is_file());
    assert!(stale2_comment_file.is_file());

    // Now delete `stale2.md` and run plain `pica clean` (dry-run then apply) to verify both
    // empty folders and orphaned sidecars are cleaned together.
    fs::remove_file(dir.path().join("stale2.md")).unwrap();

    let full_dry = run(&["clean", "--workspace", ws, "--dry-run", "--json"]);
    assert_eq!(full_dry.result.unwrap(), Outcome::Success);
    let fd_json: Value = serde_json::from_str(&full_dry.stdout).unwrap();
    assert_eq!(fd_json["dry_run"], true);
    assert_eq!(fd_json["removed_dirs"].as_array().unwrap().len(), 2);
    assert_eq!(
        fd_json["sidecars"]["removed_comment_docs"],
        serde_json::json!(["stale2.md"])
    );
    assert!(stale2_comment_file.is_file());
    assert!(dir.path().join("empty_folder/nested").is_dir());

    let full_apply = run(&["clean", "--workspace", ws, "--json"]);
    assert_eq!(full_apply.result.unwrap(), Outcome::Success);
    let fa_json: Value = serde_json::from_str(&full_apply.stdout).unwrap();
    assert_eq!(fa_json["dry_run"], false);
    assert_eq!(fa_json["removed_dirs"].as_array().unwrap().len(), 2);
    assert_eq!(fa_json["sidecars"]["removed_meta_entries"], 1);
    assert_eq!(fa_json["sidecars"]["removed_comment_files"], 1);
    assert!(!stale2_comment_file.exists());
    assert!(!dir.path().join("empty_folder").exists());

    // `keep.md` comments and presentation metadata remain intact!
    assert!(keep_comment_file.is_file());
    let keep_list = run(&["comment", "list", "keep.md", "--workspace", ws, "--json"]);
    assert_eq!(keep_list.result.unwrap(), Outcome::Success);
    let kl_json: Value = serde_json::from_str(&keep_list.stdout).unwrap();
    assert_eq!(kl_json["total"], 1);
    assert_eq!(
        store
            .get_block_presentation("keep.md", "fold:fenced_code:abc#0")
            .unwrap(),
        Some(overlay)
    );

    // Subsequent clean in text mode reports clean workspace.
    let clean_text = run(&["clean", "--workspace", ws]);
    assert_eq!(clean_text.result.unwrap(), Outcome::Success);
    assert!(clean_text.stdout.contains("Workspace is clean"));
}

#[test]
fn comment_add_disambiguates_repeated_quote_with_explicit_prefix_and_auto_suffix() {
    let doc = "Alpha TODO first item.\nBeta TODO second item.\nGamma TODO third item.\n";
    let dir = workspace(&[("tasks.md", doc.as_bytes())]);
    let ws = s(dir.path());

    let add = run(&[
        "comment",
        "add",
        "tasks.md",
        "--exact",
        "TODO",
        "--prefix",
        "Beta ",
        "--body",
        "Handle second item first.",
        "--workspace",
        ws,
        "--json",
    ]);
    assert_eq!(add.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&add.stdout).unwrap();
    assert_eq!(v["thread"]["selector"]["prefix"], "Beta ");
    assert_eq!(
        v["thread"]["selector"]["suffix"],
        " second item.\nGamma TODO third i"
    );
    assert_eq!(v["thread"]["anchor"]["status"], "exact");
    assert_eq!(v["thread"]["anchor"]["start_line"], 2);
}
