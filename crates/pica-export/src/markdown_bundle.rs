//! Pure-Rust lossless CST Markdown bundle exporter.
//!
//! Exports a Markdown document together with its referenced local media assets
//! (from `.pica-assets/{images,audio,video}/` or any workspace folder) into a
//! clean, portable directory whose media subdirectory name and link format are
//! chosen by the user:
//!
//! ```text
//! output-dir/
//! ├─ note.md
//! └─ images/                     # or assets/, img/, media/, or "." (flat)
//!    ├─ pica-<hash>.png          # or images/ + audio/ + video/ when split_by_kind
//!    └─ pica-<hash>.mp4
//! ```
//!
//! Never uses regex: walks the canonical `pica-markdown` lossless CST, replacing
//! ONLY the exact destination byte ranges of Markdown `Image`, `Link`,
//! `LinkReferenceDefinition`, and CST `HtmlBlock` / `InlineHtml` `<img/video/audio/source>`
//! attributes so frontmatter, LaTeX math, callouts, code blocks, and formatting
//! survive byte-for-byte intact.
//!
//! Also supports optional publish-link assignment:
//! - Per-asset URLs recorded in `.pica-assets/ledger.json` (`public_url_profile`), or
//! - A CDN prefix (`media_base_url`, e.g. `https://cdn.example.com/posts`).

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::ops::Range;
use std::path::{Path, PathBuf};

use pica_buffer::{Revision, Rope};
use pica_markdown::SyntaxTree;
use pica_media::{MediaKind, copy_hashed, probe_reader};
use pica_workspace::link_scan::{
    apply_span_replacements, collect_destination_spans, split_local_destination,
};
use pica_workspace::uri::{decode_link_component_lossy, encode_markdown_path};
use pica_workspace::{AssetLedger, MANAGED_MEDIA_DIR};

use crate::assets::degrade_if_enabled;
use crate::error::ExportError;
use crate::job::ExportReport;
use crate::materialize::{canonical_workspace_dirs, is_hidden_dot_path};
use crate::portable::{
    create_staging_dir, directory_size, ensure_free, publish, safe_extension, validate_file_name,
};

/// Parameters for a lossless Markdown + custom-directory media bundle export.
#[derive(Clone, Debug)]
pub struct MarkdownBundleRequest<'a> {
    /// Parsed lossless CST of `source`.
    pub tree: &'a SyntaxTree,
    /// Full Markdown source text.
    pub source: &'a Rope,
    /// Document revision recorded in the returned [`ExportReport`].
    pub revision: Revision,
    /// Directory containing the source Markdown file (relative targets resolve here).
    pub document_dir: &'a Path,
    /// Workspace root sandboxing all local resource reads.
    pub resource_root: &'a Path,
    /// Output directory to create (must not exist or must be empty).
    pub output_dir: &'a Path,
    /// Exported Markdown filename inside `output_dir` (e.g. `"guide.md"`).
    pub file_name: &'a str,
    /// Target media subfolder inside `output_dir` (e.g. `"assets"`, `"images"`,
    /// `"media/img"`, or `"."` to place media directly beside the `.md` file).
    pub assets_dir: &'a str,
    /// When `true`, separates exported media into `images/`, `audio/`, and `video/`
    /// subdirectories inside `assets_dir`.
    pub split_by_kind: bool,
    /// Optional CDN / public web base URL (e.g. `"https://cdn.example.com/blog"`).
    /// When set, exported Markdown links point to `<base>/<relative_asset_path>`
    /// while the referenced files are still staged in `output_dir/<assets_dir>` ready to upload.
    pub media_base_url: Option<&'a str>,
    /// Optional publish profile name looked up in `.pica-assets/ledger.json`'s
    /// `public_urls` map before falling back to `media_base_url` or relative paths.
    pub public_url_profile: Option<&'a str>,
    /// Optional active custom syntax rules degraded into standard Markdown before bundling.
    pub custom_syntax: Option<&'a pica_markdown::CustomSyntaxRuleSet>,
}

