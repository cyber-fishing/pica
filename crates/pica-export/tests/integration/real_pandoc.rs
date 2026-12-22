//! End-to-end export through the real bundled Pandoc and Typst.
//!
//! Every test is `#[ignore]`: the packaging checks run them with
//! `PICA_TEST_EXPORT_RUNTIME` naming an installed `export-runtime` directory.
//! That variable exists only here, in test code; the product has no such
//! entry point.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use pica_export::{
    AstOptions, BundledEnvironment, ExportEnvironment, ExportFormat, ExportRequest, ExportTheme,
    ReadyRuntime, prepare_export, run_export, to_pandoc,
};
use pica_markdown::{DialectFlags, SyntaxTree};

fn environment() -> BundledEnvironment {
    let root = std::env::var_os("PICA_TEST_EXPORT_RUNTIME")
        .expect("PICA_TEST_EXPORT_RUNTIME names an installed export-runtime directory");
    BundledEnvironment::at(root)
}

fn runtime() -> ReadyRuntime {
    environment()
        .status()
        .ready()
        .cloned()
        .expect("the packaged export runtime verifies")
}

#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn markdown_to_html_through_real_pandoc() {
    let markdown = "---\ntitle: Real\n---\n\n# Heading\n\nSome *emphasis* and $x^2$.\n\n\
                    | a | b |\n|---|--:|\n| 1 | 2 |\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let document = to_pandoc(&tree, markdown, &AstOptions::default());

    let ready = runtime();
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.html");
    run_export(
        &ready,
        &ExportRequest {
            document: &document,
            format: ExportFormat::Html,
            output: &output,
            standalone: true,
            resource_paths: &[],
            stylesheets: &[],
            embed_resources: false,
            staging_root: None,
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
    let ready = runtime();
    let output = dir.join("out.docx");
    run_export(
        &ready,
        &ExportRequest {
            document: &document,
            format: ExportFormat::Docx,
            output: &output,
            standalone: true,
            resource_paths: &[dir.to_path_buf()],
            stylesheets: &[],
            embed_resources: false,
            staging_root: None,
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
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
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
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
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
    let ready = runtime();
    let output = dir.path().join("out.html");
    run_export(
        &ready,
        &ExportRequest {
            document: prepared.document(),
            format: ExportFormat::Html,
            output: &output,
            standalone: true,
            resource_paths: prepared.resource_paths(),
            stylesheets: prepared.stylesheets(),
            embed_resources: true,
            staging_root: None,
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

/// `source` without Pandoc's skylighting macros (`\\KeywordTok{..}`,
/// `\\NormalTok{..}`) and braces.
fn strip_highlighting(source: &str) -> String {
    let mut out = String::new();
    let mut rest = source;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let name_end = tail
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(tail.len());
        if tail[..name_end].ends_with("Tok") {
            rest = &tail[name_end..];
        } else {
            out.push('\\');
            rest = tail;
        }
    }
    out.push_str(rest);
    out.replace(['{', '}'], "")
}

#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn every_non_pdf_format_accepts_the_shared_ast() {
    let markdown =
        "# Export 中文 🙂\n\nSome *text* and $x^2$.\n\n```mermaid\ngraph TD; A-->B\n```\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let ready = runtime();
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
            &ready,
            &ExportRequest {
                document: prepared.document(),
                format,
                output: &output,
                standalone: true,
                resource_paths: prepared.resource_paths(),
                stylesheets: prepared.stylesheets(),
                embed_resources: format == ExportFormat::Html,
                staging_root: None,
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
            // The contract: the diagram stays code, it is not turned into an
            // image reference. Pandoc's LaTeX writer syntax-highlights code and
            // splits `graph TD;` into `\KeywordTok{graph} …` macros, so compare
            // the text with the highlighting macros and braces removed.
            let plain = strip_highlighting(&source);
            assert!(
                plain.contains("graph") && plain.contains("TD"),
                "{format:?}: {source}"
            );
            assert!(
                plain.contains("-->") || plain.contains("\\textgreater"),
                "{format:?}: {source}"
            );
            assert!(!source.contains("includegraphics"), "{format:?}: {source}");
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
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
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
    let ready = runtime();
    let output = dir.path().join("out.pdf");
    run_export(
        &ready,
        &ExportRequest {
            document: prepared.document(),
            format: ExportFormat::Pdf,
            output: &output,
            standalone: true,
            resource_paths: prepared.resource_paths(),
            stylesheets: &[],
            embed_resources: false,
            staging_root: Some(prepared.root()),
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
    // It must also open and render, not merely start with a header.
    let pdf = pica_pdf::parse(std::sync::Arc::new(bytes)).unwrap();
    assert!(pdf.page_count() >= 1);
    pdf.render_page(0, 1.0).unwrap();
}

#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn export_job_through_the_system_environment() {
    use pica_buffer::{Revision, Rope};
    use pica_export::{CancelToken, ExportJob};

    let environment = environment();
    let ready = runtime();

    let markdown = "# 标题 😀\n\n正文\n";
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("笔记 📝.html");
    let job = ExportJob {
        tree: SyntaxTree::parse(markdown, DialectFlags::pica()),
        source: Rope::from(markdown),
        revision: Revision::new(3),
        document_dir: dir.path().to_path_buf(),
        resource_root: None,
        format: ExportFormat::Html,
        theme: ExportTheme::Dark,
        standalone: true,
        embed_resources: true,
        output: output.clone(),
        layout: pica_export::OutputLayout::SingleFile,
        timeout: Duration::from_secs(60),
        custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
        workspace_glossary: Vec::new(),
        glossary_mode: pica_export::GlossaryExportMode::default(),
    };
    let report = job
        .run(&environment, &ready, &CancelToken::new(), &mut |_| {})
        .unwrap();

    assert_eq!(report.revision, Revision::new(3));
    assert!(std::fs::read_to_string(&output).unwrap().contains("标题"));
}

#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn portable_directory_through_real_pandoc() {
    use pica_buffer::{Revision, Rope};
    use pica_export::{CancelToken, ExportJob, OutputLayout};

    let environment = environment();
    let ready = runtime();

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("notes")).unwrap();
    std::fs::create_dir_all(root.path().join("媒体")).unwrap();
    // The smallest valid PNG and a stand-in "video" file made of an ISO BMFF header.
    let png = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xFF, 0xFF, 0x3F, 0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    std::fs::write(root.path().join("媒体/图 🙂.png"), png).unwrap();
    let markdown = "# 便携\n\n![图](../媒体/图%20🙂.png)\n";
    for (format, name) in [
        (ExportFormat::Html, "笔记.html"),
        (ExportFormat::Markdown, "笔记.md"),
    ] {
        let output = root.path().join(format!("out-{name}"));
        let job = ExportJob {
            tree: SyntaxTree::parse(markdown, DialectFlags::pica()),
            source: Rope::from(markdown),
            revision: Revision::new(1),
            document_dir: root.path().join("notes"),
            resource_root: Some(root.path().to_path_buf()),
            format,
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: false,
            output: output.clone(),
            layout: OutputLayout::PortableDirectory {
                file_name: name.to_owned(),
                resource_root: root.path().to_path_buf(),
            },
            timeout: Duration::from_secs(60),
            custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
            workspace_glossary: Vec::new(),
            glossary_mode: pica_export::GlossaryExportMode::default(),
        };
        let report = job
            .run(&environment, &ready, &CancelToken::new(), &mut |_| {})
            .unwrap();
        assert!(report.assets >= 1);
        let text = std::fs::read_to_string(output.join(name)).unwrap();
        assert!(text.contains("assets/pica-"), "{text}");
        assert!(!text.contains(".."), "{text}");
    }
}

/// Exports one mixed image / audio / video document to every format the
/// issue names, with a real pandoc, and prints what each format did with the
/// audio and video. Run with `PICA_TEST_EXPORT_RUNTIME=/path/to/export-runtime` and `--ignored
/// --nocapture`.
#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn mixed_media_degradation_matrix_through_real_pandoc() {
    use pica_buffer::{Revision, Rope};
    use pica_export::{CancelToken, ExportJob, OutputLayout};

    let environment = environment();
    let ready = runtime();
    println!(
        "pandoc {} at {}, typst {}",
        ready.pandoc().version,
        ready.pandoc().path.display(),
        ready.typst().version
    );

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("notes")).unwrap();
    std::fs::create_dir_all(root.path().join("媒体")).unwrap();
    let png = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xFF, 0xFF, 0x3F, 0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let mut wav = b"RIFF".to_vec();
    wav.extend(44_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    wav.extend(b"data");
    wav.extend(8_u32.to_le_bytes());
    wav.extend([0x80_u8; 8]);
    let boxed = |kind: &[u8; 4], body: &[u8]| {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(body);
        out
    };
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0_u8; 12]);
    let mdia = boxed(b"mdia", &boxed(b"hdlr", &hdlr));
    let mp4 = [
        boxed(b"ftyp", b"isom\0\0\0\0isom"),
        boxed(b"moov", &boxed(b"trak", &mdia)),
    ]
    .concat();
    std::fs::write(root.path().join("媒体/图 🙂.png"), png).unwrap();
    std::fs::write(root.path().join("媒体/讲座 一.wav"), wav).unwrap();
    std::fs::write(root.path().join("媒体/演示 clip.mp4"), mp4).unwrap();
    let markdown = "# 混合媒体\n\n![图](../媒体/图%20🙂.png)\n\n![讲座](../媒体/讲座%20一.wav)\n\n![演示](../媒体/演示%20clip.mp4)\n";

    for (format, extension) in [
        (ExportFormat::Html, "html"),
        (ExportFormat::Markdown, "md"),
        (ExportFormat::Docx, "docx"),
        (ExportFormat::Epub, "epub"),
    ] {
        let output = root.path().join(format!("single.{extension}"));
        let job = ExportJob {
            tree: SyntaxTree::parse(markdown, DialectFlags::pica()),
            source: Rope::from(markdown),
            revision: Revision::new(1),
            document_dir: root.path().join("notes"),
            resource_root: None,
            format,
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: format == ExportFormat::Html,
            output: output.clone(),
            layout: OutputLayout::SingleFile,
            timeout: Duration::from_secs(60),
            custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
            workspace_glossary: Vec::new(),
            glossary_mode: pica_export::GlossaryExportMode::default(),
        };
        // Single-file output only resolves targets inside the document's own
        // directory, so give it a copy of the media next to the document.
        for name in ["图 🙂.png", "讲座 一.wav", "演示 clip.mp4"] {
            std::fs::copy(
                root.path().join("媒体").join(name),
                root.path().join("notes").join(name),
            )
            .unwrap();
        }
        let single = markdown.replace("../媒体/", "");
        let job = ExportJob {
            tree: SyntaxTree::parse(&single, DialectFlags::pica()),
            source: Rope::from(single.as_str()),
            ..job
        };
        job.run(&environment, &ready, &CancelToken::new(), &mut |_| {})
            .unwrap();
        let bytes = std::fs::read(&output).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        println!(
            "single-file {extension:>8}: {} bytes; image={} audio={} video={} (<audio>={}, <video>={})",
            bytes.len(),
            text.contains("png") || text.contains("data:image"),
            text.contains("wav"),
            text.contains("mp4"),
            text.contains("<audio"),
            text.contains("<video"),
        );
    }

    for (format, name) in [
        (ExportFormat::Html, "笔记.html"),
        (ExportFormat::Markdown, "笔记.md"),
    ] {
        let output = root.path().join(format!("portable-{name}"));
        let job = ExportJob {
            tree: SyntaxTree::parse(markdown, DialectFlags::pica()),
            source: Rope::from(markdown),
            revision: Revision::new(1),
            document_dir: root.path().join("notes"),
            resource_root: Some(root.path().to_path_buf()),
            format,
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: false,
            output: output.clone(),
            layout: OutputLayout::PortableDirectory {
                file_name: name.to_owned(),
                resource_root: root.path().to_path_buf(),
            },
            timeout: Duration::from_secs(60),
            custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
            workspace_glossary: Vec::new(),
            glossary_mode: pica_export::GlossaryExportMode::default(),
        };
        let report = job
            .run(&environment, &ready, &CancelToken::new(), &mut |_| {})
            .unwrap();
        // Move the folder somewhere that has never seen the workspace.
        let elsewhere = tempfile::tempdir().unwrap();
        let moved = elsewhere.path().join("moved 📦");
        std::fs::rename(&output, &moved).unwrap();
        let text = std::fs::read_to_string(moved.join(name)).unwrap();
        let mut resolved = 0;
        for entry in std::fs::read_dir(moved.join("assets")).unwrap() {
            let file = entry.unwrap().file_name().to_string_lossy().into_owned();
            if file.ends_with(".css") {
                continue;
            }
            assert!(
                text.contains(&format!("assets/{file}")),
                "{file} linked in {text}"
            );
            resolved += 1;
        }
        assert_eq!(resolved, 3, "image, audio and video: {text}");
        assert!(!text.contains(".."), "{text}");
        println!(
            "portable {name}: {} assets, <audio>={} <video>={} skipped={:?}",
            report.assets,
            text.contains("<audio"),
            text.contains("<video"),
            report.skipped,
        );
    }
}

#[test]
#[ignore = "requires the packaged export runtime (PICA_TEST_EXPORT_RUNTIME)"]
fn a_static_site_through_real_pandoc() {
    use pica_export::{CancelToken, SiteJob, SitePage};

    let page = |path: &str, text: &str| SitePage::from_bytes(path, text.as_bytes()).unwrap();
    let notes = tempfile::tempdir().unwrap();
    std::fs::create_dir(notes.path().join("子")).unwrap();
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let environment = environment();
    let ready = environment.status().ready().cloned().unwrap();
    let report = SiteJob {
        root: notes.path().to_path_buf(),
        pages: vec![
            page(
                "首页.md",
                "# 首页\r\n\r\n[去](<子/页 面.md#小节>) 和 [断](nope.md)\r\n",
            ),
            page("子/页 面.md", "# 页\n\n## 小节\n\n[回](../首页.md)\n"),
        ],
        visibility: Default::default(),
        listed_files: Default::default(),
        output: site.clone(),
        title: "笔记".to_owned(),
        theme: ExportTheme::Light,
        base_url: Some("https://example.org/repo/".to_owned()),
        nojekyll: true,
        strict: false,
        timeout: Duration::from_secs(120),
        note_css: String::new(),
        custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
        workspace_glossary: Vec::new(),
        glossary_mode: pica_export::GlossaryExportMode::default(),
    }
    .run(&environment, &ready, &CancelToken::new(), &mut |_| {})
    .unwrap();

    assert_eq!(report.issues.len(), 1, "{:?}", report.issues);
    let home = std::fs::read_to_string(site.join("首页.html")).unwrap();
    assert!(
        home.contains("href=\"%E5%AD%90/%E9%A1%B5%20%E9%9D%A2.html#小节\""),
        "{home}"
    );
    let child = std::fs::read_to_string(site.join("子/页 面.html")).unwrap();
    assert!(child.contains("<h2 id=\"小节\">"), "{child}");
    assert!(
        child.contains("href=\"../%E9%A6%96%E9%A1%B5.html\""),
        "{child}"
    );
    assert!(child.contains("href=\"../assets/pica-"), "{child}");
    assert!(site.join("sitemap.xml").is_file() && site.join("404.html").is_file());
}
