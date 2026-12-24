#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferMetadata, Selection, SelectionSet};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use rune::{Cx, Env, Mods, Runtime};
use tempfile::TempDir;

use super::*;
use crate::state::WorkbenchRead as _;
use crate::test_support::{
    MINIMAL_PNG_BYTES as PNG_1X1, TestWorkbench, minimal_wav_bytes as wav_bytes, wait_until,
    write_workspace_file,
};

fn workspace(files: &[(&str, &[u8])]) -> (TempDir, WorkspaceSession, MediaFiles) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    write_workspace_file(&root, "note.md", "# note\n");
    for (rel, bytes) in files {
        write_workspace_file(&root, rel, bytes);
    }
    let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
    let note = session.resolve("note.md").unwrap();
    let media = session.media_files(&note);
    (temp, session, media)
}

fn doc_at_end(source: &str) -> (DocumentSession, pica_editor::PaneId) {
    let mut doc = DocumentSession::new(
        Rope::from(source),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::caret(BufferOffset::new(
            source.len(),
        ))));
    (doc, pane)
}

fn settle(store: &MediaIslandStore) {
    wait_until(20, 4, "media store settle", || {
        store.poll(1.0);
        store.is_settled()
    });
    store.poll(1.0);
}

#[test]
fn multi_window_raw_source_never_evicts_another_windows_live_images() {
    let (_temp, _session, media) = workspace(&[("assets/cat.png", PNG_1X1)]);
    let (doc, pane) = doc_at_end("![猫 🙂](assets/cat.png)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 1);

    let store = MediaIslandStore::new_silent_for_test();
    assert!(store.sync_media(
        "window-live",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    ));
    settle(&store);
    assert!(matches!(
        store.snapshot("note.md", "assets/cat.png"),
        Some(MediaSlot::ImageReady { size: [1, 1], .. })
    ));

    // Window B views the same document in Raw Source (`embeds = []`).
    store.sync_media(
        "window-raw",
        "note.md",
        doc.revision(),
        &media,
        &[],
        IMAGE_BOX_POINTS,
    );
    // Window A's image MUST remain cached and Ready!
    assert!(matches!(
        store.snapshot("note.md", "assets/cat.png"),
        Some(MediaSlot::ImageReady { size: [1, 1], .. })
    ));

    // Closing window-raw still keeps window-live's image.
    store.remove_window("window-raw");
    assert!(matches!(
        store.snapshot("note.md", "assets/cat.png"),
        Some(MediaSlot::ImageReady { .. })
    ));

    // Closing window-live finally evicts the slot cleanly.
    assert!(store.remove_window("window-live"));
    assert!(store.snapshot("note.md", "assets/cat.png").is_none());
}

#[test]
fn audio_clip_embed_loads_plays_seeks_mutes_and_handles_keyboard_shortcuts() {
    let wav = wav_bytes(8_000, 80_000); // 10 seconds of silent PCM
    let (_temp, _session, media) = workspace(&[("audio/clip.wav", &wav)]);
    let (doc, pane) = doc_at_end("![播客 🎙️](audio/clip.wav)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 1);

    let store = MediaIslandStore::new_silent_for_test();
    store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    );
    settle(&store);

    let player = store
        .player("note.md", "audio/clip.wav")
        .expect("WAV decoded into EmbeddedPlayer");
    assert_eq!(player.kind, MediaKind::Audio);
    assert_eq!(player.duration(), Some(Duration::from_secs(10)));
    assert_eq!(player.clock_label(), "0:00 / 0:10");

    // Keyboard shortcuts: Space toggles play, Right seeks +5s, M toggles mute, Down lowers vol.
    let space = KeyEvent {
        key: Key::Text(" ".to_owned()),
        mods: Mods::default(),
    };
    assert_eq!(handle_media_key(&player, &space), MediaKeyOutcome::Handled);
    assert!(player.is_playing());

    let right = KeyEvent {
        key: Key::Right,
        mods: Mods::default(),
    };
    assert_eq!(handle_media_key(&player, &right), MediaKeyOutcome::Handled);
    assert!(player.position() >= Duration::from_secs(4));

    let mute_key = KeyEvent {
        key: Key::Text("m".to_owned()),
        mods: Mods::default(),
    };
    assert_eq!(
        handle_media_key(&player, &mute_key),
        MediaKeyOutcome::Handled
    );
    assert!(player.muted());

    let vol_down = KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    };
    let before_vol = player.volume();
    assert_eq!(
        handle_media_key(&player, &vol_down),
        MediaKeyOutcome::Handled
    );
    assert!(player.volume() < before_vol);

    // Escape pauses playback and dismisses.
    let esc = KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    };
    assert_eq!(handle_media_key(&player, &esc), MediaKeyOutcome::Dismissed);
    assert!(!player.is_playing());

    // Modified shortcuts (Cmd+Space) are ignored so editor chords still work.
    let cmd_space = KeyEvent {
        key: Key::Text(" ".to_owned()),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(
        handle_media_key(&player, &cmd_space),
        MediaKeyOutcome::Ignored
    );

    // stop_all_players pauses & rewinds cleanly.
    player.play();
    store.stop_all_players();
    assert!(!player.is_playing());
    assert_eq!(player.position(), Duration::ZERO);
}

#[test]
fn remote_and_unlisted_media_fail_without_network_access() {
    let (_temp, _session, media) = workspace(&[]);
    let (doc, pane) = doc_at_end("![r](https://example.com/a.mp4)\n\n![m](missing.wav)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 2);

    let store = MediaIslandStore::new_silent_for_test();
    store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    );
    settle(&store);

    assert!(matches!(
        store.snapshot("note.md", "https://example.com/a.mp4"),
        Some(MediaSlot::Failed { ref message, .. }) if message == REMOTE_MESSAGE
    ));
    assert!(matches!(
        store.snapshot("note.md", "missing.wav"),
        Some(MediaSlot::Failed { .. })
    ));
}