/// Validates a user-supplied relative asset subdirectory (`"assets"`, `"images"`,
/// `"img/2026"`, or `"."` for flat output beside the Markdown file).
///
/// # Errors
///
/// Returns [`ExportError::InvalidArgument`] for absolute paths, backslashes,
/// `..` traversal, control characters, or empty segments.
pub fn validate_assets_dir(dir: &str) -> Result<String, ExportError> {
    let trimmed = dir.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(".".to_owned());
    }
    let normalized = trimmed.trim_end_matches('/');
    if normalized.is_empty() || normalized == "." {
        return Ok(".".to_owned());
    }
    if normalized.len() > 256
        || normalized.starts_with('/')
        || normalized.contains(['\\', '\0'])
        || normalized.chars().any(char::is_control)
        || normalized
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(ExportError::invalid_argument(
            "the media export directory must be a safe relative folder name (or `.`)",
        ));
    }
    Ok(normalized.to_owned())
}

/// Exports one Markdown document and its referenced local media files into a
/// portable directory using pure-Rust lossless CST rewriting (zero Pandoc required).
///
/// # Errors
///
/// Returns [`ExportError`] for invalid arguments, non-empty output directory,
/// or filesystem I/O failures.
pub fn export_markdown_bundle(
    req: &MarkdownBundleRequest<'_>,
) -> Result<ExportReport, ExportError> {
    validate_file_name(req.file_name)?;
    let assets_dir = validate_assets_dir(req.assets_dir)?;
    if let Some(base) = req.media_base_url {
        let trimmed = base.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with("https://")
            && !trimmed.starts_with("http://")
        {
            return Err(ExportError::invalid_argument(
                "media_base_url must start with https:// or http://",
            ));
        }
    }

    let (doc_dir, root) = canonical_workspace_dirs(req.document_dir, req.resource_root)?;

    ensure_free(req.output_dir)?;
    let stage = create_staging_dir(req.output_dir, true)?;

    let degraded_storage = degrade_if_enabled(
        req.tree,
        req.source,
        req.custom_syntax,
        pica_markdown::ExportDegradeTarget::Markdown,
    );
    let (active_tree, active_source) = match &degraded_storage {
        Some((rope, tree)) => (tree, rope),
        None => (req.tree, req.source),
    };
    let source_text = active_source.to_string();
    let ledger = AssetLedger::load(&root.join(MANAGED_MEDIA_DIR));
    let ledger_by_rel: BTreeMap<&str, &pica_workspace::AssetProvenance> = ledger
        .entries
        .values()
        .map(|entry| (entry.relative_path.as_str(), entry))
        .collect();

    // 1. Collect every local destination byte span from the lossless CST.
    let mut spans = Vec::new();
    collect_destination_spans(active_tree, active_source, &source_text, &mut spans);

    // 2. Stage referenced local media files & compute exact destination replacements.
    let mut staged_by_real: HashMap<PathBuf, StagedBundleMedia> = HashMap::new();
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let mut skipped = Vec::new();
    let mut assets_written = 0_usize;

    for span in spans {
        let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
            continue;
        };
        let Some(real) = resolve_local_file(&doc_dir, &root, path_part) else {
            if span.is_embed {
                skipped.push(span.decoded);
            }
            continue;
        };
        let staged = if let Some(existing) = staged_by_real.get(&real) {
            existing.clone()
        } else {
            match stage_local_media(
                &real,
                &root,
                stage.path(),
                &assets_dir,
                req.split_by_kind,
                req.media_base_url,
                req.public_url_profile,
                &ledger_by_rel,
            )? {
                Some((info, created)) => {
                    if created {
                        assets_written += 1;
                    }
                    staged_by_real.insert(real.clone(), info.clone());
                    info
                }
                None => {
                    if span.is_embed {
                        skipped.push(span.decoded);
                    }
                    continue;
                }
            }
        };

        let rewritten = if suffix_part.is_empty() {
            staged.link_url
        } else {
            format!("{}{suffix_part}", staged.link_url)
        };
        replacements.push((span.byte_range, rewritten));
    }

    // 3. Apply span replacements in reverse byte order (100% lossless outside replaced spans).
    let (output_md, _) = apply_span_replacements(&source_text, &mut replacements);

    let md_path = stage.path().join(req.file_name);
    std::fs::write(&md_path, output_md.as_bytes())
        .map_err(|error| ExportError::io("writing exported Markdown", error))?;

    let bytes = directory_size(stage.path())?;
    publish(stage.path(), req.output_dir)?;

    Ok(ExportReport {
        output: req.output_dir.to_path_buf(),
        revision: req.revision,
        bytes,
        portable: true,
        assets: assets_written,
        skipped,
    })
}

