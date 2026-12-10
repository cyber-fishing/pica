use std::io::Cursor;

use ::image::{ImageBuffer, ImageFormat, Rgba};

use super::*;

fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let image = ImageBuffer::from_pixel(width, height, Rgba(color));
    let mut bytes = Cursor::new(Vec::new());
    ::image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .expect("PNG");
    bytes.into_inner()
}

fn workspace() -> (tempfile::TempDir, WorkspaceSession, WorkspacePath) {
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir_all(root.path().join("notes")).expect("notes");
    std::fs::write(root.path().join("notes/doc.md"), "doc").expect("doc");
    let session =
        WorkspaceSession::open(root.path(), WorkspaceConfig::default()).expect("workspace");
    let document = session.resolve("notes/doc.md").expect("document");
    (root, session, document)
}

#[test]
fn importable_media_paths_follow_the_store_formats() {
    for name in [
        "图 🙂.PNG",
        "a.jpg",
        "a.JPEG",
        "a.gif",
        "a.webp",
        "a.bmp",
        "讲座.M4A",
        "a.mp3",
        "clip.MP4",
        "a.webm",
    ] {
        assert!(is_importable_media_path(Path::new(name)), "{name}");
    }
    for name in ["logo.svg", "notes.pdf", "png", "a.png.txt", "mp4"] {
        assert!(!is_importable_media_path(Path::new(name)), "{name}");
    }
}

#[test]
fn imports_are_content_addressed_atomic_relative_and_deduplicated() {
    let (root, session, document) = workspace();
    let store = session.asset_store("资源 files").expect("store");
    let bytes = png(3, 2, [1, 2, 3, 255]);
    let first = store.import_bytes(&document, &bytes).expect("import");
    assert_eq!(first.dimensions, Some((3, 2)));
    assert_eq!(first.kind, AssetKind::Image);
    assert!(first.path.as_str().starts_with("资源 files/pica-"));
    assert!(first.destination.starts_with("../资源%20files/pica-"));
    assert_eq!(first.markdown, format!("![]({})", first.destination));
    assert!(!first.reused);
    assert_eq!(
        std::fs::read(root.path().join(first.path.as_str())).expect("stored"),
        bytes
    );
    let second = store.import_bytes(&document, &bytes).expect("duplicate");
    assert_eq!(second.path, first.path);
    assert!(second.reused);
    let names: Vec<_> = std::fs::read_dir(root.path().join("资源 files"))
        .expect("asset dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names.len(), 1, "no duplicate or temporary file: {names:?}");
}

#[test]
fn an_existing_different_file_at_the_content_name_is_a_collision() {
    let (root, session, document) = workspace();
    let store = session.asset_store("assets").expect("store");
    let bytes = png(2, 2, [9, 8, 7, 255]);
    let imported = store.import_bytes(&document, &bytes).expect("import");
    std::fs::write(root.path().join(imported.path.as_str()), b"different").expect("replace");
    assert!(matches!(
        store.import_bytes(&document, &bytes),
        Err(AssetError::Collision(_))
    ));
    assert_eq!(
        std::fs::read(root.path().join(imported.path.as_str())).expect("existing"),
        b"different"
    );
}

#[test]
fn ignored_hidden_and_escaping_directories_are_refused_before_writing() {
    let (root, session, document) = workspace();
    std::fs::write(root.path().join(".gitignore"), "assets/\n").expect("ignore");
    assert!(matches!(
        session.asset_store("assets"),
        Err(AssetError::Ignored(_))
    ));
    for directory in ["", "/tmp", "../outside", "a//b", "a\\b", "."] {
        assert!(session.asset_store(directory).is_err(), "{directory}");
    }
    assert!(!root.path().join("assets").exists());
    assert!(!root.path().join("outside").exists());
    let store = session.asset_store("images").expect("valid store");
    assert!(
        store
            .import_file(&document, Path::new("missing.png"))
            .is_err()
    );
}

#[test]
fn invalid_excessive_and_mismatched_images_are_errors() {
    let (_root, session, document) = workspace();
    let store = session.asset_store("assets").expect("store");
    assert!(matches!(
        store.import_bytes(&document, b"<svg><script>alert(1)</script></svg>"),
        Err(AssetError::UnsupportedFormat)
    ));
    assert!(matches!(
        store.import_bytes(&document, &vec![0; MAX_IMAGE_BYTES as usize + 1]),
        Err(AssetError::TooLarge { .. })
    ));
    assert!(matches!(
        store.import_bytes(&document, &png(MAX_ASSET_DIMENSION + 1, 1, [0, 0, 0, 255])),
        Err(AssetError::Decode(_))
    ));
    assert!(!session.root().join("assets").exists());
}

#[cfg(unix)]
#[test]
fn a_resource_directory_symlink_cannot_escape_the_workspace() {
    use std::os::unix::fs::symlink;

    let (root, session, document) = workspace();
    let outside = tempfile::tempdir().expect("outside");
    let store = session.asset_store("assets").expect("store before swap");
    symlink(outside.path(), root.path().join("assets")).expect("symlink");
    assert!(matches!(
        store.import_bytes(&document, &png(1, 1, [0, 0, 0, 255])),
        Err(AssetError::Ignored(_))
            | Err(AssetError::Workspace(
                WorkspaceError::OutsideWorkspace { .. }
            ))
    ));
}

/// A silent 8 kHz mono WAV whose data chunk is `data` bytes long.
fn wav(data: usize) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend((data as u32).to_le_bytes());
    out.extend(vec![0x80_u8; data]);
    out
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

/// A tiny ISO BMFF file with a video track.
fn mp4() -> Vec<u8> {
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0_u8; 12]);
    let mdia = boxed(b"mdia", &boxed(b"hdlr", &hdlr));
    [
        boxed(b"ftyp", b"isom\0\0\0\0isom"),
        boxed(b"moov", &boxed(b"trak", &mdia)),
    ]
    .concat()
}

