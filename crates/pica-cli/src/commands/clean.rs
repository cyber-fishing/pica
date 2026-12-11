//! `pica clean`: safely prune empty directories (including nested empty chains
//! and folders containing only `.DS_Store` / `Thumbs.db` / `._*` junk) and
//! remove stale orphaned `.pica-meta/` / `.pica-comments/` sidecar records
//! whose target `.md` documents no longer exist inside a Pica workspace.

use std::collections::BTreeSet;
use std::io::Write;

use pica_workspace::{
    EmptyDirsReport, OrphanedSidecarReport, clean_orphaned_sidecars, prune_empty_dirs,
};
use serde::Serialize;

use crate::cli::{CleanArgs, OutputFormat};
use crate::commands::Outcome;
use crate::error::CliError;
use crate::output::write_json_pretty;

/// Combined JSON report returned by `pica clean --json` / `--format json`.
///
/// Retains all existing top-level empty-directory keys (`dry_run`,
/// `removed_dirs`, `removed_junk_files`, `warnings`) and adds `sidecars` for
/// orphaned `.pica-meta/` and `.pica-comments/` cleanup results.
#[derive(Serialize)]
struct CleanReport {
    dry_run: bool,
    removed_dirs: Vec<String>,
    removed_junk_files: usize,
    sidecars: OrphanedSidecarReport,
    warnings: Vec<String>,
}

/// Runs `pica clean`.
pub fn run(args: &CleanArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let empty_report = if args.sidecars {
        EmptyDirsReport {
            dry_run: args.dry_run,
            ..EmptyDirsReport::default()
        }
    } else {
        prune_empty_dirs(&args.workspace, args.dry_run)?
    };
    let sidecar_report = clean_orphaned_sidecars(&args.workspace, args.dry_run)?;

    let mut warnings = empty_report.warnings;
    warnings.extend(sidecar_report.warnings.iter().cloned());

    let report = CleanReport {
        dry_run: args.dry_run,
        removed_dirs: empty_report.removed_dirs,
        removed_junk_files: empty_report.removed_junk_files,
        sidecars: sidecar_report,
        warnings,
    };

    let effective_format = if args.json {
        OutputFormat::Json
    } else {
        args.format
    };
    match effective_format {
        OutputFormat::Json => write_json_pretty(output, &report)?,
        OutputFormat::Text => write_text_report(output, &report, args.sidecars)?,
    }

    Ok(Outcome::Success)
}

fn write_text_report(
    output: &mut dyn Write,
    report: &CleanReport,
    sidecars_only: bool,
) -> Result<(), CliError> {
    let has_empty_dirs = !report.removed_dirs.is_empty();
    let has_sidecars =
        report.sidecars.removed_meta_entries > 0 || report.sidecars.removed_comment_files > 0;

    if !has_empty_dirs && !has_sidecars {
        let msg = if sidecars_only {
            "Workspace is clean — no stale sidecar records found."
        } else {
            "Workspace is clean — no empty folders or stale sidecars found."
        };
        writeln!(output, "{msg}").map_err(|err| CliError::io("write clean output", err))?;
    } else {
        if has_empty_dirs {
            if report.dry_run {
                writeln!(
                    output,
                    "Would remove {} empty folder(s) ({} OS junk file(s)):",
                    report.removed_dirs.len(),
                    report.removed_junk_files
                )
                .map_err(|err| CliError::io("write clean output", err))?;
            } else {
                writeln!(
                    output,
                    "Removed {} empty folder(s) ({} OS junk file(s) stripped).",
                    report.removed_dirs.len(),
                    report.removed_junk_files
                )
                .map_err(|err| CliError::io("write clean output", err))?;
            }
            for dir in &report.removed_dirs {
                writeln!(output, "  {dir}/")
                    .map_err(|err| CliError::io("write clean output", err))?;
            }
        }

        if has_sidecars {
            if report.dry_run {
                writeln!(
                    output,
                    "Would remove {} stale sidecar metadata entry(s) and {} comment file(s):",
                    report.sidecars.removed_meta_entries, report.sidecars.removed_comment_files
                )
                .map_err(|err| CliError::io("write clean output", err))?;
            } else {
                writeln!(
                    output,
                    "Removed {} stale sidecar metadata entry(s) ({} empty shard(s)) and {} comment file(s).",
                    report.sidecars.removed_meta_entries,
                    report.sidecars.removed_empty_shard_files,
                    report.sidecars.removed_comment_files
                )
                .map_err(|err| CliError::io("write clean output", err))?;
            }
            let docs: BTreeSet<&str> = report
                .sidecars
                .removed_meta_docs
                .iter()
                .chain(report.sidecars.removed_comment_docs.iter())
                .map(String::as_str)
                .collect();
            for doc in docs {
                writeln!(output, "  sidecar: {doc}")
                    .map_err(|err| CliError::io("write clean output", err))?;
            }
        }
    }

    for warn in &report.warnings {
        writeln!(output, "warning: {warn}")
            .map_err(|err| CliError::io("write clean warning", err))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use clap::Parser as _;

    use crate::{Cli, run};

    #[test]
    fn cli_clean_dry_run_and_execute_removes_empty_folders_and_junk() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();
        std::fs::create_dir_all(ws.join("empty/sub")).unwrap();
        std::fs::write(ws.join("empty/.DS_Store"), b"finder").unwrap();
        std::fs::create_dir_all(ws.join("notes")).unwrap();
        std::fs::write(ws.join("notes/a.md"), "# Keep\n").unwrap();

        let invoke = |argv: &[&str]| -> String {
            let cli = Cli::try_parse_from(argv).unwrap();
            let mut input = Cursor::new(Vec::<u8>::new());
            let mut out = Vec::new();
            run(&cli, &mut input, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };

        let ws_s = ws.to_str().unwrap();
        let dry_json = invoke(&[
            "pica",
            "clean",
            "--workspace",
            ws_s,
            "--dry-run",
            "--format",
            "json",
        ]);
        let dry: serde_json::Value = serde_json::from_str(&dry_json).unwrap();
        assert_eq!(dry["dry_run"], true);
        assert_eq!(dry["removed_dirs"].as_array().unwrap().len(), 2);
        assert!(ws.join("empty/sub").is_dir());

        let run_json = invoke(&["pica", "clean", "--workspace", ws_s, "--format", "json"]);
        let done: serde_json::Value = serde_json::from_str(&run_json).unwrap();
        assert_eq!(done["dry_run"], false);
        assert_eq!(done["removed_dirs"].as_array().unwrap().len(), 2);
        assert!(!ws.join("empty").exists());
        assert!(ws.join("notes/a.md").is_file());
    }
}
