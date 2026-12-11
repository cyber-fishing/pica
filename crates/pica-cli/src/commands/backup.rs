//! `pica backup`: content-addressed incremental backup, 3-way multi-device
//! sync, snapshot restore, and unreferenced blob garbage collection.

use std::io::Write;
use std::path::Path;

use pica_sync::{
    BackendConfig, CONFIG_FILE_NAME, ConflictPolicy, KeyringSyncCredentials, RepoSecrets,
    RestoreFileAction, SecretSlot, SyncCredentialStore as _, SyncEngine, SyncRepoConfig,
    open_backend, sha256_hex,
};
use secrecy::SecretString;
use serde_json::json;

use crate::cli::{BackupAction, BackupArgs, ConflictPolicyArg, OutputFormat};
use crate::commands::Outcome;
use crate::error::CliError;
use crate::output::write_json_pretty;

/// Runs `pica backup <action>`.
pub fn run(args: &BackupArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    super::plugins::ensure_plugin_allowed("backup_sync")?;
    let workspace = &args.workspace;
    let format = if args.json {
        OutputFormat::Json
    } else {
        args.format
    };
    let dry_run = args.dry_run;
    match &args.action {
        BackupAction::Init {
            backend,
            path,
            endpoint,
            region,
            bucket,
            prefix,
            access_key,
            url,
            username,
            root_path,
            encrypted,
        } => {
            let backend_cfg = build_backend_config(
                workspace,
                backend,
                path.as_deref(),
                endpoint.as_deref(),
                region,
                bucket.as_deref(),
                prefix,
                access_key.as_deref(),
                url.as_deref(),
                username.as_deref(),
                root_path,
            )?;
            let repo_id = generate_repo_id(workspace, &backend_cfg);
            let cfg = SyncRepoConfig::new(repo_id.clone(), backend_cfg, *encrypted);
            let secrets = load_secrets_env_or_keyring(&repo_id)?;
            let config_path = workspace.join(CONFIG_FILE_NAME);
            let config_exists = config_path.exists();

            // Validate backend config & credentials in memory before touching disk or network.
            let store = open_backend(&cfg.backend, &secrets)?;
            if cfg.encrypted && secrets.e2ee_passphrase.is_none() {
                return Err(CliError::Usage(
                    "encrypted repository requires PICA_SYNC_PASSPHRASE or a keychain passphrase"
                        .into(),
                ));
            }

            if !dry_run {
                // Persist env secrets to OS Keychain when available (ignore keychain unavailability in headless CI).
                let kr = KeyringSyncCredentials;
                if let Some(ref s) = secrets.s3_secret_key {
                    let _ = kr.set(&repo_id, SecretSlot::S3SecretKey, s);
                }
                if let Some(ref s) = secrets.webdav_password {
                    let _ = kr.set(&repo_id, SecretSlot::WebDavPassword, s);
                }
                if let Some(ref s) = secrets.e2ee_passphrase {
                    let _ = kr.set(&repo_id, SecretSlot::E2eePassphrase, s);
                }
                store.test_connection()?;
                let _ = SyncEngine::open(workspace, &cfg, store.as_ref(), &secrets)?;
                cfg.save_to_workspace(workspace)?;
            }

            match format {
                OutputFormat::Json => write_json_pretty(
                    output,
                    &json!({
                        "dry_run": dry_run,
                        "saved": !dry_run,
                        "config_path": config_path.display().to_string(),
                        "config_exists": config_exists,
                        "repo_id": cfg.repo_id,
                        "backend": cfg.backend.kind_id(),
                        "target": cfg.backend.display_target(),
                        "encrypted": cfg.encrypted,
                    }),
                )?,
                OutputFormat::Text => {
                    let verb = if dry_run {
                        "Would initialize"
                    } else {
                        "Initialized"
                    };
                    writeln!(
                        output,
                        "{verb} Pica backup repository ({}, target: {}, encrypted: {}, config: {})",
                        cfg.backend.kind_id(),
                        cfg.backend.display_target(),
                        cfg.encrypted,
                        config_path.display(),
                    )
                    .map_err(|e| CliError::io("write backup init output", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        BackupAction::Status => {
            let (cfg, secrets, backend) = open_configured(workspace)?;
            let engine = SyncEngine::open_readonly(workspace, &cfg, backend.as_ref(), &secrets)?;
            let plan = engine.plan_sync()?;
            match format {
                OutputFormat::Json => write_json_pretty(
                    output,
                    &json!({
                        "backend": cfg.backend.kind_id(),
                        "target": cfg.backend.display_target(),
                        "encrypted": cfg.encrypted,
                        "up_to_date": plan.is_up_to_date(),
                        "baseline_snapshot_id": plan.baseline_snapshot_id,
                        "remote_snapshot_id": plan.remote_snapshot_id,
                        "local_changes": plan.local_change_count(),
                        "remote_changes": plan.remote_change_count(),
                        "conflicts": plan.conflicts.len(),
                    }),
                )?,
                OutputFormat::Text => {
                    writeln!(
                        output,
                        "Repository: {} ({}{})\nLocal changes: {}  Remote changes: {}  Conflicts: {}",
                        cfg.backend.display_target(),
                        cfg.backend.kind_id(),
                        if cfg.encrypted { ", E2EE" } else { "" },
                        plan.local_change_count(),
                        plan.remote_change_count(),
                        plan.conflicts.len(),
                    )
                    .map_err(|e| CliError::io("write backup status", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        BackupAction::Run { note } => {
            let (cfg, secrets, backend) = open_configured(workspace)?;
            if dry_run {
                let engine =
                    SyncEngine::open_readonly(workspace, &cfg, backend.as_ref(), &secrets)?;
                let plan = engine.plan_backup()?;
                match format {
                    OutputFormat::Json => write_json_pretty(
                        output,
                        &json!({
                            "dry_run": true,
                            "note": note,
                            "latest_snapshot_id": plan.latest_snapshot_id,
                            "unchanged": plan.unchanged,
                            "would_create_snapshot": plan.would_create_snapshot,
                            "total_files": plan.total_files,
                            "blobs_to_upload": plan.blobs_to_upload,
                            "deduped_blobs": plan.deduped_blobs,
                            "bytes_to_upload": plan.bytes_to_upload,
                            "deduped_bytes": plan.deduped_bytes,
                            "files_to_upload": plan.files_to_upload,
                        }),
                    )?,
                    OutputFormat::Text => {
                        if plan.unchanged {
                            writeln!(
                                output,
                                "Dry run: backup already up to date ({} files, 0 B to upload)",
                                plan.total_files
                            )
                            .map_err(|e| CliError::io("write backup dry-run report", e))?;
                        } else {
                            writeln!(
                                output,
                                "Dry run: would create snapshot ({} files, {} blob(s) / {} B to upload, {} deduped / {} B saved)",
                                plan.total_files,
                                plan.blobs_to_upload,
                                plan.bytes_to_upload,
                                plan.deduped_blobs,
                                plan.deduped_bytes,
                            )
                            .map_err(|e| CliError::io("write backup dry-run report", e))?;
                        }
                    }
                }
                return Ok(Outcome::Success);
            }
            let engine = SyncEngine::open(workspace, &cfg, backend.as_ref(), &secrets)?;
            let report = engine.backup(note, |_| {})?;
            match format {
                OutputFormat::Json => write_json_pretty(
                    output,
                    &json!({
                        "dry_run": false,
                        "snapshot_id": report.snapshot_id,
                        "unchanged": report.unchanged,
                        "total_files": report.total_files,
                        "uploaded_blobs": report.uploaded_blobs,
                        "deduped_blobs": report.deduped_blobs,
                        "uploaded_bytes": report.uploaded_bytes,
                        "deduped_bytes": report.deduped_bytes,
                    }),
                )?,
                OutputFormat::Text => {
                    if report.unchanged {
                        writeln!(
                            output,
                            "Backup up to date (snapshot {}, {} files, 0 B uploaded)",
                            report.snapshot_id, report.total_files
                        )
                        .map_err(|e| CliError::io("write backup report", e))?;
                    } else {
                        writeln!(
                            output,
                            "Snapshot {} created ({} files, {} uploaded / {} deduped blobs, {} B uploaded, {} B saved)",
                            report.snapshot_id,
                            report.total_files,
                            report.uploaded_blobs,
                            report.deduped_blobs,
                            report.uploaded_bytes,
                            report.deduped_bytes,
                        )
                        .map_err(|e| CliError::io("write backup report", e))?;
                    }
                }
            }
            Ok(Outcome::Success)
        }
        BackupAction::Sync { conflicts, note } => {
            let (policy, policy_name) = match conflicts {
                ConflictPolicyArg::KeepBoth => (ConflictPolicy::KeepBoth, "keep-both"),
                ConflictPolicyArg::KeepLocal => (ConflictPolicy::KeepLocal, "keep-local"),
                ConflictPolicyArg::TakeRemote => (ConflictPolicy::TakeRemote, "take-remote"),
            };
            let (cfg, secrets, backend) = open_configured(workspace)?;
            if dry_run {
                let engine =
                    SyncEngine::open_readonly(workspace, &cfg, backend.as_ref(), &secrets)?;
                let plan = engine.plan_sync()?;
                let mut files_to_download: Vec<&str> = plan
                    .remote_added
                    .iter()
                    .chain(plan.remote_modified.iter())
                    .map(|e| e.path.as_str())
                    .collect();
                let mut files_to_upload: Vec<&str> = plan
                    .local_added
                    .iter()
                    .chain(plan.local_modified.iter())
                    .map(|e| e.path.as_str())
                    .collect();
                let conflict_paths: Vec<&str> =
                    plan.conflicts.iter().map(|c| c.path.as_str()).collect();
                for conflict in &plan.conflicts {
                    match policy {
                        ConflictPolicy::KeepBoth => {
                            files_to_download.push(conflict.path.as_str());
                            files_to_upload.push(conflict.path.as_str());
                        }
                        ConflictPolicy::KeepLocal => {
                            files_to_upload.push(conflict.path.as_str());
                        }
                        ConflictPolicy::TakeRemote => {
                            files_to_download.push(conflict.path.as_str());
                        }
                    }
                }
                let would_create_snapshot = !plan.is_up_to_date()
                    && (plan.local_change_count() > 0
                        || (!plan.conflicts.is_empty() && policy != ConflictPolicy::TakeRemote));

                match format {
                    OutputFormat::Json => write_json_pretty(
                        output,
                        &json!({
                            "dry_run": true,
                            "policy": policy_name,
                            "note": note,
                            "up_to_date": plan.is_up_to_date(),
                            "baseline_snapshot_id": plan.baseline_snapshot_id,
                            "remote_snapshot_id": plan.remote_snapshot_id,
                            "would_create_snapshot": would_create_snapshot,
                            "files_to_download": files_to_download,
                            "files_to_delete_local": plan.remote_deleted,
                            "files_to_upload": files_to_upload,
                            "local_deleted": plan.local_deleted,
                            "conflicts": conflict_paths,
                        }),
                    )?,
                    OutputFormat::Text => {
                        writeln!(
                            output,
                            "Dry run ({policy_name}): download={}, delete_local={}, upload={}, conflicts={}, would_create_snapshot={would_create_snapshot}",
                            files_to_download.len(),
                            plan.remote_deleted.len(),
                            files_to_upload.len(),
                            conflict_paths.len(),
                        )
                        .map_err(|e| CliError::io("write sync dry-run report", e))?;
                    }
                }
                return Ok(Outcome::Success);
            }
            let engine = SyncEngine::open(workspace, &cfg, backend.as_ref(), &secrets)?;
            let report = engine.sync(policy, note, |_| {})?;
            match format {
                OutputFormat::Json => write_json_pretty(
                    output,
                    &json!({
                        "dry_run": false,
                        "snapshot_id": report.snapshot_id,
                        "downloaded_files": report.downloaded_files,
                        "deleted_local_files": report.deleted_local_files,
                        "uploaded_blobs": report.uploaded_blobs,
                        "uploaded_bytes": report.uploaded_bytes,
                        "deduped_bytes": report.deduped_bytes,
                        "conflict_copies": report.conflict_copies,
                    }),
                )?,
                OutputFormat::Text => {
                    writeln!(
                        output,
                        "Sync complete (downloaded: {}, deleted: {}, uploaded blobs: {}, conflicts: {})",
                        report.downloaded_files,
                        report.deleted_local_files,
                        report.uploaded_blobs,
                        report.conflict_copies.len(),
                    )
                    .map_err(|e| CliError::io("write sync report", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        BackupAction::List => {
            let (cfg, secrets, backend) = open_configured(workspace)?;
            let engine = SyncEngine::open_readonly(workspace, &cfg, backend.as_ref(), &secrets)?;
            let snaps = engine.list_snapshots()?;
            match format {
                OutputFormat::Json => write_json_pretty(output, &snaps)?,
                OutputFormat::Text => {
                    if snaps.is_empty() {
                        writeln!(output, "No snapshots yet.")
                            .map_err(|e| CliError::io("write snapshot list", e))?;
                    } else {
                        for s in &snaps {
                            writeln!(
                                output,
                                "{}  files={}  notes={}  media={}  bytes={}  {}",
                                s.id,
                                s.entries.len(),
                                s.markdown_count(),
                                s.media_count(),
                                s.total_bytes,
                                s.note,
                            )
                            .map_err(|e| CliError::io("write snapshot list", e))?;
                        }
                    }
                }
            }
            Ok(Outcome::Success)
        }
        BackupAction::Restore { snapshot_id, file } => {
            let (cfg, secrets, backend) = open_configured(workspace)?;
            if dry_run {
                let engine =
                    SyncEngine::open_readonly(workspace, &cfg, backend.as_ref(), &secrets)?;
                let plan = engine.plan_restore(snapshot_id, file.as_deref())?;
                match format {
                    OutputFormat::Json => write_json_pretty(
                        output,
                        &json!({
                            "dry_run": true,
                            "snapshot_id": plan.snapshot_id,
                            "total_files": plan.total_files,
                            "total_bytes": plan.total_bytes,
                            "files_to_create": plan.files_to_create,
                            "files_to_overwrite": plan.files_to_overwrite,
                            "unchanged_files": plan.unchanged_files,
                            "files": plan.files,
                        }),
                    )?,
                    OutputFormat::Text => {
                        writeln!(
                            output,
                            "Dry run: would restore {} file(s) ({} B) from snapshot {} (create: {}, overwrite: {}, unchanged: {})",
                            plan.total_files,
                            plan.total_bytes,
                            plan.snapshot_id,
                            plan.files_to_create.len(),
                            plan.files_to_overwrite.len(),
                            plan.unchanged_files.len(),
                        )
                        .map_err(|e| CliError::io("write restore dry-run report", e))?;
                        for entry in &plan.files {
                            let tag = match entry.action {
                                RestoreFileAction::Create => "+",
                                RestoreFileAction::Overwrite => "~",
                                RestoreFileAction::Unchanged => "=",
                            };
                            writeln!(output, "  {tag} {} ({} B)", entry.path, entry.bytes)
                                .map_err(|e| CliError::io("write restore dry-run report", e))?;
                        }
                    }
                }
                return Ok(Outcome::Success);
            }
            let engine = SyncEngine::open(workspace, &cfg, backend.as_ref(), &secrets)?;
            let report = engine.restore(snapshot_id, file.as_deref(), |_| {})?;
            match format {
                OutputFormat::Json => write_json_pretty(
                    output,
                    &json!({
                        "dry_run": false,
                        "snapshot_id": report.snapshot_id,
                        "restored_files": report.restored_files,
                        "restored_bytes": report.restored_bytes,
                    }),
                )?,
                OutputFormat::Text => {
                    writeln!(
                        output,
                        "Restored {} file(s) ({} B) from snapshot {}",
                        report.restored_files, report.restored_bytes, report.snapshot_id,
                    )
                    .map_err(|e| CliError::io("write restore report", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        BackupAction::Gc { keep } => {
            let (cfg, secrets, backend) = open_configured(workspace)?;
            let keep_n = keep.unwrap_or(cfg.keep_snapshots);
            if dry_run {
                let engine =
                    SyncEngine::open_readonly(workspace, &cfg, backend.as_ref(), &secrets)?;
                let plan = engine.plan_garbage_collect(keep_n)?;
                match format {
                    OutputFormat::Json => write_json_pretty(
                        output,
                        &json!({
                            "dry_run": true,
                            "keep_snapshots": plan.keep_snapshots,
                            "pruned_snapshots": plan.pruned_snapshots,
                            "pruned_snapshot_ids": plan.pruned_snapshot_ids,
                            "kept_snapshots": plan.kept_snapshots,
                            "reclaimable_blobs": plan.reclaimable_blobs,
                            "reclaimable_bytes": plan.reclaimable_bytes,
                        }),
                    )?,
                    OutputFormat::Text => {
                        writeln!(
                            output,
                            "Dry run: would prune {} snapshot(s), keep {}, delete {} orphan blob(s), reclaim {} B",
                            plan.pruned_snapshots,
                            plan.kept_snapshots,
                            plan.reclaimable_blobs,
                            plan.reclaimable_bytes,
                        )
                        .map_err(|e| CliError::io("write gc dry-run report", e))?;
                    }
                }
                return Ok(Outcome::Success);
            }
            let engine = SyncEngine::open(workspace, &cfg, backend.as_ref(), &secrets)?;
            let report = engine.garbage_collect(keep_n)?;
            match format {
                OutputFormat::Json => write_json_pretty(
                    output,
                    &json!({
                        "dry_run": false,
                        "pruned_snapshots": report.pruned_snapshots,
                        "kept_snapshots": report.kept_snapshots,
                        "deleted_blobs": report.deleted_blobs,
                        "reclaimed_bytes": report.reclaimed_bytes,
                    }),
                )?,
                OutputFormat::Text => {
                    writeln!(
                        output,
                        "GC complete: pruned {} snapshot(s), kept {}, deleted {} orphan blob(s), reclaimed {} B",
                        report.pruned_snapshots,
                        report.kept_snapshots,
                        report.deleted_blobs,
                        report.reclaimed_bytes,
                    )
                    .map_err(|e| CliError::io("write gc report", e))?;
                }
            }
            Ok(Outcome::Success)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_backend_config(
    workspace: &Path,
    backend: &str,
    path: Option<&Path>,
    endpoint: Option<&str>,
    region: &str,
    bucket: Option<&str>,
    prefix: &str,
    access_key: Option<&str>,
    url: Option<&str>,
    username: Option<&str>,
    root_path: &str,
) -> Result<BackendConfig, CliError> {
    match backend.trim().to_ascii_lowercase().as_str() {
        "local" => {
            let target = path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| pica_sync::default_local_backup_dir(workspace));
            Ok(BackendConfig::LocalDir { path: target })
        }
        "s3" => {
            let ep = endpoint.ok_or_else(|| {
                CliError::Usage("--endpoint <URL> is required for --backend s3".into())
            })?;
            let bkt = bucket.ok_or_else(|| {
                CliError::Usage("--bucket <NAME> is required for --backend s3".into())
            })?;
            let ak = access_key.ok_or_else(|| {
                CliError::Usage("--access-key <ID> is required for --backend s3".into())
            })?;
            Ok(BackendConfig::S3 {
                endpoint: ep.to_owned(),
                region: region.to_owned(),
                bucket: bkt.to_owned(),
                prefix: prefix.to_owned(),
                access_key_id: ak.to_owned(),
                path_style: true,
            })
        }
        "webdav" => {
            let base = url.ok_or_else(|| {
                CliError::Usage("--url <URL> is required for --backend webdav".into())
            })?;
            let user = username.ok_or_else(|| {
                CliError::Usage("--username <USER> is required for --backend webdav".into())
            })?;
            Ok(BackendConfig::WebDav {
                base_url: base.to_owned(),
                username: user.to_owned(),
                root_path: root_path.to_owned(),
            })
        }
        other => Err(CliError::Usage(format!(
            "unsupported --backend '{other}'; choose local, s3, or webdav"
        ))),
    }
}

fn open_configured(
    workspace: &Path,
) -> Result<(SyncRepoConfig, RepoSecrets, Box<dyn pica_sync::SyncBackend>), CliError> {
    let cfg = SyncRepoConfig::load_from_workspace(workspace)?.ok_or_else(|| {
        CliError::Usage(format!(
            "no backup configured in {} (run `pica backup init` first)",
            workspace.display()
        ))
    })?;
    let secrets = load_secrets_env_or_keyring(&cfg.repo_id)?;
    let backend = open_backend(&cfg.backend, &secrets)?;
    Ok((cfg, secrets, backend))
}

fn load_secrets_env_or_keyring(repo_id: &str) -> Result<RepoSecrets, CliError> {
    let kr = KeyringSyncCredentials;
    let mut secrets = kr.load_all(repo_id).unwrap_or_default();
    if let Ok(val) = std::env::var("PICA_SYNC_SECRET_KEY")
        && !val.is_empty()
    {
        secrets.s3_secret_key = Some(SecretString::from(val));
    }
    if let Ok(val) = std::env::var("PICA_SYNC_WEBDAV_PASSWORD")
        && !val.is_empty()
    {
        secrets.webdav_password = Some(SecretString::from(val));
    }
    if let Ok(val) = std::env::var("PICA_SYNC_PASSPHRASE")
        && !val.is_empty()
    {
        secrets.e2ee_passphrase = Some(SecretString::from(val));
    }
    Ok(secrets)
}

fn generate_repo_id(workspace: &Path, backend: &BackendConfig) -> String {
    let input = format!("{}:{}", workspace.display(), backend.display_target());
    format!("pica-{}", &sha256_hex(input.as_bytes())[..12])
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use clap::Parser as _;

    use crate::{Cli, run};

    #[test]
    fn cli_backup_init_run_list_restore_gc_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("note.md"), "# Hello Backup\n").unwrap();
        std::fs::write(ws.join("photo.png"), vec![7_u8; 8192]).unwrap();

        let invoke = |argv: &[&str]| -> String {
            let cli = Cli::try_parse_from(argv).unwrap();
            let mut input = Cursor::new(Vec::<u8>::new());
            let mut out = Vec::new();
            run(&cli, &mut input, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };

        let ws_s = ws.to_str().unwrap();
        let repo_s = repo.to_str().unwrap();

        let init_out = invoke(&[
            "pica",
            "backup",
            "--workspace",
            ws_s,
            "--format",
            "json",
            "init",
            "--backend",
            "local",
            "--path",
            repo_s,
        ]);
        assert!(init_out.contains("\"backend\": \"local\""));

        let run_out = invoke(&[
            "pica",
            "backup",
            "--workspace",
            ws_s,
            "--format",
            "json",
            "run",
            "--note",
            "first",
        ]);
        let v: serde_json::Value = serde_json::from_str(&run_out).unwrap();
        assert_eq!(v["uploaded_blobs"], 3); // note.md + photo.png + .pica-sync.toml
        let snap1 = v["snapshot_id"].as_str().unwrap().to_owned();

        // Delete note.md and restore via CLI
        std::fs::remove_file(ws.join("note.md")).unwrap();
        let res_out = invoke(&[
            "pica",
            "backup",
            "--workspace",
            ws_s,
            "--format",
            "json",
            "restore",
            &snap1,
            "--file",
            "note.md",
        ]);
        assert!(res_out.contains("\"restored_files\": 1"));
        assert_eq!(
            std::fs::read_to_string(ws.join("note.md")).unwrap(),
            "# Hello Backup\n"
        );

        let list_out = invoke(&["pica", "backup", "--workspace", ws_s, "list"]);
        assert!(list_out.contains(&snap1));
    }
}
