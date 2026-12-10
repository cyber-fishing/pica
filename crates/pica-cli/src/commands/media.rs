//! `pica media`: unified categorized media vault (`.pica-assets/{images,audio,video}/`)
//! inspection, CST-accurate orphan garbage collection, and publish URL registry.

use std::io::Write;
use std::path::Path;

use pica_workspace::{
    AssetLedger, MANAGED_MEDIA_DIR, WorkspaceConfig, gc_media_vault, scan_media_vault,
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
    match &args.action {
        MediaAction::Status => run_status(ws, vault, args.format, out),
        MediaAction::Gc {
            min_age_secs,
            dry_run,
        } => run_gc(ws, vault, *min_age_secs, *dry_run, args.format, out),
        MediaAction::SetUrl {
            asset_id,
            url,
            profile,
        } => run_set_url(ws, vault, asset_id, url, profile, args.format, out),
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
    workspace: &Path,
    vault: &str,
    asset_id: &str,
    url: &str,
    profile: &str,
    format: OutputFormat,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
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
    ledger.save(&vault_abs)?;
    match format {
        OutputFormat::Json => {
            let payload = serde_json::json!({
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
            write_line(
                out,
                &format!("Assigned [{profile}] {asset_id} -> {trimmed_url}"),
            )?;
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
}
