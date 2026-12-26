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

#[test]
fn plan_and_collect_scattered_media_deduplicates_rewrites_cst_spans_and_cleans_empty_dirs() {
    let (root, session, _doc) = workspace();

    // Create scattered images (including 2 identical copies in different folders!), audio, video,
    // plus an unreferenced image that must NOT be touched.
    let shared_png = png(4, 3, [20, 80, 160, 255]);
    let poster_png = png(3, 3, [200, 120, 40, 255]);
    let unreferenced_png = png(2, 2, [90, 90, 90, 255]);
    let clip_wav = wav(2048);
    let clip_mp4 = mp4();

    std::fs::create_dir_all(root.path().join("assets/img")).expect("mkdir assets/img");
    std::fs::create_dir_all(root.path().join("notes/media")).expect("mkdir notes/media");
    std::fs::create_dir_all(root.path().join("static")).expect("mkdir static");

    std::fs::write(root.path().join("assets/img/arch 1.png"), &shared_png).expect("write img1");
    // Exact byte-duplicate in a different folder -> must deduplicate into one vault file!
    std::fs::write(root.path().join("notes/media/dup-arch.png"), &shared_png).expect("write dup");
    std::fs::write(root.path().join("notes/media/poster.png"), &poster_png).expect("write poster");
    std::fs::write(root.path().join("notes/media/voice.wav"), &clip_wav).expect("write wav");
    std::fs::write(root.path().join("notes/media/demo.mp4"), &clip_mp4).expect("write mp4");
    std::fs::write(root.path().join("static/favicon.png"), &unreferenced_png).expect("write unref");

    // Closed root note with CRLF line endings, angle-bracketed space path + query/fragment + title,
    // reference-style image, HTML video+poster, and a fenced code block that MUST remain untouched!
    let readme_md = concat!(
        "# 首页\r\n\r\n",
        "![架构图](<assets/img/arch 1.png?w=600#center> \"Architecture\")\r\n\r\n",
        "![海报][poster-ref]\r\n\r\n",
        "<video src=\"notes/media/demo.mp4\" poster=\"notes/media/poster.png\"></video>\r\n\r\n",
        "```markdown\r\n",
        "![不应改写](assets/img/arch 1.png)\r\n",
        "```\r\n\r\n",
        "[poster-ref]: notes/media/poster.png \"Cover\"\r\n",
    );
    std::fs::write(root.path().join("README.md"), readme_md).expect("write readme");

    // Open nested note referencing the duplicate image + audio file.
    let open_doc_path = WorkspacePath::from_normalized("notes/doc.md".to_owned());
    let open_doc_text = concat!(
        "# 子文档\n\n",
        "![复本](media/dup-arch.png)\n\n",
        "[录音](media/voice.wav)\n",
    )
    .to_owned();
    let open_docs = vec![(open_doc_path.clone(), open_doc_text.clone())];

    // 1. Read-only plan preview touches ZERO files on disk.
    let plan = plan_media_collection(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &open_docs,
    )
    .expect("plan");
    assert_eq!(plan.total_files, 5);
    assert_eq!(plan.images, 3);
    assert_eq!(plan.audio, 1);
    assert_eq!(plan.video, 1);
    assert_eq!(plan.affected_notes, vec!["README.md", "notes/doc.md"]);
    assert!(
        !root.path().join(crate::MANAGED_MEDIA_DIR).exists(),
        "plan_media_collection must not create vault or touch disk"
    );

    // 2. Dry-run also touches ZERO files on disk.
    let dry = collect_scattered_media(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &open_docs,
        CollectDisposition::RemoveOriginals,
        true,
    )
    .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(dry.collected_files, 5);
    assert_eq!(dry.rewritten_notes, 2);
    assert_eq!(dry.rewritten_links, 6);
    assert!(!root.path().join(crate::MANAGED_MEDIA_DIR).exists());

    // 3. Execute consolidation with RemoveOriginals:
    //    - Closed note README.md rewritten atomically preserving CRLF and fenced code block!
    //    - Open note notes/doc.md returned in updated_open_notes (NOT overwritten on disk yet)
    //      and its originals deferred in pending_open_originals!
    let report = collect_scattered_media(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &open_docs,
        CollectDisposition::RemoveOriginals,
        false,
    )
    .expect("collect");

    assert!(!report.dry_run);
    assert_eq!(report.collected_files, 5);
    assert_eq!(
        report.deduplicated_files, 1,
        "dup-arch.png matches arch 1.png SHA-256"
    );
    assert_eq!(report.images, 3);
    assert_eq!(report.audio, 1);
    assert_eq!(report.video, 1);
    assert_eq!(report.rewritten_notes, 2);
    assert_eq!(report.rewritten_links, 6);
    // 3 originals referenced ONLY by closed README.md were cleaned immediately;
    // 2 originals referenced by open notes/doc.md are deferred safely until host applies transaction!
    assert_eq!(report.cleaned_originals, 3);
    assert_eq!(report.pending_open_originals.len(), 2);
    assert!(
        !root.path().join("assets/img/arch 1.png").exists(),
        "closed-only original removed"
    );
    assert!(
        !root.path().join("assets").exists(),
        "newly emptied assets/img and assets/ removed bottom-up"
    );
    assert!(
        root.path().join("static/favicon.png").is_file(),
        "unreferenced static file untouched"
    );
    assert!(
        root.path().join("notes/media/dup-arch.png").is_file(),
        "open-note original kept intact until host finalizes open transaction"
    );

    // Verify closed README.md preserved CRLF, query/fragment, title, and untouched fenced code block!
    let updated_readme = std::fs::read_to_string(root.path().join("README.md")).expect("read md");
    assert!(
        updated_readme.contains("\r\n"),
        "CRLF line endings preserved"
    );
    assert!(
        updated_readme.contains("<.pica-assets/images/pica-")
            && updated_readme.contains("?w=600#center> \"Architecture\""),
        "query, fragment, angle brackets, and title preserved: {updated_readme}"
    );
    assert!(
        updated_readme.contains("<video src=\".pica-assets/video/pica-")
            && updated_readme.contains("poster=\".pica-assets/images/pica-"),
        "HTML video src & poster rewritten: {updated_readme}"
    );
    assert!(
        updated_readme.contains("[poster-ref]: .pica-assets/images/pica-")
            && updated_readme.contains("\"Cover\""),
        "reference-style link definition rewritten: {updated_readme}"
    );
    assert!(
        updated_readme.contains("![不应改写](assets/img/arch 1.png)"),
        "fenced code block must remain untouched: {updated_readme}"
    );

    // Verify open note payload uses relative `../.pica-assets/...` paths and matches deduplicated hash!
    assert_eq!(report.updated_open_notes.len(), 1);
    let open_update = &report.updated_open_notes[0];
    assert_eq!(open_update.path, open_doc_path);
    assert_eq!(open_update.expected_original, open_doc_text);
    assert!(
        open_update
            .updated_text
            .contains("![复本](../.pica-assets/images/pica-"),
        "nested note relative image path: {}",
        open_update.updated_text
    );
    assert!(
        open_update
            .updated_text
            .contains("[录音](../.pica-assets/audio/pica-"),
        "nested note relative audio path: {}",
        open_update.updated_text
    );

    // Simulate desktop host applying open-note transaction and then finalizing deferred originals!
    let (final_cleaned, final_dirs, final_warnings) = finalize_collected_originals_with_protected(
        root.path(),
        &report.pending_open_originals,
        &[],
        &[],
        CollectDisposition::RemoveOriginals,
    );
    assert_eq!(final_cleaned, 2);
    assert_eq!(final_dirs, 1, "notes/media emptied and removed");
    assert!(final_warnings.is_empty());
    assert!(!root.path().join("notes/media").exists());

    // Ledger tracks provenance for all 4 unique assets (3 images deduplicated -> 2, 1 audio, 1 video).
    let vault_abs = root.path().join(crate::MANAGED_MEDIA_DIR);
    let ledger = AssetLedger::load(&vault_abs);
    assert_eq!(ledger.entries.len(), 4);
    assert!(
        ledger
            .entries
            .values()
            .all(|e| e.origin == AssetOrigin::ExternalImport && e.original_name.is_some())
    );

    // Re-running plan after open note is updated reports ZERO scattered media!
    let updated_open_docs = vec![(open_doc_path, open_update.updated_text.clone())];
    let after_plan = plan_media_collection(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &updated_open_docs,
    )
    .expect("plan after");
    assert!(
        after_plan.is_empty(),
        "no scattered media should remain: {after_plan:?}"
    );
}

