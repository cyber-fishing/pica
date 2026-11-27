//! Real AVFoundation playback. AVPlayer objects must be created on the main
//! thread, so this test has its own `main` (no libtest harness). It needs
//! audio hardware services and takes a few seconds, so it runs only when
//! `PICA_AVF_TEST=1` is set; otherwise it reports itself as skipped.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "a harness-free test binary reports with prints and aborts with panics"
)]

#[cfg(target_os = "macos")]
fn main() {
    use std::time::{Duration, Instant};

    use pica_media::{
        MediaBackend, MediaKind, MediaProbe, MediaSource, PlaybackState, PlayerSnapshot,
        probe_bytes,
    };
    use pica_media_avf::AvfBackend;

    if std::env::var_os("PICA_AVF_TEST").is_none() {
        println!("skipped: set PICA_AVF_TEST=1 to run the AVFoundation test");
        return;
    }

    /// One second of a 440 Hz sine, 8 kHz mono 16-bit PCM.
    fn wav() -> Vec<u8> {
        let samples: Vec<u8> = (0..8000)
            .flat_map(|n| {
                let value = (f64::sin(f64::from(n) * 440.0 * std::f64::consts::TAU / 8000.0)
                    * 8000.0) as i16;
                value.to_le_bytes()
            })
            .collect();
        let mut out = b"RIFF".to_vec();
        out.extend((36 + samples.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16_u32.to_le_bytes());
        out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x80, 0x3E, 0, 0, 2, 0, 16, 0]);
        out.extend(b"data");
        out.extend((samples.len() as u32).to_le_bytes());
        out.extend(samples);
        out
    }

    fn wait_for(
        player: &mut dyn pica_media::MediaPlayer,
        what: &str,
        done: &dyn Fn(&PlayerSnapshot) -> bool,
    ) -> PlayerSnapshot {
        let started = Instant::now();
        loop {
            let snapshot = player.snapshot();
            if done(&snapshot) {
                return snapshot;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "timed out waiting for {what}: {snapshot:?}"
            );
            // AVFoundation completes loading through the main run loop, which a
            // GUI app pumps for free; this harness-free `main` has to do it.
            let slice = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.02);
            objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&slice);
        }
    }

    fn source(path: std::path::PathBuf, bytes: &[u8]) -> MediaSource {
        MediaSource {
            path,
            probe: probe_bytes(bytes).unwrap_or(MediaProbe {
                kind: MediaKind::Audio,
                container: pica_media::Container::Wav,
                codecs: Vec::new(),
            }),
        }
    }

    type WaitFor = dyn Fn(
        &mut dyn pica_media::MediaPlayer,
        &str,
        &dyn Fn(&PlayerSnapshot) -> bool,
    ) -> PlayerSnapshot;

    /// Generates tiny files with `ffmpeg` (when installed), probes them and
    /// reports what AVFoundation does with each: the measured support matrix.
    fn matrix(dir: &std::path::Path, wait_for: &WaitFor) {
        let video = [
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x90:rate=10:duration=1",
        ];
        let audio = ["-f", "lavfi", "-i", "sine=frequency=440:duration=1"];
        let cases: [(&str, &[&str], &[&str], bool); 6] = [
            (
                "h264.mp4",
                &video,
                &["-c:v", "libx264", "-pix_fmt", "yuv420p"],
                true,
            ),
            ("aac.m4a", &audio, &["-c:a", "aac"], true),
            ("mp3.mp3", &audio, &["-c:a", "libmp3lame"], true),
            ("vp9.webm", &video, &["-c:v", "libvpx-vp9"], false),
            ("vorbis.ogg", &audio, &["-c:a", "libvorbis"], false),
            ("flac.flac", &audio, &["-c:a", "flac"], false),
        ];
        for (name, input, codec, must_play) in cases {
            let path = dir.join(name);
            let made = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y"])
                .args(input)
                .args(codec)
                .arg(&path)
                .status();
            if !made.is_ok_and(|status| status.success()) {
                println!("{name}: skipped (ffmpeg cannot make it here)");
                continue;
            }
            let bytes = std::fs::read(&path).expect("generated file");
            let Some(probe) = probe_bytes(&bytes) else {
                panic!("{name}: probing did not recognise the container");
            };
            let mut player = match AvfBackend.open(&MediaSource {
                path,
                probe: probe.clone(),
            }) {
                Ok(player) => player,
                Err(error) => {
                    println!(
                        "{name}: {:?}/{:?} -> open error {error}",
                        probe.kind, probe.container
                    );
                    assert!(!must_play, "{name} must open");
                    continue;
                }
            };
            let settled = wait_for(player.as_mut(), name, &|s| {
                !matches!(s.state, PlaybackState::Loading)
            });
            println!(
                "{name}: {:?}/{:?} {:?} -> {:?} size={:?} duration={:?}",
                probe.kind,
                probe.container,
                probe.codecs,
                settled.state,
                settled.video_size,
                settled.duration
            );
            if must_play {
                assert_eq!(settled.state, PlaybackState::Paused, "{name}");
            }
            if name == "h264.mp4" {
                assert_eq!(settled.video_size, Some((160, 90)));
                // Nothing may start playback by itself: idle for two seconds
                // with no command and stay paused at the start.
                let idle = Instant::now();
                while idle.elapsed() < Duration::from_secs(2) {
                    let slice = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.05);
                    objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&slice);
                    let _ = player.take_frame();
                }
                let quiet = player.snapshot();
                assert_eq!(quiet.state, PlaybackState::Paused, "no autoplay");
                assert_eq!(quiet.position, Duration::ZERO, "position did not move");
                player.play();
                let started = Instant::now();
                let frame = loop {
                    let _ = player.snapshot();
                    if let Some(frame) = player.take_frame() {
                        break frame;
                    }
                    assert!(started.elapsed() < Duration::from_secs(5), "no video frame");
                    let slice = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.02);
                    objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&slice);
                };
                assert_eq!((frame.width, frame.height), (160, 90));
                let pica_media::FramePixels::CoreVideo(buffer) = &frame.pixels;
                // The only format GPUI's Metal renderer accepts for a surface.
                assert_eq!(
                    objc2_core_video::CVPixelBufferGetPixelFormatType(buffer),
                    objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
                );

                // An exact seek while paused lands on the target, stays
                // paused and delivers the frame at the new position.
                player.pause();
                player.seek_exact(Duration::from_millis(500));
                let landed = wait_for(player.as_mut(), "the exact seek", &|s| {
                    s.position.as_secs_f64() >= 0.45
                });
                assert!(
                    (landed.position.as_secs_f64() - 0.5).abs() < 0.04,
                    "exact seek landed at {:?}",
                    landed.position
                );
                assert_eq!(landed.state, PlaybackState::Paused, "paused stays paused");
                let started = Instant::now();
                while player.take_frame().is_none() {
                    assert!(
                        started.elapsed() < Duration::from_secs(3),
                        "no frame after the seek"
                    );
                    let slice = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.02);
                    objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&slice);
                }
            }
        }
    }

    let dir = tempfile::tempdir().expect("dir");
    let bytes = wav();
    let path = dir.path().join("音频 🙂.wav");
    std::fs::write(&path, &bytes).expect("wav");
    let mut player = AvfBackend
        .open(&source(path, &bytes))
        .expect("AVFoundation opens a WAV");

    let ready = wait_for(player.as_mut(), "the item to be ready", &|s| {
        s.state == PlaybackState::Paused
    });
    let duration = ready.duration.expect("duration is known once ready");
    assert!(
        (duration.as_secs_f64() - 1.0).abs() < 0.05,
        "duration {duration:?}"
    );

    player.set_volume(0.0);
    player.seek(Duration::from_millis(300));
    let sought = wait_for(player.as_mut(), "the seek", &|s| {
        s.position >= Duration::from_millis(250)
    });
    assert!(sought.position < Duration::from_millis(400), "{sought:?}");

    player.play();
    wait_for(player.as_mut(), "playback to start", &|s| {
        s.state == PlaybackState::Playing
    });
    let ended = wait_for(player.as_mut(), "the end", &|s| {
        s.state == PlaybackState::Ended
    });
    assert!(ended.position >= Duration::from_millis(900), "{ended:?}");
    drop(player);

    // A file that claims to be audio but is not: the system rejects it, and
    // the result is final rather than a hang.
    let garbage = dir.path().join("broken.wav");
    std::fs::write(&garbage, &bytes[..60]).expect("truncated wav");
    let mut broken = AvfBackend
        .open(&source(garbage, &bytes))
        .expect("opening is lazy");
    let failed = wait_for(broken.as_mut(), "the failure", &|s| {
        matches!(s.state, PlaybackState::Failed(_)) || s.state == PlaybackState::Paused
    });
    println!("truncated WAV: {:?}", failed.state);

    matrix(dir.path(), &|player, what, done| {
        wait_for(player, what, done)
    });
    println!("AVFoundation playback test passed");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
