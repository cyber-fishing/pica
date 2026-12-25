#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;

use secrecy::SecretString;

use crate::backend::LocalDirBackend;
use crate::credentials::RepoSecrets;
use crate::engine::SyncEngine;
use crate::model::{BackendConfig, EntryKind, SnapshotEntry, SnapshotManifest, SyncRepoConfig};
use crate::snapshot_io::{
    SnapshotSummary, collect_snapshot_sha256s, is_canonical_snapshot_key, parse_snapshot_summary,
    snapshot_id_from_key,
};

fn sample_entry(path: &str, sha256: &str, bytes: u64, kind: EntryKind) -> SnapshotEntry {
    SnapshotEntry {
        path: path.to_owned(),
        sha256: sha256.to_owned(),
        bytes,
        modified_secs: 1_700_000_000,
        kind,
    }
}

#[test]
fn streaming_summary_matches_manifest_and_handles_extra_or_missing_optional_fields() {
    let manifest = SnapshotManifest {
        id: "20261224T000001000Z-abcdef12".to_owned(),
        created_at_secs: 1_798_070_401,
        created_at_ms: 1_798_070_401_000,
        device: "mac-studio".to_owned(),
        note: "Nightly backup".to_owned(),
        parent_id: Some("20261223T000001000Z-00000001".to_owned()),
        entries: vec![
            sample_entry("notes/a.md", "h1", 100, EntryKind::Markdown),
            sample_entry("img/pic.png", "h2", 2048, EntryKind::Image),
            sample_entry("vid/clip.mp4", "h3", 4096, EntryKind::Video),
            sample_entry("aud/voice.mp3", "h4", 512, EntryKind::Audio),
            sample_entry("docs/spec.pdf", "h5", 8192, EntryKind::Pdf),
            sample_entry("data/config.toml", "h2", 64, EntryKind::Other),
        ],
        total_bytes: 15_016,
        unique_blobs: 5,
    };
    let json = serde_json::to_vec(&manifest).unwrap();
    let parsed = parse_snapshot_summary(&json).unwrap();
    let expected = SnapshotSummary::from_manifest(&manifest);
    assert_eq!(parsed, expected);
    assert_eq!(parsed.total_files, 6);
    assert_eq!(parsed.markdown_count, 1);
    assert_eq!(parsed.media_count, 4);
    assert_eq!(parsed.timestamp_ms(), 1_798_070_401_000);
    assert!(parsed.estimated_heap_bytes() >= std::mem::size_of::<SnapshotSummary>());

    // Forward-compatibility: unknown top-level & entry fields, omitted optional fields.
    let legacy_json = br#"{
        "extra_meta": {"nested": [1, 2, 3]},
        "unique_blobs": 0,
        "total_bytes": 0,
        "entries": [],
        "note": "Empty",
        "device": "legacy",
        "created_at_secs": 42,
        "id": "legacy-snap-0"
    }"#;
    let legacy = parse_snapshot_summary(legacy_json).unwrap();
    assert_eq!(legacy.id, "legacy-snap-0");
    assert_eq!(legacy.parent_id, None);
    assert_eq!(legacy.created_at_ms, 0);
    assert_eq!(legacy.timestamp_ms(), 42_000);
    assert_eq!(legacy.total_files, 0);

    // Extra fields inside entries + reordered keys.
    let reordered = br#"{
        "id": "snap-extra",
        "created_at_secs": 100,
        "device": "dev",
        "note": "n",
        "total_bytes": 10,
        "unique_blobs": 1,
        "entries": [
            {"extra": true, "sha256": "aaa", "path": "a.md", "kind": "markdown", "bytes": 10, "modified_secs": 1},
            {"bytes": 0, "kind": "pdf", "sha256": "aaa", "path": "b.pdf", "modified_secs": 2}
        ]
    }"#;
    let summary = parse_snapshot_summary(reordered).unwrap();
    assert_eq!(summary.total_files, 2);
    assert_eq!(summary.markdown_count, 1);
    assert_eq!(summary.media_count, 1);

    let mut hashes = BTreeSet::new();
    collect_snapshot_sha256s(reordered, &mut hashes).unwrap();
    assert_eq!(hashes, BTreeSet::from(["aaa".to_owned()]));
}

#[test]
fn canonical_snapshot_key_detection_works() {
    assert!(is_canonical_snapshot_key(
        "snapshots/20261224T000001000Z-abcdef12.json"
    ));
    assert_eq!(
        snapshot_id_from_key("snapshots/20261224T000001000Z-abcdef12.json"),
        Some("20261224T000001000Z-abcdef12")
    );
    assert!(!is_canonical_snapshot_key("snapshots/custom-id.json"));
    assert!(!is_canonical_snapshot_key(
        "snapshots/20261224T000001000Z-.json"
    ));
    assert!(!is_canonical_snapshot_key("blobs/ab/abcdef"));
}

