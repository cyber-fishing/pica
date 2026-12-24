//! Issue #595 end-to-end Agent verification loop:
//! - `pica check --stdin/--block-ref/--rule/--severity/--fix-dry-run/--fix --json`
//! - `pica format --block-ref/--level 1|2/--cjk-spacing/--stdin`
//! - `pica verify` (Markdown + Lint + LaTeX + Mermaid + local links + custom syntax + format)
//! - `pica doc apply --format-touched --verify` (rejects newly introduced errors
//!   with actionable `block_ref` + `suggested_edit` and never enters human review)
//! - Live daemon IPC roundtrip (`--live`) for `check`, `format`, `verify`, and `doc apply`.

use crate::common::{run, run_with_stdin, s, workspace};
use pica_cli::Outcome;
use serde_json::Value;

#[test]
fn check_stdin_block_ref_filters_and_fix_dry_run_then_fix_closed_loop() {
    // 1. `--stdin --json` emits enriched `block_ref`, `can_auto_fix`, `suggested_edit`, `snippet`.
    let r = run_with_stdin(
        &["check", "--stdin", "--json"],
        "# Title\n\nParagraph with $ x + y $ and trailing \n",
    );
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let items: Vec<Value> = serde_json::from_str(&r.stdout).unwrap();
    assert!(items.len() >= 2, "{items:?}");
    for item in &items {
        assert!(
            item["block_ref"]
                .as_str()
                .is_some_and(|b| b.starts_with('#'))
        );
        assert_eq!(item["can_auto_fix"], true);
        assert!(item["suggested_edit"]["edits"].is_array());
        assert!(item["snippet"].as_str().is_some_and(|s| !s.is_empty()));
    }

    // 2. `--rule` and `--severity` filtering + `--block-ref` scoping + `--fix-dry-run` / `--fix`.
    let dir = workspace(&[(
        "note.md",
        b"# Title\n\nTrailing \n\n```rust\nfn main() {}\n",
    )]);
    let outline = run(&[
        "doc",
        "outline",
        "note.md",
        "--workspace",
        s(dir.path()),
        "--headless",
        "--json",
    ]);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let fence_ref = outline_json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == "fenced_code_block")
        .unwrap()["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();

    // Scoped to block #3 (fence): only VMD001 returned, VML001 in block #2 excluded.
    let scoped = run(&[
        "check",
        "--workspace",
        s(dir.path()),
        "--block-ref",
        &fence_ref,
        "--json",
        "note.md",
    ]);
    assert_eq!(scoped.result.unwrap(), Outcome::Problems);
    let scoped_items: Vec<Value> = serde_json::from_str(&scoped.stdout).unwrap();
    assert_eq!(scoped_items.len(), 1);
    assert_eq!(scoped_items[0]["code"], "VMD001");
    assert_eq!(scoped_items[0]["block_ref"], fence_ref);

    // `--fix-dry-run` leaves disk untouched and reports concrete hunks.
    let before = std::fs::read_to_string(dir.path().join("note.md")).unwrap();
    let dry = run(&[
        "check",
        "--workspace",
        s(dir.path()),
        "--fix-dry-run",
        "--json",
        "note.md",
    ]);
    assert_eq!(dry.result.unwrap(), Outcome::Success);
    let dry_json: Value = serde_json::from_str(&dry.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["applied"], false);
    assert!(dry_json["fixed_count"].as_u64().unwrap() >= 2);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("note.md")).unwrap(),
        before
    );

    // `--fix` applies safe preferred fixes cleanly and leaves zero problems.
    let applied = run(&[
        "check",
        "--workspace",
        s(dir.path()),
        "--fix",
        "--json",
        "note.md",
    ]);
    assert_eq!(applied.result.unwrap(), Outcome::Success);
    let applied_json: Value = serde_json::from_str(&applied.stdout).unwrap();
    assert_eq!(applied_json["applied"], true);
    assert_eq!(applied_json["remaining_problems"], 0);
}