#[test]
fn audio_player_island_renders_controls_and_accessible_sliders_in_runtime() {
    let clip = AudioClip::from_pcm_f32(8_000, 1, vec![0.0; 24_000]).unwrap();
    let player =
        EmbeddedPlayer::audio_clip(clip, PathBuf::from("voice.wav"), Arc::new(|| {}), true)
            .unwrap();
    let embed = MediaEmbed {
        revision: Revision::new(1),
        block_index: 0,
        destination: "voice.wav".to_owned(),
        alt: "语音笔记".to_owned(),
        size_spec: None,
        intrinsic_hint: None,
        range: BufferOffset::ZERO..BufferOffset::new(10),
        node_range: BufferOffset::ZERO..BufferOffset::new(10),
    };

    struct App {
        embed: MediaEmbed,
        slot: MediaSlot,
    }
    fn view(s: &App, _cx: &mut Cx<App>) -> El {
        let callbacks = MediaCallbacks::<App> {
            on_toggle_play: Rc::new(|_, _, _, _| {}),
            on_seek: Rc::new(|_, _, _, _, _, _| {}),
            on_toggle_mute: Rc::new(|_, _, _, _| {}),
            on_volume: Rc::new(|_, _, _, _, _| {}),
            on_retry: Rc::new(|_, _, _, _| {}),
            on_key: Rc::new(|_, _, _, _, _| false),
            on_resize_image: None,
            on_select_image: None,
            on_open_original: None,
        };
        media_island_view(
            "note.md",
            &s.embed,
            Some(&s.slot),
            WorkbenchTheme::new(false),
            640.0,
            &callbacks,
        )
    }

    let mut rt = Runtime::new(
        App {
            embed,
            slot: MediaSlot::PlayerReady {
                player,
                revision: Revision::new(1),
            },
        },
        view,
        (720.0, 240.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    assert!(elements.iter().any(|e| e.role == "region"));
    assert!(
        elements.iter().filter(|e| e.role == "slider").count() >= 2,
        "seek scrub slider and volume slider must both mount"
    );
    assert!(
        elements.iter().filter(|e| e.role == "button").count() >= 2,
        "play/pause and mute/unmute buttons must mount"
    );
}

#[test]
fn empty_alt_svg_workspace_root_and_html_img_embeds_all_load_cleanly() {
    const SVG_SAMPLE: &[u8] =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="green"/></svg>"#;
    let src = concat!(
        "![](assets/empty-alt.png)\n\n",
        "![diagram](assets/vector.svg)\n\n",
        "![root](/assets/root-img.png)\n\n",
        "<p align=\"center\"><img src=\"assets/html-img.png\" alt=\"HTML图\" width=\"400\" /></p>\n\n",
        "如下图所示（无空行紧接图片）：\n![](assets/inline-after-prose.png)\n",
    );
    let (_temp, _session, media) = workspace(&[
        ("assets/empty-alt.png", PNG_1X1),
        ("assets/vector.svg", SVG_SAMPLE),
        ("assets/root-img.png", PNG_1X1),
        ("assets/html-img.png", PNG_1X1),
        ("assets/inline-after-prose.png", PNG_1X1),
    ]);
    let (doc, pane) = doc_at_end(src);
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 5, "expected all 5 embeds, got {embeds:?}");

    let store = MediaIslandStore::new_silent_for_test();
    assert!(store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    ));
    settle(&store);

    for dest in [
        "assets/empty-alt.png",
        "assets/vector.svg",
        "/assets/root-img.png",
        "assets/html-img.png",
        "assets/inline-after-prose.png",
    ] {
        assert!(
            matches!(
                store.snapshot("note.md", dest),
                Some(MediaSlot::ImageReady { .. })
            ),
            "expected {dest} to decode to ImageReady, got {:?}",
            store.snapshot("note.md", dest)
        );
    }
}

#[test]
fn image_size_spec_parses_and_rewrites_markdown_and_html_cleanly() {
    assert_eq!(
        parse_alt_with_size_spec("架构图|480"),
        ("架构图", Some(ImageSizeSpec::Pixels(480.0)))
    );
    assert_eq!(
        parse_alt_with_size_spec("架构图 | 50%"),
        ("架构图", Some(ImageSizeSpec::Percent(50.0)))
    );
    assert_eq!(
        parse_alt_with_size_spec("|320px"),
        ("", Some(ImageSizeSpec::Pixels(320.0)))
    );
    // Normal vertical pipe in prose caption is never misparsed as a size.
    assert_eq!(parse_alt_with_size_spec("A | B 对比"), ("A | B 对比", None));

    assert_eq!(
        rewrite_image_source_width(
            "![架构图](assets/arch.png)",
            Some(ImageSizeSpec::Percent(50.0))
        )
        .as_deref(),
        Some("![架构图|50%](assets/arch.png)")
    );
    assert_eq!(
        rewrite_image_source_width(
            "![架构图|50%](assets/arch.png)",
            Some(ImageSizeSpec::Pixels(420.0))
        )
        .as_deref(),
        Some("![架构图|420](assets/arch.png)")
    );
    assert_eq!(
        rewrite_image_source_width("![|420](assets/arch.png)", None).as_deref(),
        Some("![](assets/arch.png)")
    );
    assert_eq!(
        rewrite_image_source_width(
            "<p align=\"center\"><img src=\"assets/a.png\" alt=\"图\" width=\"400\" /></p>",
            Some(ImageSizeSpec::Percent(75.0))
        )
        .as_deref(),
        Some("<p align=\"center\"><img src=\"assets/a.png\" alt=\"图\" width=\"75%\" /></p>")
    );
}

#[test]
fn poll_never_invokes_waker_synchronously_during_playback_and_rate_limits_ticks() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let wav = wav_bytes(8000, 16000);
    let (_temp, _session, media) = workspace(&[("assets/clip.wav", &wav)]);
    let (doc, pane) = doc_at_end("![clip](assets/clip.wav)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    let store = MediaIslandStore::new_silent_for_test();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    store.install_waker(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::SeqCst);
    }));

    assert!(store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    ));
    settle(&store);
    let player = store
        .player("note.md", "assets/clip.wav")
        .expect("embedded audio player");
    player.play();

    // Reset wake counter once the background fetch has landed; subsequent main-thread
    // polls MUST NEVER call `proxy_waker` synchronously (which would cause a 0ms busy-spin
    // hang on macOS covered/occluded frames).
    wakes.store(0, Ordering::SeqCst);
    assert!(store.poll_deferred(2.0, 10.000, true));
    // Within the same 33ms tick window, a bursty poll does not mark another commit.
    assert!(!store.poll_deferred(2.0, 10.005, true));
    assert!(!store.poll_deferred(2.0, 10.020, true));
    // Once >= 33ms elapse, the next 30Hz playback tick marks changed.
    assert!(store.poll_deferred(2.0, 10.035, true));
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "MediaIslandStore::poll must never invoke the installed waker synchronously"
    );
    player.stop();
}

/// Builds a valid uncompressed 24-bit BGR BMP of `width x height` pixels.
fn bmp_bytes(width: u32, height: u32, fill: [u8; 3]) -> Vec<u8> {
    let row_stride = (width as usize * 3).div_ceil(4) * 4;
    let pixel_bytes = row_stride * height as usize;
    let file_size = 54 + pixel_bytes;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&54_u32.to_le_bytes());
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&24_u16.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835_i32.to_le_bytes());
    out.extend_from_slice(&2835_i32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    let mut row = vec![0_u8; row_stride];
    for x in 0..width as usize {
        row[x * 3] = fill[2];
        row[x * 3 + 1] = fill[1];
        row[x * 3 + 2] = fill[0];
    }
    for _ in 0..height {
        out.extend_from_slice(&row);
    }
    out
}

