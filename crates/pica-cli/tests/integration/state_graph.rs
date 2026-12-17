//! CLI `pica state-graph` verification, Mermaid export, offline plugin graph
//! linting, and live trace inspection tests (`#567`).

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use crate::common::{run, s};
use pica_cli::Outcome;
use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn state_graph_verify_checks_all_six_canonical_host_subgraphs() {
    let out = run(&["state-graph", "verify", "--json"]);
    assert_eq!(out.result.unwrap(), Outcome::Success);
    let parsed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(parsed["ok"], true);
    let graphs = parsed["graphs"].as_array().unwrap();
    assert_eq!(graphs.len(), 6);
    for (idx, code) in ["G1", "G2", "G3", "G4", "G5", "G6"].iter().enumerate() {
        assert_eq!(graphs[idx]["id"], *code);
        assert_eq!(graphs[idx]["ok"], true);
        assert_eq!(graphs[idx]["scc_count"], 1);
        assert!(graphs[idx]["violations"].as_array().unwrap().is_empty());
    }
}

#[test]
fn state_graph_mermaid_renders_selected_subgraph_and_plugin_manifest() {
    let out = run(&["state-graph", "mermaid", "--graph", "g2"]);
    assert_eq!(out.result.unwrap(), Outcome::Success);
    assert!(out.stdout.contains("```mermaid"));
    assert!(out.stdout.contains("flowchart TD"));
    assert!(out.stdout.contains("BaseSurface"));
    assert!(out.stdout.contains("ConfirmModal"));

    let plugin_dir = repo_root().join("examples/plugins/heading-normalizer");
    let p_out = run(&["state-graph", "mermaid", "--plugin", s(&plugin_dir)]);
    assert_eq!(p_out.result.unwrap(), Outcome::Success);
    assert!(p_out.stdout.contains("flowchart TD"));
}

#[test]
fn state_graph_verify_plugin_accepts_repo_examples_and_rejects_dead_end_graph() {
    for rel in [
        "examples/plugins/doc-insights-panel",
        "examples/plugins/heading-normalizer/plugin.toml",
    ] {
        let target = repo_root().join(rel);
        let out = run(&[
            "state-graph",
            "verify-plugin",
            s(&target),
            "--json",
            "--mermaid",
        ]);
        assert_eq!(
            out.result.unwrap(),
            Outcome::Success,
            "failed on {rel}: {}",
            out.stdout
        );
        let parsed: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["explicit_state_graph"], true);
        assert_eq!(parsed["scc_count"], 1);
        assert!(parsed["mermaid"].as_str().unwrap().contains("flowchart TD"));
    }

    // Broken plugin with a dead-end state (SCC > 1) must fail with Outcome::Problems.
    let tmp = tempfile::tempdir().unwrap();
    let bad_toml = tmp.path().join("plugin.toml");
    std::fs::write(
        &bad_toml,
        r#"
id = "test.dead.end"
name = "Dead End Plugin"
version = "0.1.0"
description = "Intentionally non-SCC plugin for CLI verification test."
layer = 1
backend = "psychoscript"
entry = "init.js"
permissions = ["doc.read"]
slots = []

[state_graph]
initial = "start"

[[state_graph.nodes]]
id = "start"
label = "Start"
allowed_actions = ["go"]
stores = []
on_exit = "noop"

[[state_graph.nodes]]
id = "trapped"
label = "Trapped"
allowed_actions = []
stores = []
on_exit = "noop"

[[state_graph.edges]]
from = "start"
action = "go"
to = "trapped"
effects = []
"#,
    )
    .unwrap();

    let bad = run(&["state-graph", "verify-plugin", s(&bad_toml), "--json"]);
    assert_eq!(bad.result.unwrap(), Outcome::Problems);
    let parsed: Value = serde_json::from_str(&bad.stdout).unwrap();
    assert_eq!(parsed["ok"], false);
    assert!(
        !parsed["violations"].as_array().unwrap().is_empty(),
        "expected SCC violation in {}",
        bad.stdout
    );
}

#[test]
fn state_graph_live_reports_clean_offline_json_when_desktop_is_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let out = run(&[
        "state-graph",
        "live",
        "--workspace",
        s(tmp.path()),
        "--ipc-dir",
        s(tmp.path()),
        "--json",
    ]);
    assert_eq!(out.result.unwrap(), Outcome::Success);
    let parsed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(parsed["live"], false);
}
