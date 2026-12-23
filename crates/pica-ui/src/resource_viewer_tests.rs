#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use pica_settings::Language;
use pica_workspace::WorkspaceSession;
use rune::{App, AppSpec, Cx, Env, Mods};
use tempfile::TempDir;

use super::*;
use crate::i18n::LocaleHost;
use crate::test_support::{minimal_wav_bytes, wait_until};

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn png_chunk(kind: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// Generates a valid RGBA PNG without external crate dependencies.
#[allow(clippy::same_item_push)]
fn tiny_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(b"IHDR", &ihdr, &mut out);

    let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 4));
    for _ in 0..height {
        raw.push(0);
        for _ in 0..width {
            raw.extend_from_slice(&rgba);
        }
    }
    let len = raw.len() as u16;
    let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
    zlib.extend_from_slice(&[0x78, 0x01, 0x01]);
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    let (mut s1, mut s2) = (1_u32, 0_u32);
    for &b in &raw {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    png_chunk(b"IDAT", &zlib, &mut out);
    png_chunk(b"IEND", &[], &mut out);
    out
}

/// Generates a valid 16-bit PCM mono 8 kHz WAV of `seconds` duration.
fn silent_wav(seconds: u32) -> Vec<u8> {
    minimal_wav_bytes(8_000, seconds as usize * 8_000)
}

fn open_workspace() -> (TempDir, WorkspaceSession) {
    let dir = tempfile::tempdir().unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    (dir, session)
}

fn wait_for_idle(tab: &mut ResourceTabState) {
    let mut tx = Tx::default();
    let mut clock = 0.0;
    wait_until(20, 5, "resource worker", || {
        tab.poll(clock, &mut tx);
        clock += 0.016;
        !tab.is_loading()
    });
    tab.poll(clock, &mut tx);
}

#[test]
fn adjacent_image_browsing_enforces_bounds_and_handles_cjk_emoji_names() {
    let (dir, session) = open_workspace();
    let png = tiny_png(4, 4, [20, 120, 220, 255]);
    fs::create_dir_all(dir.path().join("相册")).unwrap();
    fs::write(dir.path().join("相册/01_封面.png"), &png).unwrap();
    fs::write(dir.path().join("相册/02_note.md"), "# text\n").unwrap();
    fs::write(dir.path().join("相册/03_截图🙂.png"), &png).unwrap();
    fs::write(dir.path().join("相册/04_末尾.png"), &png).unwrap();

    let first = session.resolve("相册/01_封面.png").unwrap();
    let middle = session.resolve("相册/03_截图🙂.png").unwrap();
    let last = session.resolve("相册/04_末尾.png").unwrap();

    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        middle.clone(),
        true,
        true,
    );
    wait_for_idle(&mut tab);
    assert_eq!(tab.kind(), &ResourceKind::Image);
    assert_eq!(tab.browse_adjacent(-1), Some(first.clone()));
    assert_eq!(tab.browse_adjacent(1), Some(last.clone()));
    assert_eq!(tab.browse_adjacent(0), None);
    assert_eq!(tab.browse_adjacent(-2), None);
    assert_eq!(tab.browse_adjacent(2), None);
    assert_eq!(tab.browse_adjacent(isize::MIN), None);
    assert_eq!(tab.browse_adjacent(isize::MAX), None);

    tab.renamed(first.clone());
    wait_for_idle(&mut tab);
    assert_eq!(tab.browse_adjacent(-1), None);
    assert_eq!(tab.browse_adjacent(1), Some(middle.clone()));

    tab.renamed(last.clone());
    wait_for_idle(&mut tab);
    assert_eq!(tab.browse_adjacent(-1), Some(middle));
    assert_eq!(tab.browse_adjacent(1), None);

    tab.set_adjacent_images(vec![last]);
    assert_eq!(tab.browse_adjacent(-1), None);
    assert_eq!(tab.browse_adjacent(1), None);
    tab.set_adjacent_images(Vec::new());
    assert_eq!(tab.browse_adjacent(-1), None);
    assert_eq!(tab.browse_adjacent(1), None);
}

