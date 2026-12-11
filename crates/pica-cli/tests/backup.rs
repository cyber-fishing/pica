//! CLI integration tests for `pica backup` `--dry-run` and `--json` support
//! across `init`, `run`, `sync`, `restore`, and `gc`, verifying zero disk or
//! repository mutation during dry runs.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;

use common::{run, s, workspace};
use pica_cli::Outcome;
use serde_json::Value;

#[test]
fn backup_init_run_restore_gc_dry_run_json_never_mutates_disk() {
    let ws = workspace(&[
        ("note.md", b"# Hello Dry Run\n"),
        ("media/pic.png", &[0x55_u8; 4096]),
    ]);
    let repo_parent = tempfile::tempdir().unwrap();
    let repo = repo_parent.path().join("backup-repo");

    // 1. `pica backup init --dry-run --json` must NOT create `.pica-sync.toml` or repo dir.
    let init_dry = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "init",
        "--backend",
        "local",
        "--path",
        s(&repo),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(init_dry.result.unwrap(), Outcome::Success);
    let init_dry_v: Value = serde_json::from_str(&init_dry.stdout).unwrap();
    assert_eq!(init_dry_v["dry_run"], true);
    assert_eq!(init_dry_v["saved"], false);
    assert_eq!(init_dry_v["config_exists"], false);
    assert_eq!(init_dry_v["backend"], "local");
    assert!(!ws.path().join(".pica-sync.toml").exists());
    assert!(!repo.exists());

    // Actually initialize now.
    let init_real = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "init",
        "--backend",
        "local",
        "--path",
        s(&repo),
        "--json",
    ]);
    assert_eq!(init_real.result.unwrap(), Outcome::Success);
    let init_real_v: Value = serde_json::from_str(&init_real.stdout).unwrap();
    assert_eq!(init_real_v["dry_run"], false);
    assert_eq!(init_real_v["saved"], true);
    assert!(ws.path().join(".pica-sync.toml").is_file());

    // 2. `pica backup run --dry-run --json` reports blobs to upload without creating snapshots/blobs.
    let run_dry = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "run",
        "--note",
        "preview",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(run_dry.result.unwrap(), Outcome::Success);
    let run_dry_v: Value = serde_json::from_str(&run_dry.stdout).unwrap();
    assert_eq!(run_dry_v["dry_run"], true);
    assert_eq!(run_dry_v["unchanged"], false);
    assert_eq!(run_dry_v["would_create_snapshot"], true);
    assert_eq!(run_dry_v["blobs_to_upload"], 3); // note.md + pic.png + .pica-sync.toml
    assert!(!repo.join("snapshots").exists());
    assert!(!repo.join("blobs").exists());

    // Execute snapshot 1.
    let run1 = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "run",
        "--note",
        "snap-1",
        "--json",
    ]);
    assert_eq!(run1.result.unwrap(), Outcome::Success);
    let run1_v: Value = serde_json::from_str(&run1.stdout).unwrap();
    assert_eq!(run1_v["dry_run"], false);
    let snap1 = run1_v["snapshot_id"].as_str().unwrap().to_owned();

    // Dry-run immediately again reports unchanged.
    let run_dry_unchanged = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "run",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(run_dry_unchanged.result.unwrap(), Outcome::Success);
    let unchanged_v: Value = serde_json::from_str(&run_dry_unchanged.stdout).unwrap();
    assert_eq!(unchanged_v["dry_run"], true);
    assert_eq!(unchanged_v["unchanged"], true);
    assert_eq!(unchanged_v["would_create_snapshot"], false);
    assert_eq!(unchanged_v["blobs_to_upload"], 0);

    // Mutate workspace: modify note.md, remove media/pic.png, add extra.md, then create snapshot 2.
    fs::write(ws.path().join("note.md"), "# Modified Note v2\n").unwrap();
    fs::remove_file(ws.path().join("media/pic.png")).unwrap();
    fs::write(ws.path().join("extra.md"), "Extra note\n").unwrap();

    let run2 = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "run",
        "--note",
        "snap-2",
        "--json",
    ]);
    assert_eq!(run2.result.unwrap(), Outcome::Success);

    // 3. `pica backup restore <snap1> --dry-run --json` reports exact create/overwrite/unchanged
    //    WITHOUT touching any workspace file!
    let restore_dry = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "restore",
        &snap1,
        "--dry-run",
        "--json",
    ]);
    assert_eq!(restore_dry.result.unwrap(), Outcome::Success);
    let restore_v: Value = serde_json::from_str(&restore_dry.stdout).unwrap();
    assert_eq!(restore_v["dry_run"], true);
    assert_eq!(restore_v["snapshot_id"], snap1);
    assert_eq!(
        restore_v["files_to_create"],
        serde_json::json!(["media/pic.png"])
    );
    assert_eq!(
        restore_v["files_to_overwrite"],
        serde_json::json!(["note.md"])
    );
    assert_eq!(
        restore_v["unchanged_files"],
        serde_json::json!([".pica-sync.toml"])
    );
    // Zero disk mutation verified:
    assert_eq!(
        fs::read_to_string(ws.path().join("note.md")).unwrap(),
        "# Modified Note v2\n"
    );
    assert!(!ws.path().join("media/pic.png").exists());

    // 4. `pica backup gc --keep 1 --dry-run --json` reports exact pruned snapshot and reclaimable
    //    blobs/bytes WITHOUT deleting anything from the backup repository!
    let gc_dry = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "gc",
        "--keep",
        "1",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(gc_dry.result.unwrap(), Outcome::Success);
    let gc_dry_v: Value = serde_json::from_str(&gc_dry.stdout).unwrap();
    assert_eq!(gc_dry_v["dry_run"], true);
    assert_eq!(gc_dry_v["pruned_snapshots"], 1);
    assert_eq!(gc_dry_v["kept_snapshots"], 1);
    assert_eq!(gc_dry_v["reclaimable_blobs"], 2); // old note.md v1 + deleted pic.png
    assert!(gc_dry_v["reclaimable_bytes"].as_u64().unwrap() >= 4096);
    assert_eq!(gc_dry_v["pruned_snapshot_ids"], serde_json::json!([snap1]));

    // Snapshots still intact on disk after dry-run!
    let list_after_dry = run(&["backup", "--workspace", s(ws.path()), "list", "--json"]);
    assert_eq!(list_after_dry.result.unwrap(), Outcome::Success);
    let snaps_after_dry: Value = serde_json::from_str(&list_after_dry.stdout).unwrap();
    assert_eq!(snaps_after_dry.as_array().unwrap().len(), 2);

    // Real GC matches dry-run counts exactly.
    let gc_real = run(&[
        "backup",
        "--workspace",
        s(ws.path()),
        "gc",
        "--keep",
        "1",
        "--json",
    ]);
    assert_eq!(gc_real.result.unwrap(), Outcome::Success);
    let gc_real_v: Value = serde_json::from_str(&gc_real.stdout).unwrap();
    assert_eq!(gc_real_v["dry_run"], false);
    assert_eq!(gc_real_v["pruned_snapshots"], gc_dry_v["pruned_snapshots"]);
    assert_eq!(gc_real_v["deleted_blobs"], gc_dry_v["reclaimable_blobs"]);
    assert_eq!(gc_real_v["reclaimed_bytes"], gc_dry_v["reclaimable_bytes"]);
}

