//! Grapheme tracking on top of GPUI's native text shaping.
//!
//! GPUI 0.2 shapes whole runs but has no letter-spacing input. After its
//! font fallback, complex-script shaping and emoji resolution have completed,
//! this adapter shifts the public glyph layout at UAX #29 grapheme boundaries
//! and recomputes wrapping from those exact positions. GPUI then uses the same
//! `WrappedLine` for painting, carets, selections and pointer hit-testing.

use std::sync::Arc;

use gpui::{LineLayout, Pixels, WrapBoundary, WrappedLine, WrappedLineLayout, px};
use unicode_segmentation::UnicodeSegmentation;

/// Applies extra logical-pixel advance between grapheme clusters and wraps the
/// adjusted line to `wrap_width`. A zero setting keeps GPUI's original layout.
pub(super) fn apply(line: &mut WrappedLine, spacing: f32, wrap_width: f32) {
    if spacing == 0.0 {
        return;
    }
    let original = Arc::clone(&line.unwrapped_layout);
    let text = line.text.clone();
    let cluster_ends: Vec<usize> = text
        .grapheme_indices(true)
        .map(|(start, cluster)| start + cluster.len())
        .collect();
    let cluster_count = cluster_ends.len();
    let mut runs = original.runs.clone();
    for run in &mut runs {
        for glyph in &mut run.glyphs {
            let completed = cluster_ends.partition_point(|end| *end <= glyph.index);
            glyph.position.x += px(completed as f32 * spacing);
        }
    }
    let width = original.width + px(cluster_count.saturating_sub(1) as f32 * spacing);
    let adjusted = LineLayout {
        font_size: original.font_size,
        width,
        ascent: original.ascent,
        descent: original.descent,
        runs,
        len: original.len,
    };
    let boundaries = wrap_boundaries(&adjusted, text.as_ref(), px(wrap_width));
    let replacement = WrappedLineLayout {
        unwrapped_layout: Arc::new(adjusted),
        wrap_boundaries: boundaries.into_iter().collect(),
        wrap_width: Some(px(wrap_width)),
    };
    *std::ops::DerefMut::deref_mut(line) = Arc::new(replacement);
}

/// Recomputes GPUI's word-aware wrap decisions after tracking changed glyph
/// advances. The policy mirrors `LineLayout::compute_wrap_boundaries`, which is
/// private to GPUI, including its atomic treatment of inline-math placeholders.
fn wrap_boundaries(layout: &LineLayout, text: &str, wrap_width: Pixels) -> Vec<WrapBoundary> {
    let mut boundaries = Vec::new();
    let mut first_non_whitespace_ix = None;
    let mut last_candidate_ix = None;
    let mut last_candidate_x = px(0.);
    let mut last_boundary = WrapBoundary {
        run_ix: 0,
        glyph_ix: 0,
    };
    let mut last_boundary_x = px(0.);
    let mut prev_ch = '\0';
    let mut glyphs = layout
        .runs
        .iter()
        .enumerate()
        .flat_map(|(run_ix, run)| {
            run.glyphs
                .iter()
                .enumerate()
                .filter_map(move |(glyph_ix, glyph)| {
                    let character = text[glyph.index..].chars().next()?;
                    Some((
                        WrapBoundary { run_ix, glyph_ix },
                        character,
                        glyph.position.x,
                    ))
                })
        })
        .peekable();

    while let Some((boundary, ch, x)) = glyphs.next() {
        if ch == '\n' {
            continue;
        }
        if is_word_char(ch) {
            if prev_ch == ' ' && first_non_whitespace_ix.is_some() {
                last_candidate_ix = Some(boundary);
                last_candidate_x = x;
            }
        } else if ch != ' ' && first_non_whitespace_ix.is_some() {
            last_candidate_ix = Some(boundary);
            last_candidate_x = x;
        }
        if ch != ' ' && first_non_whitespace_ix.is_none() {
            first_non_whitespace_ix = Some(boundary);
        }

        let next_x = glyphs.peek().map_or(layout.width, |(_, _, x)| *x);
        let width = next_x - last_boundary_x;
        if width > wrap_width && boundary > last_boundary {
            if let Some(last_candidate_ix) = last_candidate_ix.take() {
                last_boundary = last_candidate_ix;
                last_boundary_x = last_candidate_x;
            } else {
                last_boundary = boundary;
                last_boundary_x = x;
            }
            boundaries.push(last_boundary);
        }
        prev_ch = ch;
    }
    boundaries
}

/// GPUI's word-character policy: ASCII/selected Latin and Cyrillic words stay
/// together, while CJK and other scripts retain their native break behavior.
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '\u{00C0}'..='\u{00FF}')
        || matches!(c, '\u{0100}'..='\u{017F}')
        || matches!(c, '\u{0180}'..='\u{024F}')
        || matches!(c, '\u{0400}'..='\u{04FF}')
        || matches!(
            c,
            '-' | '_' | '.' | '\'' | '$' | '%' | '@' | '#' | '^' | '~' | ',' | '=' | ':' | '⋯'
        )
}