#[test]
fn visibility_evicts_image_cache_and_pauses_audio_preserving_position() {
    let (dir, session) = open_workspace();
    fs::write(
        dir.path().join("photo.png"),
        tiny_png(8, 6, [10, 200, 120, 255]),
    )
    .unwrap();
    fs::write(dir.path().join("tone.wav"), silent_wav(4)).unwrap();

    let img_path = session.resolve("photo.png").unwrap();
    let mut img_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        img_path,
        true,
        true,
    );
    wait_for_idle(&mut img_tab);
    assert_eq!(img_tab.kind(), &ResourceKind::Image);
    assert!(img_tab.has_loaded_image());

    img_tab.set_visible(false);
    assert!(!img_tab.has_loaded_image());
    assert!(img_tab.image_cache.is_none());

    img_tab.set_visible(true);
    assert!(img_tab.has_loaded_image());
    assert!(img_tab.image_cache.is_some());

    let audio_path = session.resolve("tone.wav").unwrap();
    let mut audio_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        audio_path,
        true,
        false,
    );
    audio_tab.prefer_silent_audio = true;
    wait_for_idle(&mut audio_tab);
    assert_eq!(audio_tab.kind(), &ResourceKind::Audio);
    assert!(
        !audio_tab.has_active_player(),
        "hidden audio must open lazily"
    );

    audio_tab.set_visible(true);
    wait_for_idle(&mut audio_tab);
    assert!(audio_tab.has_active_player());
    assert!(
        !audio_tab.is_media_playing(),
        "showing tab must not auto-play"
    );

    audio_tab.seek_to_secs(2.0, true);
    audio_tab.play_media();
    assert!(audio_tab.is_media_playing());

    audio_tab.set_visible(false);
    assert!(
        !audio_tab.is_media_playing(),
        "hiding tab must pause playback"
    );
    assert!((audio_tab.saved_position_secs - 2.0).abs() < 0.25);

    audio_tab.set_visible(true);
    assert!(
        !audio_tab.is_media_playing(),
        "returning to tab never auto-plays"
    );
    assert!((audio_tab.saved_position_secs - 2.0).abs() < 0.25);

    // navigate_to pauses live playback and jumps to explicit offset
    audio_tab.play_media();
    assert!(audio_tab.is_media_playing());
    audio_tab.navigate_to(Some(1.0));
    assert!(!audio_tab.is_media_playing());
    assert!((audio_tab.media_snapshot().position_secs - 1.0).abs() < 0.25);

    // Refresh preserves playback position across reload
    audio_tab.refresh();
    wait_for_idle(&mut audio_tab);
    let mut tx = Tx::default();
    audio_tab.poll(1.0, &mut tx);
    assert!((audio_tab.media_snapshot().position_secs - 1.0).abs() < 0.25);
}

