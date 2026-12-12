//! Integration tests for multimodal ordered reading (`doc_read_multimodal`),
//! enriched Live `editor_get_context`, and structured CST search (`workspace_search_structured`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;

use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::json;
use tempfile::tempdir;

/// Minimal valid 2x3 RGBA PNG header + IHDR bytes (sufficient for real PNG sniffing & base64).
fn tiny_png_2x3() -> Vec<u8> {
    let mut bytes = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
        0x00, 0x00, 0x00, 0x0D, // IHDR length = 13
        b'I', b'H', b'D', b'R', // IHDR chunk
        0x00, 0x00, 0x00, 0x02, // width = 2
        0x00, 0x00, 0x00, 0x03, // height = 3
        0x08, 0x06, 0x00, 0x00, 0x00, // bit depth, RGBA, compression, filter, interlace
        0x00, 0x00, 0x00, 0x00, // dummy CRC
    ];
    bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0, 0, 0, 0]);
    bytes
}

fn setup_server() -> (tempfile::TempDir, McpServer) {
    let dir = tempdir().unwrap();
    let root = dir.path().join("ws");
    fs::create_dir_all(root.join("notes/assets")).unwrap();
    fs::write(root.join("notes/assets/arch.png"), tiny_png_2x3()).unwrap();
    // Create an image OUTSIDE the workspace to confirm sandbox refusal.
    fs::write(dir.path().join("outside.png"), tiny_png_2x3()).unwrap();

    let md = "\
# 系统架构

第一段文字介绍架构背景。

![架构示意图](assets/arch.png \"总览\")

中间段解释数据流向，包含行内强调与 ==核心高亮==。

$$
E = mc^2
$$

| 模块 | 说明 |
| --- | --- |
| Parser | 无损 CST |

## 细节章节

<img src=\"assets/arch.png\" alt=\"HTML插图\" />

拒绝越界图片：![越界](../../outside.png)

尾段总结。
";
    fs::write(root.join("notes/spec.md"), md).unwrap();

    let canonical = root.canonicalize().unwrap();
    let ws = WorkspaceSession::open(&canonical, WorkspaceConfig::default()).unwrap();
    let mut server = McpServer::new(
        ws,
        ServerConfig {
            mode: WriteMode::InlineReview,
            ..ServerConfig::default()
        },
    );
    server.enable_live();
    (dir, server)
}

#[test]
fn doc_read_multimodal_preserves_exact_order_sniffs_png_embeds_base64_and_blocks_escape() {
    let (_dir, mut server) = setup_server();
    let res = server
        .execute_command(
            "test-agent",
            "doc_read_multimodal",
            json!({ "path": "notes/spec.md", "embed_images": true }),
            None,
        )
        .unwrap();

    let segments = res["segments"].as_array().expect("segments array");
    let kinds: Vec<&str> = segments
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "text",  // # 系统架构 + 第一段文字
            "image", // ![架构示意图](assets/arch.png)
            "text",  // 中间段
            "math",  // $$ E = mc^2 $$
            "table", // | 模块 | 说明 |
            "text",  // ## 细节章节
            "image", // <img src="assets/arch.png" alt="HTML插图" />
            "text",  // 拒绝越界图片：
            "image", // ![越界](../../outside.png)
            "text",  // 尾段总结。
        ],
        "multimodal segments must preserve exact original document order: {segments:#?}"
    );

    // Verify first Markdown image metadata & base64 payload.
    let img1 = &segments[1];
    assert_eq!(img1["alt"], "架构示意图");
    assert_eq!(img1["title"], "总览");
    assert_eq!(img1["resolved_path"], "notes/assets/arch.png");
    assert_eq!(img1["exists"], true);
    assert_eq!(img1["sandboxed"], true);
    assert_eq!(img1["mime"], "image/png");
    assert_eq!(img1["width"], 2);
    assert_eq!(img1["height"], 3);
    assert_eq!(img1["embedded"], true);
    assert!(
        img1["data_base64"]
            .as_str()
            .is_some_and(|b64| b64.starts_with("iVBORw0KGgo")),
        "base64 payload must start with PNG magic prefix"
    );

    // Verify HTML <img> inside ## 细节章节 carries nested heading_path.
    let img2 = &segments[6];
    assert_eq!(img2["alt"], "HTML插图");
    assert_eq!(img2["exists"], true);
    assert_eq!(img2["heading_path"], json!(["系统架构", "细节章节"]));

    // Verify path-traversal image outside workspace is refused cleanly.
    let escaped = &segments[8];
    assert_eq!(escaped["sandboxed"], false);
    assert_eq!(escaped["exists"], false);
    assert_eq!(escaped["embedded"], false);
    assert!(escaped.get("data_base64").is_none());
}