#[test]
fn newly_promoted_images_respect_decoded_byte_budget_immediately() {
    // Each 128x128 raster with mipmaps decodes to ~87 KiB; budget allows at most 2.
    let b0 = bmp_bytes(128, 128, [10, 20, 30]);
    let b1 = bmp_bytes(128, 128, [40, 50, 60]);
    let b2 = bmp_bytes(128, 128, [70, 80, 90]);
    let b3 = bmp_bytes(128, 128, [100, 110, 120]);
    let b4 = bmp_bytes(128, 128, [130, 140, 150]);
    let b5 = bmp_bytes(128, 128, [160, 170, 180]);
    let (_temp, _session, media) = workspace(&[
        ("assets/p0.bmp", &b0),
        ("assets/p1.bmp", &b1),
        ("assets/p2.bmp", &b2),
        ("assets/p3.bmp", &b3),
        ("assets/p4.bmp", &b4),
        ("assets/p5.bmp", &b5),
    ]);
    let src = (0..6)
        .map(|i| format!("![img {i}](assets/p{i}.bmp)\n\n"))
        .collect::<String>();
    let (doc, pane) = doc_at_end(&src);
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 6);

    let budget = 200 * 1024;
    let store = MediaIslandStore::with_budget_for_test(budget);
    store.sync_media("main", "note.md", doc.revision(), &media, &embeds, 760.0);
    settle(&store);

    assert!(
        store.total_decoded_bytes() <= budget,
        "decoded bytes {} exceeded budget {budget}",
        store.total_decoded_bytes()
    );
    // Top-of-document images have higher recency and must remain resident.
    assert!(matches!(
        store.snapshot("note.md", "assets/p0.bmp"),
        Some(MediaSlot::ImageReady { .. })
    ));
}

#[test]
fn retain_window_documents_prunes_hidden_tabs_without_evicting_other_windows() {
    let b_a = bmp_bytes(32, 32, [10, 20, 30]);
    let b_b = bmp_bytes(32, 32, [40, 50, 60]);
    let (_temp, _session, media) = workspace(&[("assets/a.bmp", &b_a), ("assets/b.bmp", &b_b)]);
    let (doc_a, pane_a) = doc_at_end("![A](assets/a.bmp)\n");
    let (doc_b, pane_b) = doc_at_end("![B](assets/b.bmp)\n");
    let embeds_a = detect_media_embeds(&doc_a, doc_a.pane(pane_a).unwrap());
    let embeds_b = detect_media_embeds(&doc_b, doc_b.pane(pane_b).unwrap());

    let store = MediaIslandStore::new_silent_for_test();
    store.sync_media("win-1", "a.md", doc_a.revision(), &media, &embeds_a, 760.0);
    store.sync_media("win-2", "a.md", doc_a.revision(), &media, &embeds_a, 760.0);
    settle(&store);
    assert!(matches!(
        store.snapshot("a.md", "assets/a.bmp"),
        Some(MediaSlot::ImageReady { .. })
    ));

    // win-1 switches to b.md: a.md stays alive because win-2 still displays it.
    let mut win1_visible = BTreeSet::new();
    win1_visible.insert("b.md".to_owned());
    store.retain_window_documents("win-1", &win1_visible);
    store.sync_media("win-1", "b.md", doc_b.revision(), &media, &embeds_b, 760.0);
    settle(&store);
    assert!(matches!(
        store.snapshot("a.md", "assets/a.bmp"),
        Some(MediaSlot::ImageReady { .. })
    ));
    assert!(matches!(
        store.snapshot("b.md", "assets/b.bmp"),
        Some(MediaSlot::ImageReady { .. })
    ));

    // Once win-2 also switches away from a.md, a.md's decoded pixels are pruned immediately.
    assert!(store.retain_window_documents("win-2", &BTreeSet::new()));
    assert!(store.snapshot("a.md", "assets/a.bmp").is_none());
    assert!(matches!(
        store.snapshot("b.md", "assets/b.bmp"),
        Some(MediaSlot::ImageReady { .. })
    ));
}

#[test]
fn column_decode_box_downsamples_oversized_images_and_upgrades_when_widened() {
    assert_eq!(decode_box_for_column(520.0), IMAGE_MAX_HEIGHT_POINTS);
    assert_eq!(decode_box_for_column(760.0), 760.0);
    assert_eq!(
        decode_box_for_column(2400.0),
        pica_settings::MAX_LINE_WIDTH_MAX
    );

    let large = bmp_bytes(1600, 1000, [80, 120, 200]);
    let (_temp, _session, media) = workspace(&[("assets/wide.bmp", &large)]);
    let (doc, pane) = doc_at_end("![wide](assets/wide.bmp)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());

    let store = MediaIslandStore::new_silent_for_test();
    store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        decode_box_for_column(760.0),
    );
    settle(&store);
    let Some(MediaSlot::ImageReady { size: narrow, .. }) =
        store.snapshot("note.md", "assets/wide.bmp")
    else {
        panic!("expected narrow decode to reach ImageReady");
    };
    assert!(
        narrow[0] <= 760 && narrow[1] <= 760,
        "expected image downsampled to <= 760px, got {narrow:?}"
    );

    // Widening the reading column triggers a crisp re-decode at the wider box.
    assert!(store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        decode_box_for_column(1200.0),
    ));
    settle(&store);
    let Some(MediaSlot::ImageReady { size: wider, .. }) =
        store.snapshot("note.md", "assets/wide.bmp")
    else {
        panic!("expected widened decode to reach ImageReady");
    };
    assert!(
        wider[0] > narrow[0] && wider[0] <= 1200,
        "expected widened image to upgrade cleanly ({narrow:?} -> {wider:?})"
    );
}

fn boot_media_workbench(
    note_src: &str,
    files: &[(&str, &[u8])],
    projection: pica_editor::ProjectionPolicy,
) -> (TempDir, Runtime<crate::state::WorkbenchState>) {
    let (temp, state) = TestWorkbench::new()
        .with_file("note.md", note_src)
        .with_binary_files(files)
        .unwatched()
        .enable_plugin(pica_workbench::plugins::ids::NOTE_MEDIA)
        .open_markdown("note.md")
        .projection(projection)
        .into_state();
    let rt = crate::window::app(state).headless_runtime((1100.0, 900.0), Env::new(false, 1.0));
    (temp, rt)
}

