//! Task-scoped Mermaid, theme and local-image resources.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_export::{ExportFormat, ExportTheme, prepare_export};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::Value;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8, 0xFF, 0xFF, 0x3F,
    0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn image_urls(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if map.get("t").and_then(Value::as_str) == Some("Image") {
                out.push(value["c"][2][0].as_str().unwrap().to_owned());
            }
            map.values().for_each(|child| image_urls(child, out));
        }
        Value::Array(items) => items.iter().for_each(|child| image_urls(child, out)),
        _ => {}
    }
}

#[test]
fn html_prepares_svg_dark_css_and_only_contained_materialized_images() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.png"), PNG).unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("图片")).unwrap();
    std::fs::write(root.path().join("图片/封面 🙂.png"), PNG).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("secret.png"),
        root.path().join("escape.png"),
    )
    .unwrap();
    let markdown = "# 标题\n\n```mermaid\ngraph TD; A[开始]-->B[结束]\n```\n\n\
                    ![ok](%E5%9B%BE%E7%89%87/%E5%B0%81%E9%9D%A2%20%F0%9F%99%82.png)\n\
                    ![remote](https://127.0.0.1/private.png) ![up](../secret.png) ![link](escape.png)\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let prepared = prepare_export(
        &tree,
        markdown,
        root.path(),
        ExportFormat::Html,
        ExportTheme::Dark,
    )
    .unwrap();
    let mut urls = Vec::new();
    image_urls(prepared.document().as_value(), &mut urls);
    assert_eq!(
        urls,
        [
            ".pica-generated/mermaid-0.svg",
            ".pica-generated/image-0.png"
        ]
    );
    let assets = prepared.resource_paths()[0].clone();
    let svg = std::fs::read_to_string(assets.join(&urls[0])).unwrap();
    assert!(svg.contains("<svg"), "{svg}");
    assert_eq!(std::fs::read(assets.join(&urls[1])).unwrap(), PNG);
    let css = std::fs::read_to_string(&prepared.stylesheets()[0]).unwrap();
    assert!(css.contains("color-scheme:dark"), "{css}");
    assert!(css.contains(".callout"), "{css}");
    let ast = prepared.document().to_json();
    assert!(!ast.contains("127.0.0.1"), "{ast}");
    assert!(!ast.contains("../secret"), "{ast}");
    drop(prepared);
    assert!(!assets.exists(), "dropping the task removes its assets");
}

#[test]
fn docx_prepares_a_two_times_png_and_invalid_mermaid_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let markdown = "```mermaid\ngraph TD; A-->B\n```\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let prepared = prepare_export(
        &tree,
        markdown,
        root.path(),
        ExportFormat::Docx,
        ExportTheme::Light,
    )
    .unwrap();
    let path = prepared.resource_paths()[0].join(".pica-generated/mermaid-0.png");
    let png = std::fs::read(path).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert!(width >= 2 && height >= 2, "{width} x {height}");

    let invalid = "```mermaid\nthis is not a diagram\n```\n";
    let tree = SyntaxTree::parse(invalid, DialectFlags::pica());
    let error = prepare_export(
        &tree,
        invalid,
        root.path(),
        ExportFormat::Html,
        ExportTheme::Light,
    )
    .unwrap_err();
    assert!(matches!(
        error,
        pica_export::ExportError::Mermaid { index: 0, .. }
    ));
}

#[test]
fn source_formats_never_reference_temporary_assets() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("local.png"), PNG).unwrap();
    let markdown = "![local](local.png) ![remote](https://127.0.0.1/private.png)\n\n\
                    ```mermaid\ngraph TD; A-->B\n```\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    for format in [
        ExportFormat::Latex,
        ExportFormat::Typst,
        ExportFormat::Plain,
        ExportFormat::Markdown,
    ] {
        let prepared =
            prepare_export(&tree, markdown, root.path(), format, ExportTheme::Light).unwrap();
        let ast = prepared.document().to_json();
        assert!(
            ast.contains("CodeBlock") && ast.contains("graph TD;"),
            "{format:?}: {ast}"
        );
        assert!(ast.contains("local.png"), "{format:?}: {ast}");
        assert!(!ast.contains("127.0.0.1"), "{format:?}: {ast}");
        assert!(!ast.contains(".pica-generated"), "{format:?}: {ast}");
        assert!(prepared.resource_paths().is_empty(), "{format:?}");
        assert!(prepared.stylesheets().is_empty(), "{format:?}");
    }
}

#[test]
fn raw_html_images_are_staged_like_markdown_images_and_everything_else_is_dropped() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.png"), PNG).unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("图片")).unwrap();
    std::fs::write(root.path().join("图片/封面 🙂.png"), PNG).unwrap();
    let absolute = outside.path().join("secret.png");
    let markdown = format!(
        "<img src=\"图片/封面 🙂.png\" alt=\"ok\">\n\n\
         <img src=\"{}\" alt=\"ABS\">\n\n\
         <img src=\"../secret.png\" alt=\"UP\">\n\n\
         <img src=\"file:///etc/passwd\" alt=\"FILE\">\n\n\
         <img src=\"https://127.0.0.1/p.png\" srcset=\"http://127.0.0.1/q.png 2x\" alt=\"REMOTE\">\n\n\
         text <img src=\"http://127.0.0.1/inline.png\" alt=\"INLINE\"> end\n",
        absolute.display()
    );
    let tree = SyntaxTree::parse(&markdown, DialectFlags::pica());
    for format in [ExportFormat::Html, ExportFormat::Epub, ExportFormat::Docx] {
        let prepared = prepare_export(
            &tree,
            markdown.as_str(),
            root.path(),
            format,
            ExportTheme::Light,
        )
        .unwrap();
        let ast = prepared.document().to_json();
        for forbidden in [
            "127.0.0.1",
            "secret",
            "passwd",
            "srcset",
            root.path().to_str().unwrap(),
        ] {
            assert!(!ast.contains(forbidden), "{format:?} {forbidden}: {ast}");
        }
        for alt in ["ABS", "UP", "FILE", "REMOTE", "INLINE"] {
            assert!(
                ast.contains(alt),
                "{format:?} keeps the alt text {alt}: {ast}"
            );
        }
        assert!(
            ast.contains(".pica-generated/image-0.png"),
            "{format:?}: {ast}"
        );
        let assets = prepared.resource_paths()[0].join(".pica-generated/image-0.png");
        assert_eq!(std::fs::read(assets).unwrap(), PNG);
    }
}
