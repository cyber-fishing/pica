//! Comprehensive integration tests for `pica_export::batch`:
//! discovery, filtering, layouts, collisions, portable shared/per-note media
//! deduplication, custom syntax + glossary composition, cross-note link
//! policies, output directory safety, incremental skip, concurrency,
//! cancellation, continue-on-error vs fail-fast, fake Pandoc/Typst runtime,
//! and UTF-8 / CJK / emoji / CRLF edge cases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pica_export::{
    BATCH_MANIFEST_FILE, BatchExportProgress, BatchExportRequest, BatchItemStatus,
    BatchMediaLayout, BatchOutputLayout, BatchStage, BatchTargetFormat, BatchVisibilityFilter,
    BundledEnvironment, CancelToken, ExportEnvironment, ExportError, ExportRequest, FailurePolicy,
    FlatCollisionPolicy, GlossaryExportMode, LinkPolicy, ReadyRuntime, RuntimeStatus,
    SinglePlanRequest, load_workspace_custom_syntax, plan_batch_export, plan_single_export,
    run_batch_export,
};
use pica_markdown::{
    CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet, GlossaryEntry, GlossarySource,
    InlineExportStrategy, WORKSPACE_SYNTAX_FILE,
};
use pica_workspace::{
    AssetImportMeta, AssetLedger, AssetOrigin, MANAGED_MEDIA_DIR, WorkspaceConfig, WorkspaceSession,
};

fn tiny_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60,
        0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5F, 0xE5, 0xC3, 0x4B, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

