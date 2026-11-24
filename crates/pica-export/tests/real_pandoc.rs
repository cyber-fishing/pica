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