#[test]
fn binary_missing_unsafe_not_a_file_changed_and_media_disabled_states_are_localized() {
    let _locale_guard = crate::i18n::lock_global_locale_for_test();
    let mut locale = LocaleHost::with_system_languages(Language::English, vec!["en-US".into()]);
    let (dir, session) = open_workspace();
    fs::write(dir.path().join("invalid_utf8.bin"), [0xFF, 0xFE, 0xFD]).unwrap();
    fs::write(dir.path().join("nul.bin"), b"hello\0world").unwrap();
    fs::write(dir.path().join(".hidden.bin"), b"\0secret").unwrap();
    fs::write(dir.path().join("pic.png"), tiny_png(4, 4, [255, 0, 0, 255])).unwrap();
    fs::create_dir(dir.path().join("subdir")).unwrap();

    let p_utf8 = session.resolve("invalid_utf8.bin").unwrap();
    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_utf8.clone(),
        true,
        true,
    );
    wait_for_idle(&mut tab);
    assert_eq!(
        tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::Binary(BinaryReason::InvalidUtf8))
    );
    assert_eq!(tab.status_locale_key(), Some("resource.binary_utf8"));
    assert_eq!(
        UnsupportedReason::Binary(BinaryReason::InvalidUtf8).message(&p_utf8),
        tr("resource.binary_utf8")
    );

    let p_nul = session.resolve("nul.bin").unwrap();
    let mut nul_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_nul,
        true,
        true,
    );
    wait_for_idle(&mut nul_tab);
    assert_eq!(
        nul_tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::Binary(BinaryReason::Nul))
    );
    assert_eq!(nul_tab.status_locale_key(), Some("resource.binary_nul"));

    assert_eq!(
        UnsupportedReason::Binary(BinaryReason::TooLarge).locale_key(),
        "resource.binary_large"
    );

    // Hidden file when show_hidden == false -> Unsafe
    let p_hidden = session.resolve(".hidden.bin").unwrap();
    let mut unsafe_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_hidden,
        true,
        true,
    );
    wait_for_idle(&mut unsafe_tab);
    assert_eq!(
        unsafe_tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::Unsafe)
    );
    assert_eq!(unsafe_tab.status_locale_key(), Some("media.unsafe"));

    // Missing file
    fs::write(dir.path().join("vanish.bin"), b"\0").unwrap();
    let p_missing = session.resolve("vanish.bin").unwrap();
    fs::remove_file(dir.path().join("vanish.bin")).unwrap();
    let mut missing_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_missing,
        true,
        true,
    );
    wait_for_idle(&mut missing_tab);
    assert_eq!(
        missing_tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::Missing)
    );
    assert_eq!(missing_tab.status_locale_key(), Some("media.missing"));

    // Directory -> NotAFile
    let p_dir = session.resolve("subdir").unwrap();
    let mut dir_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_dir,
        true,
        true,
    );
    wait_for_idle(&mut dir_tab);
    assert_eq!(
        dir_tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::NotAFile)
    );
    assert_eq!(dir_tab.status_locale_key(), Some("resource.not_file"));

    // Media Preview disabled -> MediaDisabled, then re-enabling loads the image
    let p_img = session.resolve("pic.png").unwrap();
    let mut disabled_tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_img.clone(),
        false,
        true,
    );
    wait_for_idle(&mut disabled_tab);
    assert_eq!(
        disabled_tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::MediaDisabled)
    );
    assert_eq!(
        disabled_tab.status_locale_key(),
        Some("settings.plugin_enable_media_preview")
    );
    disabled_tab.set_media_preview_enabled(true);
    wait_for_idle(&mut disabled_tab);
    assert_eq!(disabled_tab.kind(), &ResourceKind::Image);

    // ResourceFailure keys & Changed path interpolation in EN and zh-CN
    assert_eq!(
        ResourceFailure::PlatformNotSupported.locale_key(),
        "media.platform"
    );
    assert_eq!(
        ResourceFailure::UnsupportedCodec("hevc".into()).locale_key(),
        "media.unsupported"
    );
    assert_eq!(
        ResourceFailure::Corrupt("eof".into()).locale_key(),
        "media.corrupt"
    );
    assert_eq!(
        ResourceFailure::ImageDecode("bad".into()).locale_key(),
        "resource.image_failed"
    );
    assert!(
        UnsupportedReason::Changed
            .message(&p_img)
            .contains("pic.png")
    );
    locale.apply(Language::SimplifiedChinese);
    assert!(
        UnsupportedReason::Changed
            .message(&p_img)
            .contains("pic.png")
    );
    locale.apply(Language::English);
}

