//! Agent skill injection (`pica skill`, `pica --skill`, `pica op skill`),
//! capability discovery (`pica op capabilities`), ephemeral mock test runner
//! (`pica op test` / `mock`), and live CoW branch operator commands (`pica op cow`).

use std::fmt::Write as _;
use std::io::{BufRead, Write};

use serde_json::json;

use crate::cli::{CallArgs, OpAction, OpArgs, OpCowAction, SkillArgs};
use crate::commands::Outcome;
use crate::error::{CliError, PICA_RELEASES_URL, PICA_REPOSITORY_URL};
use crate::output::write_json_pretty;

/// Computes a deterministic fingerprint binding this Pica binary's version and
/// live command catalog so AI agents detect skill/binary drift immediately.
#[must_use]
pub fn skill_fingerprint() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let catalog = pica_mcp::command_catalog_json();
    let payload = format!("{version}\n{catalog}");
    // 64-bit FNV-1a over version + canonical catalog JSON.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in payload.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("v{version}-{hash:016x}")
}

/// Renders the canonical, version-pinned `SKILL.md` emitted by `pica skill`,
/// `pica --skill`, and `pica op skill`.
#[must_use]
pub fn render_skill_markdown() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let catalog = pica_mcp::command_catalog_json();
    let command_count = catalog["command_count"].as_u64().unwrap_or(0);
    let fingerprint = skill_fingerprint();
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "name: pica");
    let _ = writeln!(out, "version: {version}");
    let _ = writeln!(out, "pica_version: \"={version}\"");
    let _ = writeln!(out, "repository: {PICA_REPOSITORY_URL}");
    let _ = writeln!(out, "command_count: {command_count}");
    let _ = writeln!(out, "skill_fingerprint: \"{fingerprint}\"");
    let _ = writeln!(
        out,
        "description: \"Pica v{version} lossless-CST Markdown workbench: Copy-on-Write multi-agent editing, 3-way merge, unified in-editor review, and zero-mutation mock testing.\""
    );
    let _ = writeln!(out, "---");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# Pica Agent Skill (pinned to Pica v{version} · {PICA_REPOSITORY_URL})"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "> **Version binding (`={version}` · `{fingerprint}` · {PICA_REPOSITORY_URL}):** This skill contract is generated directly by `pica v{version}` and is valid **only** for Pica `v{version}`."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## 0. Mandatory Version Parity Check & Self-Update");
    let _ = writeln!(out);
    let _ = writeln!(out, "```sh");
    let _ = writeln!(
        out,
        "pica skill --expect-version {version} --json   # Step 0: fail fast if installed CLI != v{version}"
    );
    let _ = writeln!(out, "```");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- **Skill older than installed Pica**: reinstall from {PICA_REPOSITORY_URL} via `npx skills add cyber-fishing/pica` or `pica skill --install <skill-dir>`."
    );
    let _ = writeln!(
        out,
        "- **Installed Pica older than skill (or missing)**: upgrade from {PICA_RELEASES_URL} (macOS: `brew upgrade --cask pica` or `curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash`)."
    );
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
        "pica skill                                     # Print this version-pinned skill (aliases: `pica --skill`, `pica op skill`)"
    );
    let _ = writeln!(
        out,
        "pica skill --expect-version {version} --json   # Fail fast if installed CLI != v{version}"
    );
    let _ = writeln!(
        out,
        "pica op capabilities --json                    # Exact live command & schema manifest ({command_count} commands)"
    );
    let _ = writeln!(
        out,
        "pica op test --json                            # Run built-in ephemeral CoW + 3-way merge mock suite"
    );
    let _ = writeln!(
        out,
        "pica op mock --scenario plan.json              # Dry-run your multi-step edits in a zero-disk sandbox"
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
        "## 1b. Self-Verifying `block_ref`, Non-Focus `pica open` & Error Recovery"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "```sh");
    let _ = writeln!(
        out,
        "# List addressable `#3~k7f2` block fingerprints alongside document outline"
    );
    let _ = writeln!(out, "pica doc outline notes/guide.md --json");
    let _ = writeln!(
        out,
        "pica doc read notes/guide.md --block-ref '#3~k7f2' --json"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# Edit by self-verifying block_ref (survives block moves; returns exit code 3 + `current_ref` on STALE_REF)"
    );
    let _ = writeln!(
        out,
        "pica doc edit notes/guide.md --edits-json '[{{\"block_ref\":\"#3~k7f2\",\"replacement\":\"Revised.\"}}]' --dry-run --json"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# Open a note in Pica Desktop without stealing terminal focus (auto-scrolls & highlights target for 5s)"
    );
    let _ = writeln!(out, "pica open 'notes/guide.md#3~k7f2' --json");
    let _ = writeln!(out, "pica open 'notes/guide.md#setup-guide' --json");
    let _ = writeln!(
        out,
        "pica open 'notes/guide.md#L42' --focus --json   # Opt-in window focus"
    );
    let _ = writeln!(out, "```");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "## 1c. Default Agent Quality Loop (`write -> verify -> auto-fix`)"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Always run writes through touched-block formatting and verification so malformed LaTeX, Mermaid, broken links, or jagged tables are caught immediately instead of entering human review:"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "```sh");
    let _ = writeln!(
        out,
        "# 1. Write with touched-block formatting and write-time error gate"
    );
    let _ = writeln!(
        out,
        "pica doc apply notes/guide.md --edits-json '[{{\"block_ref\":\"#3~k7f2\",\"replacement\":\"Revised.\"}}]' --format-touched --verify --json"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# 2. Unified verification gate (Markdown + Lint + LaTeX + Mermaid + local links + custom syntax + format)"
    );
    let _ = writeln!(out, "pica verify notes/guide.md --live --json");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# 3. Inspect enriched findings (`block_ref`, `can_auto_fix`, `suggested_edit`) & preview/apply safe fixes"
    );
    let _ = writeln!(
        out,
        "pica check notes/guide.md --live --block-ref '#3~k7f2' --json"
    );
    let _ = writeln!(out, "pica check notes/guide.md --live --fix-dry-run --json");
    let _ = writeln!(out, "pica check notes/guide.md --live --fix --json");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# 4. Single-block or Level 2 constructive formatting (zero unrelated diff)"
    );
    let _ = writeln!(
        out,
        "pica format notes/guide.md --live --block-ref '#3~k7f2' --level 2 --write --json"
    );
    let _ = writeln!(out, "```");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- When `--verify` rejects a write (`VERIFY_FAILED`), nothing is committed or queued for human review; fix every item in `new_errors[]` using its `block_ref` and `suggested_edit`, then retry."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- With `--json`, runtime/usage failures emit `{{\"ok\":false,\"error\":{{\"code\":...,\"message\":...,\"hint\":...}}}}` on stderr; follow `error.hint` directly to self-correct."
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
        "- All Agent changes, merged CoW hunks, conflict choices, and staged proposals present inside ONE unified in-editor review bar and inline diff layer with direct `↑`/`↓` jumping."
    );
    let _ = writeln!(
        out,
        "- Disk files are not overwritten until the user explicitly confirms Keep / Accept / Save."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "## 3b. Agent Visual Co-Pilot (`pica ui targets` / `spotlight` / `act`)"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "```sh");
    let _ = writeln!(
        out,
        "# Enumerate live semantic UI targets from the canonical mirror (zero redraw)"
    );
    let _ = writeln!(out, "pica ui targets --json");
    let _ = writeln!(out, "pica ui targets --region status_bar --json");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# Visually spotlight a control without clicking (guide mode; Esc dismisses)"
    );
    let _ = writeln!(
        out,
        "pica ui spotlight search.quick_open --mode guide --message \"Press Cmd+P for unified search\" --json"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "# Visually act on a control (`step` executes; `confirm` waits for user approval; respects agent_read_only)"
    );
    let _ = writeln!(
        out,
        "pica ui act workbench.open_starter_guide --visual --mode confirm --json"
    );
    let _ = writeln!(out, "```");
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
        "| `doc_apply_edits` | Atomic byte-range or `block_ref` replacements (`format_touched`, `verify`) | yes (`cow: true`) |"
    );
    let _ = writeln!(
        out,
        "| `doc_format` | CST-verified Level 1/2 formatting (whole file or single `block_ref`) | yes (`cow: true`) |"
    );
    let _ = writeln!(
        out,
        "| `doc_verify` | Unified Markdown + LaTeX + Mermaid + local links + custom syntax + format gate | read |"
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
    run_skill(&SkillArgs::default(), output)
}