#[test]
fn engine_summary_latest_count_and_gc_match_full_listing_including_e2ee() {
    for encrypted in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&ws).unwrap();
        let backend = LocalDirBackend::new(repo.clone()).unwrap();
        let cfg = SyncRepoConfig::new(
            if encrypted { "repo-enc" } else { "repo-plain" }.to_owned(),
            BackendConfig::LocalDir { path: repo.clone() },
            encrypted,
        );
        let secrets = RepoSecrets {
            e2ee_passphrase: encrypted.then(|| SecretString::from("correct-horse-battery")),
            ..RepoSecrets::default()
        };
        let engine = SyncEngine::open(&ws, &cfg, &backend, &secrets).unwrap();
        assert_eq!(engine.count_snapshots().unwrap(), 0);
        assert!(engine.latest_snapshot().unwrap().is_none());
        assert!(engine.list_snapshot_summaries().unwrap().is_empty());

        fs::write(ws.join("a.md"), "v1").unwrap();
        let b1 = engine.backup("first", |_| {}).unwrap();
        fs::write(ws.join("a.md"), "v2").unwrap();
        let b2 = engine.backup("second", |_| {}).unwrap();
        fs::write(ws.join("a.md"), "v3").unwrap();
        fs::write(ws.join("pic.png"), vec![1_u8; 64]).unwrap();
        let b3 = engine.backup("third", |_| {}).unwrap();

        assert_eq!(engine.count_snapshots().unwrap(), 3);
        let full = engine.list_snapshots().unwrap();
        let summaries = engine.list_snapshot_summaries().unwrap();
        let expected: Vec<SnapshotSummary> =
            full.iter().map(SnapshotSummary::from_manifest).collect();
        assert_eq!(summaries, expected);
        assert_eq!(
            engine.latest_snapshot().unwrap().unwrap().id,
            b3.snapshot_id
        );

        // Non-canonical snapshot key forces fallback ordering path cleanly.
        let non_canonical = SnapshotManifest {
            id: "manual-legacy-0".to_owned(),
            created_at_secs: 1,
            created_at_ms: 1_000,
            device: "old-box".to_owned(),
            note: "old".to_owned(),
            parent_id: None,
            entries: Vec::new(),
            total_bytes: 0,
            unique_blobs: 0,
        };
        let raw = serde_json::to_vec(&non_canonical).unwrap();
        let path = repo.join("snapshots").join("manual-legacy-0.json");
        if encrypted {
            let key_bytes = b"snapshots/manual-legacy-0.json";
            let header: crate::model::RepoHeader =
                serde_json::from_slice(&fs::read(repo.join("repo.json")).unwrap()).unwrap();
            let pass = SecretString::from("correct-horse-battery");
            let enc = crate::crypto::EncryptionKey::derive(
                &pass,
                header.kdf_salt_hex.as_deref().unwrap(),
            )
            .unwrap();
            fs::write(&path, enc.seal(key_bytes, &raw).unwrap()).unwrap();
        } else {
            fs::write(&path, raw).unwrap();
        }
        assert_eq!(engine.count_snapshots().unwrap(), 4);
        assert_eq!(
            engine.latest_snapshot().unwrap().unwrap().id,
            b3.snapshot_id
        );

        // plan_backup unchanged + plan_sync clean + GC plan/exec match expectations.
        assert!(engine.plan_backup().unwrap().unchanged);
        assert!(engine.plan_sync().unwrap().is_up_to_date());
        let gc_plan = engine.plan_garbage_collect(2).unwrap();
        assert_eq!(gc_plan.kept_snapshots, 2);
        assert_eq!(gc_plan.pruned_snapshots, 2);
        assert!(gc_plan.pruned_snapshot_ids.contains(&b1.snapshot_id));
        assert!(
            gc_plan
                .pruned_snapshot_ids
                .contains(&"manual-legacy-0".to_owned())
        );
        let gc_report = engine.garbage_collect(2).unwrap();
        assert_eq!(gc_report.kept_snapshots, 2);
        assert_eq!(gc_report.pruned_snapshots, 2);
        assert_eq!(engine.count_snapshots().unwrap(), 2);
        assert_eq!(
            engine.list_snapshot_summaries().unwrap()[1].id,
            b2.snapshot_id
        );
    }
}