#[test]
fn collect_scattered_media_keep_originals_leaves_source_files_intact() {
    let (root, session, _doc) = workspace();
    let img = png(3, 2, [50, 100, 150, 255]);
    std::fs::create_dir_all(root.path().join("pics")).expect("mkdir");
    std::fs::write(root.path().join("pics/photo.png"), &img).expect("write");
    std::fs::write(root.path().join("note.md"), "![p](pics/photo.png)\n").expect("write md");

    let report = collect_scattered_media(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        CollectDisposition::KeepOriginals,
        false,
    )
    .expect("collect keep");
    assert_eq!(report.collected_files, 1);
    assert_eq!(report.rewritten_notes, 1);
    assert_eq!(report.cleaned_originals, 0);
    assert_eq!(report.removed_empty_dirs, 0);
    assert!(
        root.path().join("pics/photo.png").is_file(),
        "KeepOriginals must leave original file untouched"
    );
    let md = std::fs::read_to_string(root.path().join("note.md")).expect("read");
    assert!(md.starts_with("![p](.pica-assets/images/pica-"));
}

#[test]
fn collect_scattered_media_cleans_legacy_assets_dir_with_svg_and_ds_store_while_preserving_unreferenced_photos()
 {
    let (root, session, _doc) = workspace();
    let img = png(4, 4, [20, 80, 180, 255]);
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"></svg>";

    // Legacy `assets/` with referenced PNG + SVG and macOS junk -> must disappear cleanly!
    std::fs::create_dir_all(root.path().join("assets/sub")).expect("mkdir assets");
    std::fs::write(root.path().join("assets/pic.png"), &img).expect("write png");
    std::fs::write(root.path().join("assets/diagram.svg"), svg).expect("write svg");
    std::fs::write(root.path().join("assets/.DS_Store"), b"finder").expect("write ds_store");
    std::fs::write(root.path().join("assets/sub/._meta"), b"appledouble").expect("write junk");

    // `media/` containing an unreferenced user photo -> MUST NEVER be deleted without import!
    std::fs::create_dir_all(root.path().join("media")).expect("mkdir media");
    std::fs::write(root.path().join("media/unreferenced-photo.png"), &img)
        .expect("write unref photo");

    // Mixed non-asset directory containing a Markdown note + unreferenced PNG -> MUST stay untouched!
    std::fs::create_dir_all(root.path().join("mixed")).expect("mkdir mixed");
    std::fs::write(root.path().join("mixed/doc.md"), "# Keep me\n").expect("write doc");
    std::fs::write(root.path().join("mixed/unused.png"), &img).expect("write mixed png");

    std::fs::write(
        root.path().join("note.md"),
        "![图](assets/pic.png)\n\n![矢量](assets/diagram.svg)\n",
    )
    .expect("write note");

    let plan = plan_media_collection(root.path(), session.config(), crate::MANAGED_MEDIA_DIR, &[])
        .expect("plan");
    assert_eq!(plan.total_files, 2, "PNG + SVG both detected");
    assert_eq!(plan.images, 2);
    assert_eq!(plan.legacy_asset_dirs, vec!["assets"]);
    assert_eq!(plan.unreferenced_asset_files, 0);

    let report = collect_scattered_media(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        CollectDisposition::RemoveOriginals,
        false,
    )
    .expect("collect");
    assert_eq!(report.collected_files, 2);
    assert_eq!(report.rewritten_links, 2);
    assert!(
        !root.path().join("assets").exists(),
        "assets/ whose files were 100% migrated + .DS_Store must completely disappear"
    );
    assert!(
        root.path().join("media/unreferenced-photo.png").is_file(),
        "unreferenced user photo in media/ must never be destroyed"
    );
    assert!(root.path().join("mixed/doc.md").is_file());
    assert!(root.path().join("mixed/unused.png").is_file());

    let updated = std::fs::read_to_string(root.path().join("note.md")).expect("read note");
    assert!(updated.contains(".pica-assets/images/pica-") && updated.contains(".svg"));
    assert!(!updated.contains("(assets/"));

    // Lingering empty / OS-junk-only `images/` folder after prior consolidation is also cleaned!
    std::fs::create_dir_all(root.path().join("images")).expect("mkdir images");
    std::fs::write(root.path().join("images/.DS_Store"), b"finder").expect("write ds_store");

    let leftover_plan =
        plan_media_collection(root.path(), session.config(), crate::MANAGED_MEDIA_DIR, &[])
            .expect("leftover plan");
    assert!(leftover_plan.is_empty());
    assert!(leftover_plan.has_cleanup_work());
    assert_eq!(leftover_plan.total_files, 0);
    assert_eq!(leftover_plan.legacy_asset_dirs, vec!["images"]);

    let clean_report = collect_scattered_media(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        CollectDisposition::RemoveOriginals,
        false,
    )
    .expect("clean leftover");
    assert!(clean_report.removed_empty_dirs >= 1);
    assert!(!root.path().join("images").exists());

    let final_plan =
        plan_media_collection(root.path(), session.config(), crate::MANAGED_MEDIA_DIR, &[])
            .expect("final plan");
    assert!(final_plan.is_empty());
    assert!(!final_plan.has_cleanup_work());
}