#[test]
fn image_zoom_fit_keyboard_and_swipe_handling() {
    let (dir, session) = open_workspace();
    let png = tiny_png(200, 100, [80, 160, 240, 255]);
    fs::write(dir.path().join("a.png"), &png).unwrap();
    fs::write(dir.path().join("b.png"), &png).unwrap();
    fs::write(dir.path().join("c.png"), &png).unwrap();
    let (p_a, p_b, p_c) = (
        session.resolve("a.png").unwrap(),
        session.resolve("b.png").unwrap(),
        session.resolve("c.png").unwrap(),
    );

    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p_b,
        true,
        true,
    );
    wait_for_idle(&mut tab);
    assert_eq!(tab.kind(), &ResourceKind::Image);
    assert!(!tab.is_image_zoomed());

    let mut tx = Tx::default();
    assert_eq!(
        tab.handle_key(&Key::Left.into(), &mut tx),
        Some(ResourceAction::BrowseImage(p_a))
    );
    assert_eq!(
        tab.handle_key(&Key::Right.into(), &mut tx),
        Some(ResourceAction::BrowseImage(p_c.clone()))
    );

    let ctrl_right = KeyEvent {
        key: Key::Right,
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    };
    assert_eq!(
        tab.handle_key_event(&ctrl_right, &mut tx),
        KeyOutcome::IGNORED
    );

    assert_eq!(
        tab.handle_key_event(&Key::Text("+".into()).into(), &mut tx),
        KeyOutcome::CONSUMED
    );
    assert!(tab.is_image_zoomed());
    let zoomed_pct = tab.image_zoom_percent();

    assert_eq!(
        tab.handle_key_event(&Key::Command('=').into(), &mut tx),
        KeyOutcome::CONSUMED
    );
    assert!(tab.image_zoom_percent() > zoomed_pct);

    assert_eq!(
        tab.handle_key_event(&Key::Escape.into(), &mut tx),
        KeyOutcome::CONSUMED
    );
    assert!(!tab.is_image_zoomed());

    tab.handle_key_event(&Key::Command('+').into(), &mut tx);
    assert!(tab.is_image_zoomed());
    tab.handle_key_event(&Key::Text("0".into()).into(), &mut tx);
    assert!(!tab.is_image_zoomed());

    let began = WheelEvent::new(0.0, 0.0)
        .phase(GesturePhase::Began)
        .precise(true);
    let moved_v = WheelEvent::new(2.0, 40.0)
        .phase(GesturePhase::Moved)
        .precise(true);
    let moved_h = WheelEvent::new(-36.0, 2.0)
        .phase(GesturePhase::Moved)
        .precise(true);
    assert_eq!(tab.handle_image_wheel(began), None);
    assert_eq!(tab.handle_image_wheel(moved_v), None);
    assert_eq!(tab.handle_image_wheel(began), None);
    assert_eq!(tab.handle_image_wheel(moved_h), None);
    assert_eq!(
        tab.handle_image_wheel(moved_h),
        Some(ResourceAction::BrowseImage(p_c))
    );

    tab.zoom_in(&mut tx);
    assert_eq!(tab.handle_image_wheel(began), None);
    assert_eq!(tab.handle_image_wheel(moved_h), None);
    assert_eq!(tab.handle_image_wheel(moved_h), None);
}

#[test]
fn media_keyboard_controls_drive_play_seek_volume_and_mute() {
    let (dir, session) = open_workspace();
    fs::write(dir.path().join("clip.wav"), silent_wav(30)).unwrap();
    let path = session.resolve("clip.wav").unwrap();

    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        path,
        true,
        true,
    );
    tab.prefer_silent_audio = true;
    wait_for_idle(&mut tab);
    assert_eq!(tab.kind(), &ResourceKind::Audio);
    assert!(tab.has_active_player());

    let mut tx = Tx::default();
    assert_eq!(
        tab.handle_key_event(&Key::Text(" ".into()).into(), &mut tx),
        KeyOutcome::CONSUMED
    );
    assert!(tab.is_media_playing());
    assert_eq!(
        tab.handle_key_event(&Key::Text(" ".into()).into(), &mut tx),
        KeyOutcome::CONSUMED
    );
    assert!(!tab.is_media_playing());

    tab.handle_key_event(&Key::Right.into(), &mut tx);
    assert!((tab.media_snapshot().position_secs - 5.0).abs() < 0.1);
    let shift_right = KeyEvent {
        key: Key::Right,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    };
    tab.handle_key_event(&shift_right, &mut tx);
    assert!((tab.media_snapshot().position_secs - 20.0).abs() < 0.1);
    tab.handle_key_event(&Key::Left.into(), &mut tx);
    assert!((tab.media_snapshot().position_secs - 15.0).abs() < 0.1);

    tab.handle_key_event(&Key::Down.into(), &mut tx);
    tab.handle_key_event(&Key::Down.into(), &mut tx);
    assert!((tab.media_snapshot().volume - 0.8).abs() < 1e-4);
    tab.handle_key_event(&Key::Up.into(), &mut tx);
    assert!((tab.media_snapshot().volume - 0.9).abs() < 1e-4);
    tab.handle_key_event(&Key::Text("m".into()).into(), &mut tx);
    assert!(tab.media_snapshot().muted);
    tab.handle_key_event(&Key::Text("m".into()).into(), &mut tx);
    assert!(!tab.media_snapshot().muted);

    let cmd_m = KeyEvent {
        key: Key::Text("m".into()),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(tab.handle_key_event(&cmd_m, &mut tx), KeyOutcome::IGNORED);
}

