//! `pica clean`: safely prune empty directories (including nested empty chains
//! and folders containing only `.DS_Store` / `Thumbs.db` / `._*` junk) inside a
//! Pica workspace.

use std::io::Write;

use pica_workspace::prune_empty_dirs;

use crate::cli::{CleanArgs, OutputFormat};
use crate::commands::Outcome;
use crate::error::CliError;

/// Runs `pica clean`.
pub fn run(args: &CleanArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let report = prune_empty_dirs(&args.workspace, args.dry_run)?;

    let effective_format = if args.json {
        OutputFormat::Json
    } else {
        args.format
    };
    match effective_format {
        OutputFormat::Json => {
            writeln!(output, "{}", serde_json::to_string_pretty(&report)?)
                .map_err(|err| CliError::io("write clean output", err))?;
        }
        OutputFormat::Text => {
            if report.removed_dirs.is_empty() {
                writeln!(output, "Workspace is clean — no empty folders found.")
                    .map_err(|err| CliError::io("write clean output", err))?;
            } else if report.dry_run {
                writeln!(
                    output,
                    "Would remove {} empty folder(s) ({} OS junk file(s)):",
                    report.removed_dirs.len(),
                    report.removed_junk_files
                )
                .map_err(|err| CliError::io("write clean output", err))?;
                for dir in &report.removed_dirs {
                    writeln!(output, "  {dir}/")
                        .map_err(|err| CliError::io("write clean output", err))?;
                }
            } else {
                writeln!(
                    output,
                    "Removed {} empty folder(s) ({} OS junk file(s) stripped).",
                    report.removed_dirs.len(),
                    report.removed_junk_files
                )
                .map_err(|err| CliError::io("write clean output", err))?;
                for dir in &report.removed_dirs {
                    writeln!(output, "  {dir}/")
                        .map_err(|err| CliError::io("write clean output", err))?;
                }
            }
            for warn in &report.warnings {
                writeln!(output, "warning: {warn}")
                    .map_err(|err| CliError::io("write clean warning", err))?;
            }
        }
    }

    Ok(Outcome::Success)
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