fn wait_until_media_settled_without_polling(store: &MediaIslandStore) {
    wait_until(10, 4, "background media worker", || store.is_settled());
}

fn press_key(rt: &mut Runtime<crate::state::WorkbenchState>, event: KeyEvent) {
    rt.key(event);
    rt.frame(1.0 / 60.0);
}

#[test]
fn reading_and_live_detect_identical_embeds_while_raw_source_is_empty() {
    use pica_editor::ProjectionPolicy;

    let src = concat!(
        "# 媒体文档\n\n",
        "![封面图](assets/cover.png)\n\n",
        "![播客 🎙️](audio/clip.wav)\n\n",
        "正文紧接内联图：\n![](assets/inline.png)\n\n",
        "<p align=\"center\"><img src=\"assets/html.png\" alt=\"HTML\" /></p>\n\n",
        "![重复音频 🔁](audio/clip.wav)\n",
    );
    let (mut doc, pane) = doc_at_end(src);

    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::LiveWysiwyg);
    let live_embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(live_embeds.len(), 5);

    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::Reading);
    let reading_embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(
        reading_embeds, live_embeds,
        "Reading and LiveWysiwyg must detect identical MediaEmbeds"
    );

    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::RawSource);
    assert!(
        detect_media_embeds(&doc, doc.pane(pane).unwrap()).is_empty(),
        "RawSource must continue returning no media embeds"
    );
}

#[test]
fn reading_mode_loads_audio_without_input_and_supports_mouse_controls() {
    use pica_editor::ProjectionPolicy;

    let wav = wav_bytes(8_000, 80_000); // 10s silent PCM
    let src = "只读模式测试\n\n![播客 🎙️](audio/clip.wav)\n";
    let (_temp, mut rt) =
        boot_media_workbench(src, &[("audio/clip.wav", &wav)], ProjectionPolicy::Reading);
    // Frame 0 + Frame 1 trigger startup & initial media sync (Loading card).
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Wait for the background worker to finish WITHOUT clicking or scrolling.
    wait_until_media_settled_without_polling(&rt.state.app.islands.media);
    assert!(matches!(
        rt.state
            .app
            .islands
            .media
            .snapshot("note.md", "audio/clip.wav"),
        Some(MediaSlot::PlayerReady { .. })
    ));

    // Advance only resting frames (zero clicks/scrolls): Loading must transition
    // automatically to the mounted interactive player card.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);

    let id = rt.state.active_document().unwrap();
    let (doc, pane) = rt.state.document_and_pane(id).unwrap();
    let embeds = detect_media_embeds(doc, pane);
    assert_eq!(embeds.len(), 1);
    let sid = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .virtual_height_table
        .borrow()
        .stable_id(id, embeds[0].block_index);
    let root_key = media_instance_element_key_stable("note.md", &embeds[0], sid);
    let loading_key = format!("{root_key}-loading");
    let play_key = format!("{root_key}-play");
    let mute_key = format!("{root_key}-mute");
    let scrub_key = format!("{root_key}-scrub");
    let vol_key = format!("{root_key}-volume");

    let elems = rt.elements();
    assert!(
        !elems
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(loading_key.as_str())),
        "Loading placeholder must be replaced automatically in Reading mode"
    );
    assert!(
        elems.iter().any(|e| {
            !e.exiting
                && e.key.as_deref() == Some(root_key.as_str())
                && e.role == "region"
                && e.focusable
        }),
        "focusable player root {root_key} must be mounted in Reading mode"
    );
    for control_key in [&play_key, &mute_key, &scrub_key, &vol_key] {
        assert!(
            elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(control_key.as_str())),
            "player control {control_key} must be mounted in Reading mode"
        );
    }

    // Mouse Play/Pause and Mute controls work directly in Reading mode.
    let player = rt
        .state
        .app
        .islands
        .media
        .player("note.md", "audio/clip.wav")
        .unwrap();
    assert!(!player.is_playing());

    rt.click(&play_key);
    rt.frame(1.0 / 60.0);
    assert!(
        player.is_playing(),
        "Play button must start playback in Reading"
    );

    rt.click(&play_key);
    rt.frame(1.0 / 60.0);
    assert!(
        !player.is_playing(),
        "Pause button must pause playback in Reading"
    );

    assert!(!player.muted());
    rt.click(&mute_key);
    rt.frame(1.0 / 60.0);
    assert!(player.muted(), "Mute button must toggle mute in Reading");

    player.stop();
}

