//! Rune-native subtree PNG capture (`Tx::capture_subtree`) and OS printing (`rune::print`).
//!
//! - Formula & Mermaid cards capture their isolated GPU-rendered element subtree
//!   at physical display scale via `Tx::capture_subtree` and save straight to PNG.
//! - Active PDF tabs print raw PDF bytes through `rune::PrintJob::pdf`; active
//!   Markdown/text tabs build self-contained semantic HTML from Pica's CST-backed
//!   [`DocumentSnapshot`] and invoke `rune::PrintJob::html`.

use std::path::Path;

use pica_buffer::Rope;
use pica_markdown::{
    HtmlOptions, RawHtml, SyntaxTree, UrlPolicy, render_html, rewrite_html_images,
};
use pica_media::{Container, probe_bytes};
use pica_workspace::uri::decode_link_component_lossy;
use rune::{FileDialogOptions, Pixels, PrintJob, PrintOutcome, Tx};

use crate::i18n::{tr, tr_fmt};
use crate::rich_islands::rasterize_math_direct;
use crate::state::WorkbenchState;
use crate::workbench_host::ActiveSurface;

/// Maximum local image byte length inlined as a `data:` URI for OS printing.
const MAX_PRINT_INLINE_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// Encodes straight-alpha RGBA8 [`rune::Pixels`] into a PNG byte buffer.
pub(crate) fn pixels_to_png_bytes(pixels: &Pixels) -> Result<Vec<u8>, String> {
    let (width, height, straight) = pixels
        .to_rgba()
        .ok_or_else(|| "captured image has no readable pixels".to_owned())?;
    if width == 0 || height == 0 {
        return Err("captured subtree has zero dimensions".to_owned());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "captured image dimensions overflowed".to_owned())?;
    if straight.len() != expected {
        return Err(format!(
            "captured RGBA buffer length mismatch ({} != {expected})",
            straight.len()
        ));
    }
    let mut premul = Vec::with_capacity(expected);
    for px in straight.as_chunks::<4>().0 {
        let a = u16::from(px[3]);
        let r = ((u16::from(px[0]) * a + 127) / 255) as u8;
        let g = ((u16::from(px[1]) * a + 127) / 255) as u8;
        let b = ((u16::from(px[2]) * a + 127) / 255) as u8;
        premul.extend_from_slice(&[r, g, b, px[3]]);
    }
    let size = resvg::tiny_skia::IntSize::from_wh(width, height)
        .ok_or_else(|| format!("invalid PNG dimensions {width}x{height}"))?;
    let pixmap = resvg::tiny_skia::Pixmap::from_vec(premul, size)
        .ok_or_else(|| "could not wrap captured pixels into pixmap".to_owned())?;
    pixmap
        .encode_png()
        .map_err(|err| format!("PNG encoding failed: {err}"))
}

/// Captures the mounted Rune subtree named `capture_key` via `Tx::capture_subtree`,
/// encodes it as PNG, and prompts the OS Save dialog to write the file.
pub(crate) fn export_subtree_as_png(
    capture_key: String,
    suggested_name: String,
    window_key: String,
    tx: &mut Tx,
) {
    tx.capture_subtree::<WorkbenchState>(capture_key, move |host, result, tx| {
        let pixels = match result {
            Ok(px) => px,
            Err(reason) => {
                report_png_error(host, &window_key, &reason, tx);
                return;
            }
        };
        let png_bytes = match pixels_to_png_bytes(&pixels) {
            Ok(bytes) => bytes,
            Err(reason) => {
                report_png_error(host, &window_key, &reason, tx);
                return;
            }
        };
        let options = FileDialogOptions {
            title: tr("editor.export_png_title"),
            file_name: Some(suggested_name),
            filters: vec![("PNG Image".to_owned(), vec!["png".to_owned()])],
            ..FileDialogOptions::default()
        };
        let wkey = window_key.clone();
        tx.save_file(options, move |host: &mut WorkbenchState, save_res, tx| {
            let path = match save_res {
                Ok(Some(p)) => p,
                Ok(None) => return,
                Err(err) => {
                    report_png_error(host, &wkey, &err.to_string(), tx);
                    return;
                }
            };
            if let Err(err) = std::fs::write(&path, &png_bytes) {
                report_png_error(host, &wkey, &err.to_string(), tx);
                return;
            }
            let display = path.display().to_string();
            let msg = tr_fmt!("editor.export_png_saved", path => display.clone());
            if let Some(w) = host.windows.get_mut(&wkey) {
                w.status = Some(msg.clone());
                w.status_is_error = false;
                w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
            }
        });
    });
}

