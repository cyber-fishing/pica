//! `pica media`: unified categorized media vault (`.pica-assets/{images,audio,video}/`)
//! inspection, CST-accurate orphan garbage collection, and publish URL registry.

use std::io::Write;
use std::path::Path;

use pica_workspace::{
    AssetLedger, CollectDisposition, MANAGED_MEDIA_DIR, WorkspaceConfig, collect_scattered_media,
    gc_media_vault, plan_media_collection, scan_media_vault,
};

use super::Outcome;
use crate::cli::{MediaAction, MediaArgs, OutputFormat};
use crate::error::CliError;
use crate::output::write_line;

/// Executes `pica media ...`.
///
/// # Errors
///
/// Returns workspace, I/O, or usage errors.
pub fn run(args: &MediaArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = args.workspace.as_path();
    let vault = args.vault.as_str();
    let format = if args.json {
        OutputFormat::Json
    } else {
        args.format
    };
    match &args.action {
        MediaAction::Status => run_status(ws, vault, format, out),
        MediaAction::Gc {
            min_age_secs,
            dry_run,
        } => run_gc(ws, vault, *min_age_secs, *dry_run, format, out),
        MediaAction::SetUrl {
            asset_id,
            url,
            profile,
            dry_run,
        } => run_set_url(args, asset_id, url, profile, *dry_run, format, out),
        MediaAction::Collect {
            keep_originals,
            delete_originals,
            dry_run,
        } => {
            let disposition = if *keep_originals {
                CollectDisposition::KeepOriginals
            } else if *delete_originals {
                CollectDisposition::RemoveOriginals
            } else {
                CollectDisposition::TrashOriginals
            };
            run_collect(ws, vault, disposition, *dry_run, format, out)
        }
    }
}

fn run_status(
    workspace: &Path,
    vault: &str,
    format: OutputFormat,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let report = scan_media_vault(workspace, &WorkspaceConfig::default(), vault, &[])?;
    match format {
        OutputFormat::Json => {
            let rendered = serde_json::to_string_pretty(&report)
                .map_err(|e| CliError::Usage(format!("serialize media report: {e}")))?;
            write_line(out, &rendered)?;
        }
        OutputFormat::Text => {
            write_line(out, &format!("Vault: {}", report.vault_dir))?;
            write_line(
                out,
                &format!(
                    "Total: {} assets ({} bytes) · {} referenced · {} orphan ({} bytes)",
                    report.total_assets,
                    report.total_bytes,
                    report.referenced_assets,
                    report.orphan_assets,
                    report.orphan_bytes,
                ),
            )?;
            write_line(
                out,
                &format!(
                    "  images: {} ({} linked, {} orphan, {} bytes)",
                    report.images.total_count,
                    report.images.referenced_count,
                    report.images.orphan_count,
                    report.images.total_bytes
                ),
            )?;
            write_line(
                out,
                &format!(
                    "  audio:  {} ({} linked, {} orphan, {} bytes)",
                    report.audio.total_count,
                    report.audio.referenced_count,
                    report.audio.orphan_count,
                    report.audio.total_bytes
                ),
            )?;
            write_line(
                out,
                &format!(
                    "  video:  {} ({} linked, {} orphan, {} bytes)",
                    report.video.total_count,
                    report.video.referenced_count,
                    report.video.orphan_count,
                    report.video.total_bytes
                ),
            )?;
            if let Ok(plan) =
                plan_media_collection(workspace, &WorkspaceConfig::default(), vault, &[])
                && !plan.is_empty()
            {
                write_line(
                    out,
                    &format!(
                        "Scattered outside vault: {} files ({} bytes) across {} notes — run `pica media collect` to consolidate.",
                        plan.total_files,
                        plan.total_bytes,
                        plan.affected_notes.len(),
                    ),
                )?;
            }
        }
    }
    Ok(Outcome::Success)
}

fn run_gc(
    workspace: &Path,
    vault: &str,
    min_age_secs: u64,
    dry_run: bool,
    format: OutputFormat,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let report = gc_media_vault(
        workspace,
        &WorkspaceConfig::default(),
        vault,
        &[],
        min_age_secs,
        dry_run,
    )?;
    match format {
        OutputFormat::Json => {
            let rendered = serde_json::to_string_pretty(&report)
                .map_err(|e| CliError::Usage(format!("serialize gc report: {e}")))?;
            write_line(out, &rendered)?;
        }
        OutputFormat::Text => {
            let verb = if dry_run { "Would remove" } else { "Removed" };
            write_line(
                out,
                &format!(
                    "{verb} {} unreferenced media files ({} bytes), kept {} (skipped recent: {}).",
                    report.removed_files,
                    report.reclaimed_bytes,
                    report.kept_files,
                    report.skipped_recent
                ),
            )?;
            for path in &report.removed_paths {
                write_line(out, &format!("  - {path}"))?;
            }
        }
    }
    Ok(Outcome::Success)
}