#[test]
fn live_to_reading_preserves_active_player_without_stopping_or_rewinding() {
    use pica_editor::ProjectionPolicy;

    let wav = wav_bytes(8_000, 80_000); // 10s silent PCM
    let src = "实时预览切只读\n\n![演示音频](audio/demo.wav)\n";
    let (_temp, mut rt) = boot_media_workbench(
        src,
        &[("audio/demo.wav", &wav)],
        ProjectionPolicy::LiveWysiwyg,
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    wait_until_media_settled_without_polling(&rt.state.app.islands.media);
    rt.frame(1.0 / 60.0);

    let player = rt
        .state
        .app
        .islands
        .media
        .player("note.md", "audio/demo.wav")
        .expect("audio player ready in Live mode");
    player.seek(Duration::from_secs(4), false);
    player.play();
    assert!(player.is_playing());
    assert!(player.position() >= Duration::from_secs(3));

    // Switch Live -> Reading and run several frames so `poll_all` executes media re-sync.
    assert!(rt.state.set_projection(ProjectionPolicy::Reading));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    let after = rt
        .state
        .app
        .islands
        .media
        .player("note.md", "audio/demo.wav")
        .expect("switching Live -> Reading must keep player slot alive");
    assert!(
        after.is_playing(),
        "switching Live -> Reading must not stop active playback"
    );
    assert!(
        after.position() >= Duration::from_secs(3),
        "switching Live -> Reading must not rewind active playback (got {:?})",
        after.position()
    );

    let id = rt.state.active_document().unwrap();
    let (doc, pane) = rt.state.document_and_pane(id).unwrap();
    let embeds = detect_media_embeds(doc, pane);
    let sid = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .virtual_height_table
        .borrow()
        .stable_id(id, embeds[0].block_index);
    let play_key = format!(
        "{}-play",
        media_instance_element_key_stable("note.md", &embeds[0], sid)
    );
    rt.click(&play_key);
    rt.frame(1.0 / 60.0);
    assert!(
        !after.is_playing(),
        "Pause button must remain interactive after Live -> Reading switch"
    );

    after.stop();
}

#[test]
fn multi_window_wanted_union_preserves_players_across_live_reading_and_raw_source() {
    use pica_editor::ProjectionPolicy;

    let wav = wav_bytes(8_000, 80_000);
    let (_temp, _session, media) = workspace(&[("audio/shared.wav", &wav)]);
    let (mut doc, pane_a) = doc_at_end("![共享音频](audio/shared.wav)\n");
    let pane_b = doc.attach_pane();

    doc.pane_mut(pane_a)
        .unwrap()
        .set_projection(ProjectionPolicy::Reading);
    doc.pane_mut(pane_b)
        .unwrap()
        .set_projection(ProjectionPolicy::LiveWysiwyg);

    let embeds_a = detect_media_embeds(&doc, doc.pane(pane_a).unwrap());
    let embeds_b = detect_media_embeds(&doc, doc.pane(pane_b).unwrap());
    assert_eq!(embeds_a.len(), 1);
    assert_eq!(embeds_a, embeds_b);

    let store = MediaIslandStore::new_silent_for_test();
    store.sync_media(
        "win-reading",
        "note.md",
        doc.revision(),
        &media,
        &embeds_a,
        IMAGE_BOX_POINTS,
    );
    store.sync_media(
        "win-live",
        "note.md",
        doc.revision(),
        &media,
        &embeds_b,
        IMAGE_BOX_POINTS,
    );
    settle(&store);

    let player = store.player("note.md", "audio/shared.wav").unwrap();
    player.seek(Duration::from_secs(3), false);
    player.play();

    // Window B switches to RawSource: Window A (Reading) MUST keep the active player intact.
    doc.pane_mut(pane_b)
        .unwrap()
        .set_projection(ProjectionPolicy::RawSource);
    let raw_embeds_b = detect_media_embeds(&doc, doc.pane(pane_b).unwrap());
    assert!(raw_embeds_b.is_empty());
    store.sync_media(
        "win-live",
        "note.md",
        doc.revision(),
        &media,
        &raw_embeds_b,
        IMAGE_BOX_POINTS,
    );
    assert!(store.player("note.md", "audio/shared.wav").is_some());
    assert!(player.is_playing());
    assert!(player.position() >= Duration::from_secs(2));

    // Window B switches back to Live and Window A switches to RawSource: still preserved!
    doc.pane_mut(pane_b)
        .unwrap()
        .set_projection(ProjectionPolicy::LiveWysiwyg);
    store.sync_media(
        "win-live",
        "note.md",
        doc.revision(),
        &media,
        &detect_media_embeds(&doc, doc.pane(pane_b).unwrap()),
        IMAGE_BOX_POINTS,
    );
    doc.pane_mut(pane_a)
        .unwrap()
        .set_projection(ProjectionPolicy::RawSource);
    store.sync_media(
        "win-reading",
        "note.md",
        doc.revision(),
        &media,
        &detect_media_embeds(&doc, doc.pane(pane_a).unwrap()),
        IMAGE_BOX_POINTS,
    );
    assert!(store.player("note.md", "audio/shared.wav").is_some());
    assert!(player.is_playing());

    // Only when BOTH windows drop it does the slot evict and stop the player.
    store.sync_media(
        "win-live",
        "note.md",
        doc.revision(),
        &media,
        &[],
        IMAGE_BOX_POINTS,
    );
    assert!(store.snapshot("note.md", "audio/shared.wav").is_none());
    assert!(!player.is_playing());
    assert_eq!(player.position(), Duration::ZERO);
}

#[test]
fn resting_poll_commits_unplayed_player_ready_and_failed_once_without_sync_waker() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pica_editor::ProjectionPolicy;

    // 1. Store-level state machine: unplayed PlayerReady & Failed each report changed ONCE,
    //    respect scroll deferral via `has_deferred_ready`, never spin, and never call waker synchronously.
    let wav = wav_bytes(8_000, 16_000);
    let (_temp, _session, media) = workspace(&[("audio/ok.wav", &wav)]);
    let (doc, pane) = doc_at_end("![ok](audio/ok.wav)\n\n![missing](audio/missing.mp4)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 2);

    let store = MediaIslandStore::new_silent_for_test();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    store.install_waker(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::SeqCst);
    }));

    assert!(store.sync_media(
        "main",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    ));
    wait_until_media_settled_without_polling(&store);
    assert!(
        matches!(
            store.snapshot("note.md", "audio/ok.wav"),
            Some(MediaSlot::PlayerReady { ref player, .. }) if !player.is_playing()
        ),
        "audio player must land in unplayed PlayerReady"
    );
    assert!(
        matches!(
            store.snapshot("note.md", "audio/missing.mp4"),
            Some(MediaSlot::Failed { .. })
        ),
        "missing media must land in Failed"
    );
    assert!(
        store.has_deferred_ready(),
        "store must report pending visible commit after worker lands PlayerReady/Failed"
    );

    // Deferred while scrolling: no commit yet, pending flag preserved.
    wakes.store(0, Ordering::SeqCst);
    assert!(!store.poll_deferred(2.0, 1.0, false));
    assert!(store.has_deferred_ready());

    // First resting poll commits ONCE; subsequent steady-state polls return false.
    assert!(
        store.poll_deferred(2.0, 1.05, true),
        "first resting poll after unplayed PlayerReady + Failed landing must return true"
    );
    assert!(!store.has_deferred_ready());
    assert!(
        !store.poll_deferred(2.0, 1.10, true),
        "steady-state poll after commit must return false (zero dirty spin)"
    );
    assert!(!store.poll_deferred(2.0, 1.25, true));
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "poll must never invoke proxy waker synchronously"
    );

    // 2. Full Rune Runtime test: unplayed PlayerReady replaces Loading on resting frame.
    {
        let (_t, mut rt) = boot_media_workbench(
            "![待播放音频](audio/ok.wav)\n",
            &[("audio/ok.wav", &wav)],
            ProjectionPolicy::LiveWysiwyg,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let id = rt.state.active_document().unwrap();
        let (d, p) = rt.state.document_and_pane(id).unwrap();
        let em = detect_media_embeds(d, p);
        let sid = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .virtual_height_table
            .borrow()
            .stable_id(id, em[0].block_index);
        let root_key = media_instance_element_key_stable("note.md", &em[0], sid);
        let loading_key = format!("{root_key}-loading");

        wait_until_media_settled_without_polling(&rt.state.app.islands.media);
        // Resting frame only — no clicks, no scrolls, and player is NOT playing.
        rt.frame(1.0 / 60.0);
        let player = rt
            .state
            .app
            .islands
            .media
            .player("note.md", "audio/ok.wav")
            .unwrap();
        assert!(!player.is_playing());
        let elems = rt.elements();
        assert!(
            !elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(loading_key.as_str())),
            "unplayed PlayerReady must replace Loading card on resting poll"
        );
        assert!(
            elems.iter().any(|e| !e.exiting
                && e.key.as_deref() == Some(root_key.as_str())
                && e.role == "region"),
            "mounted player card must appear automatically without clicks/scrolls"
        );
        // Subsequent steady-state poll must stay clean (false).
        assert!(
            !rt.state.app.islands.media.poll_deferred(1.0, 5.0, true),
            "resting unplayed player must not spin dirty"
        );
    }

    // 3. Full Rune Runtime test: Failed replaces Loading on resting frame.
    {
        let (_t, mut rt) = boot_media_workbench(
            "![丢失视频](video/missing.mp4)\n",
            &[],
            ProjectionPolicy::LiveWysiwyg,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        let id = rt.state.active_document().unwrap();
        let (d, p) = rt.state.document_and_pane(id).unwrap();
        let em = detect_media_embeds(d, p);
        let sid = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .virtual_height_table
            .borrow()
            .stable_id(id, em[0].block_index);
        let root_key = media_instance_element_key_stable("note.md", &em[0], sid);
        let loading_key = format!("{root_key}-loading");
        let error_msg_key = format!("{root_key}-error-message");
        let retry_key = format!("{root_key}-retry");

        wait_until_media_settled_without_polling(&rt.state.app.islands.media);
        // Resting frame only — no clicks, no scrolls.
        rt.frame(1.0 / 60.0);
        let elems = rt.elements();
        assert!(
            !elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(loading_key.as_str())),
            "Failed landing must replace Loading card on resting poll"
        );
        assert!(
            elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(error_msg_key.as_str())),
            "error message must mount automatically on resting poll"
        );
        assert!(
            elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(retry_key.as_str())),
            "Retry button must mount automatically on resting poll"
        );
        assert!(
            !rt.state.app.islands.media.poll_deferred(1.0, 5.0, true),
            "resting Failed slot must not spin dirty"
        );
    }
}

