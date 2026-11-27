//! Audio and video embeds in exported documents (ADR 0004 §2.7).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_export::{ExportFormat, ExportTheme, prepare_export};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::Value;

/// A minimal RIFF WAVE header: enough for content probing, and silent.
fn wav() -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend(36_u32.to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend(0_u32.to_le_bytes());
    out
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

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

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

fn nodes<'a>(value: &'a Value, tag: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if map.get("t").and_then(Value::as_str) == Some(tag) {
                out.push(value);
            }
            map.values().for_each(|child| nodes(child, tag, out));
        }
        Value::Array(items) => items.iter().for_each(|child| nodes(child, tag, out)),
        _ => {}
    }
}

fn prepare(format: ExportFormat) -> (tempfile::TempDir, pica_export::PreparedExport) {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("媒体 🙂")).unwrap();
    std::fs::write(root.path().join("媒体 🙂/录音 1.wav"), wav()).unwrap();
    std::fs::write(root.path().join("clip.dat"), mp4()).unwrap();
    std::fs::write(root.path().join("fake.mp4"), "plain text").unwrap();
    std::fs::write(root.path().join("pic.png"), PNG).unwrap();
    std::fs::write(root.path().join("scan.tif"), b"II*\0tiff").unwrap();
    let markdown = "![讲座](%E5%AA%92%E4%BD%93%20%F0%9F%99%82/%E5%BD%95%E9%9F%B3%201.wav)\r\n\r\n\
                    - ![演示](clip.dat)\r\n\r\n> ![fake](fake.mp4)\r\n\r\n![p](pic.png)\r\n\r\n![tiff](scan.tif)\r\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let prepared =
        prepare_export(&tree, markdown, root.path(), format, ExportTheme::Light).unwrap();
    (root, prepared)
}

#[test]
fn html_embeds_media_elements_and_copies_the_files() {
    let (_root, prepared) = prepare(ExportFormat::Html);
    let ast = prepared.document().as_value();
    let mut raw = Vec::new();
    nodes(ast, "RawInline", &mut raw);
    let html: Vec<&str> = raw
        .iter()
        .map(|node| node["c"][1].as_str().unwrap())
        .collect();
    assert_eq!(html.len(), 2, "{html:?}");
    assert!(html[0].starts_with("<audio controls"), "{html:?}");
    assert!(html[0].contains(">讲座</audio>"));
    assert!(html[1].starts_with("<video controls"), "{html:?}");
    let src = html[0]
        .split("src=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert_eq!(
        std::fs::read(prepared.resource_paths()[0].join(src)).unwrap(),
        wav()
    );
    // Anything that is not audio or video is copied as an image, including
    // formats the sniffer does not know (here a TIFF header).
    let mut images = Vec::new();
    nodes(ast, "Image", &mut images);
    assert_eq!(images.len(), 3, "png, tiff and the text file stay images");
    let tiff = images
        .iter()
        .find(|image| image["c"][1][0]["c"] == "tiff")
        .expect("the tiff image");
    let copied = tiff["c"][2][0].as_str().unwrap();
    assert_eq!(
        std::fs::read(prepared.resource_paths()[0].join(copied)).unwrap(),
        b"II*\0tiff"
    );
}

#[test]
fn compiled_and_source_formats_link_to_the_original_path() {
    for format in [
        ExportFormat::Docx,
        ExportFormat::Pdf,
        ExportFormat::Latex,
        ExportFormat::Markdown,
    ] {
        let (_root, prepared) = prepare(format);
        let ast = prepared.document().as_value();
        let mut raw = Vec::new();
        nodes(ast, "RawInline", &mut raw);
        assert!(raw.is_empty(), "{format:?}");
        let mut links = Vec::new();
        nodes(ast, "Link", &mut links);
        let targets: Vec<&str> = links
            .iter()
            .map(|l| l["c"][2][0].as_str().unwrap())
            .collect();
        assert_eq!(
            targets,
            [
                "%E5%AA%92%E4%BD%93%20%F0%9F%99%82/%E5%BD%95%E9%9F%B3%201.wav",
                "clip.dat"
            ],
            "{format:?}"
        );
    }
}

#[test]
fn media_outside_the_document_directory_is_never_read() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("doc");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(outer.path().join("secret.wav"), wav()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outer.path().join("secret.wav"), root.join("link.wav")).unwrap();
    let markdown = "![up](../secret.wav)\n\n![link](link.wav)\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let prepared = prepare_export(
        &tree,
        markdown,
        &root,
        ExportFormat::Html,
        ExportTheme::Light,
    )
    .unwrap();
    let mut raw = Vec::new();
    nodes(prepared.document().as_value(), "RawInline", &mut raw);
    assert!(raw.is_empty());
    let mut images = Vec::new();
    nodes(prepared.document().as_value(), "Image", &mut images);
    assert!(images.is_empty(), "no unsafe image target survives");
    let mut text = Vec::new();
    nodes(prepared.document().as_value(), "Str", &mut text);
    let labels: Vec<&str> = text
        .iter()
        .map(|text| text["c"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        ["up", "link"],
        "unsafe media keeps readable alt text without a target: {}",
        prepared.document().as_value()
    );
}