fn report_png_error(host: &mut WorkbenchState, window_key: &str, reason: &str, tx: &mut Tx) {
    let msg = tr_fmt!("editor.export_png_failed", reason => reason);
    if let Some(w) = host.windows.get_mut(window_key) {
        w.status = Some(msg.clone());
        w.status_is_error = true;
        w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
    }
}

/// Prompts the OS Save dialog and writes `bytes` to the chosen destination path,
/// reporting status and toast feedback in `window_key`.
pub(crate) fn export_bytes_with_dialog(
    bytes: Vec<u8>,
    suggested_name: String,
    dialog_title: String,
    filter_name: String,
    extension: String,
    window_key: String,
    tx: &mut Tx,
) {
    let options = FileDialogOptions {
        title: dialog_title,
        file_name: Some(suggested_name),
        filters: if extension.is_empty() {
            Vec::new()
        } else {
            vec![(filter_name, vec![extension])]
        },
        ..FileDialogOptions::default()
    };
    tx.save_file(options, move |host: &mut WorkbenchState, save_res, tx| {
        let path = match save_res {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(err) => {
                report_png_error(host, &window_key, &err.to_string(), tx);
                return;
            }
        };
        if let Err(err) = std::fs::write(&path, &bytes) {
            report_png_error(host, &window_key, &err.to_string(), tx);
            return;
        }
        let display = path.display().to_string();
        let msg = tr_fmt!("editor.export_png_saved", path => display);
        if let Some(w) = host.windows.get_mut(&window_key) {
            w.status = Some(msg.clone());
            w.status_is_error = false;
            w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
        }
    });
}

/// Saves a standalone vector SVG string via the native OS Save dialog.
pub(crate) fn export_svg_file(
    svg: String,
    suggested_name: String,
    window_key: String,
    tx: &mut Tx,
) {
    export_bytes_with_dialog(
        svg.into_bytes(),
        suggested_name,
        tr("editor.export_svg_title"),
        "SVG Image".to_owned(),
        "svg".to_owned(),
        window_key,
        tx,
    );
}

/// Saves a text/code snippet via the native OS Save dialog.
pub(crate) fn export_text_file(
    content: String,
    suggested_name: String,
    extension: String,
    window_key: String,
    tx: &mut Tx,
) {
    let filter_name = if extension.is_empty() {
        "Text File".to_owned()
    } else {
        format!("{} File", extension.to_ascii_uppercase())
    };
    export_bytes_with_dialog(
        content.into_bytes(),
        suggested_name,
        tr("editor.export_file_title"),
        filter_name,
        extension,
        window_key,
        tx,
    );
}

/// Copies a local workspace image/media file to a user-selected path via OS Save dialog.
pub(crate) fn export_local_file_copy(
    host: &mut WorkbenchState,
    source_path: std::path::PathBuf,
    suggested_name: String,
    window_key: String,
    tx: &mut Tx,
) {
    match std::fs::read(&source_path) {
        Ok(bytes) => {
            let ext = source_path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            let filter_name = if ext.is_empty() {
                "Image File".to_owned()
            } else {
                format!("{} Image", ext.to_ascii_uppercase())
            };
            export_bytes_with_dialog(
                bytes,
                suggested_name,
                tr("editor.export_file_title"),
                filter_name,
                ext,
                window_key,
                tx,
            );
        }
        Err(err) => {
            report_png_error(host, &window_key, &err.to_string(), tx);
        }
    }
}