fn source(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("source");
    path
}

fn stored_files(root: &Path, directory: &str) -> Vec<String> {
    std::fs::read_dir(root.join(directory))
        .map(|entries| {
            entries
                .map(|entry| entry.expect("entry").file_name().to_string_lossy().into())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn audio_is_streamed_named_by_hash_and_deduplicated_across_names() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let bytes = wav(3 * CHUNK_FOR_TESTS + 17);
    let first_source = source(&sources, "讲座 🙂 [第3讲].wav", &bytes);
    let renamed = source(&sources, "same bytes.WAV", &bytes);
    let store = session.asset_store("资源 files").expect("store");

    let chunks = std::sync::atomic::AtomicUsize::new(0);
    let count = |done: u64, total: u64| {
        assert!(done <= total);
        chunks.fetch_add(1, Ordering::Relaxed);
    };
    let hooks = ImportHooks {
        cancel: None,
        progress: Some(&count),
    };
    let first = store
        .import_file_with(&document, &first_source, hooks)
        .expect("import");
    assert!(chunks.load(Ordering::Relaxed) >= 3, "progress per chunk");
    assert_eq!(first.kind, AssetKind::Audio);
    assert_eq!(first.dimensions, None);
    assert_eq!(first.bytes, bytes.len() as u64);
    assert!(first.path.as_str().starts_with("资源 files/pica-"));
    assert!(first.path.as_str().ends_with(".wav"));
    assert!(first.destination.starts_with("../资源%20files/pica-"));
    assert!(
        first
            .markdown
            .starts_with("![讲座 🙂 \\[第3讲\\]](../资源%20files/pica-"),
        "{}",
        first.markdown
    );
    assert_eq!(
        std::fs::read(root.path().join(first.path.as_str())).expect("stored"),
        bytes
    );
    assert!(!first.reused);

    let second = store.import_file(&document, &renamed).expect("duplicate");
    assert_eq!(second.path, first.path);
    assert!(second.reused);
    assert_eq!(stored_files(root.path(), "资源 files").len(), 1);
}

/// Larger than one streaming chunk, so progress and cancellation have steps.
const CHUNK_FOR_TESTS: usize = 1024 * 1024;

#[test]
fn a_cancelled_import_stores_and_stages_nothing() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let path = source(&sources, "long.wav", &wav(4 * CHUNK_FOR_TESTS));
    let store = session.asset_store("assets").expect("store");
    let cancel = AtomicBool::new(false);
    let stop_after_first_chunk = |_: u64, _: u64| cancel.store(true, Ordering::Relaxed);
    let hooks = ImportHooks {
        cancel: Some(&cancel),
        progress: Some(&stop_after_first_chunk),
    };
    assert!(matches!(
        store.import_file_with(&document, &path, hooks),
        Err(AssetError::Cancelled)
    ));
    assert_eq!(stored_files(root.path(), "assets"), Vec::<String>::new());
}

#[test]
fn video_is_probed_by_content_and_a_disguised_file_follows_its_content() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let store = session.asset_store("assets").expect("store");
    let video = store
        .import_file(&document, &source(&sources, "clip.MP4", &mp4()))
        .expect("video");
    assert_eq!(video.kind, AssetKind::Video);
    assert!(video.path.as_str().ends_with(".mp4"));
    assert!(video.markdown.starts_with("![clip](../assets/pica-"));

    let image = store
        .import_file(
            &document,
            &source(&sources, "really-a-png.mp4", &png(2, 2, [1, 1, 1, 255])),
        )
        .expect("image");
    assert_eq!(image.kind, AssetKind::Image);
    assert!(image.path.as_str().ends_with(".png"));
    assert_eq!(image.markdown, format!("![]({})", image.destination));

    for (name, bytes) in [
        ("notes.mp3", b"just text".to_vec()),
        ("empty.mp4", Vec::new()),
    ] {
        assert!(
            matches!(
                store.import_file(&document, &source(&sources, name, &bytes)),
                Err(AssetError::UnsupportedFormat)
            ),
            "{name}"
        );
    }
    assert_eq!(stored_files(root.path(), "assets").len(), 2);
}

