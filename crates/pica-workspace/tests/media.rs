//! Content probing and the `media_mismatch` diagnostic (ADR 0004).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use pica_markdown::DiagnosticCode;
use pica_media::{Container, MediaKind, probe_bytes};
use pica_workspace::{MediaProbeError, MediaProber, WorkspaceConfig, WorkspaceSession};

/// A 100 ms silent 8 kHz mono 8-bit PCM WAV.
fn wav() -> Vec<u8> {
    let data = vec![0x80_u8; 800];
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(8000_u32.to_le_bytes());
    out.extend(8000_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(8_u16.to_le_bytes());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

/// A tiny ISO BMFF file whose single track has `handler` and sample entry `codec`.
fn iso_bmff(brand: &[u8; 4], handler: &[u8; 4], codec: &[u8; 4]) -> Vec<u8> {
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(handler);
    hdlr.extend([0_u8; 12]);
    let mut stsd = vec![0_u8; 4];
    stsd.extend(1_u32.to_be_bytes());
    stsd.extend(boxed(codec, &[0_u8; 8]));
    let stbl = boxed(b"stbl", &boxed(b"stsd", &stsd));
    let minf = boxed(b"minf", &stbl);
    let mdia = boxed(b"mdia", &[boxed(b"hdlr", &hdlr), minf].concat());
    let moov = boxed(b"moov", &boxed(b"trak", &mdia));
    let mut ftyp = brand.to_vec();
    ftyp.extend([0_u8; 4]);
    ftyp.extend(brand);
    [boxed(b"ftyp", &ftyp), boxed(b"free", &[0; 32]), moov].concat()
}

fn png() -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    out.extend([0_u8; 24]);
    out
}

#[test]
fn containers_are_recognised_from_content() {
    let probe = probe_bytes(&wav()).unwrap();
    assert_eq!(
        (probe.kind, probe.container),
        (MediaKind::Audio, Container::Wav)
    );

    let video = probe_bytes(&iso_bmff(b"isom", b"vide", b"avc1")).unwrap();
    assert_eq!(
        (video.kind, video.container),
        (MediaKind::Video, Container::IsoBmff)
    );
    assert_eq!(video.codecs, ["avc1"]);

    let audio = probe_bytes(&iso_bmff(b"M4A ", b"soun", b"mp4a")).unwrap();
    assert_eq!(audio.kind, MediaKind::Audio);
    assert_eq!(audio.codecs, ["mp4a"]);

    assert_eq!(probe_bytes(&png()).unwrap().kind, MediaKind::Image);
    assert_eq!(
        probe_bytes(b"ID3\x04\0\0\0\0\0\x10rest").unwrap().container,
        Container::MpegAudio
    );
    assert_eq!(
        probe_bytes(b"fLaC\0\0\0\x22").unwrap().container,
        Container::Flac
    );
    assert_eq!(
        probe_bytes(b"<?xml version=\"1.0\"?><svg xmlns=\"x\"/>")
            .unwrap()
            .container,
        Container::Svg
    );
    let webm = [&[0x1A, 0x45, 0xDF, 0xA3][..], b"\x42\x82\x84webm"].concat();
    assert_eq!(probe_bytes(&webm).unwrap().codecs, ["webm"]);
    let mut ogg = b"OggS\0\x02".to_vec();
    ogg.extend([0_u8; 20]);
    ogg.push(1);
    ogg.push(19);
    ogg.extend(b"\x01vorbis");
    assert_eq!(probe_bytes(&ogg).unwrap().codecs, ["vorbis"]);
}

#[test]
fn text_garbage_and_truncated_containers_are_unrecognised() {
    for bytes in [
        &b"just some notes\n"[..],
        b"",
        b"\0\0\0\0\0\0\0\0\0\0\0\0",
        b"RIFF\x04\0\0\0AVI ",
        b"\0\0\0\x18ftypisom\0\0\0\0isom",
    ] {
        assert_eq!(probe_bytes(bytes), None, "{bytes:?}");
    }
    // A moov that claims more bytes than the file holds.
    let mut cut = iso_bmff(b"isom", b"vide", b"avc1");
    cut.truncate(cut.len() - 10);
    assert_eq!(probe_bytes(&cut), None);
    // A file with only a metadata track is not media.
    assert_eq!(probe_bytes(&iso_bmff(b"isom", b"meta", b"mett")), None);
}

fn workspace(root: &Path) -> (WorkspaceSession, MediaProber) {
    let session = WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap();
    let prober = session.media_prober();
    (session, prober)
}

#[test]
fn the_extension_never_decides() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fake.mp4"), "this is text, not video").unwrap();
    std::fs::write(dir.path().join("disguised.png"), wav()).unwrap();
    std::fs::write(dir.path().join("音频 🙂.bin"), wav()).unwrap();
    let (session, prober) = workspace(dir.path());
    let probe = |name: &str| prober.probe(&session.resolve(name).unwrap());
    assert_eq!(probe("fake.mp4"), Err(MediaProbeError::Unrecognised));
    assert_eq!(probe("disguised.png").unwrap().probe.kind, MediaKind::Audio);
    assert_eq!(
        probe("音频 🙂.bin").unwrap().probe.container,
        Container::Wav
    );
    assert_eq!(probe("absent.wav"), Err(MediaProbeError::Missing));
}