fn tiny_png_alt() -> Vec<u8> {
    // 1x1 solid red RGBA PNG (distinct SHA-256 from tiny_png).
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

/// Fake [`ExportEnvironment`] for fast, deterministic non-Markdown batch tests
/// without spawning external shells.
struct MockEnv {
    ready: bool,
    fail_on_substr: Option<String>,
    status_calls: AtomicUsize,
    run_calls: AtomicUsize,
    recorded_ast_by_output: Mutex<BTreeMap<String, String>>,
}

impl MockEnv {
    fn ready() -> Self {
        Self {
            ready: true,
            fail_on_substr: None,
            status_calls: AtomicUsize::new(0),
            run_calls: AtomicUsize::new(0),
            recorded_ast_by_output: Mutex::default(),
        }
    }

    fn missing() -> Self {
        Self {
            ready: false,
            fail_on_substr: None,
            status_calls: AtomicUsize::new(0),
            run_calls: AtomicUsize::new(0),
            recorded_ast_by_output: Mutex::default(),
        }
    }

    fn failing_on(substr: &str) -> Self {
        Self {
            ready: true,
            fail_on_substr: Some(substr.to_owned()),
            status_calls: AtomicUsize::new(0),
            run_calls: AtomicUsize::new(0),
            recorded_ast_by_output: Mutex::default(),
        }
    }
}

impl ExportEnvironment for MockEnv {
    fn status(&self) -> RuntimeStatus {
        self.status_calls.fetch_add(1, Ordering::Relaxed);
        if self.ready {
            RuntimeStatus::Ready(ReadyRuntime::for_tests("/fake/runtime"))
        } else {
            RuntimeStatus::Missing {
                what: "export-runtime".to_owned(),
            }
        }
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _runtime: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        self.run_calls.fetch_add(1, Ordering::Relaxed);
        let name = request
            .output
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if let Some(bad) = &self.fail_on_substr
            && name.contains(bad)
        {
            return Err(ExportError::Failed {
                tool: "pandoc",
                status: Some(42),
                stderr: format!("simulated conversion error on {name}"),
            });
        }
        let ast_json = request.document.to_json();
        self.recorded_ast_by_output
            .lock()
            .unwrap()
            .insert(name, ast_json.clone());
        std::fs::write(request.output, format!("MOCK-OUT:{ast_json}")).map_err(|e| {
            ExportError::Failed {
                tool: "pandoc",
                status: Some(1),
                stderr: e.to_string(),
            }
        })?;
        Ok(())
    }
}

#[test]
fn portable_markdown_shared_assets_deduplicates_across_nested_depths_and_composes_syntax_glossary()
{
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let out = tmp.path().join("exported");
    std::fs::create_dir_all(&ws).unwrap();

    // Seed workspace `.pica-syntax.toml` with custom inline & block rules.
    let rules = CustomSyntaxRuleSet {
        inline: vec![CustomInlineRule {
            id: "focus".to_owned(),
            name: "Focus".to_owned(),
            start: Some("@@".to_owned()),
            end: Some("@@".to_owned()),
            icon_prefix: Some("★ ".to_owned()),
            export: InlineExportStrategy::Bold,
            ..CustomInlineRule::default()
        }],
        block: vec![CustomBlockRule::preset_card()],
    };
    write_file(
        &ws,
        WORKSPACE_SYNTAX_FILE,
        rules.to_toml().unwrap().as_bytes(),
    );

    // Two distinct source paths with identical PNG bytes must deduplicate to 1 shared asset!
    write_file(&ws, "img/shared.png", &tiny_png());
    write_file(&ws, "docs/sub/copy_of_shared.png", &tiny_png());

    // Root note + nested note + deep note linking to each other & shared media.
    write_file(
        &ws,
        "index.md",
        b"# Home\n\nSee [Guide](docs/guide.md#intro) and ![Hero](img/shared.png).\n\nUses [[term:KV Cache|\xe9\x94\xae\xe5\x80\xbc\xe7\xbc\x93\xe5\xad\x98]].\n",
    );
    write_file(
        &ws,
        "docs/guide.md",
        b"# Guide\n\n## Intro\n\nBack to [Home](../index.md) or [Deep](sub/deep.md).\n\n:::card Overview\n@@Important@@ note.\n:::\n\n![Copy](sub/copy_of_shared.png)\n",
    );
    write_file(
        &ws,
        "docs/sub/deep.md",
        b"# Deep\n\n![RootPic](../../img/shared.png)\n\nLink to [Guide](../guide.md).\n",
    );

    let merged_syntax = load_workspace_custom_syntax(&ws, &CustomSyntaxRuleSet::default()).unwrap();
    let mut req = BatchExportRequest::new(ws.clone(), out.clone(), BatchTargetFormat::Markdown);
    req.all = true;
    req.portable = true;
    req.media_layout = BatchMediaLayout::SharedAssetsDir {
        dir: "media".to_owned(),
    };
    req.glossary_mode = Some(GlossaryExportMode::Footnotes);
    req.workspace_glossary = vec![GlossaryEntry::simple(
        "KV Cache",
        "Caches historical attention key/value tensors.",
        GlossarySource::Workspace,
        None,
    )];
    req.custom_syntax = merged_syntax;

    let env = MockEnv::missing(); // Pure Rust: must NOT require Pandoc!
    let mut stages = Vec::new();
    let report = run_batch_export(
        &req,
        &env,
        &CancelToken::new(),
        &mut |p: BatchExportProgress| {
            stages.push(p.stage);
        },
    )
    .unwrap();

    assert_eq!(report.summary.total, 3);
    assert_eq!(report.summary.exported, 3);
    assert_eq!(report.summary.failed, 0);
    assert_eq!(
        report.summary.assets_copied, 1,
        "identical PNG bytes across two files must deduplicate to 1 physical asset"
    );
    assert!(stages.contains(&BatchStage::Planning));
    assert!(stages.contains(&BatchStage::Exporting));
    assert!(stages.contains(&BatchStage::Publishing));
    assert!(stages.contains(&BatchStage::Completed));
    assert!(out.join(BATCH_MANIFEST_FILE).is_file());

    // Verify exact multi-depth relative asset paths:
    // - root: `media/pica-...png`
    // - depth 1 (`docs/guide.md`): `../media/pica-...png`
    // - depth 2 (`docs/sub/deep.md`): `../../media/pica-...png`
    let root_md = std::fs::read_to_string(out.join("index.md")).unwrap();
    let guide_md = std::fs::read_to_string(out.join("docs/guide.md")).unwrap();
    let deep_md = std::fs::read_to_string(out.join("docs/sub/deep.md")).unwrap();

    assert!(root_md.contains("![Hero](media/pica-"), "{root_md}");
    assert!(
        root_md.contains("[Guide](docs/guide.md#intro)"),
        "{root_md}"
    );
    assert!(
        root_md.contains("[^g1]: **KV Cache**"),
        "glossary footnotes composed: {root_md}"
    );
    assert!(
        !root_md.contains("[[term:"),
        "no raw glossary syntax: {root_md}"
    );

    assert!(guide_md.contains("![Copy](../media/pica-"), "{guide_md}");
    assert!(
        guide_md.contains("#### Overview"),
        "custom block degraded: {guide_md}"
    );
    assert!(
        guide_md.contains("**★ Important**"),
        "custom inline degraded: {guide_md}"
    );
    assert!(!guide_md.contains(":::card"), "{guide_md}");

    assert!(
        deep_md.contains("![RootPic](../../media/pica-"),
        "{deep_md}"
    );
    assert!(deep_md.contains("[Guide](../guide.md)"), "{deep_md}");

    // Exactly one asset file exists in `out/media`.
    let media_files: Vec<_> = std::fs::read_dir(out.join("media"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(media_files.len(), 1, "{media_files:?}");
}

#[test]
fn portable_markdown_supports_per_note_assets_split_by_kind_cdn_and_ledger_profiles() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("notes")).unwrap();
    write_file(&ws, "notes/a.md", b"# init\n");

    let session = WorkspaceSession::open_unwatched(&ws, WorkspaceConfig::default()).unwrap();
    let doc = session.resolve("notes/a.md").unwrap();
    let store = session.asset_store(MANAGED_MEDIA_DIR).unwrap();
    let img1 = store
        .import_bytes_with_meta(
            &doc,
            &tiny_png(),
            &AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: Some("hero.png".into()),
            },
        )
        .unwrap();
    let img2 = store
        .import_bytes_with_meta(
            &doc,
            &tiny_png_alt(),
            &AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: Some("alt.png".into()),
            },
        )
        .unwrap();

    // Assign a public URL profile for img1 only; img2 falls back to media_base_url.
    let vault_dir = ws.join(MANAGED_MEDIA_DIR);
    let mut ledger = AssetLedger::load(&vault_dir);
    let id1 = ledger
        .by_relative_path(img1.path.as_str())
        .unwrap()
        .asset_id
        .clone();
    assert!(ledger.set_public_url(&id1, "blog", "https://static.example.com/hero.png"));
    ledger.save(&vault_dir).unwrap();

    let md = format!("# Note\n\n{}\n\n{}\n", img1.markdown, img2.markdown);
    write_file(&ws, "notes/a.md", md.as_bytes());

    // 1. Per-note assets + split_media_by_kind
    let out_per_note = tmp.path().join("out-per-note");
    let mut req = BatchExportRequest::new(
        ws.clone(),
        out_per_note.clone(),
        BatchTargetFormat::Markdown,
    );
    req.all = true;
    req.portable = true;
    req.media_layout = BatchMediaLayout::PerNoteAssets {
        dir: "assets".to_owned(),
    };
    req.split_media_by_kind = true;
    let rep =
        run_batch_export(&req, &MockEnv::missing(), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(rep.summary.assets_copied, 2);
    let a_md = std::fs::read_to_string(out_per_note.join("notes/a.md")).unwrap();
    assert!(a_md.contains("(assets/images/pica-"), "{a_md}");
    assert!(out_per_note.join("notes/assets/images").is_dir());

    // 2. Public URL profile + media_base_url fallback
    let out_cdn = tmp.path().join("out-cdn");
    let mut req_cdn = BatchExportRequest::new(ws, out_cdn.clone(), BatchTargetFormat::Markdown);
    req_cdn.all = true;
    req_cdn.portable = true;
    req_cdn.public_url_profile = Some("blog".to_owned());
    req_cdn.media_base_url = Some("https://cdn.example.com/kb".to_owned());
    let rep_cdn = run_batch_export(
        &req_cdn,
        &MockEnv::missing(),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep_cdn.summary.assets_copied, 2);
    let cdn_md = std::fs::read_to_string(out_cdn.join("notes/a.md")).unwrap();
    assert!(
        cdn_md.contains("https://static.example.com/hero.png"),
        "{cdn_md}"
    );
    assert!(
        cdn_md.contains("https://cdn.example.com/kb/assets/pica-"),
        "{cdn_md}"
    );
}

