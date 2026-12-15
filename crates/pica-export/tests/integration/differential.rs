//! Cross-path export differential invariants & kitchen-sink regressions (`#557`).
//!
//! Verifies that the same rich workspace document produces consistent AST,
//! image materialization, and metadata invariants across single-file preparation,
//! `ExportJob`, and portable layouts — and pins explicit `#[ignore]` sentinels
//! for currently-open export defects (`#554`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::sync::Mutex;
use std::time::Duration;

use pica_buffer::{Revision, Rope};
use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportRequest,
    ExportTheme, OutputLayout, PrepareOptions, ReadyRuntime, RuntimeStatus,
    prepare_export_with_options,
};
use pica_markdown::{CustomSyntaxRuleSet, DialectFlags, SyntaxTree};
use tempfile::TempDir;

/// Valid 1x1 transparent PNG bytes.
const MINIMAL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

const KITCHEN_SINK_MD: &str = "\
---
title: Kitchen Sink Differential Fixture
---

# 导出差分测试 Kitchen Sink

正文包含 **粗体**、*斜体*、`inline()`、==高亮==、[链接](https://example.com) 与 $E=mc^2$。

| 列 A | Column B |
| :--- | ---: |
| 值 1 | $O(n)$ |

> 引用段落内容。

> [!NOTE]
> 提示卡片正文。

- [x] 已完成任务
- [ ] 待办任务

```rust
fn main() { println!(\"ok\"); }
```

![local](local.png)

正文引用脚注[^1]。

[^1]: 脚注说明内容。
";

struct RecordingEnv {
    captured_jsons: Mutex<Vec<String>>,
}

impl RecordingEnv {
    fn new() -> Self {
        Self {
            captured_jsons: Mutex::new(Vec::new()),
        }
    }

    fn take_last_json(&self) -> String {
        self.captured_jsons
            .lock()
            .unwrap()
            .pop()
            .expect("expected recorded Pandoc JSON")
    }
}

impl ExportEnvironment for RecordingEnv {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/export-runtime"))
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        let json = request.document.to_json();
        self.captured_jsons.lock().unwrap().push(json.clone());
        fs::write(request.output, json).unwrap();
        Ok(())
    }
}

fn collect_image_targets(node: &serde_json::Value, out: &mut Vec<String>) {
    match node {
        serde_json::Value::Object(map) => {
            if map.get("t").and_then(serde_json::Value::as_str) == Some("Image")
                && let Some(target) = map
                    .get("c")
                    .and_then(|c| c.get(2))
                    .and_then(|t| t.get(0))
                    .and_then(serde_json::Value::as_str)
            {
                out.push(target.to_owned());
            }
            for v in map.values() {
                collect_image_targets(v, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_image_targets(item, out);
            }
        }
        _ => {}
    }
}

#[test]
fn kitchen_sink_document_preserves_images_and_blocks_across_formats() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("local.png"), MINIMAL_PNG).unwrap();
    let rope = Rope::from(KITCHEN_SINK_MD);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    for format in [
        ExportFormat::Html,
        ExportFormat::Pdf,
        ExportFormat::Docx,
        ExportFormat::Epub,
        ExportFormat::Typst,
    ] {
        let prepared = prepare_export_with_options(
            &tree,
            &rope,
            dir.path(),
            format,
            ExportTheme::Light,
            &PrepareOptions::default(),
        )
        .unwrap_or_else(|e| panic!("prepare failed for {format:?}: {e}"));

        let mut images = Vec::new();
        collect_image_targets(prepared.document().as_value(), &mut images);
        assert_eq!(
            images.len(),
            1,
            "{format:?} must preserve the local image node (got {images:?})"
        );
        let json = prepared.document().to_json();
        assert!(
            json.contains("Kitchen Sink") && json.contains("callout") && json.contains("Note"),
            "{format:?} AST lost expected content/callout/footnote nodes"
        );
    }
}

#[test]
fn prepare_with_workspace_resource_root_preserves_subfolder_vault_media() {
    let ws = TempDir::new().unwrap();
    let assets_dir = ws.path().join(".pica-assets").join("images");
    let notes_dir = ws.path().join("notes");
    fs::create_dir_all(&assets_dir).unwrap();
    fs::create_dir_all(&notes_dir).unwrap();
    fs::write(assets_dir.join("shot.png"), MINIMAL_PNG).unwrap();

    let md = "# Subfolder Note\n\n![](../.pica-assets/images/shot.png)\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let prepared = prepare_export_with_options(
        &tree,
        &rope,
        &notes_dir,
        ExportFormat::Pdf,
        ExportTheme::Light,
        &PrepareOptions {
            resource_root: Some(ws.path()),
            ..PrepareOptions::default()
        },
    )
    .unwrap();

    let mut images = Vec::new();
    collect_image_targets(prepared.document().as_value(), &mut images);
    assert_eq!(
        images.len(),
        1,
        "workspace-scoped PDF export must preserve ../.pica-assets image (got {images:?})"
    );
    assert!(
        prepared.root().join(&images[0]).is_file(),
        "materialized PDF staging root must contain copied image {}",
        images[0]
    );
}