#[test]
fn gc_media_vault_protects_gitignored_notes_frontmatter_covers_and_html_srcset() {
    let (root, session, _doc) = workspace();
    let store = AssetStore::new(root.path(), crate::MANAGED_MEDIA_DIR).expect("store");
    let note_wp = sandbox::resolve(session.root(), "public.md").expect("wp");

    let img_ignored = store
        .import_bytes(&note_wp, &png(3, 3, [10, 20, 30, 255]))
        .expect("import 1");
    let img_frontmatter = store
        .import_bytes(&note_wp, &png(3, 3, [40, 50, 60, 255]))
        .expect("import 2");
    let img_srcset = store
        .import_bytes(&note_wp, &png(3, 3, [70, 80, 90, 255]))
        .expect("import 3");
    let img_orphan = store
        .import_bytes(&note_wp, &png(3, 3, [110, 120, 130, 255]))
        .expect("import 4");

    // `.gitignore` excludes `private/` and `.secret.md` is dot-hidden!
    std::fs::write(root.path().join(".gitignore"), "private/\n").expect("gitignore");
    std::fs::create_dir_all(root.path().join("private")).expect("mkdir private");
    std::fs::write(
        root.path().join("private/diary.md"),
        format!("![私密图](../{})\n", img_ignored.path.as_str()),
    )
    .expect("write diary");
    std::fs::write(
        root.path().join(".secret.md"),
        format!(
            "---\ncover: \"{}\"\n---\n\n# 隐藏草稿\n",
            img_frontmatter.path.as_str()
        ),
    )
    .expect("write secret");
    std::fs::write(
        root.path().join("public.md"),
        format!(
            "<img srcset=\"{} 1x, {} 2x\" alt=\"响应式\">\n",
            img_srcset.path.as_str(),
            img_srcset.path.as_str()
        ),
    )
    .expect("write public");

    let gc = gc_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        0,
        false,
    )
    .expect("gc");
    assert_eq!(gc.removed_files, 1);
    assert_eq!(gc.removed_paths, vec![img_orphan.path.as_str()]);
    assert!(root.path().join(img_ignored.path.as_str()).is_file());
    assert!(root.path().join(img_frontmatter.path.as_str()).is_file());
    assert!(root.path().join(img_srcset.path.as_str()).is_file());
}

