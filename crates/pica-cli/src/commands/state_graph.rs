//! `pica state-graph`: offline SCC/store verification, Mermaid export, third-party
//! plugin `[state_graph]` linting, and live desktop transition-trace inspection (`#567`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use pica_settings::ExternalPluginManifest;
use pica_workbench::state_graph::catalog::{
    all_host_subgraphs, g1_window_surface_spec, g2_overlay_focus_spec, g3_editor_interaction_spec,
    g4_doc_persistence_spec, g5_agent_review_spec, g6_plugin_lifecycle_spec,
};
use pica_workbench::state_graph::plugin_graph::validate_plugin_manifest_graph;
use pica_workbench::state_graph::{GraphSpec, render_mermaid, verify_graph};
use serde_json::{Value, json};

use crate::cli::{StateGraphAction, StateGraphArgs, StateGraphTarget};
use crate::commands::Outcome;
use crate::commands::control::{LiveDispatchError, canonical_dir, send_live_command};
use crate::error::CliError;
use crate::output::write_json_pretty;

/// Executes `pica state-graph ...`.
///
/// # Errors
///
/// Returns [`CliError`] on I/O, manifest read, or remote IPC errors.
pub fn run(args: &StateGraphArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    match &args.action {
        StateGraphAction::Verify { json: as_json } => run_verify(*as_json, output),
        StateGraphAction::Mermaid { graph, plugin } => {
            run_mermaid(*graph, plugin.as_deref(), output)
        }
        StateGraphAction::VerifyPlugin {
            path,
            json: as_json,
            mermaid,
        } => run_verify_plugin(path, *as_json, *mermaid, output),
        StateGraphAction::Live {
            workspace,
            ipc_dir,
            tail,
            json: as_json,
        } => run_live(workspace, ipc_dir.as_deref(), *tail, *as_json, output),
        StateGraphAction::UiMatrix { write } => run_ui_matrix(write.as_deref(), output),
    }
}

fn run_ui_matrix(write_path: Option<&Path>, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let md = pica_workbench::ui_mirror::render_ui_action_matrix_markdown();
    if let Some(path) = write_path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CliError::io(format!("creating {}", parent.display()), e))?;
        }
        fs::write(path, md.as_bytes())
            .map_err(|e| CliError::io(format!("writing {}", path.display()), e))?;
        writeln!(output, "wrote {} ({} bytes)", path.display(), md.len())
            .map_err(|e| CliError::io("writing output", e))?;
    } else {
        output
            .write_all(md.as_bytes())
            .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(Outcome::Success)
}

fn run_verify(as_json: bool, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let specs = all_host_subgraphs();
    let mut rows = Vec::with_capacity(specs.len());
    let mut all_ok = true;

    for spec in &specs {
        let code = spec.subgraph.code();
        match verify_graph(spec) {
            Ok(summary) => {
                rows.push(json!({
                    "id": code,
                    "title": spec.title,
                    "nodes": summary.node_count,
                    "edges": summary.edge_count,
                    "scc_count": summary.scc_count,
                    "ok": true,
                    "violations": [],
                }));
            }
            Err(violations) => {
                all_ok = false;
                let msgs: Vec<String> = violations.iter().map(ToString::to_string).collect();
                rows.push(json!({
                    "id": code,
                    "title": spec.title,
                    "nodes": spec.nodes.len(),
                    "edges": spec.edges.len(),
                    "scc_count": Value::Null,
                    "ok": false,
                    "violations": msgs,
                }));
            }
        }
    }

    if as_json {
        write_json_pretty(output, &json!({ "ok": all_ok, "graphs": rows }))?;
    } else {
        for row in &rows {
            let id = row["id"].as_str().unwrap_or("?");
            let title = row["title"].as_str().unwrap_or("");
            let nodes = row["nodes"].as_u64().unwrap_or(0);
            let edges = row["edges"].as_u64().unwrap_or(0);
            let ok = row["ok"].as_bool().unwrap_or(false);
            let badge = if ok { "OK  " } else { "FAIL" };
            let scc = row["scc_count"]
                .as_u64()
                .map_or_else(|| "err".to_owned(), |n| format!("SCC={n}"));
            writeln!(
                output,
                "{badge} {id:<6} {nodes:>2} nodes  {edges:>2} edges  {scc:<6} {title}"
            )
            .map_err(|e| CliError::io("writing output", e))?;
            if let Some(errs) = row["violations"].as_array() {
                for err in errs {
                    if let Some(text) = err.as_str() {
                        writeln!(output, "       - {text}")
                            .map_err(|e| CliError::io("writing output", e))?;
                    }
                }
            }
        }
    }

    Ok(if all_ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}

fn select_host_graphs(target: StateGraphTarget) -> Vec<GraphSpec> {
    match target {
        StateGraphTarget::All => all_host_subgraphs(),
        StateGraphTarget::G1 => vec![g1_window_surface_spec()],
        StateGraphTarget::G2 => vec![g2_overlay_focus_spec()],
        StateGraphTarget::G3 => vec![g3_editor_interaction_spec()],
        StateGraphTarget::G4 => vec![g4_doc_persistence_spec()],
        StateGraphTarget::G5 => vec![g5_agent_review_spec()],
        StateGraphTarget::G6 => vec![g6_plugin_lifecycle_spec()],
    }
}

fn resolve_manifest_path(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.join("plugin.toml")
    } else {
        path.to_path_buf()
    }
}

