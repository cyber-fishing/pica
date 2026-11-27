//! End-to-end export through a real pandoc.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use pica_export::{
    AstOptions, ExportFormat, ExportRequest, ExportTheme, PandocLocator, prepare_export, probe,
    run_export, to_pandoc,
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
            stylesheets: &[],
            embed_resources: false,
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
        (html.contains("<math display=\"inline\"")
            && html.contains("<msup>")
            && html.contains("<mi>x</mi>")
            && html.contains("<mn>2</mn>"))
            || (html.contains("class=\"math inline\"") && html.contains("<em>x</em><sup>2</sup>")),
        "{html}"
    );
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
            stylesheets: &[],
            embed_resources: false,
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

#[test]
#[ignore = "requires pandoc 3.x on PATH"]
fn prepared_html_is_self_contained_sanitized_and_themed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("图 🙂.png"), PNG).unwrap();
    let markdown = "<script>alert(1)</script>\n\n\
                    <div onclick=\"evil()\">safe html</div>\n\n\
                    ![local](%E5%9B%BE%20%F0%9F%99%82.png)\n\n\
                    ![remote](http://127.0.0.1:9/private.png)\n\n\
                    ```mermaid\ngraph TD; A-->B\n```\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let prepared = prepare_export(
        &tree,
        markdown,
        dir.path(),
        ExportFormat::Html,
        ExportTheme::Dark,
    )
    .unwrap();
    let pandoc_path = PandocLocator::default().locate().unwrap();
    let pandoc = probe(&pandoc_path, Duration::from_secs(10)).unwrap();
    let output = dir.path().join("out.html");
    run_export(
        &pandoc,
        &ExportRequest {
            document: prepared.document(),
            format: ExportFormat::Html,
            output: &output,
            standalone: true,
            resource_paths: prepared.resource_paths(),
            stylesheets: prepared.stylesheets(),
            embed_resources: true,
            pdf_engine: None,
            metadata: &[],
            timeout: Duration::from_secs(60),
            cancel: None,
        },
    )
    .unwrap();
    let html = std::fs::read_to_string(&output).unwrap();
    assert!(html.contains("<div>safe html</div>"), "{html}");
    assert!(
        !html.contains("<script") && !html.contains("onclick"),
        "{html}"
    );
    assert!(
        !html.contains("127.0.0.1") && html.contains("remote"),
        "{html}"
    );
    assert!(html.contains("data:image/png;base64,"), "{html}");
    assert!(html.contains("data:image/svg+xml"), "{html}");
    assert!(html.contains("color-scheme:dark"), "{html}");
    assert!(!html.contains(".pica-generated/"), "{html}");
}

#[test]
#[ignore = "requires pandoc 3.x on PATH"]
fn every_non_pdf_format_accepts_the_shared_ast() {
    let markdown =
        "# Export 中文 🙂\n\nSome *text* and $x^2$.\n\n```mermaid\ngraph TD; A-->B\n```\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let pandoc_path = PandocLocator::default().locate().unwrap();
    let pandoc = probe(&pandoc_path, Duration::from_secs(10)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for format in [
        ExportFormat::Html,
        ExportFormat::Docx,
        ExportFormat::Epub,
        ExportFormat::Odt,
        ExportFormat::Rtf,
        ExportFormat::Latex,
        ExportFormat::Typst,
        ExportFormat::Pptx,
        ExportFormat::Plain,
        ExportFormat::Markdown,
    ] {
        let prepared =
            prepare_export(&tree, markdown, dir.path(), format, ExportTheme::Light).unwrap();
        let output = dir
            .path()
            .join(format!("out.{}", format.default_extension()));
        run_export(
            &pandoc,
            &ExportRequest {
                document: prepared.document(),
                format,
                output: &output,
                standalone: true,
                resource_paths: prepared.resource_paths(),
                stylesheets: prepared.stylesheets(),
                embed_resources: format == ExportFormat::Html,
                pdf_engine: None,
                metadata: &[],
                timeout: Duration::from_secs(60),
                cancel: None,
            },
        )
        .unwrap();
        let bytes = std::fs::read(&output).unwrap();
        assert!(!bytes.is_empty(), "{format:?}");
        if matches!(
            format,
            ExportFormat::Latex
                | ExportFormat::Typst
                | ExportFormat::Plain
                | ExportFormat::Markdown
        ) {
            let source = std::fs::read_to_string(&output).unwrap();
            assert!(source.contains("graph TD;"), "{format:?}: {source}");
            assert!(!source.contains(".pica-generated"), "{format:?}: {source}");
        }
        if matches!(
            format,
            ExportFormat::Docx | ExportFormat::Epub | ExportFormat::Odt | ExportFormat::Pptx
        ) {
            assert!(bytes.starts_with(b"PK"), "{format:?}");
        }
    }
}

#[test]
#[ignore = "requires pandoc 3.x and a PDF engine on PATH"]
fn real_pdf_engine_accepts_ast_and_mermaid_png() {
    let markdown = "# PDF export\n\n```mermaid\ngraph TD; A-->B\n```\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let dir = tempfile::tempdir().unwrap();
    let prepared = prepare_export(
        &tree,
        markdown,
        dir.path(),
        ExportFormat::Pdf,
        ExportTheme::Light,
    )
    .unwrap();
    let pandoc_path = PandocLocator::default().locate().unwrap();
    let pandoc = probe(&pandoc_path, Duration::from_secs(10)).unwrap();
    let pdf_engine = std::env::var_os("PATH")
        .and_then(|path| pica_export::PdfEngine::detect(&path))
        .expect("a configured PDF engine is required for this acceptance test");
    let output = dir.path().join("out.pdf");
    run_export(
        &pandoc,
        &ExportRequest {
            document: prepared.document(),
            format: ExportFormat::Pdf,
            output: &output,
            standalone: true,
            resource_paths: prepared.resource_paths(),
            stylesheets: &[],
            embed_resources: false,
            pdf_engine: Some(pdf_engine),
            metadata: &[],
            timeout: Duration::from_secs(120),
            cancel: None,
        },
    )
    .unwrap();
    let bytes = std::fs::read(&output).unwrap();
    assert!(
        bytes.starts_with(b"%PDF-"),
        "not a PDF: {} bytes",
        bytes.len()
    );
    assert!(
        bytes.len() > 1000,
        "suspiciously small PDF: {} bytes",
        bytes.len()
    );
}

#[test]
#[ignore = "requires pandoc 3.x on PATH"]
fn export_job_through_the_system_environment() {
    use pica_buffer::{Revision, Rope};
    use pica_export::{CancelToken, ExportJob, PandocStatus, SystemEnvironment};

    let environment = SystemEnvironment::default();
    let status = PandocStatus::check(&environment, Duration::from_secs(10));
    let ready = status.ready().expect("pandoc 3.x is installed");

    let markdown = "# 标题 😀\n\n正文\n";
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("笔记 📝.html");
    let job = ExportJob {
        tree: SyntaxTree::parse(markdown, DialectFlags::pica()),
        source: Rope::from(markdown),
        revision: Revision::new(3),
        document_dir: dir.path().to_path_buf(),
        format: ExportFormat::Html,
        theme: ExportTheme::Dark,
        standalone: true,
        embed_resources: true,
        pdf_engine: None,
        output: output.clone(),
        timeout: Duration::from_secs(60),
    };
    let report = job
        .run(&environment, &ready.info, &CancelToken::new(), &mut |_| {})
        .unwrap();

    assert_eq!(report.revision, Revision::new(3));
    assert!(std::fs::read_to_string(&output).unwrap().contains("标题"));
}