fn collection_case(text: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("photo.png"),
        png(3, 2, [50, 100, 150, 255]),
    )
    .unwrap();
    std::fs::write(root.path().join("note.md"), text).unwrap();
    root
}

fn collect_while(
    root: &std::path::Path,
    change: impl Fn(CollectProgress) + Sync,
) -> MediaCollectReport {
    collect_scattered_media_with_progress(
        root,
        &WorkspaceConfig::default(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        CollectDisposition::RemoveOriginals,
        false,
        change,
    )
    .unwrap()
}

#[test]
fn collection_keeps_external_note_edits_made_during_import() {
    let root = collection_case("![a](photo.png)\r\n");
    let path = root.path().join("note.md");
    let changed = "![b](photo.png)\r\n"; // Even an edit of the same length matters.
    let result = collect_while(root.path(), |event| {
        if matches!(event, CollectProgress::Rewriting { done_notes: 0, .. }) {
            std::fs::write(&path, changed).unwrap();
        }
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    assert_eq!(result.rewritten_notes, 0);
    assert_eq!(result.cleaned_originals, 0);
    assert!(!result.warnings.is_empty());
    assert!(root.path().join("photo.png").exists());
}

#[test]
fn collection_protects_frontmatter_references_even_in_rewritten_notes() {
    let root = collection_case("\u{feff}---\r\ncover: photo.png\r\n---\r\n\r\n![a](photo.png)\r\n");
    let result = collect_while(root.path(), |_| {});
    assert_eq!(result.rewritten_notes, 1);
    let md = std::fs::read_to_string(root.path().join("note.md")).unwrap();
    assert!(md.starts_with("\u{feff}---\r\ncover: photo.png\r\n---\r\n\r\n![a](.pica-assets/"));
    assert_eq!(result.cleaned_originals, 0);
    assert!(root.path().join("photo.png").is_file());
}

#[test]
fn collection_rechecks_new_and_unreadable_notes_before_disposal() {
    for other in [&b"![other](photo.png)"[..], &[0xff, 0xfe]] {
        let root = collection_case("![a](photo.png)\n");
        let result = collect_while(root.path(), |event| {
            if matches!(event, CollectProgress::Cleaning { done_files: 0, .. }) {
                std::fs::write(root.path().join(".other.md"), other).unwrap();
            }
        });
        assert_eq!(result.rewritten_notes, 1);
        assert_eq!(result.cleaned_originals, 0);
        assert!(root.path().join("photo.png").is_file());
    }
}

#[test]
fn collection_keeps_a_replaced_original() {
    let root = collection_case("![a](photo.png)\n");
    let updated = png(3, 2, [60, 100, 150, 255]);
    let photo = root.path().join("photo.png");
    let result = collect_while(root.path(), |event| {
        if matches!(event, CollectProgress::Cleaning { done_files: 0, .. }) {
            std::fs::write(&photo, &updated).unwrap();
        }
    });
    assert_eq!(result.cleaned_originals, 0);
    assert!(!result.warnings.is_empty());
    assert_eq!(std::fs::read(photo).unwrap(), updated);
}

#[test]
fn unsaved_removal_does_not_make_a_saved_media_reference_disposable() {
    let (root, session, doc) = workspace();
    let file = format!("{}/images/live.png", crate::MANAGED_MEDIA_DIR);
    let target = root.path().join(&file);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, png(1, 1, [2, 3, 4, 255])).unwrap();
    std::fs::write(root.path().join(doc.as_str()), format!("![a](../{file})")).unwrap();
    let result = gc_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[(doc, "changed but not saved".to_owned())],
        0,
        true,
    )
    .unwrap();
    assert_eq!(result.removed_files, 0);
    assert_eq!(result.kept_files, 1);
}

#[test]
fn gc_protects_workspace_root_relative_destinations() {
    let (root, session, doc) = workspace();
    let target = root.path().join(".pica-assets/images/photo.png");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, png(2, 2, [1, 2, 3, 255])).unwrap();
    std::fs::write(
        root.path().join(doc.as_str()),
        "![link](/.pica-assets/images/photo.png?w=24)",
    )
    .unwrap();
    let report = gc_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        0,
        true,
    )
    .unwrap();
    assert_eq!(report.kept_files, 1);
    assert_eq!(report.removed_files, 0);
}

