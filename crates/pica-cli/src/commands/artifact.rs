//! Pure-Markdown Artifact publishing, validation, versioning, opening, and diffing (`pica artifact`).

use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::Path;

use pica_settings::SettingsStore;
use pica_workspace::{
    ArtifactDiff, ArtifactRecordInput, ArtifactStore, ArtifactValidationIssueKind,
    ArtifactValidationReport, WorkspaceConfig, compute_artifact_diff, inspect_artifact_metadata,
    resolve_artifact_target_path, validate_artifact_id, validate_artifact_markdown,
};
use serde_json::{Value, json};

use crate::cli::{ArtifactAction, ArtifactArgs};
use crate::commands::Outcome;
use crate::commands::control::{
    canonical_dir, dispatch_live_only, dispatch_live_or_headless, try_open_with_toast,
};
use crate::error::CliError;

fn open_store(config_dir: Option<&Path>) -> SettingsStore {
    match config_dir {
        Some(dir) => SettingsStore::load(dir.join("settings.toml")),
        None => SettingsStore::user(),
    }
}

fn write_json(output: &mut dyn Write, value: &Value) -> Result<(), CliError> {
    serde_json::to_writer_pretty(&mut *output, value)?;
    writeln!(output).map_err(|source| CliError::io("writing output", source))?;
    Ok(())
}

fn read_markdown_input(
    file: Option<&Path>,
    use_stdin: bool,
    input: &mut dyn BufRead,
) -> Result<String, CliError> {
    let max_bytes = pica_ipc::MAX_MESSAGE_BYTES;
    let from_file = match file {
        Some(path) if path != Path::new("-") && !use_stdin => Some(path),
        _ => None,
    };
    let content = if let Some(path) = from_file {
        let mut handle = fs::File::open(path)
            .map_err(|source| CliError::io(format!("reading {}", path.display()), source))?;
        let mut bytes = Vec::new();
        (&mut handle)
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| CliError::io(format!("reading {}", path.display()), source))?;
        if bytes.len() > max_bytes {
            return Err(CliError::Usage(format!(
                "{} exceeds the {max_bytes}-byte payload limit",
                path.display()
            )));
        }
        String::from_utf8(bytes).map_err(|err| {
            CliError::io(
                format!("decoding UTF-8 in {}", path.display()),
                std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            )
        })?
    } else {
        let mut bytes = Vec::new();
        input
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| CliError::io("reading stdin", source))?;
        if bytes.len() > max_bytes {
            return Err(CliError::Usage(format!(
                "stdin payload exceeds the {max_bytes}-byte limit"
            )));
        }
        String::from_utf8(bytes).map_err(|err| {
            CliError::io(
                "decoding UTF-8 from stdin",
                std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            )
        })?
    };

    if content.trim().is_empty() {
        return Err(CliError::Usage(
            "Markdown input is empty; pass a file path or pipe Markdown via stdin".to_owned(),
        ));
    }
    Ok(content)
}