#[test]
fn sentinel_554_single_file_export_job_preserves_subfolder_pica_assets() {
    let ws = TempDir::new().unwrap();
    let assets_dir = ws.path().join(".pica-assets").join("images");
    let notes_dir = ws.path().join("notes");
    let out_dir = TempDir::new().unwrap();
    fs::create_dir_all(&assets_dir).unwrap();
    fs::create_dir_all(&notes_dir).unwrap();
    fs::write(assets_dir.join("shot.png"), MINIMAL_PNG).unwrap();

    let md = "# Subfolder Note\n\n![](../.pica-assets/images/shot.png)\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let env = RecordingEnv::new();
    let runtime = ReadyRuntime::for_tests("/opt/export-runtime");
    let cancel = CancelToken::new();

    let job = ExportJob {
        tree,
        source: rope,
        revision: Revision::new(1),
        document_dir: notes_dir,
        resource_root: Some(ws.path().to_path_buf()),
        format: ExportFormat::Pdf,
        theme: ExportTheme::Light,
        standalone: true,
        embed_resources: true,
        output: out_dir.path().join("guide.pdf"),
        layout: OutputLayout::SingleFile,
        timeout: Duration::from_secs(10),
        custom_syntax: CustomSyntaxRuleSet::default(),
        workspace_glossary: Vec::new(),
        glossary_mode: pica_export::GlossaryExportMode::default(),
    };
    job.run(&env, &runtime, &cancel, &mut |_| {}).unwrap();

    let doc_val: serde_json::Value = serde_json::from_str(&env.take_last_json()).unwrap();
    let mut images = Vec::new();
    collect_image_targets(&doc_val, &mut images);
    assert_eq!(
        images.len(),
        1,
        "SingleFile ExportJob must not silently drop ../.pica-assets images for subfolder notes"
    );
}

#[test]
fn sentinel_554_source_format_export_ignores_invalid_mermaid_block() {
    let dir = TempDir::new().unwrap();
    let md = "# Draft\n\n```mermaid\nthis is not valid mermaid syntax ???\n```\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    for format in [
        ExportFormat::Markdown,
        ExportFormat::Plain,
        ExportFormat::Latex,
        ExportFormat::Typst,
    ] {
        let result = prepare_export_with_options(
            &tree,
            &rope,
            dir.path(),
            format,
            ExportTheme::Light,
            &PrepareOptions::default(),
        );
        assert!(
            result.is_ok(),
            "{format:?} uses MermaidPolicy::Code and must not fail on draft Mermaid syntax: {result:?}"
        );
    }
}

#[test]
fn footnote_mermaid_index_matches_rendered_svg_content() {
    let dir = TempDir::new().unwrap();
    let md = "\
Intro[^fn1].

```mermaid
flowchart LR
  BodyA --> BodyB
```

[^unused]:
    ```mermaid
    flowchart LR
      UnusedX --> UnusedY
    ```

[^fn1]:
    ```mermaid
    flowchart LR
      FootA --> FootB
    ```
";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let prepared = prepare_export_with_options(
        &tree,
        &rope,
        dir.path(),
        ExportFormat::Html,
        ExportTheme::Light,
        &PrepareOptions::default(),
    )
    .unwrap();
    let svg0 = fs::read_to_string(prepared.root().join(".pica-generated/mermaid-0.svg")).unwrap();
    let svg1 = fs::read_to_string(prepared.root().join(".pica-generated/mermaid-1.svg")).unwrap();
    assert!(
        svg0.contains("FootA") && svg0.contains("FootB"),
        "mermaid-0 must be the referenced footnote diagram, got: {svg0}"
    );
    assert!(
        svg1.contains("BodyA") && svg1.contains("BodyB"),
        "mermaid-1 must be the body diagram, got: {svg1}"
    );
    assert!(
        !prepared
            .root()
            .join(".pica-generated/mermaid-2.svg")
            .exists(),
        "unreferenced footnote diagram must not be rendered or shift indices"
    );
}

#[test]
fn non_embedded_html_never_links_ephemeral_tempdir_assets() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("local.png"), MINIMAL_PNG).unwrap();
    let md = "![local](local.png)\n\n```mermaid\nflowchart LR\n  A --> B\n```\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let prepared = prepare_export_with_options(
        &tree,
        &rope,
        dir.path(),
        ExportFormat::Html,
        ExportTheme::Light,
        &PrepareOptions {
            link_only_html: true,
            ..PrepareOptions::default()
        },
    )
    .unwrap();
    let json = prepared.document().to_json();
    assert!(!json.contains(".pica-generated"), "{json}");
    assert!(json.contains("local.png"), "{json}");
    assert!(prepared.stylesheets().is_empty());
    assert!(prepared.resource_paths().is_empty());
}

#[test]
fn spaced_image_width_and_glossary_footnote_in_note_and_epub_css_work() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("arch.png"), MINIMAL_PNG).unwrap();
    let md = "\
First note[^1]. Body mentions Pica again.

![Arch Diagram | 480](arch.png)

![Pct | 50 %](arch.png)

[^1]: Footnote mentions Pica first.

*[Pica]: Native Markdown editor.
";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let prepared = prepare_export_with_options(
        &tree,
        &rope,
        dir.path(),
        ExportFormat::Epub,
        ExportTheme::Light,
        &PrepareOptions {
            glossary_mode: pica_export::GlossaryExportMode::Footnotes,
            ..PrepareOptions::default()
        },
    )
    .unwrap();
    let json = prepared.document().to_json();
    assert!(json.contains(r#"["width","480px"]"#), "{json}");
    assert!(json.contains(r#"["width","50%"]"#), "{json}");
    assert!(!json.contains("| 480") && !json.contains("| 50"), "{json}");
    assert!(
        json.contains(r#""Native""#)
            && json.contains(r#""Markdown""#)
            && json.contains(r#""editor.""#),
        "glossary footnote must still emit on first body mention even if mentioned inside a footnote first: {json}"
    );
    assert!(
        !prepared.stylesheets().is_empty(),
        "EPUB export must attach pica-theme.css"
    );
    let css = fs::read_to_string(&prepared.stylesheets()[0]).unwrap();
    assert!(css.contains(".mark") && css.contains("ul.task-list") && css.contains("video,audio"));
}