#[test]
fn collection_does_not_reuse_corrupt_vault_files_or_lose_their_duplicates() {
    let original = "![a](photo.png)\n![b](other.png)\n";
    let root = collection_case(original);
    std::fs::copy(root.path().join("photo.png"), root.path().join("other.png")).unwrap();
    let report = collect_scattered_media(
        root.path(),
        &WorkspaceConfig::default(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        CollectDisposition::KeepOriginals,
        false,
    )
    .unwrap();
    assert_eq!(report.deduplicated_files, 1);
    let ledger = AssetLedger::load(&root.path().join(".pica-assets"));
    let dest = root
        .path()
        .join(&ledger.entries.values().next().unwrap().relative_path);
    let mut corrupt = std::fs::read(&dest).unwrap();
    corrupt[13] ^= 1;
    std::fs::write(&dest, &corrupt).unwrap();
    std::fs::write(root.path().join("note.md"), original).unwrap();
    let report = collect_while(root.path(), |_| {});
    assert_eq!(report.rewritten_notes, 0);
    assert_eq!(report.cleaned_originals, 0);
    assert_eq!(report.warnings.len(), 2);
    assert_eq!(std::fs::read(&dest).unwrap(), corrupt);
    assert_eq!(
        std::fs::read_to_string(root.path().join("note.md")).unwrap(),
        original
    );
}

#[test]
fn deferred_cleanup_verifies_the_original_and_the_vault_copy() {
    let original = "![a](photo.png)\n";
    let root = collection_case(original);
    let note = WorkspacePath::from_normalized("note.md".to_owned());
    let mut report = collect_scattered_media(
        root.path(),
        &WorkspaceConfig::default(),
        crate::MANAGED_MEDIA_DIR,
        &[(note, original.to_owned())],
        CollectDisposition::RemoveOriginals,
        false,
    )
    .unwrap();
    assert_eq!(report.pending_open_originals.len(), 1);
    std::fs::write(
        root.path().join("note.md"),
        &report.updated_open_notes[0].updated_text,
    )
    .unwrap();
    let ledger = AssetLedger::load(&root.path().join(".pica-assets"));
    std::fs::remove_file(
        root.path()
            .join(&ledger.entries.values().next().unwrap().relative_path),
    )
    .unwrap();
    report.finalize_pending(root.path(), &[]);
    assert_eq!(report.cleaned_originals, 0);
    assert!(!report.warnings.is_empty());
    assert!(root.path().join("photo.png").is_file());
}

#[test]
fn media_gc_skips_young_assets_and_leaves_no_artifacts_on_dry_run() {
    let root = tempfile::tempdir().unwrap();
    let dir = crate::MANAGED_MEDIA_DIR;
    assert!(!media_gc_due(root.path(), dir, 0).unwrap());
    let vault = root.path().join(dir);
    std::fs::create_dir_all(vault.join("images")).unwrap();
    std::fs::write(vault.join("images/a.png"), png(2, 2, [1, 2, 3, 255])).unwrap();
    assert!(!media_gc_due(root.path(), dir, DEFAULT_AUTO_GC_GRACE_SECS).unwrap());
    assert!(media_gc_due(root.path(), dir, 0).unwrap());
    let dry = gc_media_vault(root.path(), &WorkspaceConfig::default(), dir, &[], 0, true).unwrap();
    assert_eq!(dry.removed_files, 1);
    assert!(!vault.join(MEDIA_LEDGER_FILE).exists());
    let result = vault::gc_with_trash(
        root.path(),
        &WorkspaceConfig::default(),
        dir,
        &[],
        0,
        false,
        |_| Err(std::io::Error::other("no system trash")),
    );
    assert!(result.is_err());
    assert!(vault.join("images/a.png").exists());
}

#[cfg(unix)]
#[test]
fn media_gc_follows_reference_aliases_but_never_follows_a_redirected_vault() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let dir = crate::MANAGED_MEDIA_DIR;
    let vault = root.path().join(dir);
    let file = vault.join("images/a.png");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, png(2, 2, [1, 2, 3, 255])).unwrap();
    symlink(&file, root.path().join("cover.png")).unwrap();
    std::fs::write(root.path().join(".pica-personal.md"), "![a](cover.png)").unwrap();
    let result =
        gc_media_vault(root.path(), &WorkspaceConfig::default(), dir, &[], 0, true).unwrap();
    assert_eq!(result.kept_files, 1);
    symlink(&vault, root.path().join("redirect")).unwrap();
    assert!(
        gc_media_vault(
            root.path(),
            &WorkspaceConfig::default(),
            "redirect",
            &[],
            0,
            true
        )
        .is_err()
    );
}