#[test]
fn flat_layout_detects_collisions_and_suffix_policy_disambiguates_deterministically() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let out = tmp.path().join("out");
    write_file(&ws, "a/intro.md", b"# A\nSee [B](../b/intro.md)\n");
    write_file(&ws, "b/intro.md", b"# B\nSee [A](../a/intro.md)\n");

    // Default flat collision = Error must fail during plan() with zero disk writes.
    let mut req_err = BatchExportRequest::new(ws.clone(), out.clone(), BatchTargetFormat::Markdown);
    req_err.all = true;
    req_err.layout = BatchOutputLayout::Flat {
        collision: FlatCollisionPolicy::Error,
    };
    let err = plan_batch_export(&req_err, &MockEnv::missing()).unwrap_err();
    assert!(err.to_string().contains("collision"), "{err}");
    assert!(!out.exists());

    // Suffix policy disambiguates deterministically (`intro.md`, `intro-2.md`) AND rewrites links!
    let mut req_suffix = req_err;
    req_suffix.layout = BatchOutputLayout::Flat {
        collision: FlatCollisionPolicy::Suffix,
    };
    let report = run_batch_export(
        &req_suffix,
        &MockEnv::missing(),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(report.summary.exported, 2);
    let first = std::fs::read_to_string(out.join("intro.md")).unwrap();
    let second = std::fs::read_to_string(out.join("intro-2.md")).unwrap();
    assert!(first.contains("[B](intro-2.md)"), "{first}");
    assert!(second.contains("[A](intro.md)"), "{second}");
}