#[test]
fn f6_and_shift_f6_cycle_exact_mounted_player_keys_including_duplicates_in_live_and_reading() {
    use pica_editor::ProjectionPolicy;

    let wav_a = wav_bytes(8_000, 80_000); // 10s
    let wav_b = wav_bytes(8_000, 80_000); // 10s
    let src = concat!(
        "开头段落\n\n",
        "![音频A1 🎵](audio/a.wav)\n\n",
        "![音频B 🎙️](audio/b.wav)\n\n",
        "![音频A2 🔁](audio/a.wav)\n",
    );

    for projection in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::Reading] {
        let (_temp, mut rt) = boot_media_workbench(
            src,
            &[("audio/a.wav", &wav_a), ("audio/b.wav", &wav_b)],
            projection,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        wait_until_media_settled_without_polling(&rt.state.app.islands.media);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);

        let id = rt.state.active_document().unwrap();
        let (doc, pane) = rt.state.document_and_pane(id).unwrap();
        let embeds = detect_media_embeds(doc, pane);
        assert_eq!(embeds.len(), 3, "mode={projection:?}");
        let keys =
            rt.state
                .app
                .islands
                .media
                .player_element_keys_stable("note.md", &embeds, |blk| {
                    rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                        .virtual_height_table
                        .borrow()
                        .stable_id(id, blk)
                });
        assert_eq!(
            keys.len(),
            3,
            "duplicate-destination embeds must produce distinct per-instance keys ({projection:?}): {keys:?}"
        );
        assert_ne!(
            keys[0], keys[2],
            "repeated embeds of audio/a.wav must have distinct node-offset keys"
        );
        for (i, embed) in embeds.iter().enumerate() {
            let sid = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .virtual_height_table
                .borrow()
                .stable_id(id, embed.block_index);
            assert_eq!(
                keys[i],
                media_instance_element_key_stable("note.md", embed, sid)
            );
            assert!(
                rt.elements().iter().any(|e| {
                    !e.exiting
                        && e.key.as_deref() == Some(keys[i].as_str())
                        && e.role == "region"
                        && e.focusable
                }),
                "player_element_keys[{i}] ({}) must match a mounted focusable player root ({projection:?})",
                keys[i]
            );
        }

        // Focus editor by clicking the opening prose paragraph leaf (avoiding clicking
        // the geometric center of EDITOR_KEY which overlaps one of the stacked players).
        let intro_leaf = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("开头段落")))
            .and_then(|e| e.key)
            .expect("opening paragraph leaf must be mounted");
        rt.click(&intro_leaf);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.presented_focus_key(), Some(crate::view::EDITOR_KEY));

        let f6 = KeyEvent {
            key: Key::Function(6),
            mods: Mods::default(),
        };
        let shift_f6 = KeyEvent {
            key: Key::Function(6),
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        };
        let space = KeyEvent {
            key: Key::Text(" ".to_owned()),
            mods: Mods::default(),
        };
        let right = KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        };
        let left = KeyEvent {
            key: Key::Left,
            mods: Mods::default(),
        };
        let mute_m = KeyEvent {
            key: Key::Text("m".to_owned()),
            mods: Mods::default(),
        };
        let escape = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };

        let player_a = rt
            .state
            .app
            .islands
            .media
            .player("note.md", "audio/a.wav")
            .unwrap();
        let player_b = rt
            .state
            .app
            .islands
            .media
            .player("note.md", "audio/b.wav")
            .unwrap();

        // Forward F6: Editor -> Player 0 -> controls -> Player 1 -> Player 2 (duplicate) -> Editor.
        press_key(&mut rt, f6.clone());
        assert_eq!(
            rt.presented_focus_key(),
            Some(keys[0].as_str()),
            "F6 #1 must focus first mounted player ({projection:?})"
        );

        press_key(&mut rt, space.clone());
        assert!(
            player_a.is_playing(),
            "Space must play focused player ({projection:?})"
        );
        press_key(&mut rt, right.clone());
        assert!(
            player_a.position() >= Duration::from_secs(4),
            "Right arrow must seek forward ({projection:?})"
        );
        press_key(&mut rt, left.clone());
        assert!(
            player_a.position() < Duration::from_secs(2),
            "Left arrow must seek backward ({projection:?})"
        );
        press_key(&mut rt, mute_m.clone());
        assert!(
            player_a.muted(),
            "M must mute focused player ({projection:?})"
        );
        press_key(&mut rt, mute_m.clone());
        assert!(
            !player_a.muted(),
            "M must unmute focused player ({projection:?})"
        );
        press_key(&mut rt, space.clone());
        assert!(
            !player_a.is_playing(),
            "Space must pause focused player ({projection:?})"
        );

        press_key(&mut rt, f6.clone());
        assert_eq!(
            rt.presented_focus_key(),
            Some(keys[1].as_str()),
            "F6 #2 must focus second mounted player ({projection:?})"
        );
        press_key(&mut rt, space.clone());
        assert!(
            player_b.is_playing(),
            "Space must control second player ({projection:?})"
        );
        assert!(!player_a.is_playing());
        press_key(&mut rt, space.clone());
        assert!(!player_b.is_playing());

        press_key(&mut rt, f6.clone());
        assert_eq!(
            rt.presented_focus_key(),
            Some(keys[2].as_str()),
            "F6 #3 must focus duplicate-destination third player instance ({projection:?})"
        );

        press_key(&mut rt, f6.clone());
        assert_eq!(
            rt.presented_focus_key(),
            Some(crate::view::EDITOR_KEY),
            "F6 #4 must return focus cleanly to editor ({projection:?})"
        );

        // Backward Shift+F6: Editor -> Player 2 -> Player 1 -> Player 0 -> Editor.
        press_key(&mut rt, shift_f6.clone());
        assert_eq!(rt.presented_focus_key(), Some(keys[2].as_str()));
        press_key(&mut rt, shift_f6.clone());
        assert_eq!(rt.presented_focus_key(), Some(keys[1].as_str()));
        press_key(&mut rt, shift_f6.clone());
        assert_eq!(rt.presented_focus_key(), Some(keys[0].as_str()));
        press_key(&mut rt, shift_f6.clone());
        assert_eq!(rt.presented_focus_key(), Some(crate::view::EDITOR_KEY));

        // Escape pauses active playback and returns focus to editor without mutating document.
        press_key(&mut rt, f6.clone());
        assert_eq!(rt.presented_focus_key(), Some(keys[0].as_str()));
        press_key(&mut rt, space.clone());
        assert!(player_a.is_playing());
        press_key(&mut rt, escape);
        assert!(
            !player_a.is_playing(),
            "Escape must pause active playback ({projection:?})"
        );
        assert_eq!(
            rt.presented_focus_key(),
            Some(crate::view::EDITOR_KEY),
            "Escape must return focus to editor ({projection:?})"
        );
        assert_eq!(
            rt.state.document_text(id).as_deref(),
            Some(src),
            "F6/Space/M/Escape controls must never insert text into the document ({projection:?})"
        );

        player_a.stop();
        player_b.stop();
    }
}