#[test]
fn format_supports_single_block_ref_and_level2_constructive_repairs() {
    let dir = workspace(&[("doc.md", b"#   Dirty Heading\n\n|a|b|\n|-|-|\n|1|\n")]);
    let outline = run(&[
        "doc",
        "outline",
        "doc.md",
        "--workspace",
        s(dir.path()),
        "--headless",
        "--json",
    ]);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let table_ref = outline_json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == "table")
        .unwrap()["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();

    // Format ONLY the jagged table with `--level 2 --block-ref`: pads & aligns table,
    // while leaving `#   Dirty Heading` untouched (zero unrelated diff!).
    let res = run(&[
        "format",
        "--workspace",
        s(dir.path()),
        "--block-ref",
        &table_ref,
        "--level",
        "2",
        "--write",
        "--json",
        "doc.md",
    ]);
    assert_eq!(res.result.unwrap(), Outcome::Success);
    let after = std::fs::read_to_string(dir.path().join("doc.md")).unwrap();
    assert!(
        after.starts_with("#   Dirty Heading\n"),
        "block #1 untouched:\n{after}"
    );
    assert!(
        after.contains("| a   | b   |\n| --- | --- |\n| 1   |     |\n"),
        "table repaired & aligned:\n{after}"
    );
}

#[test]
fn verify_unifies_markdown_latex_mermaid_links_custom_syntax_and_format() {
    let dir = workspace(&[
        (
            "bad.md",
            b"#   Title\n\n$$\n\\frac{1}{\n$$\n\n```mermaid\nflowchart TD\nsubgraph Broken\n  A --> B\n```\n\n[missing](nope.png)\n\n|a|b|\n|-|-|\n|1|\n",
        ),
        (
            ".pica-syntax.toml",
            b"[[inline]]\nid = \"bad\"\nname = \"Bad\"\nstart = \"**\"\nend = \"**\"\n",
        ),
    ]);

    let res = run(&["verify", "--workspace", s(dir.path()), "--json"]);
    assert_eq!(res.result.unwrap(), Outcome::Problems);
    let json: Value = serde_json::from_str(&res.stdout).unwrap();
    assert_eq!(json["ok"], false);
    assert!(
        json["summary"]["latex_errors"].as_u64().unwrap() >= 1,
        "{json}"
    );
    assert!(
        json["summary"]["mermaid_errors"].as_u64().unwrap() >= 1,
        "{json}"
    );
    assert!(
        json["summary"]["broken_links"].as_u64().unwrap() >= 1,
        "{json}"
    );
    assert!(
        json["summary"]["malformed_tables"].as_u64().unwrap() >= 1,
        "{json}"
    );
    assert_eq!(json["summary"]["syntax_has_errors"], true, "{json}");
    assert_eq!(json["summary"]["files_needing_format"], 1, "{json}");

    // Clean workspace passes `pica verify` with exit code 0.
    let clean = workspace(&[("ok.md", b"# Title\n\nClean paragraph.\n")]);
    let ok = run(&["verify", "--workspace", s(clean.path()), "--json"]);
    assert_eq!(ok.result.unwrap(), Outcome::Success);
    let ok_json: Value = serde_json::from_str(&ok.stdout).unwrap();
    assert_eq!(ok_json["ok"], true);
}