#[test]
fn external_utf8_rewrite_triggers_reopen_as_text_action() {
    let (dir, session) = open_workspace();
    let file = dir.path().join("dynamic.dat");
    fs::write(&file, b"binary\0payload").unwrap();
    let path = session.resolve("dynamic.dat").unwrap();

    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        path.clone(),
        true,
        true,
    );
    wait_for_idle(&mut tab);
    assert_eq!(
        tab.kind(),
        &ResourceKind::Unsupported(UnsupportedReason::Binary(BinaryReason::Nul))
    );
    assert_eq!(tab.take_action(), None);

    fs::write(&file, "# 标题 🙂\n正文内容\n").unwrap();
    tab.refresh();
    wait_for_idle(&mut tab);
    assert_eq!(tab.take_action(), Some(ResourceAction::ReopenAsText(path)));
}

#[test]
fn headless_runtime_renders_and_dispatches_image_audio_and_unsupported_views() {
    struct Host {
        tab: ResourceTabState,
        actions: Vec<ResourceAction>,
    }

    let (dir, session) = open_workspace();
    let png = tiny_png(64, 32, [40, 180, 120, 255]);
    fs::write(dir.path().join("01.png"), &png).unwrap();
    fs::write(dir.path().join("02.png"), &png).unwrap();
    let p1 = session.resolve("01.png").unwrap();
    let p2 = session.resolve("02.png").unwrap();

    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        p1,
        true,
        true,
    );
    wait_for_idle(&mut tab);
    if let Some(img) = &tab.decoded_image {
        let _ = img.wait();
    }

    let mut spec = AppSpec::new(
        "ResourceViewerTest",
        (900.0, 620.0),
        || unreachable!("App::init installs host state"),
        |host: &Host, cx: &mut Cx<Host>| {
            view(
                &host.tab,
                WorkbenchTheme::new(cx.system_dark()),
                |s: &mut Host| &mut s.tab,
                |s: &mut Host, action, _| s.actions.push(action),
            )
        },
    );
    spec.setup = Some(|host: &mut Host, waker| host.tab.install_waker(waker));
    spec.poll = Some(|host: &mut Host, now, tx| host.tab.poll(now, tx));

    let mut rt = App::new(spec)
        .init(move || Host {
            tab,
            actions: Vec::new(),
        })
        .headless_runtime((900.0, 620.0), Env::new(false, 1.0));
    rt.frame(0.0);

    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some(IMAGE_STAGE_KEY))
    );
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some(NEXT_IMAGE_KEY))
    );
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some("preview-controls"))
    );
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some(REVEAL_KEY))
    );

    // The embedded stage owns the only zoom controls. Exercise its actual
    // zoom-in button, which updates the same state as keyboard zoom.
    let controls = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("preview-controls"))
        .unwrap()
        .rect;
    let x = controls[0] + controls[2] / 6.0;
    let y = controls[1] + controls[3] / 2.0;
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
    assert!(rt.state.tab.is_image_zoomed());
    assert!(rt.find("resource-zoom-percent").is_some());
    rt.update(|host, tx| host.tab.fit_image(tx));
    rt.frame(0.016);
    assert!(rt.find("resource-zoom-percent").is_none());

    rt.click(NEXT_IMAGE_KEY);
    rt.frame(0.032);
    assert!(rt.state.actions.contains(&ResourceAction::BrowseImage(p2)));

    rt.click(REVEAL_KEY);
    rt.frame(0.048);
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, ResourceAction::RevealInFileManager(_)))
    );

    // Audio player view + AccessKit labels + Play toggle
    fs::write(dir.path().join("voice.wav"), silent_wav(5)).unwrap();
    let wav_path = session.resolve("voice.wav").unwrap();
    rt.state.tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        wav_path,
        true,
        true,
    );
    rt.state.tab.prefer_silent_audio = true;
    wait_for_idle(&mut rt.state.tab);
    rt.invalidate();
    rt.frame(0.064);

    let audio_els = rt.elements();
    assert!(
        audio_els
            .iter()
            .any(|e| e.key.as_deref() == Some(MEDIA_PLAY_KEY))
    );
    assert!(
        audio_els
            .iter()
            .any(|e| e.key.as_deref() == Some(MEDIA_MUTE_KEY))
    );
    assert!(
        audio_els
            .iter()
            .any(|e| e.key.as_deref() == Some(MEDIA_PROGRESS_KEY))
    );
    assert!(
        audio_els
            .iter()
            .any(|e| e.key.as_deref() == Some(MEDIA_VOLUME_KEY))
    );
    assert!(
        audio_els
            .iter()
            .any(|e| e.label.as_deref().is_some_and(|l| l.contains("voice.wav")))
    );

    rt.click(MEDIA_PLAY_KEY);
    rt.frame(0.100);
    assert!(rt.state.tab.is_media_playing());
    rt.state.tab.pause_media();

    // Unsupported binary view renders localized status card
    fs::write(dir.path().join("blob.bin"), b"\0\xFF").unwrap();
    let bin_path = session.resolve("blob.bin").unwrap();
    rt.state.tab = ResourceTabState::unsupported(
        session.root().to_path_buf(),
        *session.config(),
        bin_path,
        UnsupportedReason::Binary(BinaryReason::Nul),
        true,
        true,
    );
    rt.invalidate();
    rt.frame(0.116);
    let bin_els = rt.elements();
    assert!(
        bin_els
            .iter()
            .any(|e| e.key.as_deref() == Some("resource-status-card"))
    );
}