fn load_plugin_manifest(path: &Path) -> Result<(PathBuf, ExternalPluginManifest), CliError> {
    let manifest_path = resolve_manifest_path(path);
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| CliError::io(format!("reading {}", manifest_path.display()), e))?;
    let manifest =
        ExternalPluginManifest::parse_toml(&raw).map_err(|err| CliError::CommandFailed {
            code: "invalid_plugin_manifest".to_owned(),
            message: format!("{}: {err}", manifest_path.display()),
        })?;
    Ok((manifest_path, manifest))
}

fn run_mermaid(
    target: StateGraphTarget,
    plugin: Option<&Path>,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    if let Some(plugin_path) = plugin {
        let (_, manifest) = load_plugin_manifest(plugin_path)?;
        match validate_plugin_manifest_graph(&manifest) {
            Ok(spec) => {
                writeln!(output, "```mermaid\n{}\n```", render_mermaid(&spec))
                    .map_err(|e| CliError::io("writing output", e))?;
                return Ok(Outcome::Success);
            }
            Err(violations) => {
                for v in &violations {
                    writeln!(output, "FAIL: {v}").map_err(|e| CliError::io("writing output", e))?;
                }
                return Ok(Outcome::Problems);
            }
        }
    }

    let specs = select_host_graphs(target);
    let multi = specs.len() > 1;
    for (idx, spec) in specs.iter().enumerate() {
        if multi {
            if idx > 0 {
                writeln!(output).map_err(|e| CliError::io("writing output", e))?;
            }
            writeln!(output, "## {} — {}", spec.subgraph.code(), spec.title)
                .map_err(|e| CliError::io("writing output", e))?;
        }
        writeln!(output, "```mermaid\n{}\n```", render_mermaid(spec))
            .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(Outcome::Success)
}

fn run_verify_plugin(
    path: &Path,
    as_json: bool,
    with_mermaid: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let (manifest_path, manifest) = load_plugin_manifest(path)?;
    let explicit_graph = manifest.state_graph.is_some();

    match validate_plugin_manifest_graph(&manifest) {
        Ok(spec) => {
            let summary = verify_graph(&spec).ok();
            let node_count = summary.as_ref().map_or(spec.nodes.len(), |s| s.node_count);
            let edge_count = summary.as_ref().map_or(spec.edges.len(), |s| s.edge_count);
            let scc_count = summary.as_ref().map_or(1, |s| s.scc_count);
            if as_json {
                let mut payload = json!({
                    "ok": true,
                    "manifest_path": manifest_path.display().to_string(),
                    "plugin_id": manifest.id,
                    "version": manifest.version,
                    "explicit_state_graph": explicit_graph,
                    "nodes": node_count,
                    "edges": edge_count,
                    "scc_count": scc_count,
                    "violations": [],
                });
                if with_mermaid && let Some(obj) = payload.as_object_mut() {
                    obj.insert("mermaid".to_owned(), Value::String(render_mermaid(&spec)));
                }
                write_json_pretty(output, &payload)?;
            } else {
                let kind = if explicit_graph {
                    "explicit [state_graph]"
                } else {
                    "synthesized default G6"
                };
                writeln!(
                    output,
                    "OK   {} v{} ({kind}): {node_count} nodes, {edge_count} edges, SCC={scc_count}",
                    manifest.id, manifest.version
                )
                .map_err(|e| CliError::io("writing output", e))?;
                if with_mermaid {
                    writeln!(output, "\n```mermaid\n{}\n```", render_mermaid(&spec))
                        .map_err(|e| CliError::io("writing output", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        Err(violations) => {
            let msgs: Vec<String> = violations.iter().map(ToString::to_string).collect();
            if as_json {
                write_json_pretty(
                    output,
                    &json!({
                        "ok": false,
                        "manifest_path": manifest_path.display().to_string(),
                        "plugin_id": manifest.id,
                        "version": manifest.version,
                        "explicit_state_graph": explicit_graph,
                        "violations": msgs,
                    }),
                )?;
            } else {
                writeln!(
                    output,
                    "FAIL {} v{} ({} violation(s)):",
                    manifest.id,
                    manifest.version,
                    msgs.len()
                )
                .map_err(|e| CliError::io("writing output", e))?;
                for msg in &msgs {
                    writeln!(output, "  - {msg}").map_err(|e| CliError::io("writing output", e))?;
                }
            }
            Ok(Outcome::Problems)
        }
    }
}

fn run_live(
    workspace: &Path,
    ipc_dir: Option<&Path>,
    tail: usize,
    as_json: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    match send_live_command(
        ipc_dir,
        None,
        "ui_status",
        json!({}),
        Some("pica-cli"),
        None,
    ) {
        Ok(data) => {
            let sg = data.get("state_graph").cloned().unwrap_or(Value::Null);
            if as_json {
                write_json_pretty(
                    output,
                    &json!({
                        "live": true,
                        "workspace": data.get("workspace").cloned().unwrap_or(Value::Null),
                        "active_document": data.get("active_document").cloned().unwrap_or(Value::Null),
                        "state_graph": sg,
                    }),
                )?;
            } else {
                writeln!(output, "status: live").map_err(|e| CliError::io("writing output", e))?;
                if let Some(nodes) = sg.get("nodes") {
                    writeln!(
                        output,
                        "nodes: G1={} | G2={} | G3={} | G4={} | G5={} | G6_awake_vms={}",
                        nodes["g1"].as_str().unwrap_or("-"),
                        nodes["g2"].as_str().unwrap_or("-"),
                        nodes["g3"].as_str().unwrap_or("-"),
                        nodes["g4"].as_str().unwrap_or("-"),
                        nodes["g5"].as_str().unwrap_or("-"),
                        nodes["g6_awake_vms"].as_u64().unwrap_or(0),
                    )
                    .map_err(|e| CliError::io("writing output", e))?;
                }
                writeln!(
                    output,
                    "doc_write_allowed: {}",
                    sg["doc_write_allowed"].as_bool().unwrap_or(false)
                )
                .map_err(|e| CliError::io("writing output", e))?;
                if let Some(traces) = sg.get("traces") {
                    for (group, label) in [
                        ("window_g1_g2_g3", "window (G1/G2/G3)"),
                        ("workspace_g4_g5", "workspace (G4/G5)"),
                        ("plugin_g6", "plugin (G6)"),
                    ] {
                        writeln!(output, "\n[{label}]")
                            .map_err(|e| CliError::io("writing output", e))?;
                        let lines = traces
                            .get(group)
                            .and_then(Value::as_array)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        if lines.is_empty() {
                            writeln!(output, "  (no transitions recorded)")
                                .map_err(|e| CliError::io("writing output", e))?;
                        } else {
                            let start = lines.len().saturating_sub(tail);
                            for line in &lines[start..] {
                                if let Some(text) = line.as_str() {
                                    writeln!(output, "  {text}")
                                        .map_err(|e| CliError::io("writing output", e))?;
                                }
                            }
                        }
                    }
                }
            }
            Ok(Outcome::Success)
        }
        Err(LiveDispatchError::Offline(_)) => {
            let ws = canonical_dir(workspace);
            if as_json {
                write_json_pretty(
                    output,
                    &json!({
                        "live": false,
                        "workspace": ws.display().to_string(),
                    }),
                )?;
            } else {
                writeln!(output, "status: offline (desktop not running)")
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "workspace: {}", ws.display())
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        Err(LiveDispatchError::Remote { code, message, .. }) => {
            Err(CliError::CommandFailed { code, message })
        }
    }
}