fn format_validation_checklist(
    output: &mut dyn Write,
    template_id: &str,
    target_path: &str,
    report: &ArtifactValidationReport,
) -> Result<(), CliError> {
    writeln!(
        output,
        "Validation failed for template `{template_id}` (target: {target_path}) — nothing was written."
    )
    .map_err(|e| CliError::io("writing output", e))?;
    writeln!(
        output,
        "Fix the following {} item(s) and re-publish:",
        report.issues.len()
    )
    .map_err(|e| CliError::io("writing output", e))?;
    for issue in &report.issues {
        let tag = match issue.kind {
            ArtifactValidationIssueKind::MissingFrontmatterBlock => "frontmatter",
            ArtifactValidationIssueKind::MissingFrontmatterField => "frontmatter",
            ArtifactValidationIssueKind::MissingHeading => "heading",
            ArtifactValidationIssueKind::BrokenLocalImage => "image",
        };
        writeln!(output, "  - [ ] [{tag}] {}: {}", issue.item, issue.message)
            .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(())
}

/// Runs `pica artifact <ACTION>`.
pub fn run(
    args: &ArtifactArgs,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    match &args.action {
        ArtifactAction::Publish {
            file,
            stdin,
            template,
            title,
            id,
            open,
            dry_run,
        } => run_publish(
            args,
            file.as_deref(),
            *stdin,
            template,
            title.as_deref(),
            id.as_deref(),
            *open,
            *dry_run,
            input,
            output,
        ),
        ArtifactAction::List => run_list(args, output),
        ArtifactAction::Open { id } => run_open(args, id, output),
        ArtifactAction::Diff { id } => run_diff(args, id, output),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_publish(
    args: &ArtifactArgs,
    file: Option<&Path>,
    use_stdin: bool,
    template_id: &str,
    title_override: Option<&str>,
    id_override: Option<&str>,
    open_after: bool,
    dry_run: bool,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let settings_store = open_store(args.config_dir.as_deref());
    let Some(tpl) = settings_store
        .settings()
        .ai_prompts
        .find(template_id)
        .cloned()
    else {
        let available: Vec<&str> = settings_store
            .settings()
            .ai_prompts
            .templates
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        return Err(CliError::Usage(format!(
            "unknown prompt template '{template_id}' (available: {})",
            if available.is_empty() {
                "(none)".to_owned()
            } else {
                available.join(", ")
            }
        )));
    };

    let markdown = read_markdown_input(file, use_stdin, input)?;
    let ws = canonical_dir(&args.conn.workspace);
    let artifact_store = ArtifactStore::new(&ws);

    let (meta_title, meta_date) = inspect_artifact_metadata(&markdown);
    let existing = match id_override {
        Some(raw_id) => {
            let valid_id = validate_artifact_id(raw_id)?;
            artifact_store.get(&valid_id)?
        }
        None => None,
    };

    let resolved_title = title_override
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or(meta_title)
        .or_else(|| existing.as_ref().map(|rec| rec.title.clone()))
        .or_else(|| id_override.map(|s| s.trim().to_owned()))
        .unwrap_or_else(|| tpl.name.clone());

    let artifact_id = match (&existing, id_override) {
        (Some(rec), _) => rec.id.clone(),
        (None, Some(raw_id)) => validate_artifact_id(raw_id)?,
        (None, None) => {
            let seed = format!(
                "{}-{}",
                meta_date.as_deref().unwrap_or(&tpl.id),
                pica_markdown::slugify(&resolved_title)
            );
            artifact_store.next_unique_id(&seed)?
        }
    };

    let target_path = if let Some(rec) = &existing {
        artifact_store.resolve_path(&rec.path)?
    } else {
        resolve_artifact_target_path(
            &ws,
            &tpl.output_dir_template,
            &tpl.filename_template,
            &tpl.id,
            &artifact_id,
            &resolved_title,
            meta_date.as_deref(),
        )?
    };
    let target_rel = target_path.as_str().to_owned();

    // 1. Validate BEFORE touching disk or sending any write to desktop!
    let report = validate_artifact_markdown(
        &ws,
        WorkspaceConfig::default(),
        &target_path,
        &markdown,
        &tpl.required_frontmatter,
        &tpl.required_headings,
    );
    if !report.ok {
        if args.conn.json {
            write_json(
                output,
                &json!({
                    "ok": false,
                    "written": false,
                    "template": tpl.id,
                    "id": artifact_id,
                    "path": target_rel,
                    "issues": report.issues,
                }),
            )?;
        } else {
            format_validation_checklist(output, &tpl.id, &target_rel, &report)?;
        }
        return Ok(Outcome::Problems);
    }

    let prev_version = existing.as_ref().map(|rec| rec.version);
    let next_version = prev_version.map_or(1, |v| v.saturating_add(1));
    let previous_content = if let Some(rec) = &existing {
        rec.revisions
            .last()
            .and_then(|rev| artifact_store.read_revision_content(rev).ok())
    } else {
        let abs = ws.join(&target_rel);
        abs.is_file()
            .then(|| fs::read_to_string(&abs).ok())
            .flatten()
    };
    let preview_diff: Option<ArtifactDiff> = previous_content.as_deref().map(|old| {
        compute_artifact_diff(
            &artifact_id,
            &target_rel,
            prev_version.unwrap_or(0),
            next_version,
            old,
            &markdown,
        )
    });

    // 2. Dry-run: report exact target path, version, and diff without writing anything.
    if dry_run {
        if args.conn.json {
            write_json(
                output,
                &json!({
                    "ok": true,
                    "dry_run": true,
                    "written": false,
                    "id": artifact_id,
                    "template": tpl.id,
                    "title": resolved_title,
                    "path": target_rel,
                    "version": next_version,
                    "is_update": existing.is_some(),
                    "diff": preview_diff,
                }),
            )?;
        } else {
            writeln!(
                output,
                "[dry-run] valid for template `{}` -> {} (id={}, v{})",
                tpl.id, target_rel, artifact_id, next_version
            )
            .map_err(|e| CliError::io("writing output", e))?;
            if let Some(diff) = &preview_diff {
                if diff.changed {
                    writeln!(
                        output,
                        "changes: +{} / -{} lines",
                        diff.added_lines, diff.removed_lines
                    )
                    .map_err(|e| CliError::io("writing output", e))?;
                    output
                        .write_all(diff.unified_diff.as_bytes())
                        .map_err(|e| CliError::io("writing output", e))?;
                } else {
                    writeln!(output, "changes: identical to previous version")
                        .map_err(|e| CliError::io("writing output", e))?;
                }
            }
        }
        return Ok(Outcome::Success);
    }

    // 3. Apply write through the live-first / headless control plane (`doc_create`),
    //    so `read-only`, `inline-review`, `review-required`, and `auto-apply` are enforced uniformly.
    let target_abs = ws.join(&target_rel);
    let mut create_args = json!({
        "path": target_rel,
        "content": markdown,
        "overwrite": false,
    });
    if target_abs.exists() {
        let (read_data, _) =
            dispatch_live_or_headless(&args.conn, "doc_read", json!({ "path": target_rel }))?;
        let rev = read_data
            .get("revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| CliError::CommandFailed {
                code: "missing_revision".to_owned(),
                message: format!("could not read current revision of `{target_rel}`"),
            })?;
        create_args = json!({
            "path": target_rel,
            "content": markdown,
            "overwrite": true,
            "expected_revision": rev,
        });
    }

    let (write_data, live) = dispatch_live_or_headless(&args.conn, "doc_create", create_args)?;
    if write_data.get("status").and_then(Value::as_str) == Some("pending_review") {
        let proposal_id = write_data.get("proposal_id").and_then(Value::as_u64);
        if args.conn.json {
            write_json(
                output,
                &json!({
                    "ok": true,
                    "status": "pending_review",
                    "live": live,
                    "proposal_id": proposal_id,
                    "id": artifact_id,
                    "template": tpl.id,
                    "title": resolved_title,
                    "path": target_rel,
                    "next_version": next_version,
                    "diff": preview_diff,
                }),
            )?;
        } else {
            writeln!(
                output,
                "Queued for review (proposal #{}) -> {} (id={}, template={})",
                proposal_id.unwrap_or(0),
                target_rel,
                artifact_id,
                tpl.id
            )
            .map_err(|e| CliError::io("writing output", e))?;
        }
        return Ok(Outcome::Success);
    }

    // 4. Record immutable revision snapshot in `.pica-cache/artifacts/`.
    let record = artifact_store.record_publish(&ArtifactRecordInput {
        id: &artifact_id,
        path: &target_path,
        template: &tpl.id,
        title: &resolved_title,
        content: &markdown,
    })?;

    // 5. If `--open`, open the published note in the running Pica window with a subtle top micro-toast.
    let opened = if open_after {
        let verb = if record.version > 1 {
            "Updated"
        } else {
            "Published"
        };
        let toast = format!(
            "{verb} {} ({} · v{})",
            record.title, record.id, record.version
        );
        try_open_with_toast(&args.conn, &ws, &target_abs, Some(&toast))
    } else {
        false
    };

    if args.conn.json {
        write_json(
            output,
            &json!({
                "ok": true,
                "status": "published",
                "live": live,
                "opened": opened,
                "id": record.id,
                "template": record.template,
                "title": record.title,
                "path": record.path,
                "version": record.version,
                "updated_at": record.updated_at,
                "write_result": write_data,
                "diff": preview_diff,
            }),
        )?;
    } else {
        let action_label = if record.version > 1 {
            "Updated"
        } else {
            "Published"
        };
        writeln!(
            output,
            "{action_label} artifact `{}` (v{}) -> {}",
            record.id, record.version, record.path
        )
        .map_err(|e| CliError::io("writing output", e))?;
        if let Some(diff) = &preview_diff {
            writeln!(
                output,
                "changes vs v{}: +{} / -{} lines",
                diff.from_version, diff.added_lines, diff.removed_lines
            )
            .map_err(|e| CliError::io("writing output", e))?;
        }
        if open_after {
            if opened {
                writeln!(output, "opened in running Pica desktop")
                    .map_err(|e| CliError::io("writing output", e))?;
            } else {
                writeln!(
                    output,
                    "desktop offline; saved to workspace without opening"
                )
                .map_err(|e| CliError::io("writing output", e))?;
            }
        }
    }
    Ok(Outcome::Success)
}

fn run_list(args: &ArtifactArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let store = ArtifactStore::new(&ws);
    let artifacts = store.list()?;
    if args.conn.json {
        write_json(
            output,
            &json!({
                "workspace": ws.display().to_string(),
                "artifacts": artifacts,
            }),
        )?;
    } else if artifacts.is_empty() {
        writeln!(output, "no published artifacts in {}", ws.display())
            .map_err(|e| CliError::io("writing output", e))?;
    } else {
        for rec in &artifacts {
            writeln!(
                output,
                "{:<24} v{:<4} {:<15} {:<36} {}",
                rec.id, rec.version, rec.template, rec.path, rec.title
            )
            .map_err(|e| CliError::io("writing output", e))?;
        }
    }
    Ok(Outcome::Success)
}

fn run_open(args: &ArtifactArgs, id: &str, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let store = ArtifactStore::new(&ws);
    let Some(record) = store.get(id)? else {
        return Err(CliError::Usage(format!(
            "artifact '{id}' not found in workspace {}; run `pica artifact list` to inspect published artifacts",
            ws.display()
        )));
    };
    let abs_path = ws.join(&record.path);
    let toast = format!(
        "Opened {} ({} · v{})",
        record.title, record.id, record.version
    );
    let data = dispatch_live_only(
        &args.conn,
        Some(ws),
        "ui_open",
        json!({
            "path": abs_path.display().to_string(),
            "toast": toast,
        }),
    )?;
    if args.conn.json {
        write_json(
            output,
            &json!({
                "id": record.id,
                "version": record.version,
                "path": record.path,
                "ui": data,
            }),
        )?;
    } else {
        writeln!(
            output,
            "Opened artifact `{}` (v{}) -> {}",
            record.id, record.version, record.path
        )
        .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(Outcome::Success)
}

fn run_diff(args: &ArtifactArgs, id: &str, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let store = ArtifactStore::new(&ws);
    let Some(record) = store.get(id)? else {
        return Err(CliError::Usage(format!(
            "artifact '{id}' not found in workspace {}; run `pica artifact list` to inspect published artifacts",
            ws.display()
        )));
    };
    let diff_opt = store.diff_latest(&record.id)?;
    match diff_opt {
        None => {
            if args.conn.json {
                write_json(
                    output,
                    &json!({
                        "id": record.id,
                        "path": record.path,
                        "version": record.version,
                        "has_previous": false,
                        "message": "artifact has only 1 version; re-publish with the same --id to compare revisions",
                    }),
                )?;
            } else {
                writeln!(
                    output,
                    "artifact `{}` is at v{} (no previous revision to diff yet)",
                    record.id, record.version
                )
                .map_err(|e| CliError::io("writing output", e))?;
            }
        }
        Some(diff) => {
            if args.conn.json {
                write_json(
                    output,
                    &json!({
                        "id": diff.id,
                        "path": diff.path,
                        "from_version": diff.from_version,
                        "to_version": diff.to_version,
                        "has_previous": true,
                        "changed": diff.changed,
                        "added_lines": diff.added_lines,
                        "removed_lines": diff.removed_lines,
                        "unified_diff": diff.unified_diff,
                    }),
                )?;
            } else if !diff.changed {
                writeln!(
                    output,
                    "artifact `{}`: no changes between v{} and v{}",
                    diff.id, diff.from_version, diff.to_version
                )
                .map_err(|e| CliError::io("writing output", e))?;
            } else {
                writeln!(
                    output,
                    "artifact `{}` (v{} -> v{}, +{} / -{} lines):",
                    diff.id,
                    diff.from_version,
                    diff.to_version,
                    diff.added_lines,
                    diff.removed_lines
                )
                .map_err(|e| CliError::io("writing output", e))?;
                output
                    .write_all(diff.unified_diff.as_bytes())
                    .map_err(|e| CliError::io("writing output", e))?;
                if !diff.unified_diff.ends_with('\n') {
                    writeln!(output).map_err(|e| CliError::io("writing output", e))?;
                }
            }
        }
    }
    Ok(Outcome::Success)
}