#[test]
fn each_kind_has_its_own_budget_checked_before_any_copy() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let store = session.asset_store("assets").expect("store");
    let video = source(&sources, "huge.mp4", &mp4());
    File::options()
        .write(true)
        .open(&video)
        .expect("open")
        .set_len(MAX_VIDEO_BYTES + 1)
        .expect("sparse length");
    let audio = source(&sources, "huge.wav", &wav(8));
    File::options()
        .write(true)
        .open(&audio)
        .expect("open")
        .set_len(MAX_AUDIO_BYTES + 1)
        .expect("sparse length");
    for (path, expected, budget) in [
        (video, AssetKind::Video, MAX_VIDEO_BYTES),
        (audio, AssetKind::Audio, MAX_AUDIO_BYTES),
    ] {
        match store.import_file(&document, &path) {
            Err(AssetError::TooLarge { kind, limit }) => {
                assert_eq!((kind, limit), (expected, budget));
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }
    }
    assert!(!root.path().join("assets").exists());
}

#[test]
fn a_different_file_at_a_streamed_name_is_a_collision_and_nothing_is_staged() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let path = source(&sources, "a.wav", &wav(64));
    let store = session.asset_store("assets").expect("store");
    let stored = store.import_file(&document, &path).expect("import");
    let real = root.path().join(stored.path.as_str());
    let mut tampered = std::fs::read(&real).expect("read");
    *tampered.last_mut().expect("bytes") ^= 1;
    std::fs::write(&real, &tampered).expect("tamper");
    assert!(matches!(
        store.import_file(&document, &path),
        Err(AssetError::Collision(_))
    ));
    assert_eq!(std::fs::read(&real).expect("existing"), tampered);
    assert_eq!(stored_files(root.path(), "assets").len(), 1);
}

#[cfg(unix)]
#[test]
fn a_media_directory_symlink_cannot_escape_the_workspace() {
    use std::os::unix::fs::symlink;

    let (root, session, document) = workspace();
    let outside = tempfile::tempdir().expect("outside");
    let sources = tempfile::tempdir().expect("sources");
    let path = source(&sources, "a.wav", &wav(64));
    let store = session.asset_store("assets").expect("store before swap");
    symlink(outside.path(), root.path().join("assets")).expect("symlink");
    assert!(store.import_file(&document, &path).is_err());
    assert_eq!(
        std::fs::read_dir(outside.path()).expect("outside").count(),
        0
    );
}