#[derive(Clone, Debug)]
struct StagedBundleMedia {
    link_url: String,
}

#[allow(clippy::too_many_arguments)]
fn stage_local_media(
    real: &Path,
    workspace_root: &Path,
    stage_root: &Path,
    assets_dir: &str,
    split_by_kind: bool,
    media_base_url: Option<&str>,
    public_url_profile: Option<&str>,
    ledger_by_rel: &BTreeMap<&str, &pica_workspace::AssetProvenance>,
) -> Result<Option<(StagedBundleMedia, bool)>, ExportError> {
    let mut file =
        File::open(real).map_err(|error| ExportError::io("opening media file", error))?;
    let probe =
        probe_reader(&mut file).map_err(|error| ExportError::io("probing media file", error))?;
    let Some(probe) = probe else {
        // Non-media links (e.g. another `.md` note) are left untouched by Markdown bundle export.
        return Ok(None);
    };
    let kind = probe.kind;
    let max_bytes = kind.max_copy_bytes();
    let len = file
        .metadata()
        .map_err(|error| ExportError::io("inspecting media file", error))?
        .len();
    if len > max_bytes {
        return Ok(None);
    }

    // Rewind and compute SHA-256 while copying into a temporary buffer/file.
    use std::io::Seek as _;
    file.seek(std::io::SeekFrom::Start(0))
        .map_err(|error| ExportError::io("rewinding media file", error))?;

    let kind_subdir = match kind {
        MediaKind::Image => "images",
        MediaKind::Audio => "audio",
        MediaKind::Video => "video",
    };

    let rel_dir = match (assets_dir, split_by_kind) {
        (".", false) => String::new(),
        (".", true) => kind_subdir.to_owned(),
        (dir, false) => dir.to_owned(),
        (dir, true) => format!("{dir}/{kind_subdir}"),
    };
    let dest_dir = if rel_dir.is_empty() {
        stage_root.to_path_buf()
    } else {
        stage_root.join(&rel_dir)
    };
    std::fs::create_dir_all(&dest_dir)
        .map_err(|error| ExportError::io("creating exported media directory", error))?;

    let mut part = tempfile::Builder::new()
        .prefix(".pica-bundle-")
        .tempfile_in(&dest_dir)
        .map_err(|error| ExportError::io("staging exported media file", error))?;
    let copied = copy_hashed(
        &mut file,
        part.as_file_mut(),
        max_bytes,
        &|| false,
        &mut |_| {},
    )
    .map_err(|error| {
        ExportError::io(
            "copying media asset",
            std::io::Error::other(format!("{error:?}")),
        )
    })?;

    let ext = safe_extension(real);
    let file_name = format!("pica-{}.{ext}", &copied.digest[..32]);
    let target = dest_dir.join(&file_name);
    let created = if target.is_file() {
        false
    } else {
        part.persist(&target)
            .map_err(|error| ExportError::io("placing exported media file", error.error))?;
        true
    };

    let rel_asset_path = if rel_dir.is_empty() {
        file_name
    } else {
        format!("{rel_dir}/{file_name}")
    };

    // Resolve output URL priority:
    // 1. Assigned per-asset URL in `.pica-assets/ledger.json` for `public_url_profile`
    // 2. Explicit `media_base_url` prefix (`https://cdn.example.com/<rel_asset_path>`)
    // 3. Clean relative path (`<assets_dir>/[images|audio|video/]pica-<hash>.<ext>`)
    let ledger_url = public_url_profile.and_then(|profile| {
        let ws_rel = real.strip_prefix(workspace_root).ok()?;
        let ws_rel_str = ws_rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        ledger_by_rel
            .get(ws_rel_str.as_str())
            .and_then(|prov| prov.public_urls.get(profile))
            .cloned()
    });

    let link_url = if let Some(url) = ledger_url {
        url
    } else if let Some(base) = media_base_url.map(str::trim).filter(|b| !b.is_empty()) {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            encode_markdown_path(&rel_asset_path)
        )
    } else {
        encode_markdown_path(&rel_asset_path)
    };

    Ok(Some((StagedBundleMedia { link_url }, created)))
}