/// Dispatches top-level `pica skill` and `pica op skill`.
pub fn run_skill(args: &SkillArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let actual = env!("CARGO_PKG_VERSION");
    if let Some(expected_raw) = args.expect_version.as_deref() {
        let expected = expected_raw
            .trim()
            .trim_start_matches('=')
            .trim_start_matches('v');
        if expected != actual {
            return Err(CliError::SkillVersionMismatch {
                expected: expected.to_owned(),
                actual: actual.to_owned(),
            });
        }
    }

    let markdown = render_skill_markdown();
    let fingerprint = skill_fingerprint();
    let command_count = pica_mcp::command_catalog_json()["command_count"]
        .as_u64()
        .unwrap_or(0);
    let mut written = false;
    let install_path = args.install.as_ref().map(|dir| dir.join("SKILL.md"));
    if let Some(ref target) = install_path
        && !args.dry_run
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

    if args.json {
        let payload = json!({
            "name": "pica",
            "version": actual,
            "pica_version": format!("={actual}"),
            "repository": PICA_REPOSITORY_URL,
            "command_count": command_count,
            "skill_fingerprint": fingerprint,
            "dry_run": args.dry_run,
            "written": written,
            "install_path": install_path.as_ref().map(|p| p.display().to_string()),
            "bytes": markdown.len(),
            "markdown": markdown,
        });
        write_json_pretty(output, &payload)?;
    } else if let Some(ref target) = install_path {
        let status = if args.dry_run {
            "dry-run (not written)"
        } else {
            "installed"
        };
        writeln!(
            output,
            "pica skill v{actual} ({fingerprint}) {status}: {} ({} bytes)",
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

/// Dispatches `pica op <skill|capabilities|test|mock|cow>`.
pub fn run(
    args: &OpArgs,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    match &args.action {
        OpAction::Skill(skill_args) => run_skill(skill_args, output),
        OpAction::Capabilities { json: as_json } => run_op_capabilities(*as_json, output),
        OpAction::Test {
            suite,
            scenario,
            json: as_json,
        } => super::op_mock::run(*suite, scenario.as_deref(), *as_json, input, output),
        OpAction::Cow { conn, action } => run_op_cow(conn, action, output),
    }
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
