//! Agent skill injection (`pica --skill`, `pica op skill`), capability discovery
//! (`pica op capabilities`), ephemeral mock test runner (`pica op test` / `mock`),
//! and live CoW branch operator commands (`pica op cow`).

use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::path::Path;

use serde_json::json;

use crate::cli::{CallArgs, OpAction, OpArgs, OpCowAction};
use crate::commands::Outcome;
use crate::error::CliError;
use crate::output::write_json_pretty;

/// Renders the canonical, version-pinned `SKILL.md` injected into AI Agents by
/// `pica --skill` and `pica op skill`.
#[must_use]
pub fn render_skill_markdown() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "name: pica");
    let _ = writeln!(out, "version: {version}");
    let _ = writeln!(
        out,
        "description: \"Pica lossless-CST Markdown workbench: Copy-on-Write multi-agent editing, 3-way merge, unified in-editor review, and zero-mutation mock testing.\""
    );
    let _ = writeln!(out, "---");
    let _ = writeln!(out);
    let _ = writeln!(out, "# Pica Agent Skill (v{version})");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Use Pica through injected semantic operations rather than hand-crafting ad-hoc file mutations or guessing CLI flags."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## 1. Discover & Verify Before Touching Real Files");
    let _ = writeln!(out);
    let _ = writeln!(out, "```sh");
    let _ = writeln!(
        out,
        "pica --skill                         # Print this skill manual (same as `pica op skill`)"
    );
    let _ = writeln!(
        out,
        "pica op capabilities --json          # Exact live command & schema manifest"
    );
    let _ = writeln!(
        out,
        "pica op test --json                  # Run built-in ephemeral CoW + 3-way merge mock suite"
    );
    let _ = writeln!(
        out,
        "pica op mock --scenario plan.json    # Dry-run your multi-step edits in a zero-disk sandbox"
    );
    let _ = writeln!(out, "```");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- Always verify complex multi-agent edits or custom pipelines with `pica op mock --scenario -` (reads JSON from stdin) before touching a user's workspace."
    );
    let _ = writeln!(
        out,
        "- Mock tests execute against an ephemeral in-memory Copy-on-Write workspace that is discarded automatically; real user files are never modified."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "## 2. Multi-Agent Concurrent Editing (Copy-on-Write + Merge)"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Multiple Agents may edit the same Markdown document simultaneously without failing on `REVISION_CONFLICT` or overwriting each other:"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "```sh");
    let _ = writeln!(
        out,
        "# 1. Start an isolated CoW branch (or pass `\"cow\": true` on any write command)"
    );
    let _ = writeln!(
        out,
        "pica op cow begin --label \"refine-intro\" --client \"Claude Code\""
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# 2. Edit via lossless CST commands (staged in your CoW replica; disk untouched)"
    );
    let _ = writeln!(
        out,
        "pica call doc_edit_section --client \"Claude Code\" --args '{{\"path\":\"guide.md\",\"expected_revision\":1,\"section_slug\":\"intro\",\"mode\":\"replace\",\"markdown\":\"## Intro\\n\\nRevised.\",\"cow\":true}}'"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# 3. Inspect active branches & dry-run merge conflicts"
    );
    let _ = writeln!(out, "pica op cow status --json");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# 4. 3-way / N-branch merge all branches into the unified editor review surface"
    );
    let _ = writeln!(out, "pica op cow merge --json");
    let _ = writeln!(out, "```");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- Non-overlapping edits across multiple Agents (and human live typing) auto-merge cleanly with per-hunk Agent attribution."
    );
    let _ = writeln!(
        out,
        "- Overlapping edits never inject raw `<<<<<<<` conflict markers into Markdown; Pica preserves live text and emits structured conflict choices (`Keep current`, `Use <Agent>`, `Keep both`) directly inside the editor."
    );
    let _ = writeln!(
        out,
        "- In default `inline-review` mode, concurrent edits referencing a recent shared base revision also auto-fork CoW and 3-way merge automatically."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## 3. Unified Review Surface");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- All Agent changes, merged CoW hunks, conflict choices, and staged structural actions present inside ONE unified in-editor review bar and inline diff layer."
    );
    let _ = writeln!(
        out,
        "- Disk files are not overwritten until the user explicitly confirms Keep / Save."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "## 4. Core Semantic Operations (`pica call <cmd> --args '{{...}}'`)"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "| Command | Role | Supports CoW |");
    let _ = writeln!(out, "| --- | --- | --- |");
    let _ = writeln!(
        out,
        "| `doc_read` | Read document text & revision token | read |"
    );
    let _ = writeln!(
        out,
        "| `doc_outline` | Inspect heading slugs & ranges | read |"
    );
    let _ = writeln!(
        out,
        "| `doc_edit_section` | Replace/append/prepend a heading section | yes (`cow: true`) |"
    );
    let _ = writeln!(
        out,
        "| `doc_apply_edits` | Atomic byte-range or `block_ref` replacements | yes (`cow: true`) |"
    );
    let _ = writeln!(
        out,
        "| `doc_edit_table` | Structural GFM table row/column edits | yes (`cow: true`) |"
    );
    let _ = writeln!(
        out,
        "| `doc_update_frontmatter` | Patch YAML/TOML frontmatter keys | yes (`cow: true`) |"
    );
    let _ = writeln!(
        out,
        "| `workspace_search` | Search workspace Markdown with byte ranges | read |"
    );
    let _ = writeln!(
        out,
        "| `cow_begin` / `cow_read` / `cow_status` / `cow_merge` / `cow_discard` | Explicit multi-agent CoW branch lifecycle | native |"
    );
    out
}

