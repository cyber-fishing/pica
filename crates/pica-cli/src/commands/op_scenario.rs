//! Declarative JSON scenario runner for `pica op mock --scenario <file|->`
//! executing multi-agent CoW workflows in an ephemeral zero-disk sandbox.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::commands::Outcome;
use crate::error::CliError;
use crate::output::write_json_pretty;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomScenario {
    #[serde(default)]
    name: Option<String>,
    files: BTreeMap<String, String>,
    steps: Vec<ScenarioStep>,
    #[serde(default = "default_true")]
    merge: bool,
    #[serde(default)]
    expect: ScenarioExpect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioStep {
    agent: String,
    command: String,
    #[serde(default)]
    args: Value,
    #[serde(default = "default_true")]
    cow: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioExpect {
    #[serde(default)]
    clean: Option<bool>,
    #[serde(default)]
    conflicts: Option<usize>,
    #[serde(default)]
    contains: BTreeMap<String, Vec<String>>,
    #[serde(default = "default_true")]
    disk_unchanged: bool,
}

const fn default_true() -> bool {
    true
}

/// Runs a declarative JSON mock scenario against a fresh disposable CoW server.
pub(super) fn run_custom_scenario(
    path: &Path,
    as_json: bool,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let raw = if path == Path::new("-") {
        let mut buf = String::new();
        input
            .read_to_string(&mut buf)
            .map_err(|err| CliError::io("reading mock scenario from stdin", err))?;
        buf
    } else {
        std::fs::read_to_string(path)
            .map_err(|err| CliError::io(format!("reading mock scenario {}", path.display()), err))?
    };
    let scenario: CustomScenario = serde_json::from_str(&raw)
        .map_err(|err| CliError::Usage(format!("invalid mock scenario JSON: {err}")))?;

    let fixtures: Vec<(&str, &str)> = scenario
        .files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let (dir, mut srv) =
        super::op_mock::open_ephemeral_server(&fixtures).map_err(CliError::Usage)?;

    let mut base_revs: BTreeMap<String, u64> = BTreeMap::new();
    for rel in scenario.files.keys() {
        if let Ok(read) = srv.execute_command("mock", "doc_read", json!({"path": rel}), None)
            && let Some(rev) = read["revision"].as_u64()
        {
            base_revs.insert(rel.clone(), rev);
        }
    }

    let mut step_results = Vec::new();
    let mut failures = Vec::new();
    for (idx, step) in scenario.steps.iter().enumerate() {
        let mut args = step.args.clone();
        if let Some(obj) = args.as_object_mut() {
            if step.cow && !obj.contains_key("cow") {
                obj.insert("cow".to_owned(), Value::Bool(true));
            }
            if !obj.contains_key("expected_revision")
                && let Some(p) = obj.get("path").and_then(Value::as_str)
                && let Some(&rev) = base_revs.get(p)
            {
                obj.insert("expected_revision".to_owned(), json!(rev));
            }
        }
        match srv.execute_command(&step.agent, &step.command, args, None) {
            Ok(val) => step_results.push(json!({
                "step": idx,
                "agent": step.agent,
                "command": step.command,
                "ok": true,
                "result": val,
            })),
            Err(err) => {
                failures.push(format!(
                    "step {idx} ({}) failed: {}",
                    step.command, err.message
                ));
                step_results.push(json!({
                    "step": idx,
                    "agent": step.agent,
                    "command": step.command,
                    "ok": false,
                    "error": err.message,
                }));
            }
        }
    }

    let merge_report = if scenario.merge && srv.cow_branch_count() > 0 {
        match srv.cow_merge_branches(None) {
            Ok(rep) => Some(rep),
            Err(err) => {
                failures.push(format!("cow_merge failed: {}", err.message));
                None
            }
        }
    } else {
        None
    };

    if let Some(expected_clean) = scenario.expect.clean {
        let actual_clean = merge_report.as_ref().is_none_or(|r| r.clean);
        if actual_clean != expected_clean {
            failures.push(format!(
                "expected clean={expected_clean}, got {actual_clean}"
            ));
        }
    }
    if let Some(expected_conflicts) = scenario.expect.conflicts {
        let actual_conflicts = merge_report.as_ref().map_or(0, |r| r.total_conflicts);
        if actual_conflicts != expected_conflicts {
            failures.push(format!(
                "expected conflicts={expected_conflicts}, got {actual_conflicts}"
            ));
        }
    }

    let mut final_files = BTreeMap::new();
    let mut disk_unchanged = true;
    for (rel, orig) in &scenario.files {
        let disk_text = std::fs::read_to_string(dir.path().join(rel)).unwrap_or_default();
        if &disk_text != orig {
            disk_unchanged = false;
        }
        if let Ok(v) = srv.execute_command("mock", "doc_read", json!({"path": rel}), None)
            && let Some(t) = v["text"].as_str()
        {
            final_files.insert(rel.clone(), t.to_owned());
        }
    }
    if scenario.expect.disk_unchanged && !disk_unchanged {
        failures.push("expected disk files to remain untouched during mock run".to_owned());
    }
    for (rel, needles) in &scenario.expect.contains {
        let hay = final_files.get(rel).map_or("", String::as_str);
        for needle in needles {
            if !hay.contains(needle) {
                failures.push(format!("file `{rel}` did not contain `{needle}`"));
            }
        }
    }

    let ok = failures.is_empty();
    let name = scenario
        .name
        .unwrap_or_else(|| "custom-scenario".to_owned());
    if as_json {
        write_json_pretty(
            output,
            &json!({
                "ok": ok,
                "scenario": name,
                "mock_sandbox": true,
                "disk_unchanged": disk_unchanged,
                "steps": step_results,
                "merge_report": merge_report,
                "final_files": final_files,
                "failures": failures,
            }),
        )?;
    } else {
        let status = if ok { "PASS" } else { "FAIL" };
        writeln!(
            output,
            "[{status}] mock scenario `{name}` ({} steps)",
            scenario.steps.len()
        )
        .map_err(|err| CliError::io("writing scenario summary", err))?;
        for f in &failures {
            writeln!(output, "  - {f}").map_err(|err| CliError::io("writing failure", err))?;
        }
    }
    Ok(if ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}
