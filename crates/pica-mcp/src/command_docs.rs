//! Compact command documentation catalog for `command_help` introspection.

pub(crate) struct CommandDoc {
    pub(crate) summary: &'static str,
    pub(crate) args: &'static str,
    pub(crate) example: &'static str,
    pub(crate) supports_dry_run: bool,
    pub(crate) supports_block_ref: bool,
}

pub(crate) fn command_doc(name: &str) -> CommandDoc {
    match name {
        "workspace_list" => CommandDoc {
            summary: "List files and subdirectories in the workspace.",
            args: "{ dir?: string }",
            example: r#"{"dir":"notes"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_search" => CommandDoc {
            summary: "Search Markdown files with byte ranges and line previews.",
            args: "{ query: string, regex?: bool, case_sensitive?: bool, whole_word?: bool, limit?: int }",
            example: r#"{"query":"TODO","limit":20}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_search_structured" => CommandDoc {
            summary: "Search Markdown files returning heading breadcrumbs, section slugs, and nearby images.",
            args: "{ query: string, regex?: bool, case_sensitive?: bool, whole_word?: bool, limit?: int }",
            example: r#"{"query":"architecture"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_tags" => CommandDoc {
            summary: "List workspace frontmatter and inline #tags with usage frequencies.",
            args: "{ limit?: int, prefix?: string }",
            example: r#"{"prefix":"area/"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_diagnostics" => CommandDoc {
            summary: "Run CST and lint diagnostics across workspace Markdown files.",
            args: "{ path?: string, severity?: string, limit?: int }",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_apply_safe_fixes" => CommandDoc {
            summary: "Apply safe VML lint fixes across one or more workspace files.",
            args: "{ files: [{ path: string, expected_revision: int }], dry_run?: bool }",
            example: r#"{"files":[{"path":"a.md","expected_revision":1}]}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_read" => CommandDoc {
            summary: "Read document text (whole, line_range, section_slug, or block_ref) with revision and block fingerprints.",
            args: "{ path: string, section_slug?: string, block_ref?: string, line_range?: {start,end}, byte_offset?: int }",
            example: r##"{"path":"guide.md","block_ref":"#2~k7f2"}"##,
            supports_dry_run: false,
            supports_block_ref: true,
        },
        "doc_read_multimodal" => CommandDoc {
            summary: "Read document as document-order multimodal segments (text, image, math, table).",
            args: "{ path: string, section_slug?: string, line_range?: {start,end}, embed_images?: bool }",
            example: r#"{"path":"guide.md","embed_images":false}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_context" => CommandDoc {
            summary: "Return active section, surrounding CST blocks, and referenced local images.",
            args: "{ path?: string, section_slug?: string, line?: int, window?: int, embed_images?: bool }",
            example: r#"{"path":"guide.md","section_slug":"setup"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_outline" => CommandDoc {
            summary: "Return headings (with slugs & block_refs) and indexed CST blocks (#path~4char).",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: true,
        },
        "doc_apply_edits" => CommandDoc {
            summary: "Apply one or more byte/line-range or block_ref edits atomically, with optional touched-block formatting and write-time verification gate.",
            args: "{ path: string, expected_revision?: int, edits: [{ range?: ..., block_ref?: string, position?: replace|before|after|delete, replacement?: string }], format_touched?: bool, format_level?: 1|2, verify?: bool, dry_run?: bool }",
            example: r##"{"path":"guide.md","edits":[{"block_ref":"#2~k7f2","replacement":"Updated text."}],"format_touched":true,"verify":true}"##,
            supports_dry_run: true,
            supports_block_ref: true,
        },
        "doc_edit_section" => CommandDoc {
            summary: "Replace, append, prepend, or insert after a heading section by section_slug or heading block_ref.",
            args: "{ path: string, expected_revision?: int, section_slug?: string, block_ref?: string, mode: replace|append|prepend|insert_after, markdown: string, dry_run?: bool }",
            example: r##"{"path":"guide.md","block_ref":"#1~k7f2","mode":"append","markdown":"More details."}"##,
            supports_dry_run: true,
            supports_block_ref: true,
        },
        "doc_create" => CommandDoc {
            summary: "Create (or overwrite) a Markdown document.",
            args: "{ path: string, content: string, overwrite?: bool, expected_revision?: int, dry_run?: bool }",
            example: r##"{"path":"notes/new.md","content":"# New\n"}"##,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_rename" => CommandDoc {
            summary: "Rename or move a Markdown document and optionally rewrite workspace links.",
            args: "{ from_path: string, to_path: string, update_links?: bool, allow_incomplete?: bool, dry_run?: bool }",
            example: r#"{"from_path":"old.md","to_path":"new.md","update_links":true}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_ast" => CommandDoc {
            summary: "Return Pandoc JSON AST built directly from Pica's CST.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_backlinks" => CommandDoc {
            summary: "List incoming and outgoing Markdown links for a document.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_frontmatter" => CommandDoc {
            summary: "Read leading YAML/TOML frontmatter as structured JSON.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_metadata_suggest" => CommandDoc {
            summary: "Suggest canonical title, summary, slug, and workspace tags via CST.",
            args: "{ path: string, max_tags?: int }",
            example: r#"{"path":"guide.md","max_tags":6}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_update_frontmatter" => CommandDoc {
            summary: "Patch or remove YAML/TOML frontmatter keys atomically.",
            args: "{ path: string, expected_revision: int, patch?: object, remove_keys?: [string], dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1,"patch":{"status":"published"}}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_diagnostics" => CommandDoc {
            summary: "List structural, semantic, and lint diagnostics enriched with block_ref, can_auto_fix, suggested_edit, and snippet.",
            args: "{ path: string, block_ref?: string, rules?: [string], severity?: error|warning|info }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: true,
        },
        "doc_verify" => CommandDoc {
            summary: "Run unified verification gate (Markdown structural/lint + LaTeX + Mermaid + local links + custom syntax conflicts + formatting check).",
            args: "{ path?: string, paths?: [string], block_ref?: string, format_level?: 1|2, check_format?: bool }",
            example: r#"{"path":"guide.md","format_level":1}"#,
            supports_dry_run: false,
            supports_block_ref: true,
        },
        "doc_format" => CommandDoc {
            summary: "Format a document or single block_ref with CST-verified Level 1 (strict) or Level 2 (constructive) rules.",
            args: "{ path: string, expected_revision?: int, block_ref?: string, level?: 1|2, cjk_spacing?: bool, check_only?: bool, dry_run?: bool }",
            example: r##"{"path":"guide.md","block_ref":"#3~k7f2","level":2}"##,
            supports_dry_run: true,
            supports_block_ref: true,
        },
        "doc_apply_quickfix" => CommandDoc {
            summary: "Apply a specific diagnostic quick fix atomically.",
            args: "{ path: string, expected_revision: int, diagnostic_code: string, span: {start,end}, action_kind: string, dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1,"diagnostic_code":"VMD001","span":{"start":0,"end":4},"action_kind":"close_fence_at_end"}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_apply_lint_fixes" => CommandDoc {
            summary: "Apply all safe VML lint fixes to a document atomically.",
            args: "{ path: string, expected_revision: int, dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_edit_table" => CommandDoc {
            summary: "Edit a GFM table (insert/delete/update row or column) via CST.",
            args: "{ path: string, expected_revision: int, table_index: int, op: object, dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1,"table_index":0,"op":{"type":"insert_row","at":1}}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_export" => CommandDoc {
            summary: "Export a Markdown document via Pandoc/Typst into the workspace.",
            args: "{ path: string, format: string, output_path: string, overwrite?: bool, dry_run?: bool }",
            example: r#"{"path":"guide.md","format":"html","output_path":"guide.html"}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "editor_get_context" => CommandDoc {
            summary: "Read the live desktop editor's active file, cursor, selection, and surrounding blocks (live only).",
            args: "{}",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "editor_reveal" => CommandDoc {
            summary: "Open a document in the live desktop editor and scroll to a section or byte offset (live only).",
            args: "{ path: string, section_slug?: string, offset?: int }",
            example: r#"{"path":"guide.md","section_slug":"setup"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "proposal_get" => CommandDoc {
            summary: "Inspect the status and metadata of one proposal authored by this client.",
            args: "{ proposal_id: int }",
            example: r#"{"proposal_id":0}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "cow_begin" => CommandDoc {
            summary: "Open or reuse an isolated Copy-on-Write branch for multi-agent concurrent editing without mutating live buffers or disk.",
            args: "{ label?: string, new_branch?: bool }",
            example: r#"{"label":"refine-intro"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "cow_status" => CommandDoc {
            summary: "List active Agent Copy-on-Write branches and preview 3-way merge conflicts without mutating documents.",
            args: "{}",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "cow_read" => CommandDoc {
            summary: "Read a document from the calling Agent's active Copy-on-Write replica (or live head if untouched).",
            args: "{ path: string, branch_id?: int }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "cow_merge" => CommandDoc {
            summary: "3-way / N-branch merge Copy-on-Write branches into the unified inline review layer (auto-merges non-overlapping edits and surfaces structured conflicts).",
            args: "{ branch_id?: int, branch_ids?: [int], dry_run?: bool }",
            example: r#"{}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "cow_discard" => CommandDoc {
            summary: "Discard one or all Copy-on-Write branches with zero mutation to live buffers or disk.",
            args: "{ branch_id?: int }",
            example: r#"{"branch_id":1}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        _ => CommandDoc {
            summary: "Pica control-plane command.",
            args: "{ ... }",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
    }
}

/// Returns a complete, live-registry-derived capability catalog as JSON for
/// `pica op capabilities` and `pica --skill` contract verification.
#[must_use]
pub fn command_catalog_json() -> serde_json::Value {
    let tools = crate::tools::registry();
    let entries: Vec<serde_json::Value> = tools
        .iter()
        .map(|tool| {
            let name = tool.name();
            let doc = command_doc(name);
            let kind = match tool.kind() {
                crate::tools::ToolKind::Read => "read",
                crate::tools::ToolKind::Write => "write",
                crate::tools::ToolKind::ArtifactWrite => "artifact_write",
            };
            serde_json::json!({
                "name": name,
                "kind": kind,
                "live_only": tool.live_only(),
                "summary": doc.summary,
                "args": doc.args,
                "example": doc.example,
                "supports_dry_run": doc.supports_dry_run,
                "supports_cow": kind == "write" && !name.starts_with("cow_"),
                "supports_block_ref": doc.supports_block_ref,
            })
        })
        .collect();
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "cow_merge": true,
        "unified_inline_review": true,
        "verify_gate": true,
        "format_levels": [1, 2],
        "command_count": entries.len(),
        "commands": entries,
    })
}
