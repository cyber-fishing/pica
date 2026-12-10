//! Rune-native subtree PNG capture (`Tx::capture_subtree`) and OS printing (`rune::print`).
//!
//! - Formula & Mermaid cards capture their isolated GPU-rendered element subtree
//!   at physical display scale via `Tx::capture_subtree` and save straight to PNG.
//! - Active PDF tabs print raw PDF bytes through `rune::PrintJob::pdf`; active
//!   Markdown/text tabs build self-contained semantic HTML from Pica's CST-backed
//!   [`DocumentSnapshot`] and invoke `rune::PrintJob::html`.

use pica_editor::LeafKind;
use rune::{FileDialogOptions, Pixels, PrintJob, PrintOutcome, Tx};

use crate::document::DocumentSnapshot;
use crate::i18n::{text as i18n_text, tr};
use crate::state::WorkbenchState;
use crate::workbench_host::ActiveSurface;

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
            let msg = i18n_text(
                "editor.export_png_saved",
                &[("path".to_owned(), display.clone())],
                &format!("Exported PNG: {display}"),
            );
            if let Some(w) = host.windows.get_mut(&wkey) {
                w.status = Some(msg.clone());
                w.status_is_error = false;
                w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
            }
        });
    });
}

fn report_png_error(host: &mut WorkbenchState, window_key: &str, reason: &str, tx: &mut Tx) {
    let msg = i18n_text(
        "editor.export_png_failed",
        &[("reason".to_owned(), reason.to_owned())],
        &format!("PNG export failed: {reason}"),
    );
    if let Some(w) = host.windows.get_mut(window_key) {
        w.status = Some(msg.clone());
        w.status_is_error = true;
        w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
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

/// Renders a clean, self-contained printable HTML document from Pica's CST-backed
/// [`DocumentSnapshot`] (zero second Markdown parser).
#[must_use]
pub(crate) fn build_printable_html(title: &str, snapshot: &DocumentSnapshot) -> String {
    let mut html = String::with_capacity(4096);
    html.push_str("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>");
    html.push_str(&escape_html(title));
    html.push_str(
        "</title><style>\
        body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\
        color:#18181b;line-height:1.65;max-width:740px;margin:28px auto;font-size:13.5px;}\
        h1,h2,h3,h4,h5,h6{margin:1.25em 0 0.45em;line-height:1.3;}\
        p{margin:0 0 0.8em;white-space:pre-wrap;}\
        pre{background:#f4f4f5;padding:10px 12px;border-radius:6px;overflow-x:auto;\
        font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;}\
        blockquote{margin:0.8em 0;padding-left:12px;border-left:3px solid #d4d4d8;color:#3f3f46;}\
        hr{border:none;border-top:1px solid #d4d4d8;margin:1.2em 0;}\
        </style></head><body>",
    );
    for block in &snapshot.blocks {
        for leaf in &block.leaves {
            let mut body = String::new();
            for run in &leaf.runs {
                body.push_str(&run.text);
            }
            let escaped = escape_html(body.trim_end_matches(['\r', '\n']));
            match &leaf.kind {
                LeafKind::Heading { level } => {
                    let lvl = (*level).clamp(1, 6);
                    html.push_str(&format!("<h{lvl}>{escaped}</h{lvl}>"));
                }
                LeafKind::CodeBlock { .. } | LeafKind::MathBlock => {
                    html.push_str("<pre><code>");
                    html.push_str(&escaped);
                    html.push_str("</code></pre>");
                }
                LeafKind::ThematicBreak => html.push_str("<hr>"),
                LeafKind::Blank => {}
                _ => {
                    if !escaped.is_empty() {
                        html.push_str("<p>");
                        html.push_str(&escaped);
                        html.push_str("</p>");
                    }
                }
            }
        }
    }
    html.push_str("</body></html>");
    html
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
            let title = state
                .workspace
                .document_path(doc_id)
                .map_or_else(|| "Document".to_owned(), |p| p.file_name().to_owned());
            let Some(doc) = state.workspace.document(doc_id) else {
                return;
            };
            let Some(pane_state) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.pane(doc_id))
                .and_then(|pid| doc.pane(pid))
            else {
                return;
            };
            let snap =
                crate::document::snapshot(doc, pane_state, pica_editor::ProjectionPolicy::Reading);
            let html = build_printable_html(&title, &snap);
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
    let msg = i18n_text(
        "editor.print_failed",
        &[("reason".to_owned(), reason.to_owned())],
        &format!("Print failed: {reason}"),
    );
    if let Some(w) = state.windows.get_mut(window_key) {
        w.status = Some(msg.clone());
        w.status_is_error = true;
        w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use pica_buffer::{BufferMetadata, Rope};
    use pica_editor::{DocumentSession, ProjectionPolicy};
    use pica_markdown::DialectFlags;

    use super::*;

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
    fn printable_html_escapes_markup_and_preserves_headings_and_code() {
        let md = "# Hello <World>\n\nBody & text\n\n```rust\nfn main() {}\n```\n";
        let mut doc = DocumentSession::new(
            Rope::from(md),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pid = doc.attach_pane();
        let pane = doc.pane(pid).expect("opened pane");
        let snap = crate::document::snapshot(&doc, pane, ProjectionPolicy::Reading);
        let html = build_printable_html("Test <Note>", &snap);
        assert!(html.contains("<title>Test &lt;Note&gt;</title>"));
        assert!(html.contains("<h1>Hello &lt;World&gt;</h1>"));
        assert!(html.contains("<p>Body &amp; text</p>"));
        assert!(html.contains("<pre><code>fn main() {}</code></pre>"));
    }
}