#[test]
fn enriched_editor_context_includes_breadcrumbs_surrounding_blocks_nearby_media_and_inline_count() {
    let (_dir, mut server) = setup_server();
    let path = server.workspace().resolve("notes/spec.md").unwrap();
    let doc_id = server.workspace_mut().open_document(&path).unwrap();
    let text = server
        .workspace()
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    let cursor_pos = text.find("尾段总结").unwrap();
    let sels = SelectionSet::single(Selection::caret(BufferOffset::new(cursor_pos)));
    server.set_live_editor(doc_id, &sels, None);
    server.set_live_editor_inline_changes(3);

    let ctx = server
        .execute_command("test-agent", "editor_get_context", json!({}), None)
        .unwrap();
    assert_eq!(ctx["path"], "notes/spec.md");
    assert_eq!(ctx["active_inline_changes"], 3);
    let crumbs = ctx["heading_breadcrumbs"].as_array().unwrap();
    assert_eq!(crumbs.len(), 2);
    assert_eq!(crumbs[0]["title"], "系统架构");
    assert_eq!(crumbs[1]["title"], "细节章节");
    let surrounding = ctx["surrounding_blocks"].as_array().unwrap();
    assert!(
        surrounding
            .iter()
            .any(|b| b["is_current"] == true && b["text"].as_str().unwrap().contains("尾段总结")),
        "surrounding_blocks must mark current block"
    );
    let nearby_media = ctx["nearby_media"].as_array().unwrap();
    assert!(
        nearby_media
            .iter()
            .any(|m| m["alt"] == "HTML插图" && m["exists"] == true),
        "nearby_media must include images in the current heading section: {nearby_media:#?}"
    );
}

#[test]
fn workspace_search_structured_returns_heading_path_slug_block_kind_and_section_images() {
    let (_dir, mut server) = setup_server();
    let res = server
        .execute_command(
            "test-agent",
            "workspace_search_structured",
            json!({ "query": "核心高亮" }),
            None,
        )
        .unwrap();
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit["path"], "notes/spec.md");
    assert_eq!(hit["heading_path"], json!(["系统架构"]));
    assert_eq!(hit["block_kind"], "paragraph");
    assert!(hit["section_slug"].as_str().is_some());
    let imgs = hit["section_images"].as_array().unwrap();
    assert!(
        imgs.iter()
            .any(|i| i["resolved_path"] == "notes/assets/arch.png" && i["width"] == 2),
        "structured search hit must attach section_images: {imgs:#?}"
    );
}

#[test]
fn warm_and_disk_search_share_bom_offsets_previews_and_heading_paths() {
    let (dir, mut server) = setup_server();
    let root = dir.path().join("ws");
    let raw = format!("# 课程记录\r\n\r\n{}search-token\r\n", "图📖".repeat(3072));
    fs::write(root.join("notes/large.md"), format!("\u{feff}{raw}")).unwrap();
    let args = json!({"query":"search-token"});
    let cold = server
        .execute_command(
            "test-agent",
            "workspace_search_structured",
            args.clone(),
            None,
        )
        .unwrap();
    let ws = server.workspace();
    let path = ws.resolve("notes/large.md").unwrap();
    let (rope, tree) = ws.snapshot().parsed_document(&path).unwrap();
    let doc = pica_mcp::ParsedSearchDoc::from_parts(rope, tree);
    let warm = pica_mcp::search_structured_in_memory(&root, [(&path, &doc)], &[], &args).unwrap();
    assert_eq!(cold, warm);
    assert_eq!(warm["hits"][0]["heading_path"], json!(["课程记录"]));
    assert_eq!(warm["hits"][0]["line"], 3);
    assert_eq!(
        warm["hits"][0]["preview"].as_str().unwrap().chars().count(),
        200
    );
}