#[test]
fn poll_reports_change_when_decoded_image_becomes_ready() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("shot.png"),
        tiny_png(8, 6, [12, 180, 96, 255]),
    )
    .unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let path = session.resolve("shot.png").unwrap();
    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        path,
        true,
        true,
    );
    let mut tx = Tx::default();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut reported_ready = false;
    let mut t = 0.0;
    while Instant::now() < deadline {
        t += 0.016;
        let changed = tab.poll(t, &mut tx);
        if tab.kind() == &ResourceKind::Image
            && tab.decoded_image.as_ref().is_some_and(Image::is_ready)
            && (changed || tab.image_ready_reported)
        {
            reported_ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        reported_ready,
        "poll() must signal a repaint once ImageCache finishes decoding"
    );
    assert!(tab.image_ready_reported);
    assert!(
        !tab.poll(t + 0.016, &mut tx),
        "subsequent idle polls must not request redundant repaints"
    );
}

#[test]
fn svg_resource_viewer_rasterizes_with_system_fonts_evicts_on_hide_and_sharpens_on_zoom() {
    const LABELED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="160" viewBox="0 0 320 160">
  <rect width="320" height="160" fill="white"/>
  <text x="20" y="90" font-size="26" fill="#111111" font-family="system-ui, sans-serif">Viewer Diagram</text>
</svg>"##;

    let (dir, session) = open_workspace();
    fs::write(dir.path().join("arch.svg"), LABELED_SVG).unwrap();
    let svg_path = session.resolve("arch.svg").unwrap();

    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        svg_path,
        true,
        true,
    );
    wait_for_idle(&mut tab);
    assert_eq!(tab.kind(), &ResourceKind::Image);
    assert_eq!(tab.status_locale_key(), None);
    assert!(tab.has_loaded_image());
    assert!(
        tab.image_cache.is_none(),
        "SVG resource preview must use system-font svg_raster rather than empty-fontdb ImageCache"
    );
    let initial_px = tab.svg_pixel_size().expect("initial SVG pixels ready");
    let initial_target = tab.svg_raster_px().expect("initial SVG target");
    assert!(initial_px[0] >= 1024);

    // Zooming in past the 25% sharpening threshold triggers an off-thread higher-resolution raster.
    let mut tx = Tx::default();
    tab.zoom_in(&mut tx);
    tab.zoom_in(&mut tx);
    wait_for_idle(&mut tab);
    let zoomed_px = tab.svg_pixel_size().expect("zoomed SVG pixels ready");
    let zoomed_target = tab.svg_raster_px().expect("zoomed SVG target");
    assert!(
        zoomed_target > initial_target && zoomed_px[0] > initial_px[0],
        "expected zoom-in to re-rasterize SVG sharper ({initial_px:?} -> {zoomed_px:?})"
    );

    // Headless Rune runtime renders the SVG pixels element inside the image stage.
    struct Host {
        tab: ResourceTabState,
    }
    let mut spec = AppSpec::new(
        "ResourceViewerSvgTest",
        (900.0, 620.0),
        || unreachable!("App::init installs host state"),
        |host: &Host, cx: &mut Cx<Host>| {
            view(
                &host.tab,
                WorkbenchTheme::new(cx.system_dark()),
                |s: &mut Host| &mut s.tab,
                |_s: &mut Host, _action, _| {},
            )
        },
    );
    spec.setup = Some(|host: &mut Host, waker| host.tab.install_waker(waker));
    spec.poll = Some(|host: &mut Host, now, tx| host.tab.poll(now, tx));

    let mut rt = App::new(spec)
        .init(move || Host { tab })
        .headless_runtime((900.0, 620.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some("resource-image-pixels")),
        "expected SVG resource viewer to mount resource-image-pixels"
    );

    // Hiding the tab evicts the rasterized SVG pixels cleanly.
    rt.state.tab.set_visible(false);
    assert!(!rt.state.tab.has_loaded_image());
    assert_eq!(rt.state.tab.svg_pixel_size(), None);
}