fn resolve_local_file(doc_dir: &Path, workspace_root: &Path, raw_path: &str) -> Option<PathBuf> {
    let decoded = decode_link_component_lossy(raw_path);
    let candidate = if let Some(from_root) = decoded.strip_prefix('/') {
        workspace_root.join(from_root)
    } else {
        doc_dir.join(decoded)
    };
    let real = candidate.canonicalize().ok()?;
    (real.starts_with(workspace_root)
        && real.is_file()
        && !is_hidden_dot_path(workspace_root, &real))
    .then_some(real)
}

#[cfg(test)]
mod tests {
    use pica_markdown::DialectFlags;
    use pica_workspace::{AssetImportMeta, AssetOrigin, WorkspaceConfig, WorkspaceSession};

    use super::*;

    fn tiny_png() -> Vec<u8> {
        // Minimal valid 1x1 RGBA PNG.
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x60, 0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5F, 0xE5,
            0xC3, 0x4B, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    fn tiny_mp4() -> Vec<u8> {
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
        [
            boxed(b"ftyp", b"isom\0\0\0\0isom"),
            boxed(b"moov", &boxed(b"trak", &mdia)),
        ]
        .concat()
    }

    #[test]
    fn lossless_markdown_bundle_exports_to_custom_dir_and_rewrites_vault_links_cleanly() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(ws.join("notes")).expect("notes");
        std::fs::write(ws.join("notes/guide.md"), "# init\n").expect("seed");
        let session = WorkspaceSession::open(&ws, WorkspaceConfig::default()).expect("session");
        let doc = session.resolve("notes/guide.md").expect("doc");
        let store = session.asset_store(MANAGED_MEDIA_DIR).expect("vault");

        let img = store
            .import_bytes_with_meta(
                &doc,
                &tiny_png(),
                &AssetImportMeta {
                    origin: AssetOrigin::Clipboard,
                    original_name: Some("hero.png".into()),
                },
            )
            .expect("img");
        let video_src = tmp.path().join("demo.mp4");
        std::fs::write(&video_src, tiny_mp4()).expect("mp4");
        let vid = store.import_file(&doc, &video_src).expect("vid");

        let md = format!(
            "---\ntitle: 导出测试\n---\n\n# 标题\n\n{}\n\n<video src=\"{}\"></video>\n\n```md\n{}\n```\n\n$$\nE = mc^2\n$$\n",
            img.markdown, vid.destination, img.markdown
        );
        let rope = Rope::from(md.as_str());
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

        // 1. Export into custom `media_out/images` & `media_out/video` with split_by_kind = true!
        let out_dir = tmp.path().join("export-split");
        let report = export_markdown_bundle(&MarkdownBundleRequest {
            tree: &tree,
            source: &rope,
            revision: Revision::default(),
            document_dir: &ws.join("notes"),
            resource_root: &ws,
            output_dir: &out_dir,
            file_name: "guide.md",
            assets_dir: "media",
            split_by_kind: true,
            media_base_url: None,
            public_url_profile: None,
            custom_syntax: None,
        })
        .expect("export split");

        assert_eq!(report.assets, 2);
        assert!(report.skipped.is_empty());
        let exported = std::fs::read_to_string(out_dir.join("guide.md")).expect("exported md");
        assert!(
            exported.contains("---\ntitle: 导出测试\n---"),
            "frontmatter preserved"
        );
        assert!(exported.contains("$$\nE = mc^2\n$$"), "math preserved");
        assert!(
            exported.contains("![](media/images/pica-"),
            "image rewritten: {exported}"
        );
        assert!(
            exported.contains("<video src=\"media/video/pica-"),
            "video rewritten: {exported}"
        );
        // Code block must remain completely untouched!
        assert!(
            exported.contains(&format!("```md\n{}\n```", img.markdown)),
            "code fence untouched: {exported}"
        );
        // Zero `.pica-assets` outside the literal code block!
        let outside_fence = exported.split("```md").next().unwrap_or("");
        assert!(
            !outside_fence.contains(".pica-assets"),
            "no vault path leakage"
        );

        // 2. Export with custom ledger CDN URL + fallback media_base_url!
        let vault_abs = ws.join(MANAGED_MEDIA_DIR);
        let mut ledger = AssetLedger::load(&vault_abs);
        let img_id = ledger
            .by_relative_path(img.path.as_str())
            .expect("img in ledger")
            .asset_id
            .clone();
        assert!(ledger.set_public_url(&img_id, "blog", "https://static.pica.dev/img/hero.png"));
        ledger.save(&vault_abs).expect("save ledger");

        let out_cdn = tmp.path().join("export-cdn");
        let report_cdn = export_markdown_bundle(&MarkdownBundleRequest {
            tree: &tree,
            source: &rope,
            revision: Revision::default(),
            document_dir: &ws.join("notes"),
            resource_root: &ws,
            output_dir: &out_cdn,
            file_name: "guide.md",
            assets_dir: "img",
            split_by_kind: false,
            media_base_url: Some("https://cdn.example.com/posts"),
            public_url_profile: Some("blog"),
            custom_syntax: None,
        })
        .expect("export cdn");
        assert_eq!(report_cdn.assets, 2);
        let exported_cdn = std::fs::read_to_string(out_cdn.join("guide.md")).expect("cdn md");
        assert!(
            exported_cdn.contains("![](https://static.pica.dev/img/hero.png)"),
            "ledger public_url used: {exported_cdn}"
        );
        assert!(
            exported_cdn.contains("<video src=\"https://cdn.example.com/posts/img/pica-"),
            "fallback media_base_url used: {exported_cdn}"
        );
    }

