//! Content-addressed incremental backup and multi-device sync for Pica
//! workspaces (`LocalDir`, `S3 / R2 / OSS / MinIO`, and `WebDAV`).
//!
//! Designed specifically for image- and PDF-heavy Markdown knowledge bases:
//! - Workspace files remain 100% plain Markdown and standard relative media.
//! - Every image, video, PDF, and note is stored once by SHA-256 content hash,
//!   eliminating Git repository bloat and duplicate uploads on rename/move.
//! - Optional zero-trust client-side ChaCha20-Poly1305 encryption (`PICAENC1`).
//! - 3-way multi-device bidirectional sync with non-destructive conflict copies,
//!   single-file / full-snapshot restore, and unreferenced blob garbage collection.

mod backend;
mod credentials;
mod crypto;
mod engine;
mod error;
mod model;

pub use backend::{LocalDirBackend, S3Backend, SyncBackend, WebDavBackend, open_backend};
pub use credentials::{
    KeyringSyncCredentials, MemorySyncCredentials, RepoSecrets, SecretSlot, SyncCredentialStore,
};
pub use crypto::{EncryptionKey, sha256_hex};
pub use engine::SyncEngine;
pub use error::{SyncError, SyncResult};
pub use model::{
    BackendConfig, BackupPlan, BackupReport, CONFIG_FILE_NAME, ConflictPolicy,
    DEFAULT_AUTO_BACKUP_INTERVAL_MINS, DEFAULT_KEEP_SNAPSHOTS, EntryKind, GcPlan, GcReport,
    RepoHeader, RestoreFileAction, RestoreFilePlan, RestorePlan, RestoreReport, SnapshotEntry,
    SnapshotManifest, SyncConflict, SyncPlan, SyncProgress, SyncRepoConfig, SyncReport,
    default_local_backup_dir,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use secrecy::SecretString;

    use super::*;

    #[test]
    fn deduplicates_images_across_renames_restores_and_garbage_collects() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("notes");
        let repo_dir = tmp.path().join("backup-repo");
        std::fs::create_dir_all(ws.join("assets")).unwrap();

        let big_image = vec![0xAB_u8; 64 * 1024];
        std::fs::write(ws.join("guide.md"), "# 笔记\n\n![图](assets/hero.png)\n").unwrap();
        std::fs::write(ws.join("assets/hero.png"), &big_image).unwrap();

        let cfg = SyncRepoConfig::new(
            "test-repo-1".into(),
            BackendConfig::LocalDir {
                path: repo_dir.clone(),
            },
            true,
        );
        let secrets = RepoSecrets {
            e2ee_passphrase: Some(SecretString::from("super-secret-notes")),
            ..RepoSecrets::default()
        };
        let backend = LocalDirBackend::new(repo_dir.clone()).unwrap();
        let engine = SyncEngine::open(&ws, &cfg, &backend, &secrets).unwrap();

        // 1. Initial backup uploads 2 blobs (Markdown + 64 KiB image) encrypted on disk.
        let r1 = engine.backup("initial", |_| {}).unwrap();
        assert!(!r1.unchanged);
        assert_eq!(r1.uploaded_blobs, 2);
        assert_eq!(r1.deduped_blobs, 0);

        // Verify stored blob is actually encrypted (`PICAENC1`) and contains no plaintext!
        let blobs = backend.list_prefix("blobs/").unwrap();
        assert_eq!(blobs.len(), 2);
        let raw_stored = backend.get_object(&blobs[0]).unwrap().unwrap();
        assert!(raw_stored.starts_with(b"PICAENC1"));

        // 2. Rename image AND duplicate it under another path -> 0 image bytes re-uploaded!
        std::fs::rename(ws.join("assets/hero.png"), ws.join("assets/renamed.png")).unwrap();
        std::fs::write(ws.join("assets/copy.png"), &big_image).unwrap();
        std::fs::write(
            ws.join("guide.md"),
            "# 笔记 v2\n\n![图](assets/renamed.png)\n",
        )
        .unwrap();

        let r2 = engine.backup("rename-and-dup", |_| {}).unwrap();
        assert!(!r2.unchanged);
        assert_eq!(r2.uploaded_blobs, 1, "only modified guide.md should upload");
        assert!(
            r2.deduped_bytes >= big_image.len() as u64,
            "64 KiB image must be 100% deduplicated"
        );

        // 3. Delete guide.md and restore from snapshot 1 -> original v1 returns!
        std::fs::remove_file(ws.join("guide.md")).unwrap();
        let restored = engine
            .restore(&r1.snapshot_id, Some("guide.md"), |_| {})
            .unwrap();
        assert_eq!(restored.restored_files, 1);
        assert_eq!(
            std::fs::read_to_string(ws.join("guide.md")).unwrap(),
            "# 笔记\n\n![图](assets/hero.png)\n"
        );

        // 4. Garbage collect keeping only newest snapshot (r2) -> old guide.md v1 blob reclaimed!
        let gc = engine.garbage_collect(1).unwrap();
        assert_eq!(gc.pruned_snapshots, 1);
        assert_eq!(gc.kept_snapshots, 1);
        assert_eq!(gc.deleted_blobs, 1);
        assert!(gc.reclaimed_bytes > 0);
    }

    #[test]
    fn three_way_multi_device_sync_and_keep_both_conflict_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let dev_a = tmp.path().join("device-a");
        let dev_b = tmp.path().join("device-b");
        let repo = tmp.path().join("shared-repo");
        std::fs::create_dir_all(&dev_a).unwrap();
        std::fs::create_dir_all(&dev_b).unwrap();

        let cfg = SyncRepoConfig::new(
            "shared-notes".into(),
            BackendConfig::LocalDir { path: repo.clone() },
            false,
        );
        let secrets = RepoSecrets::default();
        let backend = LocalDirBackend::new(repo).unwrap();

        // Device A writes initial note + image and syncs.
        std::fs::write(dev_a.join("journal.md"), "Day 1\n").unwrap();
        std::fs::write(dev_a.join("pic.png"), vec![9_u8; 4096]).unwrap();
        let eng_a = SyncEngine::open(&dev_a, &cfg, &backend, &secrets).unwrap();
        eng_a
            .sync(ConflictPolicy::KeepBoth, "dev-a init", |_| {})
            .unwrap();

        // Device B syncs -> downloads both journal.md and pic.png!
        let eng_b = SyncEngine::open(&dev_b, &cfg, &backend, &secrets).unwrap();
        let sync_b = eng_b
            .sync(ConflictPolicy::KeepBoth, "dev-b pull", |_| {})
            .unwrap();
        assert_eq!(sync_b.downloaded_files, 2);
        assert_eq!(
            std::fs::read_to_string(dev_b.join("journal.md")).unwrap(),
            "Day 1\n"
        );

        // Divergent edit: Device A edits journal.md + adds a.md; Device B edits journal.md differently!
        std::fs::write(dev_a.join("journal.md"), "Day 1 — Device A edit\n").unwrap();
        std::fs::write(dev_a.join("a.md"), "From A\n").unwrap();
        eng_a
            .sync(ConflictPolicy::KeepBoth, "dev-a edit", |_| {})
            .unwrap();

        std::fs::write(dev_b.join("journal.md"), "Day 1 — Device B edit\n").unwrap();
        let sync_b2 = eng_b
            .sync(ConflictPolicy::KeepBoth, "dev-b merge", |_| {})
            .unwrap();
        assert_eq!(sync_b2.conflict_copies.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dev_b.join("journal.md")).unwrap(),
            "Day 1 — Device B edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(dev_b.join(&sync_b2.conflict_copies[0])).unwrap(),
            "Day 1 — Device A edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(dev_b.join("a.md")).unwrap(),
            "From A\n"
        );

        // Device A creates 2 more snapshots and runs GC(keep_last = 1).
        // Because Device B's active cursor still points to `sync_b2.snapshot_id`,
        // GC MUST retain Device B's baseline snapshot so Device B's next 3-way sync
        // cleanly deletes `a.md` instead of resurrecting deleted files!
        std::fs::remove_file(dev_a.join("a.md")).unwrap();
        eng_a
            .sync(ConflictPolicy::KeepBoth, "dev-a delete a.md", |_| {})
            .unwrap();
        std::fs::write(dev_a.join("b.md"), "Wave 3\n").unwrap();
        eng_a
            .sync(ConflictPolicy::KeepBoth, "dev-a add b.md", |_| {})
            .unwrap();

        let gc_a = eng_a.garbage_collect(1).unwrap();
        assert!(
            gc_a.kept_snapshots >= 2,
            "GC must retain both latest snapshot and Device B's active baseline"
        );

        let sync_b3 = eng_b
            .sync(ConflictPolicy::KeepBoth, "dev-b after dev-a gc", |_| {})
            .unwrap();
        assert_eq!(sync_b3.deleted_local_files, 1);
        assert!(!dev_b.join("a.md").exists());
        assert!(dev_b.join("b.md").is_file());
    }

    #[test]
    fn s3_backend_signs_sigv4_and_roundtrips_against_loopback_server() {
        let store: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
        let auth_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st_srv = Arc::clone(&store);
        let auth_srv = Arc::clone(&auth_seen);

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                handle_mock_s3(stream, &st_srv, &auth_srv);
            }
        });

        let backend = S3Backend::new(
            &format!("http://127.0.0.1:{port}"),
            "auto",
            "pica-bucket",
            "vault",
            "AKIA_TEST",
            SecretString::from("SECRET_TEST_KEY"),
            true,
        )
        .unwrap();

        backend.test_connection().unwrap();
        assert!(!backend.head_object("blobs/ab/abc").unwrap());
        backend.put_object("blobs/ab/abc", b"image-bytes").unwrap();
        assert!(backend.head_object("blobs/ab/abc").unwrap());
        assert_eq!(
            backend.get_object("blobs/ab/abc").unwrap().as_deref(),
            Some(b"image-bytes".as_slice())
        );
        assert_eq!(
            backend.list_prefix("blobs/").unwrap(),
            vec!["blobs/ab/abc".to_owned()]
        );
        backend.delete_object("blobs/ab/abc").unwrap();
        assert!(!backend.head_object("blobs/ab/abc").unwrap());

        let auths = auth_seen.lock().unwrap();
        assert!(auths.iter().all(|h| h.starts_with("AWS4-HMAC-SHA256 ")));
    }

    #[test]
    fn webdav_backend_roundtrips_mkcol_put_propfind_get_delete() {
        let store: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st_srv = Arc::clone(&store);

        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let header_end;
                loop {
                    let n = match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                }
                let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                let first = header_str.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let mut content_len = 0_usize;
                for line in header_str.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                while buf.len() < header_end + content_len {
                    let n = match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body = &buf[header_end..header_end + content_len.min(buf.len() - header_end)];
                let norm = path.trim_matches('/').to_owned();
                let (status, resp_body): (&str, Vec<u8>) = match method {
                    "MKCOL" => ("201 Created", Vec::new()),
                    "PUT" => {
                        st_srv.lock().unwrap().insert(norm, body.to_vec());
                        ("201 Created", Vec::new())
                    }
                    "HEAD" => {
                        if st_srv.lock().unwrap().contains_key(&norm) {
                            ("200 OK", Vec::new())
                        } else {
                            ("404 Not Found", Vec::new())
                        }
                    }
                    "GET" => match st_srv.lock().unwrap().get(&norm) {
                        Some(d) => ("200 OK", d.clone()),
                        None => ("404 Not Found", Vec::new()),
                    },
                    "DELETE" => {
                        st_srv.lock().unwrap().remove(&norm);
                        ("204 No Content", Vec::new())
                    }
                    "PROPFIND" => {
                        let mut xml =
                            String::from(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">"#);
                        let pfx = format!("{norm}/");
                        for (k, v) in st_srv.lock().unwrap().iter() {
                            if k.starts_with(&pfx) {
                                xml.push_str(&format!(
                                    "<d:response><d:href>/{k}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{}</d:getcontentlength></d:prop></d:propstat></d:response>",
                                    v.len()
                                ));
                            }
                        }
                        xml.push_str("</d:multistatus>");
                        ("207 Multi-Status", xml.into_bytes())
                    }
                    _ => ("405 Method Not Allowed", Vec::new()),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                if method != "HEAD" {
                    let _ = stream.write_all(&resp_body);
                }
            }
        });

        let backend = WebDavBackend::new(
            &format!("http://127.0.0.1:{port}/dav/"),
            "alice",
            SecretString::from("app-token"),
            "PicaBackup",
        )
        .unwrap();
        backend.test_connection().unwrap();
        backend
            .put_object("snapshots/s1.json", br#"{"ok":true}"#)
            .unwrap();
        assert!(backend.head_object("snapshots/s1.json").unwrap());
        assert_eq!(
            backend.get_object("snapshots/s1.json").unwrap().as_deref(),
            Some(br#"{"ok":true}"#.as_slice())
        );
        assert_eq!(
            backend.list_prefix("snapshots/").unwrap(),
            vec!["snapshots/s1.json".to_owned()]
        );
        backend.delete_object("snapshots/s1.json").unwrap();
        assert!(!backend.head_object("snapshots/s1.json").unwrap());
    }

    fn handle_mock_s3(
        mut stream: std::net::TcpStream,
        store: &Mutex<BTreeMap<String, Vec<u8>>>,
        auth_seen: &Mutex<Vec<String>>,
    ) {
        let mut buf = Vec::new();
        let mut tmp = [0_u8; 4096];
        let header_end;
        loop {
            let n = match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = header_str.lines();
        let first = lines.next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let target = parts.next().unwrap_or("/");
        let mut content_len = 0_usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                } else if k.eq_ignore_ascii_case("authorization") {
                    auth_seen.lock().unwrap().push(v.trim().to_owned());
                }
            }
        }
        while buf.len() < header_end + content_len {
            let n = match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = &buf[header_end..header_end + content_len.min(buf.len() - header_end)];
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let key = path
            .trim_start_matches('/')
            .strip_prefix("pica-bucket/")
            .unwrap_or("");

        let (status, resp_body): (&str, Vec<u8>) = match method {
            "PUT" => {
                store.lock().unwrap().insert(key.to_owned(), body.to_vec());
                ("200 OK", Vec::new())
            }
            "HEAD" => {
                if store.lock().unwrap().contains_key(key) {
                    ("200 OK", Vec::new())
                } else {
                    ("404 Not Found", Vec::new())
                }
            }
            "DELETE" => {
                store.lock().unwrap().remove(key);
                ("204 No Content", Vec::new())
            }
            "GET" if query.contains("list-type=2") => {
                let mut xml = String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
                for (k, v) in store.lock().unwrap().iter() {
                    xml.push_str(&format!(
                        "<Contents><Key>{k}</Key><Size>{}</Size></Contents>",
                        v.len()
                    ));
                }
                xml.push_str("</ListBucketResult>");
                ("200 OK", xml.into_bytes())
            }
            "GET" => match store.lock().unwrap().get(key) {
                Some(data) => ("200 OK", data.clone()),
                None => ("404 Not Found", Vec::new()),
            },
            _ => ("405 Method Not Allowed", Vec::new()),
        };

        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            resp_body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        if method != "HEAD" {
            let _ = stream.write_all(&resp_body);
        }
    }

    #[test]
    fn default_local_backup_config_is_unencrypted_manual_hourly_and_never_nests() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("my-wiki");
        let docs_override = tmp.path().join("Pica Backups");
        std::fs::create_dir_all(&ws).unwrap();

        let cfg = SyncRepoConfig::default_local_for_workspace_in(&ws, &docs_override);
        assert!(!cfg.encrypted, "default local backup must not encrypt");
        assert!(
            !cfg.auto_backup_on_save,
            "default local backup starts in manual mode"
        );
        assert_eq!(cfg.auto_backup_interval_mins, 60);
        assert_eq!(
            cfg.backend,
            BackendConfig::LocalDir {
                path: docs_override.join("my-wiki"),
            }
        );

        // Even if the workspace itself is the Documents backup base, never nest inside workspace.
        let nested_safe = default_local_backup_dir(&ws);
        assert!(!nested_safe.starts_with(&ws));
    }

    #[test]
    fn backups_restores_and_syncs_workspace_sidecar_meta_and_comments() {
        let tmp = tempfile::tempdir().unwrap();
        let dev_a = tmp.path().join("ws-a");
        let dev_b = tmp.path().join("ws-b");
        let repo = tmp.path().join("sync-repo");
        std::fs::create_dir_all(dev_a.join(".pica-meta/device-a")).unwrap();
        std::fs::create_dir_all(dev_a.join(".pica-comments/device-a")).unwrap();
        std::fs::create_dir_all(&dev_b).unwrap();

        let note_bytes = b"# Sidecar Note\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let meta_a = br#"{"version":1,"device_id":"device-a","documents":{"note.md":{}}}"#;
        let comment_a = br#"{"version":1,"device_id":"device-a","doc_rel_path":"note.md","doc_hash":"abc","threads":{}}"#;
        std::fs::write(dev_a.join("note.md"), note_bytes).unwrap();
        std::fs::write(dev_a.join(".pica-meta/device-a/1a.json"), meta_a).unwrap();
        std::fs::write(dev_a.join(".pica-comments/device-a/abc.json"), comment_a).unwrap();
        // Transient atomic temp files must NOT enter snapshots.
        std::fs::write(
            dev_a.join(".pica-meta/device-a/.pica-sidecar-temp.pica-tmp"),
            b"transient",
        )
        .unwrap();
        std::fs::write(dev_a.join(".pica-save-temp.tmp"), b"transient").unwrap();

        let cfg = SyncRepoConfig::new(
            "sidecar-sync-test".into(),
            BackendConfig::LocalDir { path: repo.clone() },
            false,
        );
        let secrets = RepoSecrets::default();
        let backend = LocalDirBackend::new(repo).unwrap();
        let eng_a = SyncEngine::open(&dev_a, &cfg, &backend, &secrets).unwrap();

        // 1. Backup includes .pica-meta and .pica-comments while excluding transient tmp files.
        let b1 = eng_a.backup("with sidecars", |_| {}).unwrap();
        assert_eq!(b1.total_files, 3);
        let snap = eng_a.get_snapshot(&b1.snapshot_id).unwrap();
        let paths: Vec<&str> = snap.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                ".pica-comments/device-a/abc.json",
                ".pica-meta/device-a/1a.json",
                "note.md",
            ]
        );

        // 2. Delete local sidecars and restore snapshot -> byte-for-byte round-trip.
        std::fs::remove_dir_all(dev_a.join(".pica-meta")).unwrap();
        std::fs::remove_dir_all(dev_a.join(".pica-comments")).unwrap();
        let restored = eng_a.restore(&b1.snapshot_id, None, |_| {}).unwrap();
        assert_eq!(restored.restored_files, 3);
        assert_eq!(
            std::fs::read(dev_a.join(".pica-meta/device-a/1a.json")).unwrap(),
            meta_a
        );
        assert_eq!(
            std::fs::read(dev_a.join(".pica-comments/device-a/abc.json")).unwrap(),
            comment_a
        );

        // 3. Multi-device sync: Device B pulls Device A's sidecars, writes its own device-b
        //    sidecars, and both converge cleanly with ZERO conflict copies.
        let eng_b = SyncEngine::open(&dev_b, &cfg, &backend, &secrets).unwrap();
        let pull_b = eng_b
            .sync(ConflictPolicy::KeepBoth, "b initial pull", |_| {})
            .unwrap();
        assert_eq!(pull_b.downloaded_files, 3);
        assert!(pull_b.conflict_copies.is_empty());

        let meta_b = br#"{"version":1,"device_id":"device-b","documents":{"note.md":{}}}"#;
        std::fs::create_dir_all(dev_b.join(".pica-meta/device-b")).unwrap();
        std::fs::write(dev_b.join(".pica-meta/device-b/1a.json"), meta_b).unwrap();
        let push_b = eng_b
            .sync(ConflictPolicy::KeepBoth, "b adds device-b shard", |_| {})
            .unwrap();
        assert!(push_b.conflict_copies.is_empty());

        let pull_a = eng_a
            .sync(ConflictPolicy::KeepBoth, "a pulls device-b shard", |_| {})
            .unwrap();
        assert_eq!(pull_a.downloaded_files, 1);
        assert!(pull_a.conflict_copies.is_empty());
        assert_eq!(
            std::fs::read(dev_a.join(".pica-meta/device-b/1a.json")).unwrap(),
            meta_b
        );
    }
}