#[test]
fn unsaved_metadata_alone_keeps_scattered_media_referenced_from_a_closed_note() {
    let root = collection_case("![a](photo.png)\n");
    let open = WorkspacePath::from_normalized("draft.md".to_owned());
    let report = collect_scattered_media(
        root.path(),
        &WorkspaceConfig::default(),
        crate::MANAGED_MEDIA_DIR,
        &[(open, "+++\ncover = 'photo.png'\n+++\n".to_owned())],
        CollectDisposition::RemoveOriginals,
        false,
    )
    .unwrap();
    assert_eq!(report.rewritten_notes, 1);
    assert_eq!(report.cleaned_originals, 0);
    assert!(root.path().join("photo.png").is_file());
}

#[test]
fn ledger_edits_recheck_the_snapshot_including_initial_creation() {
    let root = tempfile::tempdir().expect("root");
    let vault = root.path().join(".pica-assets");
    std::fs::create_dir(&vault).expect("vault");
    let path = vault.join("ledger.json");
    let (first, missing) = AssetLedger::load_for_update(&vault).expect("empty");
    let raw = r#"{"version":1,"entries":{}}"#;
    std::fs::write(&path, raw).expect("initial");
    assert!(matches!(
        missing.save(&first),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    let (second, check) = AssetLedger::load_for_update(&vault).expect("loaded");
    let changed = raw.replace(":1", ":2");
    std::fs::write(&path, &changed).expect("concurrent edit");
    assert!(matches!(
        check.save(&second),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    assert_eq!(std::fs::read_to_string(&path).expect("preserved"), changed);
    assert!(
        AssetLedger::assign_public_url(
            root.path(),
            "../other",
            "id",
            "site",
            "https://example.org",
            false
        )
        .is_err()
    );
}

#[test]
fn corrupt_ledger_blocks_cleanup_and_cannot_be_replaced_by_a_scan() {
    let (root, _session, doc) = workspace();
    let store = AssetStore::new(root.path(), ".pica-assets").expect("store");
    let stored = store
        .import_bytes(&doc, &png(2, 2, [15, 25, 35, 255]))
        .expect("import");
    let file = root.path().join(stored.path.as_str());
    let path = root.path().join(".pica-assets/ledger.json");
    std::fs::write(&path, b"corrupt").expect("replace");
    for dry_run in [true, false] {
        assert!(
            gc_media_vault(
                root.path(),
                &WorkspaceConfig::default(),
                ".pica-assets",
                &[],
                0,
                dry_run
            )
            .is_err()
        );
        assert!(file.is_file());
        assert_eq!(std::fs::read(&path).expect("kept"), b"corrupt");
    }
}

#[test]
fn gc_reconciles_stale_ledger_hashes_without_deadlocking_issue_626() {
    let (root, session, doc) = workspace();
    let store = AssetStore::new(root.path(), crate::MANAGED_MEDIA_DIR).unwrap();
    let first = store
        .import_bytes(&doc, &png(2, 2, [10, 20, 30, 255]))
        .unwrap();
    let second = store
        .import_bytes(&doc, &png(2, 2, [40, 50, 60, 255]))
        .unwrap();
    let third = store
        .import_bytes(&doc, &png(3, 3, [70, 80, 90, 255]))
        .unwrap();
    // Overwrite `first` with different size bytes and `second` with different same-size bytes.
    std::fs::write(
        root.path().join(first.path.as_str()),
        png(5, 5, [11, 22, 33, 255]),
    )
    .unwrap();
    std::fs::write(
        root.path().join(second.path.as_str()),
        png(2, 2, [41, 51, 61, 255]),
    )
    .unwrap();

    let report = gc_media_vault(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        0,
        false,
    )
    .unwrap();
    assert_eq!(report.removed_files, 3);
    assert_eq!(report.skipped_changed, 0);
    assert!(!root.path().join(first.path.as_str()).exists());
    assert!(!root.path().join(second.path.as_str()).exists());
    assert!(!root.path().join(third.path.as_str()).exists());
    let ledger = AssetLedger::load(&root.path().join(crate::MANAGED_MEDIA_DIR));
    assert!(ledger.entries.is_empty(), "{ledger:?}");
}

#[test]
fn gc_skips_mid_run_modified_orphan_and_compacts_trashed_entries_issue_626() {
    let (root, session, doc) = workspace();
    let store = AssetStore::new(root.path(), crate::MANAGED_MEDIA_DIR).unwrap();
    let a = store
        .import_bytes(&doc, &png(2, 2, [1, 1, 1, 255]))
        .unwrap();
    let b = store
        .import_bytes(&doc, &png(2, 2, [2, 2, 2, 255]))
        .unwrap();
    let c = store
        .import_bytes(&doc, &png(2, 2, [3, 3, 3, 255]))
        .unwrap();
    let mut paths = [
        a.path.as_str().to_owned(),
        b.path.as_str().to_owned(),
        c.path.as_str().to_owned(),
    ];
    paths.sort();
    let first = paths[0].clone();
    let second = paths[1].clone();
    let third = paths[2].clone();
    let mutated = png(2, 2, [99, 88, 77, 255]);

    let root_path = root.path().to_path_buf();
    let first_real = std::fs::canonicalize(root.path().join(&first)).unwrap();
    let report = vault::gc_with_trash(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        0,
        false,
        |target| {
            std::fs::remove_file(target)?;
            if target == first_real {
                std::fs::write(root_path.join(&second), &mutated)?;
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(report.removed_files, 2);
    assert_eq!(report.skipped_changed, 1);
    assert_eq!(report.skipped_paths, vec![second.clone()]);
    assert!(!root.path().join(&first).exists());
    assert!(!root.path().join(&third).exists());
    assert_eq!(std::fs::read(root.path().join(&second)).unwrap(), mutated);
    let ledger = AssetLedger::load(&root.path().join(crate::MANAGED_MEDIA_DIR));
    assert_eq!(ledger.entries.len(), 1, "{ledger:?}");
    assert!(ledger.by_relative_path(&second).is_some());
}

#[test]
fn gc_trash_error_still_compacts_already_trashed_ledger_entries_issue_626() {
    let (root, session, doc) = workspace();
    let store = AssetStore::new(root.path(), crate::MANAGED_MEDIA_DIR).unwrap();
    let a = store
        .import_bytes(&doc, &png(2, 2, [10, 10, 10, 255]))
        .unwrap();
    let b = store
        .import_bytes(&doc, &png(2, 2, [20, 20, 20, 255]))
        .unwrap();
    let mut paths = [a.path.as_str().to_owned(), b.path.as_str().to_owned()];
    paths.sort();
    let first = paths[0].clone();
    let second = paths[1].clone();
    let first_real = std::fs::canonicalize(root.path().join(&first)).unwrap();

    let result = vault::gc_with_trash(
        root.path(),
        session.config(),
        crate::MANAGED_MEDIA_DIR,
        &[],
        0,
        false,
        |target| {
            if target == first_real {
                std::fs::remove_file(target)
            } else {
                Err(std::io::Error::other("no system trash"))
            }
        },
    );
    assert!(result.is_err());
    assert!(!root.path().join(&first).exists());
    assert!(root.path().join(&second).exists());
    let ledger = AssetLedger::load(&root.path().join(crate::MANAGED_MEDIA_DIR));
    assert_eq!(ledger.entries.len(), 1, "{ledger:?}");
    assert!(ledger.by_relative_path(&second).is_some());
}