#[test]
fn large_still_images_follow_the_viewport_without_losing_source_size_or_flashing() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("large.png"),
        tiny_png(3072, 5, [14, 88, 192, 255]),
    )
    .unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut tab = ResourceTabState::open(
        session.root().to_path_buf(),
        *session.config(),
        session.resolve("large.png").unwrap(),
        true,
        true,
    );
    let mut tx = Tx::default();
    let mut now = 0.0;
    let mut settle = |tab: &mut ResourceTabState| {
        wait_until(5, 5, "raster upgrade", || {
            tab.poll(now, &mut Tx::default());
            now += 0.016;
            tab.image_ready_reported && tab.pending_raster.is_none()
        });
        assert_eq!(tab.raster_natural_size(), Some([3072.0, 5.0]));
        tab.decoded_image.as_ref().unwrap().size().unwrap()[0]
    };
    tab.set_viewport_size([520.0, 460.0]);
    let small = settle(&mut tab);
    assert!(small < 3072);
    assert_eq!(tab.image_zoom_percent(), 15);
    let old = tab.decoded_image.as_ref().unwrap().id();
    tab.stage_zoom.zoom_by(3.0, &mut tx);
    tab.poll(0.4, &mut tx);
    assert_eq!(old, tab.decoded_image.as_ref().unwrap().id());
    let large = settle(&mut tab);
    assert!(large > small, "{large} <= {small}");
    assert_eq!(tab.image_zoom_percent(), 46);
    tab.fit_image(&mut tx);
    assert_eq!(settle(&mut tab), small);
    tab.zoom_in(&mut tx);
    tab.set_visible(false);
    assert!(tab.pending_raster.is_none() && tab.decoded_image.is_none());
    assert!(tab.image_cache.is_none());
    tab.set_visible(true);
    assert!(settle(&mut tab) < 3072);
}
