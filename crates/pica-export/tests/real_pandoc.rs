//! End-to-end export through a real pandoc.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use pica_export::{
    AstOptions, ExportFormat, ExportRequest, PandocLocator, probe, run_export, to_pandoc,
};
use pica_markdown::{DialectFlags, SyntaxTree};

#[test]
#[ignore = "requires pandoc 3.x on PATH"]
fn markdown_to_html_through_real_pandoc() {
    let markdown = "---\ntitle: Real\n---\n\n# Heading\n\nSome *emphasis* and $x^2$.\n\n\
                    | a | b |\n|---|--:|\n| 1 | 2 |\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let document = to_pandoc(&tree, markdown, &AstOptions::default());

    let path = PandocLocator::default().locate().unwrap();
    let pandoc = probe(&path, Duration::from_secs(10)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    run_export(
        &pandoc,
        &ExportRequest {
            document: &document,
            format: ExportFormat::Html,
            output: &output,
            standalone: true,
            resource_paths: &[],
            pdf_engine: None,
            metadata: &[],
            timeout: Duration::from_secs(60),
            cancel: None,
        },
    )
    .unwrap();

    let html = std::fs::read_to_string(&output).unwrap();
    assert!(html.contains("<title>Real</title>"), "{html}");
    assert!(html.contains("<h1 id=\"heading\">Heading</h1>"), "{html}");
    assert!(html.contains("<em>emphasis</em>"), "{html}");
    assert!(html.contains("<table"), "{html}");
    assert!(html.contains("<td"), "{html}");
    // Pandoc 3.14 writes inline math as MathML by default; older 3.x releases
    // wrap the TeX source in a `math inline` span.
    assert!(
        html.contains("<math display=\"inline\"") || html.contains("class=\"math inline\""),
        "{html}"
    );
    assert!(html.contains("x^2"), "{html}");
}

/// A 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8, 0xFF, 0xFF, 0x3F,
    0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Exports `markdown` to DOCX with `dir` as the resource path and returns
/// whether the file contains embedded media.
fn docx_embeds_media(markdown: &str, dir: &std::path::Path) -> bool {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let document = to_pandoc(&tree, markdown, &AstOptions::default());
    let path = PandocLocator::default().locate().unwrap();
    let pandoc = probe(&path, Duration::from_secs(10)).unwrap();
    let output = dir.join("out.docx");
    run_export(
        &pandoc,
        &ExportRequest {
            document: &document,
            format: ExportFormat::Docx,
            output: &output,
            standalone: true,
            resource_paths: &[dir.to_path_buf()],
            pdf_engine: None,
            metadata: &[],
            timeout: Duration::from_secs(60),
            cancel: None,
        },
    )
    .unwrap();
    // File names in a zip archive are stored uncompressed.
    let bytes = std::fs::read(&output).unwrap();
    bytes.windows(11).any(|window| window == b"word/media/")
}

#[test]
#[ignore = "requires pandoc 3.x on PATH"]
fn docx_embeds_an_allowed_relative_image_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.png"), PNG).unwrap();
    std::fs::write(dir.path().join("secret.txt"), "top secret").unwrap();
    assert!(docx_embeds_media("![ok](a.png)\n", dir.path()));

    let secret = dir.path().join("secret.txt");
    let hostile = format!(
        "![a]({}) ![b](../../../../../../../../etc/hosts) ![c](http://127.0.0.1:9/ssrf.png) \
         ![d](%2e%2e/a.png)\n",
        secret.display()
    );
    assert!(!docx_embeds_media(&hostile, dir.path()));
}