/// Escapes plain text for safe inclusion in HTML elements/attributes.
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Renders a clean, self-contained printable HTML document directly from Pica's
/// lossless Markdown CST (`pica_markdown::render_html`, zero second parser).
///
/// Preserves headings, inline emphasis/code/mark/links, tables, lists and task
/// checklists, blockquotes, Callouts, footnotes, local/workspace images (inlined
/// as sandboxed `data:` URIs), and RaTeX-rasterized inline/display math while
/// hiding raw YAML/TOML frontmatter.
#[must_use]
pub(crate) fn build_printable_html(
    title: &str,
    tree: &SyntaxTree,
    source: &Rope,
    document_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> String {
    let raw_body = render_html(
        tree,
        source,
        HtmlOptions {
            raw_html: RawHtml::Sanitize,
            urls: UrlPolicy::SafeOnly,
        },
    );
    let with_images = rewrite_html_images(&raw_body, |src| {
        resolve_print_image_src(src, document_dir, workspace_root)
    });
    let with_math = render_print_math_elements(&with_images);
    let mut html = String::with_capacity(with_math.len() + 2048);
    html.push_str("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>");
    html.push_str(&escape_html(title));
    html.push_str(
        "</title><style>\
        @page{margin:18mm 16mm;}\
        body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Noto Sans SC',Roboto,sans-serif;\
        color:#1f2328;background:#fff;line-height:1.68;max-width:740px;margin:0 auto;font-size:13.5px;}\
        h1,h2,h3,h4,h5,h6{margin:1.35em 0 0.5em;line-height:1.3;page-break-after:avoid;break-after:avoid;}\
        h1{font-size:1.85em;border-bottom:1px solid #d0d7de;padding-bottom:0.25em;}\
        h2{font-size:1.42em;border-bottom:1px solid #e5e7eb;padding-bottom:0.2em;}\
        h3{font-size:1.16em;}\
        p,ul,ol,blockquote,table,pre{margin:0.75em 0;}\
        a{color:#2563eb;text-decoration:underline;}\
        code{font-family:ui-monospace,'SFMono-Regular',Menlo,Consolas,monospace;font-size:0.88em;\
        background:#eff1f3;padding:0.12em 0.34em;border-radius:4px;}\
        pre{background:#f6f8fa;border:1px solid #d0d7de;padding:11px 13px;border-radius:6px;\
        overflow-x:auto;font-size:12px;line-height:1.5;page-break-inside:avoid;break-inside:avoid;}\
        pre code{background:none;padding:0;font-size:inherit;}\
        mark{background:rgba(250,204,21,0.45);color:inherit;padding:0.06em 0.24em;border-radius:3px;}\
        blockquote{margin:0.9em 0;padding:0.45em 1em;border-left:3px solid #94a3b8;\
        background:#f6f8fa;color:#57606a;border-radius:0 4px 4px 0;}\
        blockquote.callout{border-left:4px solid #2563eb;background:#eff6ff;color:#1f2328;\
        padding:10px 14px;page-break-inside:avoid;break-inside:avoid;}\
        blockquote.callout .callout-title{font-weight:700;margin:0 0 0.35em;}\
        blockquote.callout-tip,blockquote.callout-success{border-color:#1a7f37;background:#f0fdf4;}\
        blockquote.callout-warning,blockquote.callout-caution{border-color:#bf8700;background:#fffbeb;}\
        blockquote.callout-danger,blockquote.callout-error{border-color:#cf222e;background:#fef2f2;}\
        table{border-collapse:collapse;width:100%;font-size:0.94em;page-break-inside:avoid;break-inside:avoid;}\
        th,td{border:1px solid #d0d7de;padding:6px 10px;text-align:left;}\
        th{background:#f6f8fa;font-weight:600;}\
        ul,ol{padding-left:1.5em;}\
        li:has(> input[type=checkbox]){list-style:none;margin-left:-1.2em;}\
        img{max-width:100%;height:auto;border-radius:4px;}\
        hr{border:none;border-top:1px solid #d0d7de;margin:1.3em 0;}\
        .math.display{text-align:center;margin:1em 0;page-break-inside:avoid;break-inside:avoid;}\
        .math-img-display{display:block;margin:0 auto;max-width:100%;height:auto;}\
        .math-img-inline{display:inline-block;max-width:100%;}\
        .footnotes{margin-top:2em;padding-top:0.8em;border-top:1px solid #d0d7de;font-size:0.88em;color:#57606a;}\
        </style></head><body>",
    );
    html.push_str(&with_math);
    html.push_str("</body></html>");
    html
}

fn resolve_print_image_src(
    src: &str,
    document_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("data:image/")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
    {
        return Some(trimmed.to_owned());
    }
    let doc_dir = document_dir?;
    let root = workspace_root.unwrap_or(doc_dir).canonicalize().ok()?;
    let base = doc_dir.canonicalize().ok()?;
    if !base.starts_with(&root) {
        return None;
    }
    let raw_path = trimmed.split(['?', '#']).next().unwrap_or_default();
    if raw_path.is_empty() {
        return None;
    }
    let real = base
        .join(decode_link_component_lossy(raw_path))
        .canonicalize()
        .ok()?;
    if !real.starts_with(&root) || !real.is_file() {
        return None;
    }
    let meta = std::fs::metadata(&real).ok()?;
    if meta.len() == 0 || meta.len() > MAX_PRINT_INLINE_IMAGE_BYTES {
        return None;
    }
    let bytes = std::fs::read(&real).ok()?;
    let mime = match probe_bytes(&bytes).map(|p| p.container) {
        Some(Container::Png) => "image/png",
        Some(Container::Jpeg) => "image/jpeg",
        Some(Container::Gif) => "image/gif",
        Some(Container::WebP) => "image/webp",
        Some(Container::Bmp) => "image/bmp",
        None => {
            if real
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            {
                "image/svg+xml"
            } else {
                return None;
            }
        }
        Some(_) => return None,
    };
    Some(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

fn render_print_math_elements(html: &str) -> String {
    let pass1 = replace_math_tag(html, "<div class=\"math display\">", "</div>", true);
    replace_math_tag(&pass1, "<span class=\"math inline\">", "</span>", false)
}

fn replace_math_tag(html: &str, open: &str, close: &str, display: bool) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len()..];
        let Some(end) = after_open.find(close) else {
            out.push_str(&rest[start..]);
            return out;
        };
        let tex = unescape_html_entities(&after_open[..end]);
        let font_size = if display { 15.5 } else { 13.5 };
        if let Ok(raster) =
            rasterize_math_direct(tex.trim(), display, font_size, [31, 35, 40, 255], 2.0)
            && let Ok(png) = pixels_to_png_bytes(&raster.pixels)
        {
            let b64 = encode_base64(&png);
            let alt = escape_html(tex.trim());
            if display {
                out.push_str(&format!(
                    "<div class=\"math display\"><img class=\"math-img-display\" src=\"data:image/png;base64,{b64}\" width=\"{:.1}\" height=\"{:.1}\" alt=\"{alt}\" /></div>",
                    raster.width, raster.height
                ));
            } else {
                let valign = raster.baseline - raster.height;
                out.push_str(&format!(
                    "<img class=\"math-img-inline\" src=\"data:image/png;base64,{b64}\" width=\"{:.1}\" height=\"{:.1}\" style=\"vertical-align:{valign:.2}px;\" alt=\"{alt}\" />",
                    raster.width, raster.height
                ));
            }
        } else {
            out.push_str(open);
            out.push_str(&after_open[..end]);
            out.push_str(close);
        }
        rest = &after_open[end + close.len()..];
    }
    out.push_str(rest);
    out
}