fn run_set_url(
    args: &MediaArgs,
    asset_id: &str,
    url: &str,
    profile: &str,
    dry_run: bool,
    format: OutputFormat,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let workspace = args.workspace.as_path();
    let vault = args.vault.as_str();
    let trimmed_url = url.trim();
    if !trimmed_url.starts_with("https://") && !trimmed_url.starts_with("http://") {
        return Err(CliError::Usage(
            "URL must start with https:// or http://".to_owned(),
        ));
    }
    let vault_dir = if vault.trim().is_empty() {
        MANAGED_MEDIA_DIR
    } else {
        vault.trim()
    };
    let vault_abs = workspace.join(vault_dir);
    let mut ledger = AssetLedger::load(&vault_abs);
    if !ledger.set_public_url(asset_id, profile, trimmed_url) {
        return Err(CliError::Usage(format!(
            "asset `{asset_id}` not found in {vault_dir}/ledger.json (run `pica media status` first)"
        )));
    }
    if !dry_run {
        ledger.save(&vault_abs)?;
    }
    match format {
        OutputFormat::Json => {
            let payload = serde_json::json!({
                "dry_run": dry_run,
                "saved": !dry_run,
                "asset_id": asset_id,
                "profile": profile,
                "url": trimmed_url,
            });
            write_line(
                out,
                &serde_json::to_string_pretty(&payload)
                    .map_err(|e| CliError::Usage(e.to_string()))?,
            )?;
        }
        OutputFormat::Text => {
            let verb = if dry_run { "Would assign" } else { "Assigned" };
            write_line(
                out,
                &format!("{verb} [{profile}] {asset_id} -> {trimmed_url}"),
            )?;
        }
    }
    Ok(Outcome::Success)
}