#[test]
fn a_source_that_grows_or_shrinks_during_the_copy_is_refused_and_leaves_nothing() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let store = session.asset_store("assets").expect("store");
    for grow in [true, false] {
        let path = source(&sources, "moving.wav", &wav(4 * CHUNK_FOR_TESTS));
        let touched = std::sync::atomic::AtomicBool::new(false);
        let disturb = |_: u64, _: u64| {
            if touched.swap(true, Ordering::Relaxed) {
                return;
            }
            let file = File::options()
                .write(true)
                .open(&path)
                .expect("open source");
            if grow {
                use std::io::Write;
                let mut file = File::options().append(true).open(&path).expect("append");
                file.write_all(&[0x80; 4096]).expect("grow");
            } else {
                file.set_len(CHUNK_FOR_TESTS as u64).expect("shrink");
            }
        };
        let hooks = ImportHooks {
            cancel: None,
            progress: Some(&disturb),
        };
        assert!(
            matches!(
                store.import_file_with(&document, &path, hooks),
                Err(AssetError::SourceChanged)
            ),
            "grow={grow}"
        );
        assert_eq!(stored_files(root.path(), "assets"), Vec::<String>::new());
    }
}

#[test]
fn staging_files_of_a_dead_run_are_swept_but_nothing_else() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let store = session.asset_store("assets").expect("store");
    let assets = root.path().join("assets");
    std::fs::create_dir_all(&assets).expect("assets");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    let stale = assets.join(".pica-import-dead.tmp");
    std::fs::write(&stale, b"half a video").expect("stale");
    File::options()
        .write(true)
        .open(&stale)
        .expect("open")
        .set_modified(old)
        .expect("age");
    let unrelated = assets.join("notes.tmp");
    std::fs::write(&unrelated, b"mine").expect("unrelated");
    File::options()
        .write(true)
        .open(&unrelated)
        .expect("open")
        .set_modified(old)
        .expect("age");
    store
        .import_file(&document, &source(&sources, "a.wav", &wav(64)))
        .expect("import");
    assert!(!stale.exists());
    assert!(
        unrelated.exists(),
        "only the exact staging pattern is removed"
    );
}

#[test]
fn simultaneous_imports_of_the_same_bytes_all_succeed_and_store_one_file() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");
    let bytes = wav(3 * CHUNK_FOR_TESTS);
    let store = session.asset_store("assets").expect("store");
    let paths: Vec<_> = (0..4)
        .map(|index| source(&sources, &format!("same {index}.wav"), &bytes))
        .collect();
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .iter()
            .map(|path| scope.spawn(|| store.import_file(&document, path)))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect()
    });
    let stored: Vec<_> = results
        .into_iter()
        .map(|result| result.expect("import"))
        .collect();
    assert!(stored.windows(2).all(|pair| pair[0].path == pair[1].path));
    assert_eq!(
        stored_files(root.path(), "assets").len(),
        1,
        "no staging left"
    );
}