#[test]
fn svg_embed_rasterizes_with_system_fonts_tracks_budget_and_upgrades_on_resize() {
    const LABELED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="120" viewBox="0 0 320 120">
  <rect width="320" height="120" fill="white"/>
  <rect x="12" y="16" width="296" height="88" rx="8" fill="#ffffff" stroke="#333333" stroke-width="2"/>
  <text x="160" y="68" text-anchor="middle" font-size="22" fill="#111111" font-family="system-ui, -apple-system, 'PingFang SC', sans-serif">Core Architecture</text>
</svg>"##;

    let (_temp, _session, media) = workspace(&[("assets/arch.svg", LABELED_SVG)]);
    let (doc_small, pane_small) = doc_at_end("![arch|25%](assets/arch.svg)\n");
    let embeds_small = detect_media_embeds(&doc_small, doc_small.pane(pane_small).unwrap());
    assert_eq!(embeds_small.len(), 1);

    let store = MediaIslandStore::new_silent_for_test();
    assert!(store.sync_media(
        "main",
        "note.md",
        doc_small.revision(),
        &media,
        &embeds_small,
        800.0,
    ));
    settle(&store);

    let Some(MediaSlot::ImageReady {
        size: small_size, ..
    }) = store.snapshot("note.md", "assets/arch.svg")
    else {
        panic!("expected 25% SVG embed to reach ImageReady");
    };
    assert_eq!(small_size[0], 200);
    assert!(
        store.total_decoded_bytes() > 0,
        "SVG decoded RGBA bytes must be accounted in MediaIslandStore budget"
    );

    // Switching to 100% triggers a sharper background SVG re-rasterization while keeping
    // the previous ready image mounted with zero placeholder flash.
    let (doc_full, pane_full) = doc_at_end("![arch|100%](assets/arch.svg)\n");
    let embeds_full = detect_media_embeds(&doc_full, doc_full.pane(pane_full).unwrap());
    assert!(store.sync_media(
        "main",
        "note.md",
        doc_full.revision(),
        &media,
        &embeds_full,
        800.0,
    ));
    assert!(
        matches!(
            store.snapshot("note.md", "assets/arch.svg"),
            Some(MediaSlot::ImageReady { .. })
        ),
        "upgrading SVG width must keep previous image mounted without placeholder flash"
    );
    settle(&store);

    let Some(MediaSlot::ImageReady {
        size: full_size, ..
    }) = store.snapshot("note.md", "assets/arch.svg")
    else {
        panic!("expected 100% SVG embed to upgrade to ImageReady");
    };
    assert_eq!(full_size[0], 800);
    assert!(full_size[0] > small_size[0]);
}

/// Builds a valid uncompressed GIF89a with `frames` solid-color frames (1x1 or 4x4)
/// and optional NETSCAPE2.0 loop count (`Some(0)` = infinite loop, `Some(n)` = n repeats, `None` = once).
fn make_test_gif(
    width: u16,
    height: u16,
    colors: &[[u8; 3]],
    delay_cs: u16,
    loop_count: Option<u16>,
) -> Vec<u8> {
    let mut out = Vec::new();
    // Header
    out.extend_from_slice(b"GIF89a");
    // Logical Screen Descriptor (no global color table; each frame carries a 2-color local table)
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.push(0x00); // packed: no GCT
    out.push(0x00); // bg index
    out.push(0x00); // aspect ratio
    // Optional NETSCAPE2.0 Application Extension
    if let Some(loops) = loop_count {
        out.extend_from_slice(&[0x21, 0xFF, 0x0B]);
        out.extend_from_slice(b"NETSCAPE2.0");
        out.push(0x03);
        out.push(0x01);
        out.extend_from_slice(&loops.to_le_bytes());
        out.push(0x00);
    }
    let pixel_count = usize::from(width) * usize::from(height);
    for rgb in colors {
        // Graphic Control Extension
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x04]); // disposal=none
        out.extend_from_slice(&delay_cs.to_le_bytes());
        out.push(0x00); // transparent index
        out.push(0x00); // block terminator
        // Image Descriptor (with 2-entry local color table: bit7=1, size=0 -> 2 entries)
        out.push(0x2C);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.push(0x80); // local color table of 2 entries
        out.extend_from_slice(rgb);
        out.extend_from_slice(&[0, 0, 0]);
        // LZW data with min code size = 2 (clear=4, eoi=5, color0=0):
        // Emit clear code every 2 pixels so code width stays strictly 3 bits (valid for any size).
        out.push(2);
        let mut bits: u32 = 0;
        let mut nbits: u32 = 0;
        let mut lzw = Vec::new();
        let mut push_code = |code: u32| {
            bits |= code << nbits;
            nbits += 3;
            while nbits >= 8 {
                lzw.push((bits & 0xFF) as u8);
                bits >>= 8;
                nbits -= 8;
            }
        };
        push_code(4); // clear
        for idx in 0..pixel_count {
            push_code(0); // color 0
            if (idx + 1) % 2 == 0 && idx + 1 < pixel_count {
                push_code(4); // reset table before code size grows past 3 bits
            }
        }
        push_code(5); // EOI
        if nbits > 0 {
            lzw.push((bits & 0xFF) as u8);
        }
        for chunk in lzw.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
        out.push(0x00); // sub-block terminator
    }
    out.push(0x3B); // GIF trailer
    out
}