#[test]
fn engine_helpers_and_snapshot_error_branches_are_covered() {
    use std::path::Path;

    use crate::engine_helpers::{
        blob_object_key, build_snapshot_manifest, conflict_copy_path, derive_device_id,
        entries_match_content, now_unix_secs, snapshot_object_key, snapshot_timestamp_ms,
        sync_app_cache_root,
    };

    let dev_id = derive_device_id(Path::new("/tmp/pica-cache-a"));
    assert_eq!(dev_id, derive_device_id(Path::new("/tmp/pica-cache-a")));
    assert_ne!(dev_id, derive_device_id(Path::new("/tmp/pica-cache-b")));
    assert!(sync_app_cache_root().ends_with("sync-cache"));
    assert_eq!(blob_object_key("abcdef"), "blobs/ab/abcdef");
    assert_eq!(blob_object_key("x"), "blobs/00/x");
    assert_eq!(snapshot_object_key("s1"), "snapshots/s1.json");
    assert!(now_unix_secs() > 0);

    let e1 = vec![sample_entry("a.md", "h1", 5, EntryKind::Markdown)];
    let e2 = vec![sample_entry("a.md", "h1", 5, EntryKind::Markdown)];
    let e3 = vec![sample_entry("a.md", "h2", 5, EntryKind::Markdown)];
    assert!(entries_match_content(&e1, &e2));
    assert!(!entries_match_content(&e1, &e3));
    assert!(!entries_match_content(&e1, &[]));

    let m1 = build_snapshot_manifest(e1.clone(), None, 0, "first");
    let m2 = build_snapshot_manifest(e1, Some(m1.id.clone()), m1.created_at_ms, "second");
    assert!(m2.created_at_ms > m1.created_at_ms);
    assert_eq!(snapshot_timestamp_ms(&m1), m1.created_at_ms);
    let mut legacy_ts = m1;
    legacy_ts.created_at_ms = 0;
    assert_eq!(
        snapshot_timestamp_ms(&legacy_ts),
        legacy_ts.created_at_secs * 1000
    );

    assert_eq!(
        conflict_copy_path("notes/doc.md", "20261225"),
        "notes/doc.sync-conflict-20261225.md"
    );
    assert_eq!(
        conflict_copy_path("README", "20261225"),
        "README.sync-conflict-20261225"
    );

    // Invalid canonical keys.
    assert!(!is_canonical_snapshot_key(
        "snapshots/20261224X000001000Z-abc.json"
    ));
    assert!(!is_canonical_snapshot_key(
        "snapshots/20261224T000001000X-abc.json"
    ));
    assert!(!is_canonical_snapshot_key(
        "snapshots/20261224T000001000Z_abc.json"
    ));

    // parse_snapshot_summary missing required fields & unknown EntryKind variants.
    assert!(parse_snapshot_summary(br#"{"id":"x"}"#).is_err());
    assert!(parse_snapshot_summary(br#"{"entries":[{"path":"a.md"}]}"#).is_err());
    assert!(
        parse_snapshot_summary(
            br#"{"id":"x","created_at_secs":1,"device":"d","note":"n","total_bytes":0,"unique_blobs":0}"#
        )
        .is_err()
    );
    let all_kinds = br#"{
        "id": "k1",
        "created_at_secs": 5,
        "device": "d",
        "note": "n",
        "total_bytes": 1,
        "unique_blobs": 1,
        "entries": [
            {"path": "a.md", "sha256": "h1", "bytes": 1, "modified_secs": 1, "kind": "markdown"},
            {"path": "b.png", "sha256": "h2", "bytes": 1, "modified_secs": 1, "kind": "image"},
            {"path": "c.mp4", "sha256": "h3", "bytes": 1, "modified_secs": 1, "kind": "video"},
            {"path": "d.mp3", "sha256": "h4", "bytes": 1, "modified_secs": 1, "kind": "audio"},
            {"path": "e.pdf", "sha256": "h5", "bytes": 1, "modified_secs": 1, "kind": "pdf"},
            {"path": "f.bin", "sha256": "h6", "bytes": 1, "modified_secs": 1, "kind": "other"}
        ]
    }"#;
    let parsed_kinds = parse_snapshot_summary(all_kinds).unwrap();
    assert_eq!(parsed_kinds.total_files, 6);
    assert_eq!(parsed_kinds.media_count, 4);
    assert_eq!(parsed_kinds.markdown_count, 1);

    // collect_snapshot_sha256s error paths and dedup.
    let mut hashes = BTreeSet::new();
    assert!(collect_snapshot_sha256s(br#"{"id":"missing-entries"}"#, &mut hashes).is_err());
    assert!(collect_snapshot_sha256s(br#"{"entries":[{"path":"a.md"}]}"#, &mut hashes).is_err());
    collect_snapshot_sha256s(
        br#"{"entries":[{"sha256":"dup","kind":"other"},{"sha256":"dup","extra":1}],"other":true}"#,
        &mut hashes,
    )
    .unwrap();
    assert_eq!(hashes, BTreeSet::from(["dup".to_owned()]));
}