#[test]
fn discovery_filters_drafts_site_visibility_tags_globs_gitignore_and_picaignore() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let out = tmp.path().join("out");

    write_file(&ws, ".gitignore", b"ignored/\n");
    write_file(&ws, ".picaignore", b"private/\n");
    write_file(
        &ws,
        ".pica-site.toml",
        b"hidden = [\"hidden_by_site.md\"]\n",
    );
    write_file(&ws, "ignored/skip.md", b"# Ignored\n");
    write_file(&ws, "private/skip.md", b"# Private\n");
    write_file(&ws, ".pica-cache/internal.md", b"# Cache\n");
    write_file(
        &ws,
        "hidden_by_site.md",
        b"---\ntags: [rust]\n---\n# Hidden\n",
    );
    write_file(
        &ws,
        "docs/draft.md",
        b"---\ndraft: true\ntags: [rust]\n---\n# Draft\n",
    );
    write_file(
        &ws,
        "docs/unpub.md",
        b"---\npublish: false\ntags: [rust]\n---\n# Unpub\n",
    );
    write_file(
        &ws,
        "docs/keep_fm.md",
        b"---\ntags: [Rust, Guide]\n---\n# Keep FM\n",
    );
    write_file(
        &ws,
        "docs/keep_inline.md",
        b"# Keep Inline\n\nTagged with #rust in prose.\n",
    );
    write_file(
        &ws,
        "docs/other_tag.md",
        b"---\ntags: [python]\n---\n# Other\n",
    );
    write_file(
        &ws,
        "docs/exclude_me.md",
        b"---\ntags: [rust]\n---\n# Excluded by glob\n",
    );

    let mut req = BatchExportRequest::new(ws, out, BatchTargetFormat::Markdown);
    req.all = true;
    req.visibility = BatchVisibilityFilter::ExcludeDrafts;
    req.tags = vec!["rust".to_owned()];
    req.include_globs = vec!["docs/**/*.md".to_owned()];
    req.exclude_globs = vec!["**/exclude_*".to_owned()];

    let plan = plan_batch_export(&req, &MockEnv::missing()).unwrap();
    let sources: Vec<&str> = plan.items.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(sources, vec!["docs/keep_fm.md", "docs/keep_inline.md"]);
}