    #[test]
    fn zero_config_builtin_proof_and_fold_degrade_in_markdown_bundle_and_html() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir");
        let md = "# Note\n\n:::proof 策略梯度推导\n利用对数求导技巧。\n:::\n\n:::fold 选读\n补充说明。\n:::\n";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, pica_markdown::DialectFlags::pica());

        // Markdown bundle export with `custom_syntax: None` still degrades built-in `:::proof` / `:::fold`.
        let out = tmp.path().join("out-md");
        export_markdown_bundle(&MarkdownBundleRequest {
            tree: &tree,
            source: &rope,
            revision: Revision::default(),
            document_dir: &ws,
            resource_root: &ws,
            output_dir: &out,
            file_name: "note.md",
            assets_dir: "assets",
            split_by_kind: false,
            media_base_url: None,
            public_url_profile: None,
            custom_syntax: None,
        })
        .expect("export bundle");
        let exported = std::fs::read_to_string(out.join("note.md")).expect("read exported");
        assert!(!exported.contains(":::proof"), "degraded: {exported}");
        assert!(
            exported.contains("> **策略梯度推导**"),
            "degraded: {exported}"
        );
        assert!(exported.contains("> **选读**"), "degraded: {exported}");

        // HTML degradation emits native `<details><summary>` even when `custom_syntax` is `None`.
        let (html_rope, _) =
            degrade_if_enabled(&tree, &rope, None, pica_markdown::ExportDegradeTarget::Html)
                .expect("degraded for html");
        let html_src = html_rope.to_string();
        assert!(html_src.contains("<details>"), "html details: {html_src}");
        assert!(
            html_src.contains("<summary>策略梯度推导</summary>"),
            "html summary: {html_src}"
        );
    }
}
