//! Content-based standalone resource classification and safe source fallback.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_media::{Container, MediaKind};
#[cfg(unix)]
use pica_workspace::MediaProbeError;
use pica_workspace::{
    BinaryReason, MAX_RESOURCE_TEXT_BYTES, ResourceClass, WorkspaceConfig, WorkspaceSession,
};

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

fn png() -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    out.extend([0_u8; 24]);
    out
}

#[test]
fn content_not_the_extension_selects_media_or_source() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("声音 🙂.bin"), wav()).unwrap();
    std::fs::write(dir.path().join("伪装.mp4"), "plain UTF-8 text\n").unwrap();
    std::fs::write(dir.path().join("视频.png"), wav()).unwrap();
    std::fs::write(dir.path().join("图像.mp4"), png()).unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let classifier = session.resource_classifier();

    let audio = classifier
        .classify(&session.resolve("声音 🙂.bin").unwrap())
        .unwrap();
    assert!(
        matches!(audio.class, ResourceClass::Audio(ref probe) if probe.container == Container::Wav)
    );
    assert!(audio.is_current());
    let text = classifier
        .classify(&session.resolve("伪装.mp4").unwrap())
        .unwrap();
    assert!(matches!(text.class, ResourceClass::Text(_)));
    let disguised = classifier
        .classify(&session.resolve("视频.png").unwrap())
        .unwrap();
    assert!(matches!(disguised.class, ResourceClass::Audio(_)));
    let image = classifier
        .classify(&session.resolve("图像.mp4").unwrap())
        .unwrap();
    assert!(
        matches!(image.class, ResourceClass::Image(ref probe) if probe.kind == MediaKind::Image)
    );
}

#[test]
fn source_is_fully_decoded_before_it_reaches_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let source = "\u{feff}标题 🙂 e\u{301}\r\n第二行\r\n";
    std::fs::write(dir.path().join("笔记.txt"), source.as_bytes()).unwrap();
    let mut session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let classified = session
        .resource_classifier()
        .classify(&session.resolve("笔记.txt").unwrap())
        .unwrap();
    let ResourceClass::Text(loaded) = classified.class else {
        panic!("UTF-8 text must use the source route");
    };
    let id = session.finish_open(*loaded).unwrap();
    assert_eq!(
        session.document(id).unwrap().text().to_string(),
        source.trim_start_matches('\u{feff}')
    );
    assert!(session.save_document(id).is_ok());
    assert_eq!(
        std::fs::read(dir.path().join("笔记.txt")).unwrap(),
        source.as_bytes()
    );
}

#[test]
fn empty_text_is_source_but_late_nul_and_invalid_utf8_are_binary() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("empty.log"), b"").unwrap();
    let mut late_nul = vec![b'a'; 65_536];
    late_nul.push(0);
    std::fs::write(dir.path().join("late-nul.txt"), late_nul).unwrap();
    let mut invalid = vec![b'a'; 65_536];
    invalid.extend([0xf0, 0x28, 0x8c, 0x28]);
    std::fs::write(dir.path().join("invalid.dat"), invalid).unwrap();
    let mut split = vec![b'a'; 65_535];
    split.extend("🙂".as_bytes());
    std::fs::write(dir.path().join("split-unicode.txt"), split).unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let classifier = session.resource_classifier();
    let classify = |name: &str| {
        classifier
            .classify(&session.resolve(name).unwrap())
            .unwrap()
            .class
    };
    assert!(matches!(classify("empty.log"), ResourceClass::Text(_)));
    assert!(matches!(
        classify("late-nul.txt"),
        ResourceClass::Binary(BinaryReason::Nul)
    ));
    assert!(matches!(
        classify("invalid.dat"),
        ResourceClass::Binary(BinaryReason::InvalidUtf8)
    ));
    assert!(matches!(
        classify("split-unicode.txt"),
        ResourceClass::Text(_)
    ));
}

#[test]
fn oversized_text_is_rejected_before_a_full_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("huge.txt")).unwrap();
    file.set_len(MAX_RESOURCE_TEXT_BYTES + 1).unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let classified = session
        .resource_classifier()
        .classify(&session.resolve("huge.txt").unwrap())
        .unwrap();
    assert!(matches!(
        classified.class,
        ResourceClass::Binary(BinaryReason::TooLarge)
    ));
}

#[test]
fn hidden_and_escaping_paths_never_reach_the_content_reader() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("workspace");
    std::fs::create_dir_all(root.join(".hidden")).unwrap();
    std::fs::write(root.join(".hidden/secret.txt"), "secret").unwrap();
    std::fs::write(outer.path().join("outside.txt"), "outside").unwrap();
    let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
    assert!(
        session
            .resource_classifier()
            .classify(&session.resolve(".hidden/secret.txt").unwrap())
            .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outer.path().join("outside.txt"), root.join("escape.txt"))
            .unwrap();
        assert!(session.resolve("escape.txt").is_err());
    }
}

#[cfg(unix)]
#[test]
fn special_files_are_rejected_before_the_content_reader() {
    let dir = tempfile::tempdir().unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("socket.wav")).unwrap();
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    assert!(matches!(
        session
            .resource_classifier()
            .classify(&session.resolve("socket.wav").unwrap()),
        Err(MediaProbeError::NotAFile)
    ));
}

#[test]
fn explicit_open_ignores_git_visibility_and_keeps_path_checks() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join(".gitignore"), "ignored/\n").unwrap();
    for folder in ["ignored", ".hidden", ".git", ".pica-state"] {
        std::fs::create_dir(root.path().join(folder)).unwrap();
        std::fs::write(root.path().join(folder).join("文本 🙂.txt"), "hello").unwrap();
    }
    let session = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    let classifier = session.resource_classifier();
    let ignored = session.resolve("ignored/文本 🙂.txt").unwrap();
    assert!(!session.is_listed(&ignored).unwrap());
    assert!(classifier.classify(&ignored).is_err());
    assert!(matches!(
        classifier.classify_explicit(&ignored).unwrap().class,
        ResourceClass::Text(_)
    ));
    for name in [
        ".hidden/文本 🙂.txt",
        ".git/文本 🙂.txt",
        ".pica-state/文本 🙂.txt",
        "missing.txt",
    ] {
        let path = session.resolve(name).unwrap();
        assert!(!session.is_explicit_open_target(&path).unwrap());
        assert!(classifier.classify_explicit(&path).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            root.path().join(".git/文本 🙂.txt"),
            root.path().join("alias.txt"),
        )
        .unwrap();
        let alias = session.resolve("alias.txt").unwrap();
        assert!(!session.is_explicit_open_target(&alias).unwrap());
        assert!(classifier.classify_explicit(&alias).is_err());
    }
}