#[test]
fn backup_sync_dry_run_json_reports_plan_without_mutating_local_or_remote() {
    let dev_a = workspace(&[("shared.md", b"Version A\n"), ("only_a.md", b"From A\n")]);
    let dev_b = workspace(&[("shared.md", b"Version B\n"), ("only_b.md", b"From B\n")]);
    let repo_parent = tempfile::tempdir().unwrap();
    let repo = repo_parent.path().join("shared-repo");

    // Initialize and push from device A.
    assert_eq!(
        run(&[
            "backup",
            "--workspace",
            s(dev_a.path()),
            "init",
            "--backend",
            "local",
            "--path",
            s(&repo),
        ])
        .result
        .unwrap(),
        Outcome::Success
    );
    assert_eq!(
        run(&[
            "backup",
            "--workspace",
            s(dev_a.path()),
            "run",
            "--note",
            "from-a"
        ])
        .result
        .unwrap(),
        Outcome::Success
    );

    // Point device B at the same repo and run `pica backup sync --dry-run --json`.
    assert_eq!(
        run(&[
            "backup",
            "--workspace",
            s(dev_b.path()),
            "init",
            "--backend",
            "local",
            "--path",
            s(&repo),
        ])
        .result
        .unwrap(),
        Outcome::Success
    );

    let sync_dry = run(&[
        "backup",
        "--workspace",
        s(dev_b.path()),
        "sync",
        "--conflicts",
        "keep-both",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(sync_dry.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&sync_dry.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["policy"], "keep-both");
    assert_eq!(v["up_to_date"], false);
    assert_eq!(v["would_create_snapshot"], true);
    assert!(
        v["files_to_download"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "only_a.md")
    );
    assert!(
        v["files_to_upload"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "only_b.md")
    );
    assert!(
        v["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "shared.md")
    );

    // Zero local or remote mutation verified:
    assert!(!dev_b.path().join("only_a.md").exists());
    assert_eq!(
        fs::read_to_string(dev_b.path().join("shared.md")).unwrap(),
        "Version B\n"
    );
    let snaps: Value = serde_json::from_str(
        &run(&["backup", "--workspace", s(dev_b.path()), "list", "--json"]).stdout,
    )
    .unwrap();
    assert_eq!(snaps.as_array().unwrap().len(), 1);
}