#[test]
fn link_policies_rewrite_plain_and_strict_behave_accurately() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    write_file(&ws, "a.md", b"# A\nSee [B](b.md#sec), [Out](outside_batch.md), [Gone](missing.md), and ![Bad](nope.png).\n");
    write_file(&ws, "b.md", b"# B\n## Sec\n");
    write_file(&ws, "outside_batch.md", b"# Outside\n");

    // 1. Strict rejects broken/out-of-batch/missing media in plan() with zero disk writes.
    let out_strict = tmp.path().join("out-strict");
    let mut req_strict =
        BatchExportRequest::new(ws.clone(), out_strict.clone(), BatchTargetFormat::Markdown);
    req_strict.inputs = vec![PathBuf::from("a.md"), PathBuf::from("b.md")];
    req_strict.link_policy = LinkPolicy::Strict;
    let err = plan_batch_export(&req_strict, &MockEnv::missing()).unwrap_err();
    assert!(err.to_string().contains("strict"), "{err}");
    assert!(!out_strict.exists());

    // 2. Plain turns local cross-note/broken links into plain text while recording warnings.
    let out_plain = tmp.path().join("out-plain");
    let mut req_plain =
        BatchExportRequest::new(ws.clone(), out_plain.clone(), BatchTargetFormat::Markdown);
    req_plain.inputs = vec![PathBuf::from("a.md"), PathBuf::from("b.md")];
    req_plain.link_policy = LinkPolicy::Plain;
    let rep = run_batch_export(
        &req_plain,
        &MockEnv::missing(),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert!(!rep.warnings.is_empty());
    let a_out = std::fs::read_to_string(out_plain.join("a.md")).unwrap();
    assert!(a_out.contains("See B, Out, Gone,"), "{a_out}");
    assert!(!a_out.contains("(b.md#sec)"), "{a_out}");

    // 3. Non-Markdown (PDF via MockEnv) rewrites `[B](b.md#sec)` -> `b.pdf#sec` on the Pandoc AST!
    let out_pdf = tmp.path().join("out-pdf");
    let mut req_pdf = BatchExportRequest::new(ws, out_pdf.clone(), BatchTargetFormat::Pdf);
    req_pdf.inputs = vec![PathBuf::from("a.md"), PathBuf::from("b.md")];
    req_pdf.link_policy = LinkPolicy::Rewrite;
    let env = MockEnv::ready();
    let rep_pdf = run_batch_export(&req_pdf, &env, &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(rep_pdf.summary.exported, 2);
    let ast_a = env
        .recorded_ast_by_output
        .lock()
        .unwrap()
        .get("a.pdf")
        .unwrap()
        .clone();
    assert!(
        ast_a.contains("b.pdf#sec"),
        "AST must rewrite .md link to .pdf: {ast_a}"
    );
}

#[test]
fn output_directory_safety_guard_and_workspace_sandbox_enforce_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    write_file(&ws, "a.md", b"# A\n");
    write_file(tmp.path(), "outside.md", b"# Outside\n");

    // 1. Refuse output == workspace, inside workspace, and parent of workspace.
    for bad_out in [ws.clone(), ws.join("out"), tmp.path().to_path_buf()] {
        let mut req =
            BatchExportRequest::new(ws.clone(), bad_out.clone(), BatchTargetFormat::Markdown);
        req.all = true;
        req.overwrite = true; // Even `--overwrite` must NEVER bypass workspace containment!
        let err = plan_batch_export(&req, &MockEnv::missing()).unwrap_err();
        assert!(
            err.to_string().contains("outside the workspace"),
            "{bad_out:?}: {err}"
        );
    }

    // 2. Refuse non-empty unfamiliar directory unless `--overwrite` is explicitly passed.
    let foreign = tmp.path().join("foreign");
    write_file(&foreign, "keep.txt", b"precious");
    let mut req = BatchExportRequest::new(ws.clone(), foreign.clone(), BatchTargetFormat::Markdown);
    req.all = true;
    assert!(matches!(
        plan_batch_export(&req, &MockEnv::missing()),
        Err(ExportError::OutputExists { .. })
    ));

    // With `--overwrite`, it succeeds cleanly!
    req.overwrite = true;
    let rep =
        run_batch_export(&req, &MockEnv::missing(), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(rep.summary.exported, 1);

    // 3. Refuse input path escaping workspace sandbox.
    let mut escape_req =
        BatchExportRequest::new(ws, tmp.path().join("ok_out"), BatchTargetFormat::Markdown);
    escape_req.inputs = vec![tmp.path().join("outside.md")];
    let err = plan_batch_export(&escape_req, &MockEnv::missing()).unwrap_err();
    assert!(err.to_string().contains("sandbox"), "{err}");
}

#[test]
fn incremental_export_skips_unchanged_notes_and_reexports_on_source_or_media_change() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let out = tmp.path().join("out");
    write_file(&ws, "pic.png", &tiny_png());
    write_file(&ws, "a.md", b"# A\n![P](pic.png)\n");
    write_file(&ws, "b.md", b"# B\nHello\n");

    let mut req = BatchExportRequest::new(ws.clone(), out.clone(), BatchTargetFormat::Markdown);
    req.all = true;
    req.portable = true;
    req.incremental = true;

    // Run 1: exports both notes.
    let r1 = run_batch_export(&req, &MockEnv::missing(), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(
        (
            r1.summary.exported,
            r1.summary.skipped,
            r1.summary.assets_copied
        ),
        (2, 0, 1)
    );

    // Run 2 (no changes): skips both notes and preserves intact output + assets!
    let r2 = run_batch_export(&req, &MockEnv::missing(), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!((r2.summary.exported, r2.summary.skipped), (0, 2));
    assert!(out.join("a.md").is_file());
    assert!(out.join("b.md").is_file());
    assert_eq!(std::fs::read_dir(out.join("assets")).unwrap().count(), 1);

    // Modify referenced media `pic.png` -> only `a.md` re-exports, `b.md` stays skipped!
    write_file(&ws, "pic.png", &tiny_png_alt());
    let r3 = run_batch_export(&req, &MockEnv::missing(), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!((r3.summary.exported, r3.summary.skipped), (1, 1));
    assert_eq!(r3.items[0].status, BatchItemStatus::Exported);
    assert_eq!(r3.items[1].status, BatchItemStatus::Skipped);
}

#[test]
fn continue_on_error_vs_fail_fast_and_cancellation_staging_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    write_file(&ws, "a_ok.md", b"# A\n");
    write_file(&ws, "b_boom.md", b"# B\n");
    write_file(&ws, "c_ok.md", b"# C\n");

    // 1. ContinueOnError (default): exports a_ok and c_ok, reports b_boom failure.
    let out_cont = tmp.path().join("out-cont");
    let mut req_cont =
        BatchExportRequest::new(ws.clone(), out_cont.clone(), BatchTargetFormat::Html);
    req_cont.all = true;
    req_cont.jobs = 2;
    req_cont.failure_policy = FailurePolicy::ContinueOnError;
    let rep_cont = run_batch_export(
        &req_cont,
        &MockEnv::failing_on("b_boom"),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep_cont.summary.exported, 2);
    assert_eq!(rep_cont.summary.failed, 1);
    assert!(out_cont.join("a_ok.html").is_file());
    assert!(!out_cont.join("b_boom.html").exists());
    assert!(out_cont.join("c_ok.html").is_file());

    // 2. FailFast: stops early and discards staging (output dir never created!).
    let out_ff = tmp.path().join("out-ff");
    let mut req_ff = BatchExportRequest::new(ws.clone(), out_ff.clone(), BatchTargetFormat::Html);
    req_ff.all = true;
    req_ff.jobs = 1;
    req_ff.failure_policy = FailurePolicy::FailFast;
    let rep_ff = run_batch_export(
        &req_ff,
        &MockEnv::failing_on("b_boom"),
        &CancelToken::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(rep_ff.summary.failed, 1);
    assert!(
        !out_ff.exists(),
        "fail-fast must leave target output untouched"
    );
    // No leftover staging directories next to out_ff.
    let leftover_staging: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".pica-export-"))
        .collect();
    assert!(leftover_staging.is_empty(), "{leftover_staging:?}");

    // 3. Cancellation leaves zero output and zero staging residue.
    let out_cancel = tmp.path().join("out-cancel");
    let mut req_cancel =
        BatchExportRequest::new(ws, out_cancel.clone(), BatchTargetFormat::Markdown);
    req_cancel.all = true;
    let token = CancelToken::new();
    token.cancel();
    let err = run_batch_export(&req_cancel, &MockEnv::missing(), &token, &mut |_| {}).unwrap_err();
    assert!(matches!(err, ExportError::Cancelled));
    assert!(!out_cancel.exists());
}

#[test]
fn utf8_cjk_emoji_spaces_and_crlf_preserve_losslessly() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("工作区 🚀");
    let out = tmp.path().join("导出结果 📦");
    write_file(&ws, "资源/封面 图.png", &tiny_png());
    write_file(
        &ws,
        "笔记/第一篇 😀.md",
        "---\r\ntitle: 第一篇\r\n---\r\n\r\n# 标题\r\n\r\n见 [第二篇](第二篇%20文档.md#小节) 与 ![图](../资源/封面%20图.png)\r\n"
            .as_bytes(),
    );
    write_file(
        &ws,
        "笔记/第二篇 文档.md",
        "# 第二篇\r\n\r\n## 小节\r\n".as_bytes(),
    );

    let mut req = BatchExportRequest::new(ws, out.clone(), BatchTargetFormat::Markdown);
    req.all = true;
    req.portable = true;
    let rep =
        run_batch_export(&req, &MockEnv::missing(), &CancelToken::new(), &mut |_| {}).unwrap();
    assert_eq!(rep.summary.exported, 2);
    assert_eq!(rep.summary.assets_copied, 1);

    let exported = std::fs::read_to_string(out.join("笔记/第一篇 😀.md")).unwrap();
    assert!(exported.contains("\r\n"), "CRLF preserved losslessly");
    assert!(exported.contains("![图](../assets/pica-"), "{exported}");
    assert!(
        exported.contains("[第二篇](第二篇%20文档.md#小节)"),
        "{exported}"
    );
}

#[test]
fn single_plan_dry_run_checks_runtime_and_missing_media_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    write_file(&ws, "note.md", b"# Hello\n![Missing](nope.png)\n");
    let out_pdf = tmp.path().join("note.pdf");

    let env = BundledEnvironment::at(tmp.path().join("missing-runtime"));
    let report = plan_single_export(
        &SinglePlanRequest {
            input: &ws.join("note.md"),
            workspace_root: Some(&ws),
            output: Some(&out_pdf),
            format: BatchTargetFormat::Pdf,
            portable: false,
            assets_dir: "assets",
            media_base_url: None,
            custom_syntax: &CustomSyntaxRuleSet::default(),
            workspace_glossary: &[],
            glossary_mode: None,
            strict: false,
        },
        &env,
    )
    .unwrap();

    assert_eq!(report.mode, "single");
    assert!(report.dry_run);
    assert!(report.runtime.required);
    assert!(!report.runtime.ready);
    assert!(!out_pdf.exists());
    assert!(
        report.items[0]
            .warnings
            .iter()
            .any(|w| w.target == "nope.png")
    );
}