fn run_collect(
    workspace: &Path,
    vault: &str,
    disposition: CollectDisposition,
    dry_run: bool,
    format: OutputFormat,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let report = collect_scattered_media(
        workspace,
        &WorkspaceConfig::default(),
        vault,
        &[],
        disposition,
        dry_run,
    )?;
    match format {
        OutputFormat::Json => {
            let rendered = serde_json::to_string_pretty(&report)
                .map_err(|e| CliError::Usage(format!("serialize collect report: {e}")))?;
            write_line(out, &rendered)?;
        }
        OutputFormat::Text => {
            if report.collected_files == 0 {
                write_line(
                    out,
                    "No scattered media files referenced outside the managed vault.",
                )?;
                return Ok(Outcome::Success);
            }
            let verb = if dry_run {
                "Would consolidate"
            } else {
                "Consolidated"
            };
            write_line(
                out,
                &format!(
                    "{verb} {} media files ({} bytes; {} images, {} audio, {} video; {} deduplicated) and rewrote {} links across {} notes.",
                    report.collected_files,
                    report.total_bytes,
                    report.images,
                    report.audio,
                    report.video,
                    report.deduplicated_files,
                    report.rewritten_links,
                    report.rewritten_notes,
                ),
            )?;
            if !dry_run && disposition != CollectDisposition::KeepOriginals {
                let action = match disposition {
                    CollectDisposition::TrashOriginals => "Moved to Trash",
                    CollectDisposition::RemoveOriginals => "Removed",
                    CollectDisposition::KeepOriginals => "Kept",
                };
                write_line(
                    out,
                    &format!(
                        "  {action}: {} original files (removed {} empty directories).",
                        report.cleaned_originals, report.removed_empty_dirs
                    ),
                )?;
            }
            for warning in &report.warnings {
                write_line(out, &format!("  warning: {warning}"))?;
            }
        }
    }
    Ok(Outcome::Success)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser;
    use pica_workspace::{AssetStore, WorkspaceSession};

    fn tiny_png() -> Vec<u8> {
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x60, 0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5F, 0xE5,
            0xC3, 0x4B, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    #[test]
    fn cli_media_status_set_url_export_bundle_and_gc_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("notes");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("index.md"), "# init\n").unwrap();

        let session = WorkspaceSession::open(&ws, WorkspaceConfig::default()).unwrap();
        let doc = session.resolve("index.md").unwrap();
        let store = AssetStore::new(&ws, MANAGED_MEDIA_DIR).unwrap();
        let live = store.import_bytes(&doc, &tiny_png()).unwrap();
        // Second distinct image (different color pixel via valid tiny 1x1 GIF) -> orphan.
        let orphan_gif: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\xff\xff\x00\x00\x00!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
        let orphan = store.import_bytes(&doc, orphan_gif).unwrap();
        std::fs::write(
            ws.join("index.md"),
            format!("# Demo\n\n{}\n", live.markdown),
        )
        .unwrap();

        // 1. `pica media status --format json`
        let cli = Cli::try_parse_from([
            "pica",
            "media",
            "--workspace",
            ws.to_str().unwrap(),
            "--format",
            "json",
            "status",
        ])
        .unwrap();
        let mut buf = Vec::new();
        if let Command::Media(args) = cli.command {
            run(&args, &mut buf).unwrap();
        }
        let status_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(status_json["total_assets"], 2);
        assert_eq!(status_json["referenced_assets"], 1);
        assert_eq!(status_json["orphan_assets"], 1);

        // 2. `pica media set-url` assigns CDN URL to the live asset.
        let ledger = AssetLedger::load(&ws.join(MANAGED_MEDIA_DIR));
        let live_id = ledger
            .by_relative_path(live.path.as_str())
            .unwrap()
            .asset_id
            .clone();
        let cli = Cli::try_parse_from([
            "pica",
            "media",
            "--workspace",
            ws.to_str().unwrap(),
            "set-url",
            &live_id,
            "https://cdn.example.com/img/live.png",
            "--profile",
            "blog",
        ])
        .unwrap();
        buf.clear();
        if let Command::Media(args) = cli.command {
            run(&args, &mut buf).unwrap();
        }

        // 3. `pica export --to markdown --portable --assets-dir images` exports clean Markdown!
        let export_out = tmp.path().join("exported");
        let cli = Cli::try_parse_from([
            "pica",
            "export",
            "--to",
            "markdown",
            "--portable",
            "--assets-dir",
            "images",
            "--workspace",
            ws.to_str().unwrap(),
            "-o",
            export_out.to_str().unwrap(),
            ws.join("index.md").to_str().unwrap(),
        ])
        .unwrap();
        buf.clear();
        if let Command::Export(args) = cli.command {
            crate::commands::export::run(&args, &mut buf).unwrap();
        }
        let exported = std::fs::read_to_string(export_out.join("index.md")).unwrap();
        assert!(exported.contains("![](images/pica-"), "{exported}");
        assert!(!exported.contains(".pica-assets"), "{exported}");

        // 4. `pica media gc` removes the orphan cleanly!
        let cli = Cli::try_parse_from([
            "pica",
            "media",
            "--workspace",
            ws.to_str().unwrap(),
            "--format",
            "json",
            "gc",
        ])
        .unwrap();
        buf.clear();
        if let Command::Media(args) = cli.command {
            run(&args, &mut buf).unwrap();
        }
        let gc_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(gc_json["removed_files"], 1);
        assert!(!ws.join(orphan.path.as_str()).exists());
        assert!(ws.join(live.path.as_str()).is_file());
    }

    #[test]
    fn cli_media_collect_consolidates_scattered_images_and_rewrites_markdown() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("legacy-notes");
        std::fs::create_dir_all(ws.join("chapters/img")).unwrap();
        std::fs::write(ws.join("chapters/img/fig.png"), tiny_png()).unwrap();
        std::fs::write(
            ws.join("chapters/ch1.md"),
            "# Chapter 1\n\n![diagram](img/fig.png)\n",
        )
        .unwrap();

        // 1. Dry-run previews without modifying files.
        let cli = Cli::try_parse_from([
            "pica",
            "media",
            "--workspace",
            ws.to_str().unwrap(),
            "--format",
            "json",
            "collect",
            "--dry-run",
        ])
        .unwrap();
        let mut buf = Vec::new();
        if let Command::Media(args) = cli.command {
            run(&args, &mut buf).unwrap();
        }
        let dry_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(dry_json["dry_run"], true);
        assert_eq!(dry_json["collected_files"], 1);
        assert_eq!(dry_json["rewritten_notes"], 1);
        assert!(!ws.join(MANAGED_MEDIA_DIR).exists());

        // 2. Real collect with `--delete-originals` (deterministic in headless sandbox) consolidates & cleans empty dir.
        let cli = Cli::try_parse_from([
            "pica",
            "media",
            "--workspace",
            ws.to_str().unwrap(),
            "--format",
            "json",
            "collect",
            "--delete-originals",
        ])
        .unwrap();
        buf.clear();
        if let Command::Media(args) = cli.command {
            run(&args, &mut buf).unwrap();
        }
        let report_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(report_json["collected_files"], 1);
        assert_eq!(report_json["rewritten_notes"], 1);
        assert_eq!(report_json["cleaned_originals"], 1);
        assert_eq!(report_json["removed_empty_dirs"], 1);
        assert!(!ws.join("chapters/img").exists());
        let rewritten = std::fs::read_to_string(ws.join("chapters/ch1.md")).unwrap();
        assert!(
            rewritten.contains("![diagram](../.pica-assets/images/pica-"),
            "{rewritten}"
        );
    }
}