/// Prints the canonical `SKILL.md` for top-level `pica --skill`.
pub fn run_skill_flag(output: &mut dyn Write) -> Result<Outcome, CliError> {
    let md = render_skill_markdown();
    output
        .write_all(md.as_bytes())
        .map_err(|err| CliError::io("writing skill output", err))?;
    Ok(Outcome::Success)
}

/// Dispatches `pica op <skill|capabilities|test|mock|cow>`.
pub fn run(
    args: &OpArgs,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    match &args.action {
        OpAction::Skill {
            json: as_json,
            install,
            dry_run,
        } => run_op_skill(*as_json, install.as_deref(), *dry_run, output),
        OpAction::Capabilities { json: as_json } => run_op_capabilities(*as_json, output),
        OpAction::Test {
            suite,
            scenario,
            json: as_json,
        } => super::op_mock::run(*suite, scenario.as_deref(), *as_json, input, output),
        OpAction::Cow { conn, action } => run_op_cow(conn, action, output),
    }
}

fn run_op_skill(
    as_json: bool,
    install_dir: Option<&Path>,
    dry_run: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let markdown = render_skill_markdown();
    let mut written = false;
    let install_path = install_dir.map(|dir| dir.join("SKILL.md"));
    if let Some(ref target) = install_path
        && !dry_run
    {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                CliError::io(
                    format!("creating skill directory {}", parent.display()),
                    err,
                )
            })?;
        }
        std::fs::write(target, markdown.as_bytes())
            .map_err(|err| CliError::io(format!("writing skill file {}", target.display()), err))?;
        written = true;
    }

    if as_json {
        let payload = json!({
            "name": "pica",
            "version": env!("CARGO_PKG_VERSION"),
            "dry_run": dry_run,
            "written": written,
            "install_path": install_path.as_ref().map(|p| p.display().to_string()),
            "bytes": markdown.len(),
            "markdown": markdown,
        });
        write_json_pretty(output, &payload)?;
    } else if let Some(ref target) = install_path {
        let status = if dry_run {
            "dry-run (not written)"
        } else {
            "installed"
        };
        writeln!(
            output,
            "pica skill v{} {status}: {} ({} bytes)",
            env!("CARGO_PKG_VERSION"),
            target.display(),
            markdown.len()
        )
        .map_err(|err| CliError::io("writing skill summary", err))?;
    } else {
        output
            .write_all(markdown.as_bytes())
            .map_err(|err| CliError::io("writing skill output", err))?;
    }
    Ok(Outcome::Success)
}

fn run_op_capabilities(as_json: bool, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let catalog = pica_mcp::command_catalog_json();
    if as_json {
        write_json_pretty(output, &catalog)?;
        return Ok(Outcome::Success);
    }
    writeln!(
        output,
        "Pica Capabilities v{} ({} commands · CoW 3-way merge · unified inline review)",
        catalog["version"]
            .as_str()
            .unwrap_or(env!("CARGO_PKG_VERSION")),
        catalog["command_count"].as_u64().unwrap_or(0)
    )
    .map_err(|err| CliError::io("writing capabilities", err))?;
    if let Some(list) = catalog["commands"].as_array() {
        for item in list {
            let name = item["name"].as_str().unwrap_or("");
            let kind = item["kind"].as_str().unwrap_or("");
            let cow = if item["supports_cow"].as_bool().unwrap_or(false) {
                " [cow]"
            } else {
                ""
            };
            let summary = item["summary"].as_str().unwrap_or("");
            writeln!(output, "  {name:<28} ({kind}){cow}  {summary}")
                .map_err(|err| CliError::io("writing capability row", err))?;
        }
    }
    Ok(Outcome::Success)
}

fn run_op_cow(
    conn: &crate::cli::ControlConnArgs,
    action: &OpCowAction,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let (command, args_val) = match action {
        OpCowAction::Status => ("cow_status", json!({})),
        OpCowAction::Begin { label, new_branch } => (
            "cow_begin",
            json!({ "label": label, "new_branch": new_branch }),
        ),
        OpCowAction::Merge { branch_id, dry_run } => {
            let mut map = serde_json::Map::new();
            if let Some(id) = branch_id {
                map.insert("branch_id".to_owned(), json!(id));
            }
            if *dry_run {
                map.insert("dry_run".to_owned(), json!(true));
            }
            ("cow_merge", serde_json::Value::Object(map))
        }
        OpCowAction::Discard { branch_id } => {
            let mut map = serde_json::Map::new();
            if let Some(id) = branch_id {
                map.insert("branch_id".to_owned(), json!(id));
            }
            ("cow_discard", serde_json::Value::Object(map))
        }
    };
    let dry_run = matches!(action, OpCowAction::Merge { dry_run: true, .. });
    let call_args = CallArgs {
        conn: conn.clone(),
        command: command.to_owned(),
        args_json: Some(args_val.to_string()),
        dry_run,
        atomic: false,
    };
    super::control::run_call(&call_args, output)
}