fn unescape_html_entities(raw: &str) -> String {
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Prints the active PDF or Markdown/text tab through Rune's native [`rune::print`] pipeline.
pub(crate) fn print_active_surface(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let Some(surface) = state
        .windows
        .get(window_key)
        .map(crate::workbench_chrome::effective_surface)
    else {
        return;
    };

    let job = match surface {
        ActiveSurface::Pdf(ref rel_path) => {
            let full_path = state.workspace.root().join(rel_path.as_str());
            match std::fs::read(&full_path) {
                Ok(bytes) => PrintJob::pdf(bytes).job_name(rel_path.file_name()),
                Err(err) => {
                    report_print_error(state, window_key, &err.to_string(), tx);
                    return;
                }
            }
        }
        ActiveSurface::Document => {
            let Some(doc_id) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
            else {
                return;
            };
            let ws_root = state.workspace.root().to_path_buf();
            let (title, doc_dir) = match state.workspace.document_path(doc_id) {
                Some(rel) => {
                    let abs = state.workspace.absolute(rel);
                    let dir = abs.parent().map(Path::to_path_buf);
                    (rel.file_name().to_owned(), dir)
                }
                None => ("Document".to_owned(), Some(ws_root.clone())),
            };
            let Some(doc) = state.workspace.document(doc_id) else {
                return;
            };
            let html = build_printable_html(
                &title,
                doc.syntax(),
                doc.text(),
                doc_dir.as_deref(),
                Some(&ws_root),
            );
            PrintJob::html(html).job_name(title)
        }
        _ => return,
    };

    match job.print() {
        Ok(PrintOutcome::Submitted) => {
            let msg = tr("editor.print_submitted");
            if let Some(w) = state.windows.get_mut(window_key) {
                w.status = Some(msg.clone());
                w.status_is_error = false;
                w.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        Ok(PrintOutcome::Cancelled) => {}
        Ok(PrintOutcome::Unsupported) => {
            let msg = tr("editor.print_unsupported");
            if let Some(w) = state.windows.get_mut(window_key) {
                w.status = Some(msg.clone());
                w.status_is_error = false;
                w.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        Err(err) => {
            report_print_error(state, window_key, &err.to_string(), tx);
        }
    }
}

fn report_print_error(state: &mut WorkbenchState, window_key: &str, reason: &str, tx: &mut Tx) {
    let msg = tr_fmt!("editor.print_failed", reason => reason);
    if let Some(w) = state.windows.get_mut(window_key) {
        w.status = Some(msg.clone());
        w.status_is_error = true;
        w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use pica_buffer::Rope;
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    const MINIMAL_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn pixels_to_png_bytes_encodes_valid_png_signature() {
        let px = Pixels::from_rgba(
            2,
            2,
            vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 0, 0, 0, 0],
        );
        let png = pixels_to_png_bytes(&px).expect("PNG encode succeeds");
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]));
    }

    #[test]
    fn printable_html_preserves_rich_markdown_inlines_tables_callouts_images_and_hides_frontmatter()
    {
        let ws = tempfile::tempdir().unwrap();
        let assets = ws.path().join(".pica-assets").join("images");
        let notes = ws.path().join("notes");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(assets.join("shot.png"), MINIMAL_PNG).unwrap();

        let md = "\
---
title: Secret Frontmatter
draft: true
---

# Hello <World>

**Bold** *italic* `code` ==mark== [Pica](https://example.com) & $E=mc^2$

| Col A | Col B |
| :--- | ---: |
| 1 | 2 |

- [x] Done task
- [ ] Todo task

> [!WARNING] Watch out
> Callout body text.

![shot](../.pica-assets/images/shot.png)

```rust
fn main() {}
```
";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let html = build_printable_html("Test <Note>", &tree, &rope, Some(&notes), Some(ws.path()));
        assert!(html.contains("<title>Test &lt;Note&gt;</title>"));
        assert!(
            !html.contains("Secret Frontmatter"),
            "YAML frontmatter must not print raw"
        );
        assert!(html.contains("<h1>Hello &lt;World&gt;</h1>"));
        assert!(html.contains("<strong>Bold</strong>"));
        assert!(html.contains("<em>italic</em>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("<mark>mark</mark>"));
        assert!(html.contains("<a href=\"https://example.com\">Pica</a>"));
        assert!(html.contains("<table>") && html.contains("<th align=\"left\">Col A</th>"));
        assert!(html.contains("type=\"checkbox\""));
        assert!(html.contains("callout-warning") && html.contains("Watch out"));
        assert!(
            html.contains("data:image/png;base64,"),
            "workspace subfolder image must be inlined as base64 data URI"
        );
        assert!(html.contains("<pre><code class=\"language-rust\">fn main() {}"));
    }
}
