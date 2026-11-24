//! `doc_export` sandbox checks and real Pandoc acceptance.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::fixture;
use pica_mcp::WriteMode;
use serde_json::json;

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8, 0xFF, 0xFF, 0x3F,
    0x00, 0x05, 0xFE, 0x02, 0xFE, 0xA7, 0x35, 0x81, 0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[test]
fn doc_export_rejects_unsafe_outputs_before_starting_pandoc() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"# A\n"), ("other.md", b"# Other\n")],
    );
    for args in [
        json!({"path": "a.md", "format": "markdown", "output_path": "a.md"}),
        json!({"path": "a.md", "format": "html", "output_path": "out.txt"}),
        json!({"path": "a.md", "format": "html", "output_path": "out.htm", "standalone": false}),
        json!({"path": "a.md", "format": "html", "output_path": "../outside.html"}),
        json!({"path": "a.md", "format": "markdown", "output_path": "other.md"}),
    ] {
        assert_eq!(
            f.fail("doc_export", args.clone()).code(),
            match args["output_path"].as_str().unwrap() {
                "other.md" => "ALREADY_EXISTS",
                "../outside.html" => "OUTSIDE_WORKSPACE",
                _ => "INVALID_ARGUMENT",
            },
            "{args}"
        );
    }
    assert_eq!(f.read("a.md"), b"# A\n");
    assert_eq!(f.read("other.md"), b"# Other\n");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = f.dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        symlink(&outside, f.root.join("linked")).unwrap();
        assert_eq!(
            f.fail(
                "doc_export",
                json!({"path": "a.md", "format": "html", "output_path": "linked/out.html"}),
            )
            .code(),
            "OUTSIDE_WORKSPACE"
        );
        assert!(!outside.join("out.html").exists());
    }
}

#[test]
#[ignore = "requires pandoc 3.x on PATH"]
fn doc_export_runs_real_pandoc_with_current_memory_and_safe_assets() {
    let mut f = fixture(
        WriteMode::ReadOnly,
        &[("a.md", b"old\n"), ("local.png", PNG)],
    );
    let revision = f.revision("a.md");
    let replacement = "# 当前 🙂\n\n<script>alert(1)</script>\n\n\
                       <div onclick=\"evil()\">safe</div>\n\n\
                       ![local](local.png)\n\n\
                       ![remote](http://127.0.0.1:9/private.png)\n\n\
                       ```mermaid\ngraph TD; A-->B\n```\n";
    // Simulate the user typing in an attached pane. The server remains
    // read-only and the dirty buffer has not been saved to disk.
    let path = f.server.workspace().resolve("a.md").unwrap();
    let id = f.server.workspace().find_open(&path).unwrap();
    let change = f
        .server
        .workspace_mut()
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::new(4),
                replacement,
            )]),
            None,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
    assert_eq!(change.revision.get(), 1);
    let reply = f.ok(
        "doc_export",
        json!({"path": "a.md", "format": "html", "output_path": "dist/out.html", "theme": "dark"}),
    );
    assert_eq!(reply["status"], "exported");
    assert_eq!(reply["path"], "a.md");
    assert_eq!(reply["output_path"], "dist/out.html");
    assert_eq!(reply["format"], "html5");
    assert_eq!(reply["theme"], "dark");
    assert_eq!(reply["revision"], revision + 1);
    assert!(reply["bytes"].as_u64().unwrap() > 1000);
    assert!(reply["pandoc_version"].as_str().unwrap().starts_with('3'));

    let html = std::fs::read_to_string(f.root.join("dist/out.html")).unwrap();
    assert!(html.contains("当前") && html.contains("🙂"), "{html}");
    assert!(html.contains("<div>safe</div>"), "{html}");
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
    assert!(!f.root.join("dist").join(".pica-generated").exists());
    assert_eq!(f.read("a.md"), b"old\n", "export does not save the source");
    assert_eq!(f.text("a.md"), replacement);
}