#[test]
fn doc_apply_format_touched_and_verify_rejects_broken_writes_and_accepts_clean_edits() {
    let dir = workspace(&[(
        "guide.md",
        b"#   Untouched Dirty Heading\n\nOriginal paragraph.\n",
    )]);
    let outline = run(&[
        "doc",
        "outline",
        "guide.md",
        "--workspace",
        s(dir.path()),
        "--headless",
        "--json",
    ]);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let para_ref = outline_json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == "paragraph")
        .unwrap()["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Writing broken unclosed `$$`, bad Mermaid, broken link, or jagged table is REJECTED
    //    by `--verify` with actionable `block_ref` + `suggested_edit`, leaving disk untouched!
    let bad_payload = serde_json::json!([{
        "block_ref": para_ref,
        "replacement": "$$\n\\alpha\n\n[broken](missing.png)\n\n| a | b |\n| - | - |\n| 1 |\n"
    }])
    .to_string();
    let rejected = run(&[
        "doc",
        "apply",
        "guide.md",
        "--workspace",
        s(dir.path()),
        "--headless",
        "--edits-json",
        &bad_payload,
        "--format-touched",
        "--verify",
        "--json",
    ]);
    assert_eq!(rejected.result.unwrap(), Outcome::Problems);
    let rej_json: Value = serde_json::from_str(&rejected.stdout).unwrap();
    assert_eq!(rej_json["code"], "VERIFY_FAILED", "{rej_json}");
    assert_eq!(rej_json["rejected"], true);
    let new_errors = rej_json["new_errors"].as_array().unwrap();
    assert!(
        new_errors.iter().any(|e| e["code"] == "VMD002"),
        "must report unclosed $$: {rej_json}"
    );
    assert!(
        new_errors.iter().any(|e| e["block_ref"].is_string()),
        "must attach block_ref: {rej_json}"
    );
    assert!(
        new_errors.iter().any(|e| e["suggested_edit"].is_object()),
        "must attach suggested_edit: {rej_json}"
    );
    // File on disk must remain completely unchanged.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("guide.md")).unwrap(),
        "#   Untouched Dirty Heading\n\nOriginal paragraph.\n"
    );

    // 2. Also verify in `review-required` mode that a rejected write NEVER enters the proposal queue!
    let mut server = pica_mcp::McpServer::new(
        pica_workspace::WorkspaceSession::open_unwatched(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .unwrap(),
        pica_mcp::ServerConfig {
            mode: pica_mcp::WriteMode::ReviewRequired,
            ..pica_mcp::ServerConfig::default()
        },
    );
    let err = server
        .execute_command(
            "TestAgent",
            "doc_apply_edits",
            serde_json::json!({
                "path": "guide.md",
                "edits": [{ "block_ref": para_ref, "replacement": "```mermaid\nflowchart TD\nsubgraph Unclosed\n  A --> B\n```\n" }],
                "format_touched": true,
                "verify": true,
            }),
            None,
        )
        .expect_err("broken mermaid must be rejected before review queue");
    assert_eq!(err.code, pica_mcp::ErrorCode::VerifyFailed);
    assert_eq!(
        server.proposals().count(),
        0,
        "rejected writes must never enter human review queue"
    );

    // 3. Clean edit with `--format-touched --verify` succeeds, formats ONLY the touched
    //    table block, and leaves `#   Untouched Dirty Heading` untouched!
    let good_payload = serde_json::json!([{
        "block_ref": para_ref,
        "replacement": "|a|b|\n|-|-|\n|1|2|\n"
    }])
    .to_string();
    let accepted = run(&[
        "doc",
        "apply",
        "guide.md",
        "--workspace",
        s(dir.path()),
        "--headless",
        "--edits-json",
        &good_payload,
        "--format-touched",
        "--verify",
        "--json",
    ]);
    assert_eq!(accepted.result.unwrap(), Outcome::Success);
    let acc_json: Value = serde_json::from_str(&accepted.stdout).unwrap();
    assert_eq!(acc_json["verified"], true);
    assert_eq!(acc_json["formatted_touched"], true);
    let final_text = std::fs::read_to_string(dir.path().join("guide.md")).unwrap();
    assert!(
        final_text.starts_with("#   Untouched Dirty Heading\n"),
        "untouched heading must not be polluted:\n{final_text}"
    );
    assert!(
        final_text.contains("| a   | b   |\n| --- | --- |\n| 1   | 2   |\n"),
        "touched block must be formatted:\n{final_text}"
    );
}