#[test]
fn managed_vault_separates_images_audio_video_tracks_provenance_hides_from_tree_and_gcs_orphans() {
    let (root, session, document) = workspace();
    let sources = tempfile::tempdir().expect("sources");

    let store = session
        .asset_store(crate::MANAGED_MEDIA_DIR)
        .expect("managed vault store");
    assert!(store.is_managed_vault());

    // 1. Import an image, an audio clip, a video clip, and one extra orphan image.
    let img_live = store
        .import_bytes_with_meta(
            &document,
            &png(4, 3, [10, 20, 30, 255]),
            &AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: Some("diagram.png".to_owned()),
            },
        )
        .expect("live image");
    let img_orphan = store
        .import_bytes(&document, &png(2, 2, [200, 10, 10, 255]))
        .expect("orphan image");
    let audio_src = source(&sources, "podcast.wav", &wav(2048));
    let audio_live = store
        .import_file_with_meta(
            &document,
            &audio_src,
            ImportHooks::default(),
            &AssetImportMeta {
                origin: AssetOrigin::FileDrop,
                original_name: Some("podcast.wav".to_owned()),
            },
        )
        .expect("live audio");
    let video_src = source(&sources, "demo.mp4", &mp4());
    let video_live = store
        .import_file_with_meta(
            &document,
            &video_src,
            ImportHooks::default(),
            &AssetImportMeta {
                origin: AssetOrigin::FilePicker,
                original_name: Some("demo.mp4".to_owned()),
            },
        )
        .expect("live video");

    // Verify categorized subfolders!
    assert!(
        img_live
            .path
            .as_str()
            .starts_with(".pica-assets/images/pica-")
    );
    assert!(
        audio_live
            .path
            .as_str()
            .starts_with(".pica-assets/audio/pica-")
    );
    assert!(
        video_live
            .path
            .as_str()
            .starts_with(".pica-assets/video/pica-")
    );

    // 2. Hidden from interactive folder listings (note folders stay 100% clean!).
    let root_entries = session.list_dir(None).expect("list root");
    assert!(
        root_entries
            .iter()
            .all(|e| e.name != crate::MANAGED_MEDIA_DIR),
        ".pica-assets must be hidden from Files tree: {root_entries:?}"
    );

    // 3. MediaProber & MediaFiles STILL resolve and probe vault assets cleanly.
    let prober = crate::MediaProber::new(session.root().to_path_buf(), *session.config());
    assert!(prober.probe(&img_live.path).is_ok());
    assert!(prober.probe(&audio_live.path).is_ok());
    assert!(prober.probe(&video_live.path).is_ok());
    let media_files = session.media_files(&document);
    assert!(media_files.resolve(&img_live.destination).is_some());
    assert!(
        media_files
            .resolve_local_preview(&video_live.destination)
            .is_some()
    );

    // 4. Ledger records unique cryptographic provenance and supports publish URL assignment.
    let vault_abs = root.path().join(crate::MANAGED_MEDIA_DIR);
    let mut ledger = AssetLedger::load(&vault_abs);
    assert_eq!(ledger.entries.len(), 4);
    let img_record = ledger
        .by_relative_path(img_live.path.as_str())
        .expect("image provenance")
        .clone();
    assert!(img_record.asset_id.starts_with("sha256:"));
    assert_eq!(img_record.origin, AssetOrigin::Clipboard);
    assert_eq!(img_record.original_name.as_deref(), Some("diagram.png"));
    assert_eq!(
        img_record.first_inserted_in.as_deref(),
        Some("notes/doc.md")
    );
    assert!(ledger.set_public_url(
        &img_record.asset_id,
        "default",
        "https://cdn.example.com/images/diagram.png"
    ));
    ledger.save(&vault_abs).expect("save ledger");
    let reloaded = AssetLedger::load(&vault_abs);
    assert_eq!(
        reloaded.entries[&img_record.asset_id]
            .public_urls
            .get("default")
            .map(String::as_str),
        Some("https://cdn.example.com/images/diagram.png")
    );

    // 5. Write Markdown referencing image + video (via HTML) + orphan inside a fenced code block
    //    (code block must NOT count as a live reference!), plus audio in an unsaved open buffer!
    let doc_md = format!(
        "# 笔记\n\n{}\n\n<video src=\"{}\"></video>\n\n```markdown\n{}\n```\n",
        img_live.markdown, video_live.destination, img_orphan.markdown
    );
    std::fs::write(root.path().join("notes/doc.md"), &doc_md).expect("write doc");
    let unsaved_note = WorkspacePath::from_normalized("notes/draft.md".to_owned());
    let open_docs = vec![(unsaved_note, format!("Draft: {}\n", audio_live.markdown))];

    let report = scan_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &open_docs,
    )
    .expect("scan vault");
    assert_eq!(report.total_assets, 4);
    assert_eq!(report.referenced_assets, 3);
    assert_eq!(report.orphan_assets, 1);
    assert_eq!(report.images.total_count, 2);
    assert_eq!(report.images.orphan_count, 1);
    assert_eq!(report.audio.referenced_count, 1);
    assert_eq!(report.video.referenced_count, 1);

    // 6. Auto-GC with 24h grace period skips the brand-new orphan.
    let grace_gc = gc_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &open_docs,
        DEFAULT_AUTO_GC_GRACE_SECS,
        false,
    )
    .expect("grace gc");
    assert_eq!(grace_gc.removed_files, 0);
    assert_eq!(grace_gc.skipped_recent, 1);
    assert!(root.path().join(img_orphan.path.as_str()).is_file());

    // 7. Manual GC (`min_age_secs = 0`) removes ONLY the orphan and compacts ledger.json!
    let manual_gc = gc_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &open_docs,
        0,
        false,
    )
    .expect("manual gc");
    assert_eq!(manual_gc.removed_files, 1);
    assert_eq!(manual_gc.removed_paths, vec![img_orphan.path.as_str()]);
    assert!(!root.path().join(img_orphan.path.as_str()).exists());
    assert!(root.path().join(img_live.path.as_str()).is_file());
    assert!(root.path().join(audio_live.path.as_str()).is_file());
    assert!(root.path().join(video_live.path.as_str()).is_file());
    assert_eq!(AssetLedger::load(&vault_abs).entries.len(), 3);
}