#[test]
fn issue_545_animated_gif_preserves_frames_single_frame_stays_static_and_over_budget_falls_back() {
    let loop_gif = make_test_gif(16, 12, &[[255, 0, 0], [0, 255, 0]], 50, Some(0));
    let single_gif = make_test_gif(16, 12, &[[0, 0, 255]], 50, None);

    let (_temp, _session, media) =
        workspace(&[("loop.gif", &loop_gif), ("still.gif", &single_gif)]);
    let (doc, pane) = doc_at_end("# GIF test\n\n![loop](./loop.gif)\n\n![still](./still.gif)\n");
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    assert_eq!(embeds.len(), 2);

    let store = MediaIslandStore::new_silent_for_test();
    assert!(store.sync_media("main", "test.md", doc.revision(), &media, &embeds, 640.0));
    settle(&store);

    // 1. Multi-frame looping GIF decodes all frames (animated!) without static fallback.
    let Some(MediaSlot::ImageReady {
        pixels: loop_pixels,
        size: loop_size,
        static_fallback: loop_fallback,
        frame_count: loop_frames,
        ..
    }) = store.snapshot("test.md", "./loop.gif")
    else {
        panic!("expected animated GIF to reach ImageReady");
    };
    assert_eq!(loop_size, [16, 12]);
    assert!(!loop_fallback);
    assert_eq!(
        loop_frames, 2,
        "animated GIF must preserve all frames (#545)"
    );

    // 2. Single-frame GIF stays static (frame_count == 1).
    let Some(MediaSlot::ImageReady {
        static_fallback: still_fallback,
        frame_count: still_frames,
        ..
    }) = store.snapshot("test.md", "./still.gif")
    else {
        panic!("expected single-frame GIF to reach ImageReady");
    };
    assert!(!still_fallback);
    assert_eq!(still_frames, 1);

    // 3. Adjacent paragraph edit bumps document revision, yet keeps the EXACT same Pixels
    //    identity so Rune never restarts the GIF animation from frame 0!
    let (doc2, pane2) =
        doc_at_end("# GIF test updated\n\n![loop](./loop.gif)\n\n![still](./still.gif)\n");
    let embeds2 = detect_media_embeds(&doc2, doc2.pane(pane2).unwrap());
    let next_rev = Revision::new(doc.revision().get() + 1);
    let embeds2_rev: Vec<MediaEmbed> = embeds2
        .into_iter()
        .map(|mut e| {
            e.revision = next_rev;
            e
        })
        .collect();
    store.sync_media("main", "test.md", next_rev, &media, &embeds2_rev, 640.0);
    settle(&store);
    let Some(MediaSlot::ImageReady {
        pixels: loop_pixels_after,
        ..
    }) = store.snapshot("test.md", "./loop.gif")
    else {
        panic!("expected animated GIF to stay ready after adjacent edit");
    };
    assert_eq!(
        loop_pixels.signature(),
        loop_pixels_after.signature(),
        "adjacent edits must keep identical Pixels handle without restarting GIF animation"
    );

    // 4. Over-budget animated GIF degrades to an identifiable static fallback with Open Original UI.
    let tiny_budget = RichIslandMemoryBudget::new(2048);
    let tight_store = MediaIslandStore::create(true, 1024, &tiny_budget);
    assert!(tight_store.sync_media("main", "test.md", doc.revision(), &media, &embeds, 640.0));
    settle(&tight_store);
    let Some(MediaSlot::ImageReady {
        static_fallback,
        frame_count,
        ..
    }) = tight_store.snapshot("test.md", "./loop.gif")
    else {
        panic!("expected over-budget GIF to degrade to static ImageReady fallback");
    };
    assert!(static_fallback, "over-budget GIF must flag static_fallback");
    assert_eq!(frame_count, 1, "static fallback must decode frame 0 only");

    // Verify static fallback renders badge + Open Original button.
    let fallback_slot = tight_store.snapshot("test.md", "./loop.gif").unwrap();
    struct FallbackApp {
        embed: MediaEmbed,
        slot: MediaSlot,
        opened: bool,
    }
    fn fallback_view(s: &FallbackApp, _cx: &mut Cx<FallbackApp>) -> El {
        let callbacks = MediaCallbacks::<FallbackApp> {
            on_toggle_play: Rc::new(|_, _, _, _| {}),
            on_seek: Rc::new(|_, _, _, _, _, _| {}),
            on_toggle_mute: Rc::new(|_, _, _, _| {}),
            on_volume: Rc::new(|_, _, _, _, _| {}),
            on_retry: Rc::new(|_, _, _, _| {}),
            on_key: Rc::new(|_, _, _, _, _| false),
            on_resize_image: None,
            on_select_image: None,
            on_open_original: Some(Rc::new(|app, _, _, _| app.opened = true)),
        };
        media_island_view(
            "test.md",
            &s.embed,
            Some(&s.slot),
            WorkbenchTheme::new(false),
            640.0,
            &callbacks,
        )
    }
    let mut rt = Runtime::new(
        FallbackApp {
            embed: embeds[0].clone(),
            slot: fallback_slot,
            opened: false,
        },
        fallback_view,
        (720.0, 480.0),
        Env::default(),
    );
    rt.frame(0.0);
    let base_key = media_instance_element_key("test.md", &embeds[0]);
    let fallback_key = format!("{base_key}-static-fallback");
    let open_key = format!("{base_key}-open-original");
    let els = rt.elements();
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some(fallback_key.as_str()))
    );
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some(open_key.as_str()))
    );
    drop(els);
    rt.click(&open_key);
    rt.frame(0.0);
    assert!(
        rt.state.opened,
        "clicking Open Original must invoke callback"
    );
}