#[cfg(unix)]
#[test]
fn live_desktop_ipc_roundtrip_for_check_format_verify_and_doc_apply_verify() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use pica_ipc::{ClientKind, Endpoint, Request, Response, SingleInstance};
    use pica_mcp::{McpServer, ServerConfig, WriteMode};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    let ipc_dir = tempfile::tempdir().unwrap();
    let dir = workspace(&[("live.md", b"# Title\n\n|a|b|\n|-|-|\n|1|2|\n")]);
    let endpoint = Endpoint::new(ipc_dir.path().to_path_buf());
    let listener = SingleInstance::acquire(endpoint).unwrap().unwrap();
    let ws_path = dir.path().to_path_buf();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let server_handle = std::thread::spawn(move || {
        let session =
            WorkspaceSession::open_unwatched(&ws_path, WorkspaceConfig::default()).unwrap();
        let mut mcp = McpServer::new(
            session,
            ServerConfig {
                mode: WriteMode::AutoApply,
                ..ServerConfig::default()
            },
        );
        mcp.enable_live();
        while !stop_srv.load(Ordering::Relaxed) {
            let Some(pending) = listener.try_accept_pending().unwrap() else {
                std::thread::sleep(std::time::Duration::from_millis(2));
                continue;
            };
            let mut conn = pending.handshake().unwrap();
            assert_eq!(conn.kind(), ClientKind::Cli);
            let req = conn.receive().unwrap().unwrap();
            let resp = match req {
                Request::Command {
                    command,
                    args,
                    client,
                    ..
                } => match mcp.execute_command(
                    client.as_deref().unwrap_or("pica-cli"),
                    &command,
                    args,
                    None,
                ) {
                    Ok(data) => Response::CommandResult { data },
                    Err(failure) if failure.code == pica_mcp::ErrorCode::VerifyFailed => {
                        Response::error_with_hint(
                            failure.code.as_str(),
                            failure.message.clone(),
                            failure.to_value().to_string(),
                        )
                    }
                    Err(failure) => Response::error(failure.code.as_str(), failure.message),
                },
                other => panic!("unexpected IPC request: {other:?}"),
            };
            conn.respond(&resp).unwrap();
        }
    });

    // 1. `pica verify --live --json` sees formatting drift on live buffer.
    let v1 = run(&[
        "verify",
        "--workspace",
        s(dir.path()),
        "--live",
        "--ipc-dir",
        s(ipc_dir.path()),
        "--json",
        "live.md",
    ]);
    assert_eq!(v1.result.unwrap(), Outcome::Problems);
    let v1_json: Value = serde_json::from_str(&v1.stdout).unwrap();
    assert_eq!(v1_json["summary"]["files_needing_format"], 1);

    // 2. `pica format --live --write --json` formats the live buffer in place.
    let fmt = run(&[
        "format",
        "--workspace",
        s(dir.path()),
        "--live",
        "--ipc-dir",
        s(ipc_dir.path()),
        "--write",
        "--json",
        "live.md",
    ]);
    assert_eq!(fmt.result.unwrap(), Outcome::Success);

    // 3. `pica verify --live --json` now passes cleanly!
    let v2 = run(&[
        "verify",
        "--workspace",
        s(dir.path()),
        "--live",
        "--ipc-dir",
        s(ipc_dir.path()),
        "--json",
        "live.md",
    ]);
    assert_eq!(v2.result.unwrap(), Outcome::Success);

    // 4. `pica check --live --json` returns clean empty array.
    let chk = run(&[
        "check",
        "--workspace",
        s(dir.path()),
        "--live",
        "--ipc-dir",
        s(ipc_dir.path()),
        "--json",
        "live.md",
    ]);
    assert_eq!(chk.result.unwrap(), Outcome::Success);
    let chk_json: Value = serde_json::from_str(&chk.stdout).unwrap();
    assert_eq!(chk_json.as_array().unwrap().len(), 0);

    // 5. `pica doc outline --live --json` + `pica doc apply --live --verify --json`
    //    preserves structured VERIFY_FAILED payload over live Unix IPC.
    let outline = run(&[
        "doc",
        "outline",
        "live.md",
        "--workspace",
        s(dir.path()),
        "--live",
        "--ipc-dir",
        s(ipc_dir.path()),
        "--json",
    ]);
    assert_eq!(outline.result.unwrap(), Outcome::Success);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let table_ref = outline_json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == "table")
        .unwrap()["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();
    let bad_edit = serde_json::json!([{
        "block_ref": table_ref,
        "replacement": "$$\n\\frac{1}{\n$$\n"
    }])
    .to_string();
    let rej = run(&[
        "doc",
        "apply",
        "live.md",
        "--workspace",
        s(dir.path()),
        "--live",
        "--ipc-dir",
        s(ipc_dir.path()),
        "--edits-json",
        &bad_edit,
        "--verify",
        "--json",
    ]);
    assert_eq!(rej.result.unwrap(), Outcome::Problems);
    let rej_json: Value = serde_json::from_str(&rej.stdout).unwrap();
    assert_eq!(rej_json["code"], "VERIFY_FAILED", "{rej_json}");
    assert!(
        rej_json["new_errors"]
            .as_array()
            .is_some_and(|errs| errs.iter().any(|e| e["code"] == "VMD201")),
        "structured VMD201 must survive live IPC: {rej_json}"
    );

    stop.store(true, Ordering::Relaxed);
    server_handle.join().unwrap();
}
