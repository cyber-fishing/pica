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
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree, TokenKind, unescape};
use pica_media::{MediaKind, copy_hashed, mark_process_start, probe_reader, sweep_stale_staging};
use pica_workspace::uri::{decode_link_component_lossy, encode_markdown_path};
use pica_workspace::{AssetLedger, MANAGED_MEDIA_DIR};

use crate::error::ExportError;
use crate::job::ExportReport;
use crate::portable::{
    STAGING_PREFIX, directory_size, ensure_free, is_export_staging, publish, safe_extension,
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

    let doc_dir = req
        .document_dir
        .canonicalize()
        .map_err(|error| ExportError::io("resolving document directory", error))?;
    let root = req
        .resource_root
        .canonicalize()
        .map_err(|error| ExportError::io("resolving workspace root", error))?;
    if !doc_dir.starts_with(&root) {
        return Err(ExportError::invalid_argument(
            "the document is not inside the workspace root",
        ));
    }

    ensure_free(req.output_dir)?;
    let parent = req
        .output_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| ExportError::io("creating output parent directory", error))?;
    mark_process_start();
    sweep_stale_staging(parent, &is_export_staging);
    let stage = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)
        .map_err(|error| ExportError::io("creating export staging directory", error))?;

    let degraded_storage: Option<(Rope, SyntaxTree)> = req
        .custom_syntax
        .filter(|rules| rules.has_enabled_rules())
        .map(|rules| {
            let degraded = pica_markdown::degrade_markdown_for_export(
                req.tree,
                req.source,
                rules,
                pica_markdown::ExportDegradeTarget::Markdown,
            );
            let rope = Rope::from(degraded.as_str());
            let tree = SyntaxTree::parse(&rope, req.tree.dialect());
            (rope, tree)
        });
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
    collect_markdown_destination_spans(active_tree, active_source, &source_text, &mut spans);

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
    replacements.sort_by_key(|a| std::cmp::Reverse(a.0.start));
    let mut output_md = source_text;
    let mut last_start = usize::MAX;
    for (range, replacement) in replacements {
        if range.end <= last_start && range.end <= output_md.len() && range.start <= range.end {
            output_md.replace_range(range.clone(), &replacement);
            last_start = range.start;
        }
    }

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

struct DestinationSpan {
    byte_range: Range<usize>,
    decoded: String,
    is_embed: bool,
}

fn collect_markdown_destination_spans(
    tree: &SyntaxTree,
    rope: &Rope,
    source_text: &str,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(rope, &node);
                    collect_inline_spans(rope, tree, source_text, &resolved, out);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(dest) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(rope, &dest);
                    let trimmed = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    push_markdown_span(&dest, source_text, unescape(trimmed), false, out);
                }
            }
            SyntaxKind::HtmlBlock => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    collect_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn collect_inline_spans(
    rope: &Rope,
    tree: &SyntaxTree,
    source_text: &str,
    root: &RedNode,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(dest), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(rope, tree, &node),
                ) {
                    push_markdown_span(
                        &dest,
                        source_text,
                        target.destination,
                        node.kind() == SyntaxKind::Image,
                        out,
                    );
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    collect_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::CodeSpan | SyntaxKind::Destination | SyntaxKind::Title => continue,
            _ => {}
        }
        stack.extend(node.child_nodes().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::Destination | SyntaxKind::Title | SyntaxKind::CodeSpan
            )
        }));
    }
}

fn push_markdown_span(
    dest: &RedNode,
    source_text: &str,
    decoded: String,
    is_embed: bool,
    out: &mut Vec<DestinationSpan>,
) {
    let r = dest.range();
    let mut start = r.start.get();
    let mut end = r.end.get();
    if let Some(slice) = source_text.get(start..end)
        && slice.starts_with('<')
        && slice.ends_with('>')
        && end - start >= 2
    {
        start += 1;
        end -= 1;
    }
    out.push(DestinationSpan {
        byte_range: start..end,
        decoded,
        is_embed,
    });
}

fn collect_html_attr_spans(html: &str, base_offset: usize, out: &mut Vec<DestinationSpan>) {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(close_rel) = bytes[i..].iter().position(|&b| b == b'>') else {
            break;
        };
        let tag_start = i + 1;
        let tag = &html[tag_start..i + close_rel];
        i += close_rel + 1;

        let leading_ws = tag.len() - tag.trim_start().len();
        let trimmed = &tag[leading_ws..];
        let name_len = trimmed
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .map(char::len_utf8)
            .sum::<usize>();
        let tag_name = trimmed[..name_len].to_ascii_lowercase();
        if !matches!(tag_name.as_str(), "img" | "video" | "audio" | "source") {
            continue;
        }
        let rest_offset = base_offset + tag_start + leading_ws + name_len;
        let rest = &trimmed[name_len..];
        for attr in ["src", "poster"] {
            if let Some((rel_range, val)) = find_html_attr_span(rest, attr) {
                out.push(DestinationSpan {
                    byte_range: (rest_offset + rel_range.start)..(rest_offset + rel_range.end),
                    decoded: val,
                    is_embed: true,
                });
            }
        }
    }
}

fn find_html_attr_span(attrs: &str, name: &str) -> Option<(Range<usize>, String)> {
    let lower = attrs.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = name.as_bytes();
    let mut pos = 0;
    while pos + needle.len() < bytes.len() {
        let found = lower[pos..].find(name)?;
        let start = pos + found;
        let boundary_before = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let after = start + needle.len();
        pos = after;
        if !boundary_before {
            continue;
        }
        let mut cursor = after;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            return None;
        }
        let quote = bytes[cursor];
        if quote == b'"' || quote == b'\'' {
            let val_start = cursor + 1;
            let end_rel = attrs[val_start..].find(quote as char)?;
            let val_end = val_start + end_rel;
            return Some((
                val_start..val_end,
                attrs[val_start..val_end].trim().to_owned(),
            ));
        }
        let val_end = attrs[cursor..]
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .map_or(attrs.len(), |off| cursor + off);
        return Some((cursor..val_end, attrs[cursor..val_end].trim().to_owned()));
    }
    None
}

fn split_local_destination(dest: &str) -> Option<(&str, &str)> {
    let trimmed = dest.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.contains(['\\', '\0'])
    {
        return None;
    }
    let split_at = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let path_part = &trimmed[..split_at];
    let suffix_part = &trimmed[split_at..];
    if path_part.is_empty() {
        return None;
    }
    // Reject mailto:/data:/etc. schemes.
    let head = path_part
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    if head.contains(':') {
        return None;
    }
    Some((path_part, suffix_part))
}

fn resolve_local_file(doc_dir: &Path, workspace_root: &Path, raw_path: &str) -> Option<PathBuf> {
    let decoded = decode_link_component_lossy(raw_path);
    let candidate = if let Some(from_root) = decoded.strip_prefix('/') {
        workspace_root.join(from_root)
    } else {
        doc_dir.join(decoded)
    };
    let real = candidate.canonicalize().ok()?;
    (real.starts_with(workspace_root) && real.is_file()).then_some(real)
}

fn validate_file_name(name: &str) -> Result<(), ExportError> {
    let plain = !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
        && !matches!(name, "." | "..");
    if plain {
        Ok(())
    } else {
        Err(ExportError::invalid_argument(
            "the document file name must be a plain file name",
        ))
    }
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
}