#[test]
fn hidden_directories_and_links_out_of_the_workspace_are_unsafe() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("ws");
    std::fs::create_dir_all(root.join(".secret")).unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join(".secret/a.wav"), wav()).unwrap();
    std::fs::write(outer.path().join("outside.wav"), wav()).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outer.path().join("outside.wav"), root.join("link.wav"))
            .unwrap();
        std::os::unix::fs::symlink(outer.path(), root.join("sub/up")).unwrap();
    }
    std::fs::create_dir_all(root.join("dir.wav")).unwrap();
    let (session, prober) = workspace(&root);
    let probe = |name: &str| prober.probe(&session.resolve(name).unwrap());
    assert_eq!(probe(".secret/a.wav"), Err(MediaProbeError::Unsafe));
    assert_eq!(probe("dir.wav"), Err(MediaProbeError::NotAFile));
    #[cfg(unix)]
    {
        // The sandbox refuses both spellings before probing can read a byte.
        assert!(session.resolve("link.wav").is_err());
        assert!(session.resolve("sub/up/outside.wav").is_err());
    }
}

fn diagnose(root: &Path, source: &str) -> Vec<(String, String)> {
    std::fs::write(root.join("note.md"), source).unwrap();
    let mut session = WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap();
    let id = session
        .open_document(&session.resolve("note.md").unwrap())
        .unwrap();
    let report = session.analysis_snapshot(id).unwrap().check();
    report
        .diagnostics
        .iter()
        .filter(|d| d.code == DiagnosticCode::Vmd203)
        .map(|d| {
            let issue = d
                .args
                .iter()
                .find(|(key, _)| key == "issue")
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            (issue, d.fallback_message.clone())
        })
        .collect()
}

#[test]
fn a_mismatched_embed_has_exactly_one_non_cascading_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fake.mp4"), "not a video").unwrap();
    std::fs::write(
        dir.path().join("录音 🙂.m4a"),
        iso_bmff(b"M4A ", b"soun", b"mp4a"),
    )
    .unwrap();
    std::fs::write(dir.path().join("ok.wav"), wav()).unwrap();
    let source = concat!(
        "![bad](fake.mp4)\r\n\r\n",
        "![good](%E5%BD%95%E9%9F%B3%20%F0%9F%99%82.m4a)\r\n\r\n",
        "- ![in list](ok.wav)\r\n- ![bad in list](fake.mp4)\r\n\r\n",
        "> ![in quote](ok.wav)\r\n\r\n",
        "[plain link](fake.mp4)\r\n",
    );
    let found = diagnose(dir.path(), source);
    // The two embeds of fake.mp4; the plain link and recognised media are quiet.
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|(issue, _)| issue == "media_mismatch"));
}

#[test]
fn missing_embeds_keep_their_own_diagnostic_not_a_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let found = diagnose(dir.path(), "![gone](nope.mp4)\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "missing");
}

#[test]
fn unchanged_files_are_served_from_the_probe_cache_and_changes_are_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.wav");
    std::fs::write(&path, wav()).unwrap();
    let (session, prober) = workspace(dir.path());
    let target = session.resolve("a.wav").unwrap();
    assert_eq!(prober.probe(&target).unwrap().probe.kind, MediaKind::Audio);

    // Same length and same mtime: the cached result is served (the documented
    // freshness limit), which proves the file is not read again.
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let same_length = vec![b'x'; wav().len()];
    std::fs::write(&path, &same_length).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(prober.probe(&target).unwrap().probe.kind, MediaKind::Audio);

    // A different length is a different version and is probed again.
    std::fs::write(&path, b"plain text").unwrap();
    assert_eq!(prober.probe(&target), Err(MediaProbeError::Unrecognised));
}
