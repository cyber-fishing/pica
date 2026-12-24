//! Estimates for offscreen rows. Mounted rows always use their actual layout.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use pica_editor::{DocumentSession, ProjectionPolicy};
use pica_markdown::SyntaxKind;
use rune::TextStyle;

use crate::layout_engine::DocumentStyleSheet;

// A reveal of a descendant (such as the insertion caret) can require Rune to
// resolve *every* pending per-row estimate. Keep that work bounded for large
// notes. Rune still records exact mounted heights by row key in both paths.
pub(super) const PER_ROW_LIMIT: usize = 2048;

/// Sample adjacent rows at regular intervals. Single-row sampling can hit
/// exclusively blank separators in alternating paragraph / blank documents.
pub(super) fn sampled_height(
    doc: &DocumentSession,
    avail_width: f32,
    policy: ProjectionPolicy,
    sheet: &DocumentStyleSheet,
    source_font: TextStyle,
) -> f32 {
    const WINDOWS: usize = 16;
    const RUN: usize = 8;
    let n = doc.syntax().top_level_count();
    let mut total = 0.0;
    let mut samples = 0;
    for window in 0..WINDOWS {
        let start = window * n.saturating_sub(RUN) / (WINDOWS - 1);
        for (kind, span) in doc.syntax().top_level_spans_from(start).take(RUN) {
            total += estimate(doc, kind, span, avail_width, policy, sheet, source_font);
            samples += 1;
        }
    }
    if samples == 0 {
        return sheet.virtual_row_height_estimate();
    }
    (total / samples as f32).round().max(1.0)
}

pub(super) fn row_height(
    doc: &DocumentSession,
    index: usize,
    avail_width: f32,
    policy: ProjectionPolicy,
    sheet: &DocumentStyleSheet,
    source_font: TextStyle,
    media_info: Option<(&crate::rich_islands::MediaIslandStore, &str)>,
) -> Option<f32> {
    let (kind, span) = doc.syntax().top_level_spans_from(index).next()?;
    if policy.is_rendered()
        && let Some((store, doc_path)) = media_info
        && crate::rich_islands::slice_may_contain_media(doc.text(), &span)
    {
        let embeds = crate::rich_islands::detect_in_range(doc, policy, index..index + 1);
        if !embeds.is_empty() {
            let mut total = 0.0_f32;
            for embed in &embeds {
                let known = store
                    .known_size(doc_path, &embed.destination)
                    .or(embed.intrinsic_hint);
                let (_, h) = crate::rich_islands::resolve_image_layout_box(
                    known,
                    embed.size_spec,
                    avail_width,
                    None,
                );
                let caption_h =
                    if !embed.alt.trim().is_empty() && embed.alt.trim() != embed.destination {
                        22.0
                    } else {
                        0.0
                    };
                total += h + 8.0 + caption_h;
            }
            if total > 0.0 {
                return Some(total + sheet.paragraph.margin_bottom);
            }
        }
    }
    Some(estimate(
        doc,
        kind,
        span,
        avail_width,
        policy,
        sheet,
        source_font,
    ))
}

/// Authoritative exact height for rows whose vertical extent is purely
/// syntactic and independent of text shaping (specifically read-only
/// `BlankLines` spacers, which collapse to `0.0` for single blank lines and
/// would otherwise be rejected by `El::virtual_row_estimates`'s `> 0.0` filter).
pub(super) fn known_exact_height(
    doc: &DocumentSession,
    index: usize,
    policy: ProjectionPolicy,
    sheet: &DocumentStyleSheet,
) -> Option<f32> {
    if !policy.is_read_only() {
        return None;
    }
    let (kind, span) = doc.syntax().top_level_spans_from(index).next()?;
    if kind != SyntaxKind::BlankLines {
        return None;
    }
    let bytes = span.end.get().saturating_sub(span.start.get());
    let end = span.start + bytes.min(4096);
    let newlines = doc
        .text()
        .slice(span.start..end)
        .as_bytes()
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    Some(sheet.blank_lines_height(newlines))
}

fn estimate(
    doc: &DocumentSession,
    kind: SyntaxKind,
    span: Range<BufferOffset>,
    avail_width: f32,
    policy: ProjectionPolicy,
    sheet: &DocumentStyleSheet,
    source_font: TextStyle,
) -> f32 {
    let bytes = span.end.get().saturating_sub(span.start.get());
    let measure = (avail_width - 16.0).max(240.0);
    if !policy.is_rendered() {
        let source_lh = source_font.line_px();
        let end = span.start + bytes.min(4096);
        let newlines = doc
            .text()
            .slice(span.start..end)
            .as_bytes()
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        if kind == SyntaxKind::BlankLines {
            return (newlines.max(1) as f32) * source_lh;
        }
        let px_per_byte = (source_font.size * 0.60).max(6.0);
        let wrapped = ((bytes as f32 * px_per_byte) / measure).ceil();
        let lines = wrapped.max(newlines.max(1) as f32).clamp(1.0, 44.0);
        return lines * source_lh;
    }
    let body_lh = sheet.paragraph.font.line_px();
    let para_gap = sheet.paragraph.margin_bottom;
    // Average logical width per UTF-8 byte across mixed CJK (~font_size/3) and
    // Latin (~0.54*font_size) prose is ~0.46 * font_size.
    let px_per_byte = (sheet.paragraph.font.size * 0.46).max(5.5);
    match kind {
        SyntaxKind::BlankLines => {
            let end = span.start + bytes.min(4096);
            let newlines = doc
                .text()
                .slice(span.start..end)
                .as_bytes()
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            if policy.is_read_only() {
                (newlines.saturating_sub(1) as f32) * 14.0
            } else {
                (newlines.max(1) as f32) * body_lh
            }
        }
        SyntaxKind::Heading => {
            let hb = sheet.h2;
            let lines = ((bytes as f32 * (hb.font.size * 0.46)) / measure)
                .ceil()
                .clamp(1.0, 3.0);
            hb.margin_top + lines * hb.font.line_px() + hb.margin_bottom
        }
        SyntaxKind::ThematicBreak => 28.0 + para_gap,
        SyntaxKind::MathBlock => 92.0 + para_gap,
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => {
            let approx_lines = (bytes as f32 / 36.0).ceil().clamp(2.0, 44.0);
            42.0 + approx_lines * sheet.code_block.font.line_px() + para_gap
        }
        SyntaxKind::Table => {
            let approx_rows = (bytes as f32 / 48.0).ceil().clamp(2.0, 36.0);
            40.0 + approx_rows * 34.0 + para_gap
        }
        SyntaxKind::Frontmatter => 84.0 + para_gap,
        SyntaxKind::BlockQuote | SyntaxKind::Callout => {
            let lines = ((bytes as f32 * px_per_byte) / (measure - 32.0).max(180.0))
                .ceil()
                .clamp(1.0, 18.0);
            24.0 + lines * body_lh + para_gap
        }
        SyntaxKind::Paragraph
            if !policy.is_read_only() && !sheet.paragraph_margin_bottom_explicit =>
        {
            let lines = ((bytes as f32 * px_per_byte) / measure)
                .ceil()
                .clamp(1.0, 24.0);
            lines * body_lh
        }
        _ => {
            let lines = ((bytes as f32 * px_per_byte) / measure)
                .ceil()
                .clamp(1.0, 24.0);
            lines * body_lh + para_gap
        }
    }
}
