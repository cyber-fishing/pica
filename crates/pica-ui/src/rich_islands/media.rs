//! Multi-window-safe local image previews and cross-platform embedded audio/video players.
//!
//! # Multi-window isolation
//!
//! Wanted media sets are tracked per `(window_key, document_path)` pair. When one window
//! views a note in Raw Source (requesting no islands) while another window views the same
//! note in Live preview, the shared cache retains the union of both windows' wanted keys
//! so neither window evicts the other's decoded images or active players.
//!
//! # Sandbox and content probing
//!
//! Every `![alt](destination)` embed is resolved through [`pica_workspace::MediaFiles::resolve`].
//! Remote URLs, schemes, and absolute paths are rejected without network access. File kind
//! (`Image`, `Audio`, `Video`) is detected by sniffing magic bytes with
//! [`pica_media::probe_reader`] rather than trusting file extensions.
//!
//! # Native Rune playback
//!
//! - Still images decode off-thread through [`rune::ImageCache::load_scaled_with_limits`]
//!   under a 16 MiB file ceiling, bounded fetch/decode concurrency, and a 64 MiB
//!   decoded-byte LRU budget.
//! - Embedded video uses [`rune::Player`] rendered via [`rune::El::video`] with
//!   [`rune::SurfaceFit::Fit`].
//! - Embedded audio decodes into [`rune::AudioClipPlayer`] (cross-platform Linux/macOS/Windows
//!   plus silent headless sink), falling back to [`rune::Player::audio`] for oversized files.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs::File;
use std::hash::{Hash as _, Hasher as _};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{
    DocumentSession, Leaf, LeafKind, PaneState, RunStyle, ViewportProjection, present_block,
};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};
use pica_media::{
    Command, Container, MAX_AUDIO_BYTES, MAX_RASTER_DIMENSION, MAX_VIDEO_BYTES, MediaKind,
    fit_video, format_clock, fraction_of, key_command, position_at, probe_reader, step_position,
    step_volume,
};
use pica_workspace::MediaFiles;
use rune::{
    AudioClip, AudioClipError, AudioClipPlayer, AudioOutputSpec, AudioOutputState, AudioTrim,
    Color, El, Image, ImageCache, ImageLimits, Key, KeyEvent, MediaSource, Pixels, Player,
    PlayerState, SampleFormat, SurfaceFit, TextStyle, Tx, Waker, col, el, row, spacer, task, text,
};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Slider};

use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::i18n::{text as i18n_text, tr};
use crate::theme::{WorkbenchTheme, focus_color};

/// Largest encoded local image file read from disk (16 MiB).
pub(crate) const MAX_ENCODED_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// Largest decoded RGBA memory budget retained across all image slots (64 MiB).
pub(crate) const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;

/// Maximum concurrent background file-fetch/probe tasks for inline media embeds.
const MAX_IN_FLIGHT_FETCHES: usize = 4;

/// Maximum concurrent off-thread image decode jobs submitted to `rune::ImageCache`.
const MAX_IN_FLIGHT_DECODES: usize = 4;

/// Largest audio file decoded in memory into [`AudioClipPlayer`] (64 MiB);
/// larger audio files fall back to streaming [`rune::Player::audio`].
const MAX_AUDIO_CLIP_BYTES: u64 = 64 * 1024 * 1024;

/// Default maximum decoded image preview width in logical points (supports wide
/// reading columns without blurring or upscaling small rasters).
pub(crate) const IMAGE_BOX_POINTS: f32 = 1600.0;

/// Maximum vertical height for an inline document image in logical points so tall
/// screenshots remain comfortably readable without swallowing multiple screens.
const IMAGE_MAX_HEIGHT_POINTS: f32 = 640.0;

/// Computes the logical decode target box (in points) for inline document images
/// from the active typography reading column width, keeping native Retina sharpness
/// without decoding oversized 3K–4K textures for a standard reading column.
#[must_use]
pub(crate) fn decode_box_for_column(max_line_width: f32) -> f32 {
    max_line_width.clamp(IMAGE_MAX_HEIGHT_POINTS, pica_settings::MAX_LINE_WIDTH_MAX)
}

fn embed_decode_size(embed: &MediaEmbed, column_size_pt: f32) -> f32 {
    let col = column_size_pt.clamp(64.0, IMAGE_BOX_POINTS);
    match embed.size_spec {
        Some(ImageSizeSpec::Pixels(px)) => px.clamp(64.0, col),
        Some(ImageSizeSpec::Percent(pct)) => (col * (pct / 100.0)).clamp(64.0, col),
        None => col,
    }
}

/// Maximum height for an inline embedded video surface in logical points.
const MAX_VIDEO_HEIGHT: f32 = 420.0;

/// Preview image decoder side/pixel/allocation ceilings (aligned with `pica-media`
/// so Retina screenshots like 3024×1964 and 4K diagrams decode and downsample cleanly
/// while still blocking decompression bombs).
const PREVIEW_MAX_SIDE: u32 = MAX_RASTER_DIMENSION;
const PREVIEW_MAX_PIXELS: u64 = 32 * 1024 * 1024;
const PREVIEW_MAX_ALLOC: u64 = 128 * 1024 * 1024;

const REMOTE_MESSAGE: &str = "remote, scheme or absolute media destinations are not fetched";

/// User-configured width specification for an inline Markdown (`![alt|480](dest)`,
/// `![alt|50%](dest)`) or HTML (`<img width="480">`) image embed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ImageSizeSpec {
    /// Explicit logical width in points/pixels (`64..=2400`).
    Pixels(f32),
    /// Percentage of available reading column width (`10..=100`).
    Percent(f32),
}

/// Parses an optional trailing `|<px>` / `|<px>px` / `|<pct>%` modifier from Markdown
/// image alt text, returning `(clean_caption, size_spec)`.
#[must_use]
pub(crate) fn parse_alt_with_size_spec(raw_alt: &str) -> (&str, Option<ImageSizeSpec>) {
    let Some((head, tail)) = raw_alt.rsplit_once('|') else {
        return (raw_alt, None);
    };
    let trimmed = tail.trim();
    if let Some(pct_str) = trimmed.strip_suffix('%') {
        if let Ok(pct) = pct_str.trim().parse::<f32>()
            && (10.0..=100.0).contains(&pct)
        {
            return (head.trim_end(), Some(ImageSizeSpec::Percent(pct)));
        }
        return (raw_alt, None);
    }
    let digits = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
    if !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(px) = digits.parse::<f32>()
        && (64.0..=2400.0).contains(&px)
    {
        return (head.trim_end(), Some(ImageSizeSpec::Pixels(px)));
    }
    (raw_alt, None)
}

fn parse_html_width_spec(attrs: &str) -> Option<ImageSizeSpec> {
    if let Some(w) = html_attr_value(attrs, "width") {
        let trimmed = w.trim();
        if let Some(pct_str) = trimmed.strip_suffix('%')
            && let Ok(pct) = pct_str.trim().parse::<f32>()
            && (10.0..=100.0).contains(&pct)
        {
            return Some(ImageSizeSpec::Percent(pct));
        }
        let digits = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
        if let Ok(px) = digits.parse::<f32>()
            && (64.0..=2400.0).contains(&px)
        {
            return Some(ImageSizeSpec::Pixels(px));
        }
    }
    if let Some(style) = html_attr_value(attrs, "style") {
        for decl in style.split(';') {
            if let Some((k, v)) = decl.split_once(':')
                && k.trim().eq_ignore_ascii_case("width")
            {
                let trimmed = v.trim();
                if let Some(pct_str) = trimmed.strip_suffix('%')
                    && let Ok(pct) = pct_str.trim().parse::<f32>()
                    && (10.0..=100.0).contains(&pct)
                {
                    return Some(ImageSizeSpec::Percent(pct));
                }
                let digits = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
                if let Ok(px) = digits.parse::<f32>()
                    && (64.0..=2400.0).contains(&px)
                {
                    return Some(ImageSizeSpec::Pixels(px));
                }
            }
        }
    }
    None
}

/// Rewrites the raw Markdown (`![alt](dest)` / `![alt][ref]`) or HTML (`<img ...>`)
/// slice of a single image node to encode `spec` (`None` restores natural auto-fit).
#[must_use]
pub(crate) fn rewrite_image_source_width(
    raw_node: &str,
    spec: Option<ImageSizeSpec>,
) -> Option<String> {
    let trimmed_start = raw_node.len() - raw_node.trim_start().len();
    let lead = &raw_node[..trimmed_start];
    let rest = &raw_node[trimmed_start..];

    if let Some(after_bang) = rest.strip_prefix("![") {
        // Find matching unescaped `]` closing LinkText.
        let mut depth = 1_usize;
        let mut escaped = false;
        let mut close_idx = None;
        for (i, ch) in after_bang.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '[' {
                depth += 1;
            } else if ch == ']' {
                depth -= 1;
                if depth == 0 {
                    close_idx = Some(i);
                    break;
                }
            }
        }
        let close = close_idx?;
        let inner_alt = &after_bang[..close];
        let tail = &after_bang[close..]; // starts with `]`
        let (clean_alt, _) = parse_alt_with_size_spec(inner_alt);
        let new_alt = match spec {
            None => clean_alt.to_owned(),
            Some(ImageSizeSpec::Pixels(px)) => {
                let n = px.round() as u32;
                if clean_alt.is_empty() {
                    format!("|{n}")
                } else {
                    format!("{clean_alt}|{n}")
                }
            }
            Some(ImageSizeSpec::Percent(pct)) => {
                let n = pct.round() as u32;
                if clean_alt.is_empty() {
                    format!("|{n}%")
                } else {
                    format!("{clean_alt}|{n}%")
                }
            }
        };
        return Some(format!("{lead}![{new_alt}{tail}"));
    }

    // HTML `<img ...>` (possibly inside `<p ...>...</p>`).
    let lower = raw_node.to_ascii_lowercase();
    let img_pos = lower.find("<img")?;
    let tag_rel_end = find_html_tag_end(&raw_node[img_pos..])?;
    let tag_end = img_pos + tag_rel_end;
    let self_closing = raw_node[img_pos..tag_end].trim_end().ends_with('/');
    let attrs_end = if self_closing {
        raw_node[img_pos..tag_end]
            .rfind('/')
            .map_or(tag_end, |p| img_pos + p)
    } else {
        tag_end
    };
    let attrs_raw = &raw_node[img_pos + 4..attrs_end];
    let stripped = strip_html_attr(attrs_raw, "width");
    let width_piece = match spec {
        None => String::new(),
        Some(ImageSizeSpec::Pixels(px)) => format!(" width=\"{}\"", px.round() as u32),
        Some(ImageSizeSpec::Percent(pct)) => format!(" width=\"{}%\"", pct.round() as u32),
    };
    let close_tok = if self_closing { " />" } else { ">" };
    Some(format!(
        "{}<img{}{}{}{}",
        &raw_node[..img_pos],
        stripped.trim_end(),
        width_piece,
        close_tok,
        &raw_node[tag_end + 1..]
    ))
}

fn strip_html_attr(attrs: &str, target: &str) -> String {
    let bytes = attrs.as_bytes();
    let mut out = String::with_capacity(attrs.len());
    let mut i = 0;
    while i < bytes.len() {
        let ws_start = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = &attrs[key_start..i];
        if key.is_empty() {
            if i < bytes.len() {
                out.push(bytes[i] as char);
                i += 1;
            }
            continue;
        }
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'=' {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let q = bytes[j];
                j += 1;
                while j < bytes.len() && bytes[j] != q {
                    j += 1;
                }
                if j < bytes.len() {
                    j += 1;
                }
            } else {
                while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                    j += 1;
                }
            }
        }
        if !key.eq_ignore_ascii_case(target) {
            out.push_str(&attrs[ws_start..j]);
        }
        i = j;
    }
    out
}

/// One standalone `![alt](destination)` media embed discovered from CST runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaEmbed {
    /// Document revision that produced this embed.
    pub revision: Revision,
    /// Raw destination reported by the CST.
    pub destination: String,
    /// Visible alt text without syntax delimiters or `|width` suffix.
    pub alt: String,
    /// Optional explicit display size parsed from `![alt|width]` or `<img width="...">`.
    pub size_spec: Option<ImageSizeSpec>,
    /// Source byte range of the containing paragraph/HTML leaf.
    pub range: Range<BufferOffset>,
    /// Exact source byte range of this specific image syntax node (`![...](...)` or `<img ...>`).
    pub node_range: Range<BufferOffset>,
}

/// Fast zero-allocation prefilter: a Markdown block can contain an image or
/// HTML media embed only if its raw source contains `!` (inline or reference
/// image `![...]`) or an ASCII `<img` / `<video` / `<audio` tag.
pub(crate) fn slice_may_contain_media(rope: &Rope, range: &Range<BufferOffset>) -> bool {
    let raw = rope.slice(range.clone());
    let bytes = raw.as_bytes();
    if bytes.contains(&b'!') {
        return true;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'<'
            && let Some(rest) = bytes.get(idx + 1..)
            && (rest
                .get(..3)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"img"))
                || rest.get(..5).is_some_and(|s| {
                    s.eq_ignore_ascii_case(b"video") || s.eq_ignore_ascii_case(b"audio")
                }))
        {
            return true;
        }
    }
    false
}

/// Detects all media embeds (`![alt](destination)`, `![](destination)`,
/// reference images `![alt][ref]`, inline images inside multi-line paragraphs such
/// as `如图所示：\n![](fig.png)`, and `<img src="...">` HTML embeds) in `document`
/// when `pane` is in a rendered projection (`LiveWysiwyg` or `Reading`).
///
/// Returns an empty list in `RawSource` mode. Always includes every embed in the
/// document regardless of where the caret sits so moving the caret off an image
/// reveals a ready preview immediately instead of stalling on a permanent loading card.
#[must_use]
pub(crate) fn detect_media_embeds(document: &DocumentSession, pane: &PaneState) -> Vec<MediaEmbed> {
    let policy = pane.projection();
    if !policy.is_rendered() {
        return Vec::new();
    }
    let revision = document.revision();
    let mut projection: Option<ViewportProjection> = None;

    let mut embeds = Vec::new();
    for index in 0..document.syntax().top_level_count() {
        let Some(top_range) = document.syntax().top_level_range(index) else {
            continue;
        };
        if !slice_may_contain_media(document.text(), &top_range) {
            continue;
        }
        let proj = projection.get_or_insert_with(|| {
            ViewportProjection::new(document.text(), document.syntax(), policy, &[], None)
        });
        let Some(block) = present_block(document.text(), document.syntax(), proj, index) else {
            continue;
        };
        for leaf in &block.leaves {
            if let Some(item) = standalone_media_in_cst(
                document.text(),
                document.syntax(),
                &leaf.kind,
                &leaf.content_range,
            ) {
                embeds.push(MediaEmbed {
                    revision,
                    destination: item.destination,
                    alt: item.alt,
                    size_spec: item.size_spec,
                    range: leaf.range.clone(),
                    node_range: item.node_range,
                });
            } else {
                let found = media_embeds_in_cst(
                    document.text(),
                    document.syntax(),
                    &leaf.kind,
                    &leaf.content_range,
                );
                if !found.is_empty() {
                    for item in found {
                        embeds.push(MediaEmbed {
                            revision,
                            destination: item.destination,
                            alt: item.alt,
                            size_spec: item.size_spec,
                            range: leaf.range.clone(),
                            node_range: item.node_range,
                        });
                    }
                } else if let Some((destination, raw_alt)) = standalone_media(document.text(), leaf)
                {
                    let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
                    embeds.push(MediaEmbed {
                        revision,
                        destination,
                        alt: clean_alt.to_owned(),
                        size_spec,
                        range: leaf.range.clone(),
                        node_range: leaf.content_range.clone(),
                    });
                }
            }
        }
    }
    embeds
}

/// Extracts all media embeds occurring inside a single leaf (whether standalone or
/// alongside prose, e.g. `如下所示：\n![](fig.png)`). Returns `(embeds, is_standalone)`.
#[must_use]
pub(crate) fn leaf_media_embeds(
    document: &DocumentSession,
    leaf: &crate::document::LeafSnapshot,
) -> (Vec<MediaEmbed>, bool) {
    if let Some(embed) = standalone_media_from_leaf(document, leaf) {
        return (vec![embed], true);
    }
    let revision = document.revision();
    let embeds = media_embeds_in_cst(
        document.text(),
        document.syntax(),
        &leaf.kind,
        &leaf.content_range,
    )
    .into_iter()
    .map(|item| MediaEmbed {
        revision,
        destination: item.destination,
        alt: item.alt,
        size_spec: item.size_spec,
        range: leaf.range.clone(),
        node_range: item.node_range,
    })
    .collect();
    (embeds, false)
}

struct ExtractedCstEmbed {
    destination: String,
    alt: String,
    size_spec: Option<ImageSizeSpec>,
    node_range: Range<BufferOffset>,
}

/// Extracts every `SyntaxKind::Image` and `<img src="...">` inside `content_range`,
/// even when the paragraph also contains surrounding prose or multiple images.
fn media_embeds_in_cst(
    rope: &Rope,
    syntax: &SyntaxTree,
    kind: &LeafKind,
    content_range: &Range<BufferOffset>,
) -> Vec<ExtractedCstEmbed> {
    if !slice_may_contain_media(rope, content_range) {
        return Vec::new();
    }
    match kind {
        LeafKind::HtmlBlock => {
            let raw = rope.slice(content_range.clone()).into_owned();
            extract_all_html_imgs(&raw, content_range.start)
        }
        LeafKind::Paragraph => {
            let Some(para) = find_cst_node_at(syntax, content_range, SyntaxKind::Paragraph) else {
                return Vec::new();
            };
            let Some(inline_content) = para
                .child_nodes()
                .find(|n| n.kind() == SyntaxKind::InlineContent)
            else {
                return Vec::new();
            };
            let inline = syntax.inline(rope, &inline_content);
            let mut out = Vec::new();
            let mut stack: Vec<RedNode> = inline.child_nodes().collect();
            stack.reverse();
            while let Some(node) = stack.pop() {
                match node.kind() {
                    SyntaxKind::Image => {
                        if let Some(target) = pica_markdown::cst::link_target(rope, syntax, &node)
                            && !target.destination.is_empty()
                        {
                            let raw_alt = node
                                .child_nodes()
                                .find(|n| n.kind() == SyntaxKind::LinkText)
                                .map(|lt| {
                                    let s = rope.slice(lt.range()).into_owned();
                                    s.strip_prefix('[')
                                        .and_then(|s| s.strip_suffix(']'))
                                        .unwrap_or(&s)
                                        .to_owned()
                                })
                                .unwrap_or_default();
                            let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
                            out.push(ExtractedCstEmbed {
                                destination: target.destination,
                                alt: clean_alt.to_owned(),
                                size_spec,
                                node_range: node.range(),
                            });
                        }
                    }
                    SyntaxKind::InlineHtml => {
                        let r = node.range();
                        let raw = rope.slice(r.clone()).into_owned();
                        out.extend(extract_all_html_imgs(&raw, r.start));
                    }
                    _ => {
                        let children: Vec<RedNode> = node.child_nodes().collect();
                        stack.extend(children.into_iter().rev());
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Scans an HTML fragment for every `<img ... src="...">` tag in source order.
fn extract_all_html_imgs(raw: &str, base_offset: BufferOffset) -> Vec<ExtractedCstEmbed> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 4].eq_ignore_ascii_case(b"img")
            && bytes
                .get(i + 4)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
            && let Some(rel_end) = find_html_tag_end(&raw[i..])
        {
            let attrs = raw[i + 4..i + rel_end].trim_end_matches('/');
            if let Some(src) = html_attr_value(attrs, "src")
                && !src.is_empty()
            {
                let raw_alt = html_attr_value(attrs, "alt").unwrap_or_default();
                let (clean_alt, alt_spec) = parse_alt_with_size_spec(&raw_alt);
                let size_spec = parse_html_width_spec(attrs).or(alt_spec);
                let start = BufferOffset::new(base_offset.get().saturating_add(i));
                let end = BufferOffset::new(base_offset.get().saturating_add(i + rel_end + 1));
                out.push(ExtractedCstEmbed {
                    destination: src,
                    alt: clean_alt.to_owned(),
                    size_spec,
                    node_range: start..end,
                });
            }
            i += rel_end + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// Detects whether a single projected [`crate::document::LeafSnapshot`] is a
/// standalone media embed in O(leaf), supporting empty alt text `![](img.png)`,
/// reference images `![alt][id]`, and standalone `<img src="...">` HTML embeds.
#[must_use]
pub(crate) fn standalone_media_from_leaf(
    document: &DocumentSession,
    leaf: &crate::document::LeafSnapshot,
) -> Option<MediaEmbed> {
    let revision = document.revision();
    if let Some(item) = standalone_media_in_cst(
        document.text(),
        document.syntax(),
        &leaf.kind,
        &leaf.content_range,
    ) {
        return Some(MediaEmbed {
            revision,
            destination: item.destination,
            alt: item.alt,
            size_spec: item.size_spec,
            range: leaf.range.clone(),
            node_range: item.node_range,
        });
    }
    if !matches!(leaf.kind, LeafKind::Paragraph) {
        return None;
    }
    let mut destination: Option<String> = None;
    let mut raw_alt = String::new();
    let mut image_runs = 0_usize;
    for run in &leaf.runs {
        if run.text.trim().is_empty() {
            continue;
        }
        if run.style.contains(RunStyle::SYNTAX) || !run.style.contains(RunStyle::IMAGE) {
            return None;
        }
        let link = run.link.as_ref()?;
        match &destination {
            None => destination = Some(link.destination.clone()),
            Some(seen) if seen != &link.destination => return None,
            Some(_) => {}
        }
        raw_alt.push_str(&run.text);
        image_runs += 1;
    }
    let destination = destination?;
    let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
    (image_runs > 0 && !destination.is_empty()).then(|| MediaEmbed {
        revision,
        destination,
        alt: clean_alt.to_owned(),
        size_spec,
        range: leaf.range.clone(),
        node_range: leaf.content_range.clone(),
    })
}

/// Inspects the canonical `pica-markdown` CST for a standalone image inside
/// `content_range` — handles `![](path.png)` (empty alt), `![alt](path.png)`,
/// reference images `![alt][ref]`, and standalone HTML `<img src="path.png">`.
fn standalone_media_in_cst(
    rope: &Rope,
    syntax: &SyntaxTree,
    kind: &LeafKind,
    content_range: &Range<BufferOffset>,
) -> Option<ExtractedCstEmbed> {
    match kind {
        LeafKind::HtmlBlock => {
            let raw = rope.slice(content_range.clone()).into_owned();
            parse_standalone_html_img(&raw, content_range.clone())
        }
        LeafKind::Paragraph => {
            let para = find_cst_node_at(syntax, content_range, SyntaxKind::Paragraph)?;
            let inline_content = para
                .child_nodes()
                .find(|n| n.kind() == SyntaxKind::InlineContent)?;
            let inline = syntax.inline(rope, &inline_content);
            let mut image_node: Option<RedNode> = None;
            let mut html_only = true;
            let mut has_html = false;
            for child in inline.children() {
                match child {
                    RedElement::Token(tok) => {
                        if matches!(tok.kind(), TokenKind::Whitespace | TokenKind::LineEnding)
                            || rope.slice(tok.range()).trim().is_empty()
                        {
                            continue;
                        }
                        return None;
                    }
                    RedElement::Node(node) => match node.kind() {
                        SyntaxKind::Image if image_node.is_none() && !has_html => {
                            html_only = false;
                            image_node = Some(node);
                        }
                        SyntaxKind::InlineHtml if html_only && image_node.is_none() => {
                            has_html = true;
                        }
                        _ => return None,
                    },
                }
            }
            if let Some(img) = image_node {
                let target = pica_markdown::cst::link_target(rope, syntax, &img)?;
                if target.destination.is_empty() {
                    return None;
                }
                let raw_alt = img
                    .child_nodes()
                    .find(|n| n.kind() == SyntaxKind::LinkText)
                    .map(|lt| {
                        let s = rope.slice(lt.range()).into_owned();
                        s.strip_prefix('[')
                            .and_then(|s| s.strip_suffix(']'))
                            .unwrap_or(&s)
                            .to_owned()
                    })
                    .unwrap_or_default();
                let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
                return Some(ExtractedCstEmbed {
                    destination: target.destination,
                    alt: clean_alt.to_owned(),
                    size_spec,
                    node_range: img.range(),
                });
            }
            if has_html {
                let raw = rope.slice(content_range.clone()).into_owned();
                return parse_standalone_html_img(&raw, content_range.clone());
            }
            None
        }
        _ => None,
    }
}

fn find_cst_node_at(
    syntax: &SyntaxTree,
    content_range: &Range<BufferOffset>,
    target_kind: SyntaxKind,
) -> Option<RedNode> {
    let root = syntax.top_level_block_at(content_range.start)?;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if content_range.start < range.start || content_range.end > range.end {
            continue;
        }
        if node.kind() == target_kind && range == *content_range {
            return Some(node);
        }
        for child in node.child_nodes() {
            stack.push(child);
        }
    }
    None
}

/// Extracts `ExtractedCstEmbed` when `raw` is a standalone HTML `<img>` embed
/// (optionally wrapped in `<p>`, `<div>`, `<figure>`, or `<center>` with no extra text).
fn parse_standalone_html_img(
    raw: &str,
    node_range: Range<BufferOffset>,
) -> Option<ExtractedCstEmbed> {
    let mut s = raw.trim();
    if s.is_empty() || !s.starts_with('<') || !s.ends_with('>') {
        return None;
    }
    // Peel simple outer wrapper tags like `<p align="center">...</p>` or `<div>...</div>`.
    for _ in 0..4 {
        let lower = s.to_ascii_lowercase();
        let wrapper = ["p", "div", "figure", "center"].into_iter().find(|tag| {
            lower.starts_with(&format!("<{tag}"))
                && lower
                    .as_bytes()
                    .get(tag.len() + 1)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
        });
        let Some(tag) = wrapper else {
            break;
        };
        let open_end = s.find('>')?;
        let close_pat = format!("</{tag}>");
        if !lower.ends_with(&close_pat) || open_end + 1 > s.len() - close_pat.len() {
            return None;
        }
        s = s[open_end + 1..s.len() - close_pat.len()].trim();
    }
    let lower = s.to_ascii_lowercase();
    if !lower.starts_with("<img")
        || !lower
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
    {
        return None;
    }
    // Must be a single `<img ...>` tag with no trailing sibling HTML/text.
    let close = find_html_tag_end(s)?;
    if close + 1 != s.len() {
        return None;
    }
    let attrs = &s[4..close].trim_end_matches('/');
    let src = html_attr_value(attrs, "src")?;
    if src.is_empty() {
        return None;
    }
    let raw_alt = html_attr_value(attrs, "alt").unwrap_or_default();
    let (clean_alt, alt_spec) = parse_alt_with_size_spec(&raw_alt);
    let size_spec = parse_html_width_spec(attrs).or(alt_spec);
    Some(ExtractedCstEmbed {
        destination: src,
        alt: clean_alt.to_owned(),
        size_spec,
        node_range,
    })
}

fn find_html_tag_end(tag: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in tag.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

fn html_attr_value(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = &attrs[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                v
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                &attrs[v_start..i]
            }
        } else {
            ""
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(val.trim().to_owned());
        }
        if key.is_empty() {
            i += 1;
        }
    }
    None
}

fn standalone_media(rope: &Rope, leaf: &Leaf) -> Option<(String, String)> {
    let mut destination: Option<String> = None;
    let mut alt = String::new();
    let mut image_runs = 0_usize;
    for run in &leaf.runs {
        let slice = rope.slice(run.range.clone());
        if slice.trim().is_empty() {
            continue;
        }
        if run.style.contains(RunStyle::SYNTAX) || !run.style.contains(RunStyle::IMAGE) {
            return None;
        }
        let link = run.link.as_ref()?;
        match &destination {
            None => destination = Some(link.destination.clone()),
            Some(seen) if seen != &link.destination => return None,
            Some(_) => {}
        }
        alt.push_str(&slice);
        image_runs += 1;
    }
    let destination = destination?;
    (image_runs > 0 && !destination.is_empty()).then_some((destination, alt))
}

/// Rejects destinations that must never touch the filesystem: remote URLs, schemes,
/// protocol-relative `//`, backslashes, and NUL bytes. Strips `?query` and `#fragment`.
///
/// Accepts note-relative paths (`./fig.png`, `../assets/fig.svg`) and workspace-root
/// paths (`/assets/fig.png`), both strictly sandboxed inside the workspace by
/// [`MediaFiles::resolve_local_preview`].
#[must_use]
pub(crate) fn local_destination(destination: &str) -> Option<&str> {
    let path = destination.split(['#', '?']).next().unwrap_or(destination);
    if path.is_empty()
        || path.starts_with("//")
        || destination.contains(['\\', '\0'])
        || destination.contains("://")
    {
        return None;
    }
    let head = path.trim_start_matches('/').split('/').next().unwrap_or("");
    if head.is_empty() || head.contains(':') {
        return None;
    }
    Some(path)
}

/// Underlying native Rune media player backend.
#[derive(Clone)]
enum PlayerBackend {
    Video(Player),
    AudioStream(Player),
    AudioClip(AudioClipPlayer),
}

/// Cloneable handle to an embedded audio or video player backed by Rune's native media crates.
#[derive(Clone)]
pub(crate) struct EmbeddedPlayer {
    /// Whether this player holds audio or video.
    pub kind: MediaKind,
    backend: PlayerBackend,
    path: PathBuf,
}

impl fmt::Debug for EmbeddedPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddedPlayer")
            .field("kind", &self.kind)
            .field("path", &self.path)
            .field("playing", &self.is_playing())
            .field("position", &self.position())
            .field("duration", &self.duration())
            .finish()
    }
}

impl EmbeddedPlayer {
    /// Creates a video player for a sandboxed local file path.
    #[must_use]
    pub(crate) fn video_file(path: PathBuf, waker: Waker) -> Self {
        let player = Player::file(path.clone());
        player.set_waker(waker);
        Self {
            kind: MediaKind::Video,
            backend: PlayerBackend::Video(player),
            path,
        }
    }

    /// Creates a streaming audio player for a sandboxed local file path.
    #[must_use]
    pub(crate) fn audio_stream(path: PathBuf, waker: Waker) -> Self {
        let player = Player::audio(MediaSource::File(path.clone()));
        player.set_waker(waker);
        Self {
            kind: MediaKind::Audio,
            backend: PlayerBackend::AudioStream(player),
            path,
        }
    }

    /// Creates a decoded [`AudioClipPlayer`]-backed audio handle (cross-platform PCM output).
    pub(crate) fn audio_clip(
        clip: AudioClip,
        path: PathBuf,
        waker: Waker,
        silent: bool,
    ) -> Result<Self, String> {
        let spec = AudioOutputSpec::new(SampleFormat::F32, clip.sample_rate(), clip.channels())
            .app_name("Pica")
            .stream_name("Embedded Audio")
            .waker(waker);
        let player = if silent || rune::is_headless() {
            AudioClipPlayer::open_silent_with_spec(clip, spec)
        } else {
            AudioClipPlayer::open_with_spec(clip, spec)
        }
        .map_err(|err| err.to_string())?;
        Ok(Self {
            kind: MediaKind::Audio,
            backend: PlayerBackend::AudioClip(player),
            path,
        })
    }

    /// Starts or resumes playback.
    pub(crate) fn play(&self) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.play(),
            PlayerBackend::AudioClip(p) => p.play(),
        }
    }

    /// Pauses playback at the current position.
    pub(crate) fn pause(&self) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.pause(),
            PlayerBackend::AudioClip(p) => p.pause(),
        }
    }

    /// Toggles between playing and paused.
    pub(crate) fn toggle_play(&self) {
        if self.is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Stops playback and rewinds to the start.
    pub(crate) fn stop(&self) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => {
                p.pause();
                p.seek(0.0);
            }
            PlayerBackend::AudioClip(p) => p.stop(),
        }
    }

    /// Whether playback is currently active.
    #[must_use]
    pub(crate) fn is_playing(&self) -> bool {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.is_playing(),
            PlayerBackend::AudioClip(p) => p.is_playing(),
        }
    }

    /// Whether the media player is still loading its stream header or poster frame.
    #[must_use]
    pub(crate) fn is_loading(&self) -> bool {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => {
                matches!(p.state(), PlayerState::Loading)
            }
            PlayerBackend::AudioClip(_) => false,
        }
    }

    /// Runtime failure reported by the native playback backend, if any.
    #[must_use]
    pub(crate) fn failure(&self) -> Option<String> {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => match p.state() {
                PlayerState::Failed(msg) => Some(msg),
                _ => None,
            },
            PlayerBackend::AudioClip(p) => match p.state() {
                AudioOutputState::DeviceLost(msg) => Some(msg),
                _ => None,
            },
        }
    }

    /// Current playback position.
    #[must_use]
    pub(crate) fn position(&self) -> Duration {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => {
                let secs = p.time();
                if secs.is_finite() && secs > 0.0 {
                    Duration::from_secs_f64(secs)
                } else {
                    Duration::ZERO
                }
            }
            PlayerBackend::AudioClip(p) => {
                let rate = p.sample_rate().max(1);
                let secs = p.frame_position() as f64 / f64::from(rate);
                Duration::from_secs_f64(secs.max(0.0))
            }
        }
    }

    /// Total duration when known.
    #[must_use]
    pub(crate) fn duration(&self) -> Option<Duration> {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p
                .duration()
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(Duration::from_secs_f64),
            PlayerBackend::AudioClip(p) => Some(p.duration()),
        }
    }

    /// Normalized playback progress in `0.0..=1.0`.
    #[must_use]
    pub(crate) fn progress_fraction(&self) -> f32 {
        fraction_of(self.position(), self.duration())
    }

    /// Seeks to `target` (`fast == true` uses keyframe-snapped scrub seeking on video).
    pub(crate) fn seek(&self, target: Duration, fast: bool) {
        let clamped = self.duration().map_or(target, |total| target.min(total));
        match &self.backend {
            PlayerBackend::Video(p) => {
                if fast {
                    p.seek_fast(clamped.as_secs_f64());
                } else {
                    p.seek(clamped.as_secs_f64());
                }
            }
            PlayerBackend::AudioStream(p) => p.seek(clamped.as_secs_f64()),
            PlayerBackend::AudioClip(p) => p.seek(clamped),
        }
    }

    /// Seeks to normalized fraction `0.0..=1.0` of total duration.
    pub(crate) fn seek_fraction(&self, fraction: f32, fast: bool) {
        let target = position_at(fraction, self.duration());
        self.seek(target, fast);
    }

    /// Seeks relatively by `seconds` clamped to the playable range.
    pub(crate) fn seek_by(&self, seconds: i32) {
        let next = step_position(self.position(), seconds, self.duration());
        self.seek(next, false);
    }

    /// Current linear volume gain in `0.0..=1.0`.
    #[must_use]
    pub(crate) fn volume(&self) -> f32 {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.volume(),
            PlayerBackend::AudioClip(p) => p.volume(),
        }
    }

    /// Sets linear volume gain in `0.0..=1.0`.
    pub(crate) fn set_volume(&self, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        let clamped = volume.clamp(0.0, 1.0);
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.set_volume(clamped),
            PlayerBackend::AudioClip(p) => p.set_volume(clamped),
        }
    }

    /// Steps volume by `delta` without floating-point drift.
    pub(crate) fn volume_by(&self, delta: f32) {
        self.set_volume(step_volume(self.volume(), delta));
    }

    /// Whether audio output is currently muted.
    #[must_use]
    pub(crate) fn muted(&self) -> bool {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.muted(),
            PlayerBackend::AudioClip(p) => p.muted(),
        }
    }

    /// Mutes or unmutes output.
    pub(crate) fn set_muted(&self, muted: bool) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.set_muted(muted),
            PlayerBackend::AudioClip(p) => p.set_muted(muted),
        }
    }

    /// Toggles mute state.
    pub(crate) fn toggle_mute(&self) {
        self.set_muted(!self.muted());
    }

    /// Natural display size `(width, height)` for video streams once known.
    #[must_use]
    pub(crate) fn natural_size(&self) -> Option<(u32, u32)> {
        match &self.backend {
            PlayerBackend::Video(p) => p.natural_size(),
            PlayerBackend::AudioStream(_) | PlayerBackend::AudioClip(_) => None,
        }
    }

    /// Borrows the underlying [`rune::Player`] for [`El::video`] rendering.
    #[must_use]
    pub(crate) fn video_player(&self) -> Option<&Player> {
        match &self.backend {
            PlayerBackend::Video(p) => Some(p),
            PlayerBackend::AudioStream(_) | PlayerBackend::AudioClip(_) => None,
        }
    }

    /// Formatted elapsed / duration clock text (e.g. `"0:05 / 2:30"`).
    #[must_use]
    pub(crate) fn clock_label(&self) -> String {
        let elapsed = format_clock(self.position());
        match self.duration() {
            Some(total) => format!("{elapsed} / {}", format_clock(total)),
            None => elapsed,
        }
    }

    /// Executes one pure [`pica_media::Command`].
    pub(crate) fn apply_command(&self, command: Command) {
        match command {
            Command::TogglePlay => self.toggle_play(),
            Command::SeekBy(secs) => self.seek_by(secs),
            Command::VolumeBy(delta) => self.volume_by(delta),
            Command::ToggleMute => self.toggle_mute(),
        }
    }
}

/// Decoded keyboard action for an embedded media player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MediaKeyAction {
    /// Play/pause, seek, volume, or mute command from [`pica_media::key_command`].
    Command(Command),
    /// `Escape`: pause active playback and release player focus back to the document.
    Dismiss,
}

/// Outcome of handling a key event on a focused embedded player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaKeyOutcome {
    /// Player executed a playback/seek/volume/mute command.
    Handled,
    /// `Escape` paused playback and requested focus release.
    Dismissed,
    /// Key was not a media control shortcut; let parent handlers process it.
    Ignored,
}

/// Maps a Rune [`KeyEvent`] (`Space`, `M`, `Left`/`Right`, `Up`/`Down`, `Esc`)
/// to a [`MediaKeyAction`], delegating playback shortcuts to [`pica_media::key_command`].
#[must_use]
pub(crate) fn map_media_key(event: &KeyEvent) -> Option<MediaKeyAction> {
    let other_mods = event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo;
    if other_mods {
        return None;
    }
    if matches!(event.key, Key::Escape) {
        return Some(MediaKeyAction::Dismiss);
    }
    let key_name = match &event.key {
        Key::Text(s) if s == " " => "space",
        Key::Text(s) if s.eq_ignore_ascii_case("m") => "m",
        Key::Left => "left",
        Key::Right => "right",
        Key::Up => "up",
        Key::Down => "down",
        _ => return None,
    };
    key_command(key_name, event.mods.shift, false).map(MediaKeyAction::Command)
}

/// Applies a Rune [`KeyEvent`] directly to `player`.
#[must_use]
pub(crate) fn handle_media_key(player: &EmbeddedPlayer, event: &KeyEvent) -> MediaKeyOutcome {
    match map_media_key(event) {
        Some(MediaKeyAction::Command(cmd)) => {
            player.apply_command(cmd);
            MediaKeyOutcome::Handled
        }
        Some(MediaKeyAction::Dismiss) => {
            if player.is_playing() {
                player.pause();
            }
            MediaKeyOutcome::Dismissed
        }
        None => MediaKeyOutcome::Ignored,
    }
}

/// Snapshot of one media island slot read while building views.
#[derive(Clone)]
pub(crate) enum MediaSlot {
    /// Resolution, probing, or decoding is in flight.
    Pending {
        /// Revision that requested this slot.
        revision: Revision,
    },
    /// Bounded local image decoded and ready to paint.
    ImageReady {
        /// Decoded RGBA pixels.
        pixels: Pixels,
        /// Decoded pixel dimensions `[width, height]`.
        size: [u32; 2],
        /// Revision that requested this slot.
        revision: Revision,
    },
    /// Embedded audio or video player ready to mount.
    PlayerReady {
        /// Active Rune player handle.
        player: EmbeddedPlayer,
        /// Revision that requested this slot.
        revision: Revision,
    },
    /// Resolution, sandboxing, probing, or decoding failed cleanly.
    Failed {
        /// Safe user-facing message.
        message: String,
        /// Detected media kind if probing succeeded before failing.
        kind: Option<MediaKind>,
        /// Revision that requested this slot.
        revision: Revision,
    },
}

impl fmt::Debug for MediaSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending { revision } => f
                .debug_struct("Pending")
                .field("revision", revision)
                .finish(),
            Self::ImageReady { size, revision, .. } => f
                .debug_struct("ImageReady")
                .field("size", size)
                .field("revision", revision)
                .finish(),
            Self::PlayerReady { player, revision } => f
                .debug_struct("PlayerReady")
                .field("player", player)
                .field("revision", revision)
                .finish(),
            Self::Failed {
                message,
                kind,
                revision,
            } => f
                .debug_struct("Failed")
                .field("message", message)
                .field("kind", kind)
                .field("revision", revision)
                .finish(),
        }
    }
}

impl MediaSlot {
    /// Document revision this slot answers.
    #[must_use]
    pub(crate) fn revision(&self) -> Revision {
        match self {
            Self::Pending { revision }
            | Self::ImageReady { revision, .. }
            | Self::PlayerReady { revision, .. }
            | Self::Failed { revision, .. } => *revision,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct MediaKey {
    document: String,
    destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct WantedScope {
    window: String,
    document: String,
}

struct Entry {
    generation: u64,
    requested_at: Revision,
    size_pt: f32,
    state: EntryState,
    upgrade: Option<UpgradeState>,
    needs_commit: bool,
    last_used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlayerObservedState {
    loading: bool,
    playing: bool,
    failed: Option<String>,
    natural_size: Option<(u32, u32)>,
    duration_ms: Option<u64>,
}

impl PlayerObservedState {
    fn capture(player: &EmbeddedPlayer) -> Self {
        Self {
            loading: player.is_loading(),
            playing: player.is_playing(),
            failed: player.failure(),
            natural_size: player.natural_size(),
            duration_ms: player
                .duration()
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        }
    }
}

enum UpgradeState {
    Pending,
    FetchedImage { bytes: Arc<[u8]>, is_svg: bool },
    DecodingImage { image: Image },
}

enum EntryState {
    Pending,
    FetchedImage {
        bytes: Arc<[u8]>,
        is_svg: bool,
    },
    DecodingImage {
        image: Image,
    },
    ImageReady {
        pixels: Pixels,
        size: [u32; 2],
        cost: usize,
    },
    PlayerReady {
        player: EmbeddedPlayer,
        observed: PlayerObservedState,
    },
    Failed {
        message: String,
        kind: Option<MediaKind>,
    },
}

impl EntryState {
    fn stop_if_player(&self) {
        if let Self::PlayerReady { player, .. } = self {
            player.stop();
        }
    }
}

enum FetchedOutcome {
    ImageBytes {
        bytes: Arc<[u8]>,
        is_svg: bool,
    },
    Player(EmbeddedPlayer),
    Failed {
        message: String,
        kind: Option<MediaKind>,
    },
}

struct FetchJob {
    key: MediaKey,
    media: MediaFiles,
    generation: u64,
    store: MediaIslandStore,
    waker: Waker,
    silent_audio: bool,
}

struct MediaInner {
    slots: BTreeMap<MediaKey, Entry>,
    wanted: BTreeMap<WantedScope, BTreeSet<MediaKey>>,
    revisions: BTreeMap<String, Revision>,
    queued_fetches: VecDeque<FetchJob>,
    in_flight_fetches: usize,
    generation: u64,
    clock: u64,
    last_player_tick: f64,
    pending_commit: bool,
}

struct MediaShared {
    inner: Mutex<MediaInner>,
    image_cache: ImageCache,
    waker: Arc<Mutex<Option<Waker>>>,
    proxy_waker: Waker,
    budget: BudgetAccount,
    silent_audio: bool,
    max_decoded_bytes: usize,
}

/// Multi-window-safe async cache for bounded local images and embedded audio/video players.
#[derive(Clone)]
pub(crate) struct MediaIslandStore {
    shared: Arc<MediaShared>,
}

impl Default for MediaIslandStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaIslandStore {
    /// Creates an empty media store with its own standalone memory budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::create(false, MAX_DECODED_BYTES, &budget)
    }

    /// Creates an empty media store registered against `budget`.
    #[must_use]
    pub(crate) fn with_budget(budget: &RichIslandMemoryBudget) -> Self {
        Self::create(false, MAX_DECODED_BYTES, budget)
    }

    #[cfg(test)]
    pub(crate) fn new_silent_for_test() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::create(true, MAX_DECODED_BYTES, &budget)
    }

    #[cfg(test)]
    pub(crate) fn new_silent_with_budget_for_test(budget: &RichIslandMemoryBudget) -> Self {
        Self::create(true, MAX_DECODED_BYTES, budget)
    }

    #[cfg(test)]
    pub(crate) fn with_budget_for_test(max_decoded_bytes: usize) -> Self {
        let budget = RichIslandMemoryBudget::new(max_decoded_bytes);
        Self::create(true, max_decoded_bytes, &budget)
    }

    fn create(
        silent_audio: bool,
        max_decoded_bytes: usize,
        budget: &RichIslandMemoryBudget,
    ) -> Self {
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let proxy_waker: Waker = {
            let slot = Arc::clone(&waker_slot);
            Arc::new(move || {
                let wake = lock(&slot).clone();
                if let Some(wake) = wake {
                    wake();
                }
            })
        };
        Self {
            shared: Arc::new(MediaShared {
                inner: Mutex::new(MediaInner {
                    slots: BTreeMap::new(),
                    wanted: BTreeMap::new(),
                    revisions: BTreeMap::new(),
                    queued_fetches: VecDeque::new(),
                    in_flight_fetches: 0,
                    generation: 0,
                    clock: 0,
                    last_player_tick: 0.0,
                    pending_commit: false,
                }),
                image_cache: ImageCache::new(proxy_waker.clone()),
                waker: waker_slot,
                proxy_waker,
                budget: budget.register(CacheKind::Media),
                silent_audio,
                max_decoded_bytes,
            }),
        }
    }

    /// Returns total decoded RGBA bytes currently retained across ready image slots.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        let inner = lock(&self.shared.inner);
        inner.slots.values().fold(0_usize, |acc, entry| {
            if let EntryState::ImageReady { cost, .. } = &entry.state {
                acc.saturating_add(*cost)
            } else {
                acc
            }
        })
    }

    /// Evicts oldest ready image slots (preferring un-wanted slots first) until
    /// decoded RGBA bytes are at or below `max_bytes`, returning evicted bytes.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let (evicted, remaining) = {
            let mut inner = lock(&self.shared.inner);
            let mut total_decoded = 0_usize;
            let mut ready_images: Vec<(u64, MediaKey, usize)> = Vec::new();
            for (key, entry) in &inner.slots {
                if let EntryState::ImageReady { cost, .. } = &entry.state {
                    total_decoded = total_decoded.saturating_add(*cost);
                    ready_images.push((entry.last_used, key.clone(), *cost));
                }
            }
            let before = total_decoded;
            if total_decoded > max_bytes {
                let wanted: BTreeSet<MediaKey> = inner
                    .wanted
                    .values()
                    .flat_map(|keys| keys.iter().cloned())
                    .collect();
                ready_images.sort_by_key(|(used, _, _)| *used);
                for pass in [false, true] {
                    for (_, key, cost) in &ready_images {
                        if total_decoded <= max_bytes {
                            break;
                        }
                        if !pass && wanted.contains(key) {
                            continue;
                        }
                        if inner.slots.remove(key).is_some() {
                            total_decoded = total_decoded.saturating_sub(*cost);
                        }
                    }
                }
            }
            (before.saturating_sub(total_decoded), total_decoded)
        };
        self.shared.budget.set_bytes(remaining);
        evicted
    }

    /// Installs or replaces the Rune waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }

    /// Synchronizes the media embeds wanted by `window_key` for `document` at `revision`.
    ///
    /// Slots wanted by any *other* window for the same `document` are preserved so
    /// switching one window to Raw Source never evicts another window's Live images or
    /// stops another window's audio/video players.
    pub(crate) fn sync_media(
        &self,
        window_key: &str,
        document: &str,
        revision: Revision,
        media: &MediaFiles,
        embeds: &[MediaEmbed],
        size_pt: f32,
    ) -> bool {
        let mut to_spawn = Vec::new();
        let mut changed = false;
        {
            let mut inner = lock(&self.shared.inner);
            let revised = inner.revisions.insert(document.to_owned(), revision) != Some(revision);

            // Preserve document order while keeping the largest requested decode size per destination.
            let mut ordered_keys: Vec<(MediaKey, f32)> = Vec::new();
            let mut key_positions: BTreeMap<MediaKey, usize> = BTreeMap::new();
            for embed in embeds.iter().filter(|e| e.revision == revision) {
                let key = MediaKey {
                    document: document.to_owned(),
                    destination: embed.destination.clone(),
                };
                let target_size = embed_decode_size(embed, size_pt);
                if let Some(&idx) = key_positions.get(&key) {
                    ordered_keys[idx].1 = ordered_keys[idx].1.max(target_size);
                } else {
                    key_positions.insert(key.clone(), ordered_keys.len());
                    ordered_keys.push((key, target_size));
                }
            }
            let window_keys: BTreeSet<MediaKey> =
                ordered_keys.iter().map(|(k, _)| k.clone()).collect();

            inner.wanted.insert(
                WantedScope {
                    window: window_key.to_owned(),
                    document: document.to_owned(),
                },
                window_keys,
            );

            // Retain every slot for `document` wanted by ANY active window.
            let retained_for_doc: BTreeSet<MediaKey> = inner
                .wanted
                .iter()
                .filter(|(scope, _)| scope.document == document)
                .flat_map(|(_, keys)| keys.iter().cloned())
                .collect();

            let dropped: Vec<MediaKey> = inner
                .slots
                .keys()
                .filter(|key| key.document == document && !retained_for_doc.contains(*key))
                .cloned()
                .collect();
            for key in dropped {
                if let Some(removed) = inner.slots.remove(&key) {
                    removed.state.stop_if_player();
                    changed = true;
                }
            }
            inner
                .queued_fetches
                .retain(|job| job.key.document != document || retained_for_doc.contains(&job.key));

            // Assign higher recency to earlier embeds so top-of-document visible images
            // stay preferred over off-screen trailing images when enforcing the byte budget.
            let count = ordered_keys.len() as u64;
            let base_clock = inner.clock.saturating_add(1);
            inner.clock = inner.clock.saturating_add(count.max(1));

            for (pos, (key, target_size_pt)) in ordered_keys.into_iter().enumerate() {
                let recency = base_clock.saturating_add(count.saturating_sub(pos as u64));
                let retry = revised
                    && matches!(
                        inner.slots.get(&key).map(|entry| &entry.state),
                        Some(EntryState::Failed { .. })
                    );
                let needs_sharper = inner.slots.get(&key).is_some_and(|entry| {
                    entry.size_pt + 1.0 < target_size_pt
                        && !matches!(
                            entry.state,
                            EntryState::PlayerReady { .. } | EntryState::Failed { .. }
                        )
                });
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.last_used = recency;
                    if !retry && !needs_sharper {
                        continue;
                    }
                }
                inner.generation = inner.generation.saturating_add(1);
                let generation = inner.generation;
                if let Some(entry) = inner.slots.get_mut(&key)
                    && matches!(entry.state, EntryState::ImageReady { .. })
                    && needs_sharper
                {
                    // Keep the already-decoded image mounted with zero placeholder flash
                    // while the sharper decode finishes off-thread.
                    entry.generation = generation;
                    entry.requested_at = revision;
                    entry.size_pt = target_size_pt;
                    entry.last_used = recency;
                    entry.upgrade = Some(UpgradeState::Pending);
                } else {
                    inner.slots.insert(
                        key.clone(),
                        Entry {
                            generation,
                            requested_at: revision,
                            size_pt: target_size_pt,
                            state: EntryState::Pending,
                            upgrade: None,
                            needs_commit: false,
                            last_used: recency,
                        },
                    );
                }
                inner.queued_fetches.push_back(FetchJob {
                    key,
                    media: media.clone(),
                    generation,
                    store: self.clone(),
                    waker: self.shared.proxy_waker.clone(),
                    silent_audio: self.shared.silent_audio,
                });
                changed = true;
            }
            drain_queued_fetches(&mut inner, &mut to_spawn);
        }
        for job in to_spawn {
            self.spawn(job);
        }
        changed
    }

    /// Retains only `visible_docs` in `window_key`'s wanted media scopes, releasing
    /// decoded images and embedded players for hidden tabs in that window without
    /// evicting documents still visible in split panes or other windows.
    pub(crate) fn retain_window_documents(
        &self,
        window_key: &str,
        visible_docs: &BTreeSet<String>,
    ) -> bool {
        let mut to_spawn = Vec::new();
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before_wanted = inner.wanted.len();
            inner.wanted.retain(|scope, _| {
                scope.window != window_key || visible_docs.contains(&scope.document)
            });
            if inner.wanted.len() == before_wanted {
                return false;
            }
            let pruned = prune_unwanted_slots(&mut inner);
            drain_queued_fetches(&mut inner, &mut to_spawn);
            pruned
        };
        for job in to_spawn {
            self.spawn(job);
        }
        changed
    }

    /// Retries loading a failed image or audio/video slot on explicit user action.
    pub(crate) fn retry(
        &self,
        document: &str,
        destination: &str,
        revision: Revision,
        media: &MediaFiles,
        size_pt: f32,
    ) -> bool {
        let key = MediaKey {
            document: document.to_owned(),
            destination: destination.to_owned(),
        };
        let mut to_spawn = Vec::new();
        {
            let mut inner = lock(&self.shared.inner);
            inner.clock = inner.clock.saturating_add(1);
            let clock = inner.clock;
            inner.generation = inner.generation.saturating_add(1);
            let generation = inner.generation;
            if let Some(entry) = inner.slots.get(&key) {
                entry.state.stop_if_player();
            }
            inner.slots.insert(
                key.clone(),
                Entry {
                    generation,
                    requested_at: revision,
                    size_pt: size_pt.clamp(64.0, IMAGE_BOX_POINTS),
                    state: EntryState::Pending,
                    upgrade: None,
                    needs_commit: false,
                    last_used: clock,
                },
            );
            inner.queued_fetches.push_front(FetchJob {
                key,
                media: media.clone(),
                generation,
                store: self.clone(),
                waker: self.shared.proxy_waker.clone(),
                silent_audio: self.shared.silent_audio,
            });
            drain_queued_fetches(&mut inner, &mut to_spawn);
        }
        for job in to_spawn {
            self.spawn(job);
        }
        true
    }

    /// Releases all wanted entries for a closed window and prunes slots no remaining
    /// window still displays.
    pub(crate) fn remove_window(&self, window_key: &str) -> bool {
        let mut to_spawn = Vec::new();
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before_wanted = inner.wanted.len();
            inner.wanted.retain(|scope, _| scope.window != window_key);
            if inner.wanted.len() == before_wanted {
                return false;
            }
            let pruned = prune_unwanted_slots(&mut inner);
            drain_queued_fetches(&mut inner, &mut to_spawn);
            pruned
        };
        for job in to_spawn {
            self.spawn(job);
        }
        changed
    }

    /// Releases all wanted entries, decoded images, and active players for a closed document.
    pub(crate) fn remove_document(&self, document: &str) -> bool {
        let mut changed = false;
        let remaining = {
            let mut inner = lock(&self.shared.inner);
            inner.wanted.retain(|scope, _| scope.document != document);
            inner.revisions.remove(document);
            inner
                .queued_fetches
                .retain(|job| job.key.document != document);
            let dropped: Vec<MediaKey> = inner
                .slots
                .keys()
                .filter(|key| key.document == document)
                .cloned()
                .collect();
            for key in dropped {
                if let Some(entry) = inner.slots.remove(&key) {
                    entry.state.stop_if_player();
                    changed = true;
                }
            }
            inner.slots.values().fold(0_usize, |acc, entry| {
                if let EntryState::ImageReady { cost, .. } = &entry.state {
                    acc.saturating_add(*cost)
                } else {
                    acc
                }
            })
        };
        self.shared.budget.set_bytes(remaining);
        changed
    }

    /// Stops every active embedded audio and video player immediately (used when media
    /// plugins are disabled or the workspace closes).
    pub(crate) fn stop_all_players(&self) {
        let inner = lock(&self.shared.inner);
        for entry in inner.slots.values() {
            entry.state.stop_if_player();
        }
    }

    /// Stops every active player and clears all cached slots, wanted sets, and revisions.
    pub(crate) fn clear(&self) {
        {
            let mut inner = lock(&self.shared.inner);
            for entry in inner.slots.values() {
                entry.state.stop_if_player();
            }
            inner.generation = inner.generation.saturating_add(1);
            inner.slots.clear();
            inner.wanted.clear();
            inner.revisions.clear();
            inner.queued_fetches.clear();
            inner.pending_commit = false;
        }
        self.shared.budget.set_bytes(0);
    }

    /// Advances fetched image bytes into Rune's bounded decoder, promotes completed
    /// decodes to [`MediaSlot::ImageReady`], and enforces [`MAX_DECODED_BYTES`] LRU eviction.
    /// Returns `true` when any visible state changed.
    ///
    /// Polls media slots, optionally deferring non-playing image decode commits while scrolling.
    /// Active playback ticks are rate-limited against `now` (~30 Hz) so bursty wakes never
    /// cause redundant commits, and this method NEVER calls `proxy_waker` synchronously
    /// (doing so from inside `poll()` creates a 0 ms self-wake busy loop that starves macOS
    /// AppKit event dispatch when a window is covered/occluded).
    pub(crate) fn poll_deferred(&self, scale: f32, now: f64, allow_commit: bool) -> bool {
        if !allow_commit && !self.has_active_player() {
            return false;
        }
        self.poll_at(scale, Some(now))
    }

    pub(crate) fn poll(&self, scale: f32) -> bool {
        self.poll_at(scale, None)
    }

    fn poll_at(&self, scale: f32, now: Option<f64>) -> bool {
        const PLAYER_TICK_INTERVAL_SECS: f64 = 1.0 / 30.0 - 0.001;
        let mut changed = false;
        let mut any_playing = false;
        let mut finished_promotions: Vec<(MediaKey, EntryState)> = Vec::new();
        let mut cleared_upgrades: Vec<MediaKey> = Vec::new();
        let mut decode_candidates: Vec<(u64, MediaKey, bool)> = Vec::new();
        let mut in_flight_decodes = 0_usize;
        {
            let mut inner = lock(&self.shared.inner);
            if std::mem::take(&mut inner.pending_commit) {
                changed = true;
            }
            for (key, entry) in &mut inner.slots {
                if std::mem::take(&mut entry.needs_commit) {
                    changed = true;
                }
                match &mut entry.state {
                    EntryState::DecodingImage { image } => {
                        if !image.is_ready() {
                            in_flight_decodes = in_flight_decodes.saturating_add(1);
                        } else if let Some(error) = image.error() {
                            finished_promotions.push((
                                key.clone(),
                                EntryState::Failed {
                                    message: format!("cannot decode image: {error}"),
                                    kind: Some(MediaKind::Image),
                                },
                            ));
                        } else if let Some(size) = image.size() {
                            finished_promotions.push((
                                key.clone(),
                                EntryState::ImageReady {
                                    pixels: image.pixels().clone(),
                                    size,
                                    cost: image.decoded_bytes(),
                                },
                            ));
                        }
                    }
                    EntryState::FetchedImage { .. } => {
                        decode_candidates.push((entry.last_used, key.clone(), false));
                    }
                    EntryState::PlayerReady { player, observed } => {
                        let current = PlayerObservedState::capture(player);
                        if *observed != current {
                            *observed = current;
                            changed = true;
                        }
                        if player.is_playing() {
                            any_playing = true;
                        }
                    }
                    EntryState::Pending
                    | EntryState::ImageReady { .. }
                    | EntryState::Failed { .. } => {}
                }
                match &entry.upgrade {
                    Some(UpgradeState::DecodingImage { image }) => {
                        if !image.is_ready() {
                            in_flight_decodes = in_flight_decodes.saturating_add(1);
                        } else if image.error().is_some() {
                            cleared_upgrades.push(key.clone());
                        } else if let Some(size) = image.size() {
                            finished_promotions.push((
                                key.clone(),
                                EntryState::ImageReady {
                                    pixels: image.pixels().clone(),
                                    size,
                                    cost: image.decoded_bytes(),
                                },
                            ));
                            cleared_upgrades.push(key.clone());
                        }
                    }
                    Some(UpgradeState::FetchedImage { .. }) => {
                        decode_candidates.push((entry.last_used, key.clone(), true));
                    }
                    Some(UpgradeState::Pending) | None => {}
                }
            }
            if any_playing {
                match now {
                    Some(t) => {
                        if inner.last_player_tick == 0.0
                            || (t - inner.last_player_tick) >= PLAYER_TICK_INTERVAL_SECS
                        {
                            inner.last_player_tick = t;
                            changed = true;
                        }
                    }
                    None => {
                        changed = true;
                    }
                }
            } else {
                inner.last_player_tick = 0.0;
            }
            // Apply finished decode promotions first so newly freed decode slots and newly
            // decoded RGBA byte costs are both accounted for in this exact poll.
            for (key, state) in finished_promotions {
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.state = state;
                }
                changed = true;
            }
            for key in cleared_upgrades {
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.upgrade = None;
                }
            }

            // Start decoding fetched images highest-priority (newest/top-of-doc) first,
            // strictly bounded by `MAX_IN_FLIGHT_DECODES` to prevent multi-hundred-MiB spikes.
            if in_flight_decodes < MAX_IN_FLIGHT_DECODES && !decode_candidates.is_empty() {
                decode_candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
                let mut started: Vec<(MediaKey, Image, bool)> = Vec::new();
                for (_, key, is_upgrade) in decode_candidates {
                    if in_flight_decodes >= MAX_IN_FLIGHT_DECODES {
                        break;
                    }
                    let Some(entry) = inner.slots.get(&key) else {
                        continue;
                    };
                    let (bytes, is_svg) = if is_upgrade {
                        let Some(UpgradeState::FetchedImage { bytes, is_svg }) = &entry.upgrade
                        else {
                            continue;
                        };
                        (bytes, *is_svg)
                    } else {
                        let EntryState::FetchedImage { bytes, is_svg } = &entry.state else {
                            continue;
                        };
                        (bytes, *is_svg)
                    };
                    let image = if is_svg {
                        self.shared
                            .image_cache
                            .svg(bytes.clone(), entry.size_pt, scale)
                    } else {
                        self.shared.image_cache.load_scaled_with_limits(
                            bytes.clone(),
                            entry.size_pt,
                            scale,
                            decode_limits(),
                        )
                    };
                    started.push((key, image, is_upgrade));
                    in_flight_decodes = in_flight_decodes.saturating_add(1);
                }
                for (key, image, is_upgrade) in started {
                    if let Some(entry) = inner.slots.get_mut(&key) {
                        if is_upgrade {
                            entry.upgrade = Some(UpgradeState::DecodingImage { image });
                        } else {
                            entry.state = EntryState::DecodingImage { image };
                        }
                    }
                    changed = true;
                }
            }

            // Compute total decoded RGBA bytes AFTER promotions so newly ready batches
            // can never escape the LRU budget and remain permanently resident in RAM.
            let mut total_decoded = 0_usize;
            let mut ready_images: Vec<(u64, MediaKey, usize)> = Vec::new();
            for (key, entry) in &inner.slots {
                if let EntryState::ImageReady { cost, .. } = &entry.state {
                    total_decoded = total_decoded.saturating_add(*cost);
                    ready_images.push((entry.last_used, key.clone(), *cost));
                }
            }
            let budget = self
                .shared
                .budget
                .effective_limit(self.shared.max_decoded_bytes);
            if total_decoded > budget {
                let wanted: BTreeSet<MediaKey> = inner
                    .wanted
                    .values()
                    .flat_map(|keys| keys.iter().cloned())
                    .collect();
                ready_images.sort_by_key(|(used, _, _)| *used);
                // First evict slots no active window wants; if still over budget, evict oldest.
                for pass in [false, true] {
                    for (_, key, cost) in &ready_images {
                        if total_decoded <= budget {
                            break;
                        }
                        if !pass && wanted.contains(key) {
                            continue;
                        }
                        if inner.slots.remove(key).is_some() {
                            total_decoded = total_decoded.saturating_sub(*cost);
                            changed = true;
                        }
                    }
                }
            }
            drop(inner);
            self.shared.budget.set_bytes(total_decoded);
        }
        changed
    }

    /// Returns the current [`MediaSlot`] snapshot for `(document, destination)`.
    #[must_use]
    pub(crate) fn snapshot(&self, document: &str, destination: &str) -> Option<MediaSlot> {
        let key = MediaKey {
            document: document.to_owned(),
            destination: destination.to_owned(),
        };
        let mut inner = lock(&self.shared.inner);
        let bump = matches!(
            inner.slots.get(&key).map(|entry| &entry.state),
            Some(EntryState::ImageReady { .. })
        );
        if bump {
            inner.clock = inner.clock.saturating_add(1);
            let clock = inner.clock;
            if let Some(entry) = inner.slots.get_mut(&key) {
                entry.last_used = clock;
            }
        }
        let entry = inner.slots.get(&key)?;
        Some(match &entry.state {
            EntryState::Pending
            | EntryState::FetchedImage { .. }
            | EntryState::DecodingImage { .. } => MediaSlot::Pending {
                revision: entry.requested_at,
            },
            EntryState::ImageReady { pixels, size, .. } => MediaSlot::ImageReady {
                pixels: pixels.clone(),
                size: *size,
                revision: entry.requested_at,
            },
            EntryState::PlayerReady { player, .. } => MediaSlot::PlayerReady {
                player: player.clone(),
                revision: entry.requested_at,
            },
            EntryState::Failed { message, kind } => MediaSlot::Failed {
                message: message.clone(),
                kind: *kind,
                revision: entry.requested_at,
            },
        })
    }

    #[cfg(test)]
    pub(crate) fn total_decoded_bytes(&self) -> usize {
        lock(&self.shared.inner)
            .slots
            .values()
            .map(|entry| match &entry.state {
                EntryState::ImageReady { cost, .. } => *cost,
                _ => 0,
            })
            .sum()
    }

    /// Returns `true` when any embedded audio or video player is actively playing
    /// or loading its stream header so the host can schedule smooth clock/scrubber wakes.
    #[must_use]
    pub(crate) fn has_active_player(&self) -> bool {
        lock(&self.shared.inner).slots.values().any(|entry| {
            matches!(
                &entry.state,
                EntryState::PlayerReady { player, .. } if player.is_playing()
            )
        })
    }

    /// Returns `true` when a background worker or native player transitioned to a new
    /// visible state (`PlayerReady`, `Failed`, or header/error change) that has not yet
    /// been reported by `poll` / `poll_deferred`.
    #[must_use]
    pub(crate) fn has_deferred_ready(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.pending_commit
            || inner.slots.values().any(|entry| {
                entry.needs_commit
                    || matches!(
                        &entry.state,
                        EntryState::PlayerReady { player, observed }
                            if *observed != PlayerObservedState::capture(player)
                    )
            })
    }

    /// Returns the mounted per-instance element keys of all focusable ready embedded
    /// players in `document`, preserving exact document order (including repeated
    /// embeds of the same destination).
    #[must_use]
    pub(crate) fn player_element_keys(&self, document: &str, embeds: &[MediaEmbed]) -> Vec<String> {
        let inner = lock(&self.shared.inner);
        let mut keys = Vec::new();
        for embed in embeds {
            let key = MediaKey {
                document: document.to_owned(),
                destination: embed.destination.clone(),
            };
            if matches!(
                inner.slots.get(&key).map(|e| &e.state),
                Some(EntryState::PlayerReady { player, .. }) if player.failure().is_none()
            ) {
                let elem = media_instance_element_key(document, embed);
                if !keys.contains(&elem) {
                    keys.push(elem);
                }
            }
        }
        keys
    }

    /// Returns the active [`EmbeddedPlayer`] for `(document, destination)`, if ready.
    #[must_use]
    pub(crate) fn player(&self, document: &str, destination: &str) -> Option<EmbeddedPlayer> {
        match self.snapshot(document, destination) {
            Some(MediaSlot::PlayerReady { player, .. }) => Some(player),
            _ => None,
        }
    }

    /// Returns `true` when every slot has settled (`ImageReady`, `PlayerReady`, or `Failed`).
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.queued_fetches.is_empty()
            && inner.in_flight_fetches == 0
            && inner.slots.values().all(|entry| {
                entry.upgrade.is_none()
                    && matches!(
                        entry.state,
                        EntryState::ImageReady { .. }
                            | EntryState::PlayerReady { .. }
                            | EntryState::Failed { .. }
                    )
            })
    }

    /// Last revision synced for `document`.
    #[must_use]
    pub(crate) fn revision(&self, document: &str) -> Option<Revision> {
        lock(&self.shared.inner).revisions.get(document).copied()
    }

    fn spawn(&self, job: FetchJob) {
        let on_err = job.store.clone();
        let key = job.key.clone();
        let generation = job.generation;
        let work = move || {
            let outcome = fetch_and_probe(&job);
            job.store.land(&job.key, job.generation, outcome);
        };
        if task::spawn("pica-media-island", work).is_err() {
            on_err.land(
                &key,
                generation,
                FetchedOutcome::Failed {
                    message: "the background media task could not start".to_owned(),
                    kind: None,
                },
            );
        }
    }

    fn land(&self, key: &MediaKey, generation: u64, outcome: FetchedOutcome) {
        let mut next_jobs = Vec::new();
        let mut should_wake = false;
        {
            let mut inner = lock(&self.shared.inner);
            inner.in_flight_fetches = inner.in_flight_fetches.saturating_sub(1);
            if !inner
                .slots
                .get(key)
                .is_some_and(|entry| entry.generation == generation)
            {
                if let FetchedOutcome::Player(player) = outcome {
                    player.stop();
                }
            } else {
                let still_wanted = inner.wanted.values().any(|keys| keys.contains(key));
                if !still_wanted {
                    if let FetchedOutcome::Player(player) = outcome {
                        player.stop();
                    }
                    inner.slots.remove(key);
                    inner.pending_commit = true;
                    should_wake = true;
                } else {
                    if let Some(entry) = inner.slots.get_mut(key) {
                        if entry.upgrade.is_some() {
                            match outcome {
                                FetchedOutcome::ImageBytes { bytes, is_svg } => {
                                    entry.upgrade =
                                        Some(UpgradeState::FetchedImage { bytes, is_svg });
                                }
                                FetchedOutcome::Player(player) => {
                                    player.stop();
                                    entry.upgrade = None;
                                }
                                FetchedOutcome::Failed { .. } => {
                                    entry.upgrade = None;
                                }
                            }
                        } else {
                            let (state, visible_landed) = match outcome {
                                FetchedOutcome::ImageBytes { bytes, is_svg } => {
                                    (EntryState::FetchedImage { bytes, is_svg }, false)
                                }
                                FetchedOutcome::Player(player) => {
                                    let observed = PlayerObservedState::capture(&player);
                                    (EntryState::PlayerReady { player, observed }, true)
                                }
                                FetchedOutcome::Failed { message, kind } => {
                                    (EntryState::Failed { message, kind }, true)
                                }
                            };
                            entry.state = state;
                            if visible_landed {
                                entry.needs_commit = true;
                            }
                        }
                    }
                    should_wake = true;
                }
            }
            drain_queued_fetches(&mut inner, &mut next_jobs);
        }
        for job in next_jobs {
            self.spawn(job);
        }
        if should_wake {
            (self.shared.proxy_waker)();
        }
    }
}

fn drain_queued_fetches(inner: &mut MediaInner, out: &mut Vec<FetchJob>) {
    while inner.in_flight_fetches < MAX_IN_FLIGHT_FETCHES {
        let Some(job) = inner.queued_fetches.pop_front() else {
            break;
        };
        let is_current = inner
            .slots
            .get(&job.key)
            .is_some_and(|entry| entry.generation == job.generation);
        if !is_current {
            continue;
        }
        inner.in_flight_fetches = inner.in_flight_fetches.saturating_add(1);
        out.push(job);
    }
}

fn prune_unwanted_slots(inner: &mut MediaInner) -> bool {
    let wanted: BTreeSet<MediaKey> = inner
        .wanted
        .values()
        .flat_map(|keys| keys.iter().cloned())
        .collect();
    inner.queued_fetches.retain(|job| wanted.contains(&job.key));
    let dropped: Vec<MediaKey> = inner
        .slots
        .keys()
        .filter(|key| !wanted.contains(*key))
        .cloned()
        .collect();
    let mut changed = false;
    for key in dropped {
        if let Some(removed) = inner.slots.remove(&key) {
            removed.state.stop_if_player();
            changed = true;
        }
    }
    changed
}

fn decode_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(PREVIEW_MAX_SIDE)
        .with_max_pixels(PREVIEW_MAX_PIXELS)
        .with_max_alloc(PREVIEW_MAX_ALLOC)
        .with_first_frame_only(true)
}

fn fetch_and_probe(job: &FetchJob) -> FetchedOutcome {
    let Some(relative) = local_destination(&job.key.destination) else {
        return FetchedOutcome::Failed {
            message: REMOTE_MESSAGE.to_owned(),
            kind: None,
        };
    };
    let Some(path) = job.media.resolve_local_preview(relative) else {
        return FetchedOutcome::Failed {
            message: tr("media.missing"),
            kind: None,
        };
    };
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(_) => {
            return FetchedOutcome::Failed {
                message: tr("media.missing"),
                kind: None,
            };
        }
    };
    let metadata = match file.metadata() {
        Ok(meta) if meta.is_file() => meta,
        _ => {
            return FetchedOutcome::Failed {
                message: tr("media.corrupt"),
                kind: None,
            };
        }
    };
    let probe = match probe_reader(&mut file) {
        Ok(Some(probe)) => probe,
        Ok(None) => {
            return FetchedOutcome::Failed {
                message: tr("media.unrecognised"),
                kind: None,
            };
        }
        Err(_) => {
            return FetchedOutcome::Failed {
                message: tr("media.corrupt"),
                kind: None,
            };
        }
    };

    match probe.kind {
        MediaKind::Image => {
            let is_svg = probe.container == Container::Svg;
            match read_bounded_after_seek(&mut file, metadata.len(), MAX_ENCODED_IMAGE_BYTES) {
                Ok(bytes) => FetchedOutcome::ImageBytes { bytes, is_svg },
                Err(message) => FetchedOutcome::Failed {
                    message,
                    kind: Some(MediaKind::Image),
                },
            }
        }
        MediaKind::Audio => load_audio_player(
            &mut file,
            &path,
            metadata.len(),
            job.waker.clone(),
            job.silent_audio,
        ),
        MediaKind::Video => {
            if metadata.len() > MAX_VIDEO_BYTES {
                return FetchedOutcome::Failed {
                    message: format!("video exceeds the {MAX_VIDEO_BYTES}-byte size limit"),
                    kind: Some(MediaKind::Video),
                };
            }
            FetchedOutcome::Player(EmbeddedPlayer::video_file(path, job.waker.clone()))
        }
    }
}

fn load_audio_player(
    file: &mut File,
    path: &Path,
    file_len: u64,
    waker: Waker,
    silent: bool,
) -> FetchedOutcome {
    if file_len > MAX_AUDIO_BYTES {
        return FetchedOutcome::Failed {
            message: format!("audio exceeds the {MAX_AUDIO_BYTES}-byte size limit"),
            kind: Some(MediaKind::Audio),
        };
    }
    if file_len <= MAX_AUDIO_CLIP_BYTES
        && let Ok(bytes) = read_bounded_after_seek(file, file_len, MAX_AUDIO_CLIP_BYTES)
    {
        let ext = path.extension().and_then(|e| e.to_str());
        match AudioClip::decode_with_hint(bytes.to_vec(), ext, AudioTrim::Auto) {
            Ok(clip) => {
                return match EmbeddedPlayer::audio_clip(clip, path.to_path_buf(), waker, silent) {
                    Ok(player) => FetchedOutcome::Player(player),
                    Err(err) => FetchedOutcome::Failed {
                        message: err,
                        kind: Some(MediaKind::Audio),
                    },
                };
            }
            Err(AudioClipError::TooLarge(_) | AudioClipError::Unsupported(_)) => {
                // Fall through to streaming `Player::audio`.
            }
            Err(_) => {
                return FetchedOutcome::Failed {
                    message: tr("media.corrupt"),
                    kind: Some(MediaKind::Audio),
                };
            }
        }
    }
    FetchedOutcome::Player(EmbeddedPlayer::audio_stream(path.to_path_buf(), waker))
}

fn read_bounded_after_seek(file: &mut File, len: u64, limit: u64) -> Result<Arc<[u8]>, String> {
    if len > limit {
        return Err(format!("file exceeds the {limit}-byte limit"));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|err| format!("cannot rewind media file: {err}"))?;
    let mut bytes = Vec::with_capacity(len.min(limit) as usize);
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read media file: {err}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("file exceeds the {limit}-byte limit"));
    }
    Ok(bytes.into())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stable Rune element key for one media embed destination of `document`.
#[must_use]
pub(crate) fn media_element_key(document: &str, destination: &str) -> String {
    let mut hasher = DefaultHasher::new();
    document.hash(&mut hasher);
    destination.hash(&mut hasher);
    format!("rich-media-{:016x}", hasher.finish())
}

/// Stable Rune element key for one mounted media embed instance in `document`,
/// disambiguating repeated embeds of the same destination by source byte offset.
#[must_use]
pub(crate) fn media_instance_element_key(document: &str, embed: &MediaEmbed) -> String {
    format!(
        "{}-n{}",
        media_element_key(document, &embed.destination),
        embed.node_range.start.get()
    )
}

type MediaSimpleCb<S> = Rc<dyn Fn(&mut S, String, String, &mut Tx)>;
type MediaSeekCb<S> = Rc<dyn Fn(&mut S, String, String, f32, bool, &mut Tx)>;
type MediaVolumeCb<S> = Rc<dyn Fn(&mut S, String, String, f32, &mut Tx)>;
type MediaKeyCb<S> = Rc<dyn Fn(&mut S, String, String, &KeyEvent, &mut Tx) -> bool>;
pub(crate) type MediaResizeCb<S> =
    Rc<dyn Fn(&mut S, Range<BufferOffset>, Option<ImageSizeSpec>, Option<f32>, &mut Tx)>;
pub(crate) type MediaRevealSourceCb<S> = Rc<dyn Fn(&mut S, BufferOffset, &mut Tx)>;

/// Host callbacks wired into [`media_island_view`].
pub(crate) struct MediaCallbacks<S: 'static> {
    /// Toggles Play/Pause for `(document, destination)`.
    pub on_toggle_play: MediaSimpleCb<S>,
    /// Seeks to normalized fraction `0.0..=1.0` (`done == true` on release/commit).
    pub on_seek: MediaSeekCb<S>,
    /// Toggles Mute/Unmute for `(document, destination)`.
    pub on_toggle_mute: MediaSimpleCb<S>,
    /// Sets linear volume `0.0..=1.0` for `(document, destination)`.
    pub on_volume: MediaVolumeCb<S>,
    /// Retries loading a failed image or player for `(document, destination)`.
    pub on_retry: MediaSimpleCb<S>,
    /// Routes keyboard events (`Space`, `M`, arrows, `Esc`) from a focused player.
    pub on_key: MediaKeyCb<S>,
    /// Interactive image resize callback `(node_range, committed_spec, live_drag_px)`
    /// (`None` in read-only Reading mode).
    pub on_resize_image: Option<MediaResizeCb<S>>,
    /// Reveals raw Markdown/HTML source at `BufferOffset` when clicking `✎` on an image.
    pub on_reveal_source: Option<MediaRevealSourceCb<S>>,
}

/// Renders one media embed (image preview, embedded audio/video player, loading card,
/// or error fallback with Retry).
#[must_use]
pub(crate) fn media_island_view<S: 'static>(
    document: &str,
    embed: &MediaEmbed,
    slot: Option<&MediaSlot>,
    theme: WorkbenchTheme,
    available_width: f32,
    callbacks: &MediaCallbacks<S>,
) -> El {
    media_island_view_interactive(
        document,
        embed,
        slot,
        theme,
        available_width,
        None,
        callbacks,
    )
}

/// Renders one media embed with optional live drag-resize preview width (`live_drag_width`).
#[allow(clippy::too_many_lines)]
#[must_use]
pub(crate) fn media_island_view_interactive<S: 'static>(
    document: &str,
    embed: &MediaEmbed,
    slot: Option<&MediaSlot>,
    theme: WorkbenchTheme,
    available_width: f32,
    live_drag_width: Option<f32>,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let key = media_instance_element_key(document, embed);
    let display_name = if embed.alt.is_empty() {
        embed.destination.clone()
    } else {
        embed.alt.clone()
    };

    match slot {
        Some(MediaSlot::ImageReady { pixels, size, .. }) => {
            let max_w = available_width.clamp(160.0, IMAGE_BOX_POINTS);
            let (width, height) = if let Some(drag_w) = live_drag_width {
                scale_image_to_width(*size, drag_w.clamp(80.0, max_w))
            } else if let Some(spec) = embed.size_spec {
                let target_w = match spec {
                    ImageSizeSpec::Pixels(px) => px.clamp(64.0, max_w),
                    ImageSizeSpec::Percent(pct) => (max_w * (pct / 100.0)).clamp(64.0, max_w),
                };
                scale_image_to_width(*size, target_w)
            } else {
                fit_image_box(*size, max_w, IMAGE_MAX_HEIGHT_POINTS)
            };
            let show_caption =
                !embed.alt.trim().is_empty() && embed.alt.trim() != embed.destination;
            let mut framed = el()
                .key(format!("{key}-image"))
                .role("img")
                .label(format!("Image: {display_name}"))
                .help(tr("settings.image_resize_hint"))
                .w(width)
                .h(height)
                .radius(7.0)
                .clip_rounded(7.0)
                .border(
                    1.0,
                    if live_drag_width.is_some() {
                        theme.accent.alpha(0.75)
                    } else {
                        theme.rule.alpha(if theme.dark { 0.55 } else { 0.72 })
                    },
                )
                .pixels(pixels);

            let mut size_toolbar: Option<El> = None;
            if let Some(on_resize) = &callbacks.on_resize_image {
                let mut bar = row()
                    .key(format!("{key}-size-bar"))
                    .px(5.0)
                    .py(2.0)
                    .gap(2.0)
                    .items_center()
                    .radius(6.0)
                    .fill(theme.sunken.alpha(if theme.dark { 0.72 } else { 0.85 }))
                    .border(1.0, theme.rule.alpha(0.50));
                for pct in [25_u32, 50, 75, 100] {
                    let is_cur = matches!(
                        embed.size_spec,
                        Some(ImageSizeSpec::Percent(p)) if (p - pct as f32).abs() < 1.0
                    );
                    let cb = Rc::clone(on_resize);
                    let nr = embed.node_range.clone();
                    let label = format!("{pct}%");
                    bar = bar.child(
                        row()
                            .key(format!("{key}-preset-{pct}"))
                            .role("button")
                            .label(format!("Image width {label}"))
                            .focusable(true)
                            .h(19.0)
                            .px(6.0)
                            .center()
                            .radius(4.0)
                            .cursor(rune::Cursor::Pointer)
                            .fill(if is_cur {
                                theme.accent.alpha(if theme.dark { 0.28 } else { 0.16 })
                            } else {
                                Color::TRANSPARENT
                            })
                            .hover(theme.hover)
                            .on_press_tx(move |s, tx| {
                                cb(
                                    s,
                                    nr.clone(),
                                    Some(ImageSizeSpec::Percent(pct as f32)),
                                    None,
                                    tx,
                                );
                            })
                            .child(
                                text(label)
                                    .font(
                                        TextStyle::new(10.0, if is_cur { 600.0 } else { 460.0 })
                                            .lh(13.0)
                                            .mono(),
                                    )
                                    .color(if is_cur { theme.ink } else { theme.muted })
                                    .a11y_hidden(),
                            ),
                    );
                }
                if live_drag_width.is_some() {
                    let pct_est = ((width / max_w.max(1.0)) * 100.0).round() as u32;
                    bar = bar.child(
                        row().px(5.0).items_center().child(
                            text(format!("{width:.0}px · {pct_est}%"))
                                .font(TextStyle::new(10.0, 560.0).lh(13.0).mono())
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                    );
                }
                if let Some(on_src) = &callbacks.on_reveal_source {
                    let cb_src = Rc::clone(on_src);
                    let src_off = embed.node_range.start;
                    bar = bar.child(
                        row()
                            .key(format!("{key}-edit-src"))
                            .role("button")
                            .label("Edit image Markdown source")
                            .focusable(true)
                            .h(19.0)
                            .px(5.0)
                            .center()
                            .radius(4.0)
                            .cursor(rune::Cursor::Pointer)
                            .hover(theme.hover)
                            .on_press_tx(move |s, tx| cb_src(s, src_off, tx))
                            .child(
                                text("✎")
                                    .font(TextStyle::new(10.5, 500.0).lh(13.0))
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            ),
                    );
                }
                size_toolbar = Some(bar);

                // Right-edge drag-resize handle (double-click resets to natural size).
                let cb_drag = Rc::clone(on_resize);
                let nr_drag = embed.node_range.clone();
                let orig_spec = embed.size_spec;
                let start_w = width;
                let grip_h = (height * 0.45).clamp(14.0, 28.0);
                let handle =
                    row()
                        .key(format!("{key}-resize-handle"))
                        .role("separator")
                        .label(tr("settings.image_resize_hint"))
                        .pin(None, Some(0.0), Some(0.0), Some(0.0))
                        .w(12.0)
                        .center()
                        .cursor(rune::Cursor::ResizeEw)
                        .hover(theme.accent.alpha(0.20))
                        .on_drag(move |s, drag, tx| match drag.phase {
                            rune::Phase::Down if drag.clicks >= 2 => {
                                cb_drag(s, nr_drag.clone(), None, None, tx);
                                tx.instant();
                            }
                            rune::Phase::Down => {
                                drag.data = start_w;
                            }
                            rune::Phase::Move => {
                                let next_w = (drag.data + drag.dx * 2.0).round().clamp(80.0, max_w);
                                cb_drag(s, nr_drag.clone(), None, Some(next_w), tx);
                                tx.instant();
                            }
                            rune::Phase::Up => {
                                if drag.cancelled() {
                                    cb_drag(s, nr_drag.clone(), orig_spec, None, tx);
                                } else {
                                    let final_w =
                                        (drag.data + drag.dx * 2.0).round().clamp(80.0, max_w);
                                    cb_drag(
                                        s,
                                        nr_drag.clone(),
                                        Some(ImageSizeSpec::Pixels(final_w)),
                                        None,
                                        tx,
                                    );
                                }
                                tx.instant();
                            }
                        })
                        .child(el().size(3.5, grip_h).radius(2.0).fill(
                            if live_drag_width.is_some() {
                                theme.accent
                            } else {
                                theme.ink.alpha(if theme.dark { 0.34 } else { 0.26 })
                            },
                        ));
                framed = framed.child(handle);
            }

            let mut figure = col()
                .key(key.clone())
                .w_full()
                .min_w(0.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .child(framed);
            if let Some(toolbar) = size_toolbar {
                figure = figure.child(toolbar);
            }
            if show_caption {
                figure = figure.child(
                    text(embed.alt.trim().to_owned())
                        .key(format!("{key}-caption"))
                        .font(TextStyle::new(12.0, 420.0).lh(17.0))
                        .color(theme.muted)
                        .wrap_anywhere()
                        .a11y_hidden(),
                );
            }
            figure
        }
        Some(MediaSlot::PlayerReady { player, .. }) => {
            if let Some(error) = player.failure() {
                return media_error_card(
                    &key,
                    document,
                    &embed.destination,
                    &display_name,
                    &error,
                    Some(player.kind),
                    theme,
                    callbacks,
                );
            }
            media_player_card(
                &key,
                document,
                &embed.destination,
                &display_name,
                player,
                theme,
                available_width,
                callbacks,
            )
        }
        Some(MediaSlot::Failed { message, kind, .. }) => media_error_card(
            &key,
            document,
            &embed.destination,
            &display_name,
            message,
            *kind,
            theme,
            callbacks,
        ),
        _ => col()
            .key(key.clone())
            .role("img")
            .label(format!("{} {display_name}", tr("media.loading")))
            .busy(true)
            .w_full()
            .min_h(52.0)
            .center()
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .radius(6.0)
            .child(
                text(format!("{} {display_name}", tr("media.loading")))
                    .key(format!("{key}-loading"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .a11y_hidden(),
            ),
    }
}

#[allow(clippy::too_many_arguments)]
fn media_player_card<S: 'static>(
    key: &str,
    document: &str,
    destination: &str,
    name: &str,
    player: &EmbeddedPlayer,
    theme: WorkbenchTheme,
    available_width: f32,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let kit = theme.kit();
    let is_video = player.kind == MediaKind::Video;
    let region_label = i18n_text(
        if is_video {
            "media.player_video"
        } else {
            "media.player_audio"
        },
        &[("name".to_owned(), name.to_owned())],
        name,
    );

    let playing = player.is_playing();
    let muted = player.muted();
    let volume = player.volume();
    let progress = player.progress_fraction();
    let clock = player.clock_label();

    let doc_play = document.to_owned();
    let dest_play = destination.to_owned();
    let on_play = Rc::clone(&callbacks.on_toggle_play);
    let play_btn = Button::new(if playing {
        tr("media.pause")
    } else {
        tr("media.play")
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Small)
    .shortcut("Space")
    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
        on_play(s, doc_play.clone(), dest_play.clone(), tx);
    })
    .build(&kit)
    .key(format!("{key}-play"));

    let doc_seek = document.to_owned();
    let dest_seek = destination.to_owned();
    let on_seek = Rc::clone(&callbacks.on_seek);
    let scrub_slider = Slider::new(format!("{key}-scrub"), progress)
        .range(0.0..=1.0)
        .knobless()
        .fill()
        .control_size(ControlSize::Small)
        .label(tr("media.progress"))
        .hide_label()
        .value_text(clock.clone())
        .on_change_tx(move |s: &mut S, value, done, tx: &mut Tx| {
            on_seek(s, doc_seek.clone(), dest_seek.clone(), value, done, tx);
        })
        .build(&kit);

    let doc_mute = document.to_owned();
    let dest_mute = destination.to_owned();
    let on_mute = Rc::clone(&callbacks.on_toggle_mute);
    let mute_btn = Button::new(if muted {
        tr("media.unmute")
    } else {
        tr("media.mute")
    })
    .variant(ButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .shortcut("M")
    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
        on_mute(s, doc_mute.clone(), dest_mute.clone(), tx);
    })
    .build(&kit)
    .key(format!("{key}-mute"));

    let doc_vol = document.to_owned();
    let dest_vol = destination.to_owned();
    let on_vol = Rc::clone(&callbacks.on_volume);
    let vol_pct = (volume * 100.0).round() as u32;
    let vol_slider = Slider::new(format!("{key}-volume"), volume)
        .range(0.0..=1.0)
        .step(0.05)
        .width(76.0)
        .control_size(ControlSize::Small)
        .label(tr("media.volume"))
        .hide_label()
        .value_text(format!("{vol_pct}%"))
        .on_change_tx(move |s: &mut S, value, _done, tx: &mut Tx| {
            on_vol(s, doc_vol.clone(), dest_vol.clone(), value, tx);
        })
        .build(&kit);

    let doc_key = document.to_owned();
    let dest_key = destination.to_owned();
    let on_key = Rc::clone(&callbacks.on_key);

    let mut card = col()
        .key(key.to_owned())
        .role("region")
        .label(region_label)
        .focusable(true)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .w_full()
        .fill(theme.raised)
        .border(1.0, theme.rule)
        .radius(8.0)
        .on_key(move |s: &mut S, event: &KeyEvent, tx: &mut Tx| {
            on_key(s, doc_key.clone(), dest_key.clone(), event, tx)
        });

    if let Some(video_player) = player.video_player() {
        let (vw, vh) = fit_video(
            player.natural_size(),
            available_width.max(240.0),
            MAX_VIDEO_HEIGHT,
        );
        card = card.child(
            row()
                .key(format!("{key}-video-frame"))
                .w_full()
                .justify_center()
                .fill(Color::BLACK)
                .radius(6.0)
                .child(
                    el().key(format!("{key}-surface"))
                        .w(vw)
                        .h(vh)
                        .video(video_player, SurfaceFit::Fit),
                ),
        );
    }

    let kind_badge = Badge::new(if is_video { "Video" } else { "Audio" })
        .variant(BadgeVariant::Subtle)
        .mono()
        .build(&kit);

    let clock_font = TextStyle::new(12.0, 480.0).lh(16.0).mono();
    let controls = row()
        .key(format!("{key}-controls"))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .items_center()
        .child(play_btn)
        .child(text(clock).font(clock_font).color(theme.muted))
        .child(el().grow(1.0).min_w(64.0).child(scrub_slider))
        .child(mute_btn)
        .child(vol_slider);

    let title_bar = row()
        .key(format!("{key}-title"))
        .w_full()
        .px(10.0)
        .pt(8.0)
        .gap(8.0)
        .items_center()
        .child(kind_badge)
        .child(
            text(name)
                .font(theme.ui)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(spacer())
        .child(if player.is_loading() {
            text(tr("media.loading"))
                .font(theme.detail)
                .color(theme.muted)
        } else {
            el()
        });

    card.child(title_bar).child(controls)
}

#[allow(clippy::too_many_arguments)]
fn media_error_card<S: 'static>(
    key: &str,
    document: &str,
    destination: &str,
    name: &str,
    message: &str,
    kind: Option<MediaKind>,
    theme: WorkbenchTheme,
    callbacks: &MediaCallbacks<S>,
) -> El {
    let kit = theme.kit();
    let badge_text = match kind {
        Some(MediaKind::Video) => "Video",
        Some(MediaKind::Audio) => "Audio",
        Some(MediaKind::Image) | None => "Media",
    };
    let doc_retry = document.to_owned();
    let dest_retry = destination.to_owned();
    let on_retry = Rc::clone(&callbacks.on_retry);
    let retry_btn = Button::new(tr("media.retry"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            on_retry(s, doc_retry.clone(), dest_retry.clone(), tx);
        })
        .build(&kit)
        .key(format!("{key}-retry"));

    col()
        .key(key.to_owned())
        .role("region")
        .label(format!("Media unavailable: {name}"))
        .help(message.to_owned())
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.error.alpha(0.4))
        .radius(6.0)
        .child(
            row()
                .key(format!("{key}-error-header"))
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    Badge::new(badge_text)
                        .variant(BadgeVariant::Danger)
                        .mono()
                        .build(&kit),
                )
                .child(
                    text(name)
                        .font(theme.ui)
                        .color(theme.ink)
                        .truncate()
                        .shrink(),
                )
                .child(spacer())
                .child(retry_btn),
        )
        .child(
            text(message)
                .key(format!("{key}-error-message"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

fn fit_image_box(size: [u32; 2], max_width: f32, max_height: f32) -> (f32, f32) {
    let w = size[0] as f32;
    let h = size[1] as f32;
    if w <= 0.0 || h <= 0.0 {
        return (max_width, (max_width * 0.5625).min(max_height));
    }
    let scale = (max_width / w).min(max_height / h).min(1.0);
    (w * scale, h * scale)
}

fn scale_image_to_width(size: [u32; 2], target_width: f32) -> (f32, f32) {
    let w = size[0] as f32;
    let h = size[1] as f32;
    let max_h = IMAGE_MAX_HEIGHT_POINTS * 1.6;
    if w <= 0.0 || h <= 0.0 {
        return (target_width, (target_width * 0.5625).min(max_h));
    }
    let scale = (target_width / w).min(max_h / h);
    ((w * scale).max(24.0), (h * scale).max(24.0))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use pica_buffer::{BufferMetadata, Selection, SelectionSet};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};
    use rune::{Cx, Env, Mods, Runtime};
    use tempfile::TempDir;

    use super::*;

    /// Valid 1x1 transparent PNG.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc,
        0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Builds a valid 16-bit mono PCM WAV buffer of `duration_secs` seconds at 8 kHz.
    fn wav_bytes(sample_rate: u32, frames: usize) -> Vec<u8> {
        let data_bytes = (frames * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1_u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        out.resize(44 + data_bytes as usize, 0);
        out
    }

    fn workspace(files: &[(&str, &[u8])]) -> (TempDir, WorkspaceSession, MediaFiles) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), "# note\n").unwrap();
        for (rel, bytes) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
        let note = session.resolve("note.md").unwrap();
        let media = session.media_files(&note);
        (temp, session, media)
    }

    fn doc_at_end(source: &str) -> (DocumentSession, pica_editor::PaneId) {
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::single(Selection::caret(BufferOffset::new(
                source.len(),
            ))));
        (doc, pane)
    }

    fn settle(store: &MediaIslandStore) {
        let start = Instant::now();
        while !store.is_settled() {
            store.poll(1.0);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "media store did not settle"
            );
            thread::sleep(Duration::from_millis(4));
        }
        store.poll(1.0);
    }

    #[test]
    fn multi_window_raw_source_never_evicts_another_windows_live_images() {
        let (_temp, _session, media) = workspace(&[("assets/cat.png", PNG_1X1)]);
        let (doc, pane) = doc_at_end("![猫 🙂](assets/cat.png)\n");
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(embeds.len(), 1);

        let store = MediaIslandStore::new_silent_for_test();
        assert!(store.sync_media(
            "window-live",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        ));
        settle(&store);
        assert!(matches!(
            store.snapshot("note.md", "assets/cat.png"),
            Some(MediaSlot::ImageReady { size: [1, 1], .. })
        ));

        // Window B views the same document in Raw Source (`embeds = []`).
        store.sync_media(
            "window-raw",
            "note.md",
            doc.revision(),
            &media,
            &[],
            IMAGE_BOX_POINTS,
        );
        // Window A's image MUST remain cached and Ready!
        assert!(matches!(
            store.snapshot("note.md", "assets/cat.png"),
            Some(MediaSlot::ImageReady { size: [1, 1], .. })
        ));

        // Closing window-raw still keeps window-live's image.
        store.remove_window("window-raw");
        assert!(matches!(
            store.snapshot("note.md", "assets/cat.png"),
            Some(MediaSlot::ImageReady { .. })
        ));

        // Closing window-live finally evicts the slot cleanly.
        assert!(store.remove_window("window-live"));
        assert!(store.snapshot("note.md", "assets/cat.png").is_none());
    }

    #[test]
    fn audio_clip_embed_loads_plays_seeks_mutes_and_handles_keyboard_shortcuts() {
        let wav = wav_bytes(8_000, 80_000); // 10 seconds of silent PCM
        let (_temp, _session, media) = workspace(&[("audio/clip.wav", &wav)]);
        let (doc, pane) = doc_at_end("![播客 🎙️](audio/clip.wav)\n");
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(embeds.len(), 1);

        let store = MediaIslandStore::new_silent_for_test();
        store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        );
        settle(&store);

        let player = store
            .player("note.md", "audio/clip.wav")
            .expect("WAV decoded into EmbeddedPlayer");
        assert_eq!(player.kind, MediaKind::Audio);
        assert_eq!(player.duration(), Some(Duration::from_secs(10)));
        assert_eq!(player.clock_label(), "0:00 / 0:10");

        // Keyboard shortcuts: Space toggles play, Right seeks +5s, M toggles mute, Down lowers vol.
        let space = KeyEvent {
            key: Key::Text(" ".to_owned()),
            mods: Mods::default(),
        };
        assert_eq!(handle_media_key(&player, &space), MediaKeyOutcome::Handled);
        assert!(player.is_playing());

        let right = KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        };
        assert_eq!(handle_media_key(&player, &right), MediaKeyOutcome::Handled);
        assert!(player.position() >= Duration::from_secs(4));

        let mute_key = KeyEvent {
            key: Key::Text("m".to_owned()),
            mods: Mods::default(),
        };
        assert_eq!(
            handle_media_key(&player, &mute_key),
            MediaKeyOutcome::Handled
        );
        assert!(player.muted());

        let vol_down = KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        };
        let before_vol = player.volume();
        assert_eq!(
            handle_media_key(&player, &vol_down),
            MediaKeyOutcome::Handled
        );
        assert!(player.volume() < before_vol);

        // Escape pauses playback and dismisses.
        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };
        assert_eq!(handle_media_key(&player, &esc), MediaKeyOutcome::Dismissed);
        assert!(!player.is_playing());

        // Modified shortcuts (Cmd+Space) are ignored so editor chords still work.
        let cmd_space = KeyEvent {
            key: Key::Text(" ".to_owned()),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(
            handle_media_key(&player, &cmd_space),
            MediaKeyOutcome::Ignored
        );

        // stop_all_players pauses & rewinds cleanly.
        player.play();
        store.stop_all_players();
        assert!(!player.is_playing());
        assert_eq!(player.position(), Duration::ZERO);
    }

    #[test]
    fn remote_and_unlisted_media_fail_without_network_access() {
        let (_temp, _session, media) = workspace(&[]);
        let (doc, pane) = doc_at_end("![r](https://example.com/a.mp4)\n\n![m](missing.wav)\n");
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(embeds.len(), 2);

        let store = MediaIslandStore::new_silent_for_test();
        store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        );
        settle(&store);

        assert!(matches!(
            store.snapshot("note.md", "https://example.com/a.mp4"),
            Some(MediaSlot::Failed { ref message, .. }) if message == REMOTE_MESSAGE
        ));
        assert!(matches!(
            store.snapshot("note.md", "missing.wav"),
            Some(MediaSlot::Failed { .. })
        ));
    }

    #[test]
    fn audio_player_island_renders_controls_and_accessible_sliders_in_runtime() {
        let clip = AudioClip::from_pcm_f32(8_000, 1, vec![0.0; 24_000]).unwrap();
        let player =
            EmbeddedPlayer::audio_clip(clip, PathBuf::from("voice.wav"), Arc::new(|| {}), true)
                .unwrap();
        let embed = MediaEmbed {
            revision: Revision::new(1),
            destination: "voice.wav".to_owned(),
            alt: "语音笔记".to_owned(),
            size_spec: None,
            range: BufferOffset::ZERO..BufferOffset::new(10),
            node_range: BufferOffset::ZERO..BufferOffset::new(10),
        };

        struct App {
            embed: MediaEmbed,
            slot: MediaSlot,
        }
        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            let callbacks = MediaCallbacks::<App> {
                on_toggle_play: Rc::new(|_, _, _, _| {}),
                on_seek: Rc::new(|_, _, _, _, _, _| {}),
                on_toggle_mute: Rc::new(|_, _, _, _| {}),
                on_volume: Rc::new(|_, _, _, _, _| {}),
                on_retry: Rc::new(|_, _, _, _| {}),
                on_key: Rc::new(|_, _, _, _, _| false),
                on_resize_image: None,
                on_reveal_source: None,
            };
            media_island_view(
                "note.md",
                &s.embed,
                Some(&s.slot),
                WorkbenchTheme::new(false),
                640.0,
                &callbacks,
            )
        }

        let mut rt = Runtime::new(
            App {
                embed,
                slot: MediaSlot::PlayerReady {
                    player,
                    revision: Revision::new(1),
                },
            },
            view,
            (720.0, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.role == "region"));
        assert!(
            elements.iter().filter(|e| e.role == "slider").count() >= 2,
            "seek scrub slider and volume slider must both mount"
        );
        assert!(
            elements.iter().filter(|e| e.role == "button").count() >= 2,
            "play/pause and mute/unmute buttons must mount"
        );
    }

    #[test]
    fn empty_alt_svg_workspace_root_and_html_img_embeds_all_load_cleanly() {
        const SVG_SAMPLE: &[u8] =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="green"/></svg>"#;
        let src = concat!(
            "![](assets/empty-alt.png)\n\n",
            "![diagram](assets/vector.svg)\n\n",
            "![root](/assets/root-img.png)\n\n",
            "<p align=\"center\"><img src=\"assets/html-img.png\" alt=\"HTML图\" width=\"400\" /></p>\n\n",
            "如下图所示（无空行紧接图片）：\n![](assets/inline-after-prose.png)\n",
        );
        let (_temp, _session, media) = workspace(&[
            ("assets/empty-alt.png", PNG_1X1),
            ("assets/vector.svg", SVG_SAMPLE),
            ("assets/root-img.png", PNG_1X1),
            ("assets/html-img.png", PNG_1X1),
            ("assets/inline-after-prose.png", PNG_1X1),
        ]);
        let (doc, pane) = doc_at_end(src);
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(embeds.len(), 5, "expected all 5 embeds, got {embeds:?}");

        let store = MediaIslandStore::new_silent_for_test();
        assert!(store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        ));
        settle(&store);

        for dest in [
            "assets/empty-alt.png",
            "assets/vector.svg",
            "/assets/root-img.png",
            "assets/html-img.png",
            "assets/inline-after-prose.png",
        ] {
            assert!(
                matches!(
                    store.snapshot("note.md", dest),
                    Some(MediaSlot::ImageReady { .. })
                ),
                "expected {dest} to decode to ImageReady, got {:?}",
                store.snapshot("note.md", dest)
            );
        }
    }

    #[test]
    fn image_size_spec_parses_and_rewrites_markdown_and_html_cleanly() {
        assert_eq!(
            parse_alt_with_size_spec("架构图|480"),
            ("架构图", Some(ImageSizeSpec::Pixels(480.0)))
        );
        assert_eq!(
            parse_alt_with_size_spec("架构图 | 50%"),
            ("架构图", Some(ImageSizeSpec::Percent(50.0)))
        );
        assert_eq!(
            parse_alt_with_size_spec("|320px"),
            ("", Some(ImageSizeSpec::Pixels(320.0)))
        );
        // Normal vertical pipe in prose caption is never misparsed as a size.
        assert_eq!(parse_alt_with_size_spec("A | B 对比"), ("A | B 对比", None));

        assert_eq!(
            rewrite_image_source_width(
                "![架构图](assets/arch.png)",
                Some(ImageSizeSpec::Percent(50.0))
            )
            .as_deref(),
            Some("![架构图|50%](assets/arch.png)")
        );
        assert_eq!(
            rewrite_image_source_width(
                "![架构图|50%](assets/arch.png)",
                Some(ImageSizeSpec::Pixels(420.0))
            )
            .as_deref(),
            Some("![架构图|420](assets/arch.png)")
        );
        assert_eq!(
            rewrite_image_source_width("![|420](assets/arch.png)", None).as_deref(),
            Some("![](assets/arch.png)")
        );
        assert_eq!(
            rewrite_image_source_width(
                "<p align=\"center\"><img src=\"assets/a.png\" alt=\"图\" width=\"400\" /></p>",
                Some(ImageSizeSpec::Percent(75.0))
            )
            .as_deref(),
            Some("<p align=\"center\"><img src=\"assets/a.png\" alt=\"图\" width=\"75%\" /></p>")
        );
    }

    #[test]
    fn poll_never_invokes_waker_synchronously_during_playback_and_rate_limits_ticks() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let wav = wav_bytes(8000, 16000);
        let (_temp, _session, media) = workspace(&[("assets/clip.wav", &wav)]);
        let (doc, pane) = doc_at_end("![clip](assets/clip.wav)\n");
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        let store = MediaIslandStore::new_silent_for_test();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        store.install_waker(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::SeqCst);
        }));

        assert!(store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        ));
        settle(&store);
        let player = store
            .player("note.md", "assets/clip.wav")
            .expect("embedded audio player");
        player.play();

        // Reset wake counter once the background fetch has landed; subsequent main-thread
        // polls MUST NEVER call `proxy_waker` synchronously (which would cause a 0ms busy-spin
        // hang on macOS covered/occluded frames).
        wakes.store(0, Ordering::SeqCst);
        assert!(store.poll_deferred(2.0, 10.000, true));
        // Within the same 33ms tick window, a bursty poll does not mark another commit.
        assert!(!store.poll_deferred(2.0, 10.005, true));
        assert!(!store.poll_deferred(2.0, 10.020, true));
        // Once >= 33ms elapse, the next 30Hz playback tick marks changed.
        assert!(store.poll_deferred(2.0, 10.035, true));
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "MediaIslandStore::poll must never invoke the installed waker synchronously"
        );
        player.stop();
    }

    /// Builds a valid uncompressed 24-bit BGR BMP of `width x height` pixels.
    fn bmp_bytes(width: u32, height: u32, fill: [u8; 3]) -> Vec<u8> {
        let row_stride = (width as usize * 3).div_ceil(4) * 4;
        let pixel_bytes = row_stride * height as usize;
        let file_size = 54 + pixel_bytes;
        let mut out = Vec::with_capacity(file_size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(file_size as u32).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&54_u32.to_le_bytes());
        out.extend_from_slice(&40_u32.to_le_bytes());
        out.extend_from_slice(&(width as i32).to_le_bytes());
        out.extend_from_slice(&(height as i32).to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&24_u16.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        out.extend_from_slice(&2835_i32.to_le_bytes());
        out.extend_from_slice(&2835_i32.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        let mut row = vec![0_u8; row_stride];
        for x in 0..width as usize {
            row[x * 3] = fill[2];
            row[x * 3 + 1] = fill[1];
            row[x * 3 + 2] = fill[0];
        }
        for _ in 0..height {
            out.extend_from_slice(&row);
        }
        out
    }

    #[test]
    fn newly_promoted_images_respect_decoded_byte_budget_immediately() {
        // Each 128x128 raster with mipmaps decodes to ~87 KiB; budget allows at most 2.
        let b0 = bmp_bytes(128, 128, [10, 20, 30]);
        let b1 = bmp_bytes(128, 128, [40, 50, 60]);
        let b2 = bmp_bytes(128, 128, [70, 80, 90]);
        let b3 = bmp_bytes(128, 128, [100, 110, 120]);
        let b4 = bmp_bytes(128, 128, [130, 140, 150]);
        let b5 = bmp_bytes(128, 128, [160, 170, 180]);
        let (_temp, _session, media) = workspace(&[
            ("assets/p0.bmp", &b0),
            ("assets/p1.bmp", &b1),
            ("assets/p2.bmp", &b2),
            ("assets/p3.bmp", &b3),
            ("assets/p4.bmp", &b4),
            ("assets/p5.bmp", &b5),
        ]);
        let src = (0..6)
            .map(|i| format!("![img {i}](assets/p{i}.bmp)\n\n"))
            .collect::<String>();
        let (doc, pane) = doc_at_end(&src);
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(embeds.len(), 6);

        let budget = 200 * 1024;
        let store = MediaIslandStore::with_budget_for_test(budget);
        store.sync_media("main", "note.md", doc.revision(), &media, &embeds, 760.0);
        settle(&store);

        assert!(
            store.total_decoded_bytes() <= budget,
            "decoded bytes {} exceeded budget {budget}",
            store.total_decoded_bytes()
        );
        // Top-of-document images have higher recency and must remain resident.
        assert!(matches!(
            store.snapshot("note.md", "assets/p0.bmp"),
            Some(MediaSlot::ImageReady { .. })
        ));
    }

    #[test]
    fn retain_window_documents_prunes_hidden_tabs_without_evicting_other_windows() {
        let b_a = bmp_bytes(32, 32, [10, 20, 30]);
        let b_b = bmp_bytes(32, 32, [40, 50, 60]);
        let (_temp, _session, media) = workspace(&[("assets/a.bmp", &b_a), ("assets/b.bmp", &b_b)]);
        let (doc_a, pane_a) = doc_at_end("![A](assets/a.bmp)\n");
        let (doc_b, pane_b) = doc_at_end("![B](assets/b.bmp)\n");
        let embeds_a = detect_media_embeds(&doc_a, doc_a.pane(pane_a).unwrap());
        let embeds_b = detect_media_embeds(&doc_b, doc_b.pane(pane_b).unwrap());

        let store = MediaIslandStore::new_silent_for_test();
        store.sync_media("win-1", "a.md", doc_a.revision(), &media, &embeds_a, 760.0);
        store.sync_media("win-2", "a.md", doc_a.revision(), &media, &embeds_a, 760.0);
        settle(&store);
        assert!(matches!(
            store.snapshot("a.md", "assets/a.bmp"),
            Some(MediaSlot::ImageReady { .. })
        ));

        // win-1 switches to b.md: a.md stays alive because win-2 still displays it.
        let mut win1_visible = BTreeSet::new();
        win1_visible.insert("b.md".to_owned());
        store.retain_window_documents("win-1", &win1_visible);
        store.sync_media("win-1", "b.md", doc_b.revision(), &media, &embeds_b, 760.0);
        settle(&store);
        assert!(matches!(
            store.snapshot("a.md", "assets/a.bmp"),
            Some(MediaSlot::ImageReady { .. })
        ));
        assert!(matches!(
            store.snapshot("b.md", "assets/b.bmp"),
            Some(MediaSlot::ImageReady { .. })
        ));

        // Once win-2 also switches away from a.md, a.md's decoded pixels are pruned immediately.
        assert!(store.retain_window_documents("win-2", &BTreeSet::new()));
        assert!(store.snapshot("a.md", "assets/a.bmp").is_none());
        assert!(matches!(
            store.snapshot("b.md", "assets/b.bmp"),
            Some(MediaSlot::ImageReady { .. })
        ));
    }

    #[test]
    fn column_decode_box_downsamples_oversized_images_and_upgrades_when_widened() {
        assert_eq!(decode_box_for_column(520.0), IMAGE_MAX_HEIGHT_POINTS);
        assert_eq!(decode_box_for_column(760.0), 760.0);
        assert_eq!(
            decode_box_for_column(2400.0),
            pica_settings::MAX_LINE_WIDTH_MAX
        );

        let large = bmp_bytes(1600, 1000, [80, 120, 200]);
        let (_temp, _session, media) = workspace(&[("assets/wide.bmp", &large)]);
        let (doc, pane) = doc_at_end("![wide](assets/wide.bmp)\n");
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());

        let store = MediaIslandStore::new_silent_for_test();
        store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            decode_box_for_column(760.0),
        );
        settle(&store);
        let Some(MediaSlot::ImageReady { size: narrow, .. }) =
            store.snapshot("note.md", "assets/wide.bmp")
        else {
            panic!("expected narrow decode to reach ImageReady");
        };
        assert!(
            narrow[0] <= 760 && narrow[1] <= 760,
            "expected image downsampled to <= 760px, got {narrow:?}"
        );

        // Widening the reading column triggers a crisp re-decode at the wider box.
        assert!(store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            decode_box_for_column(1200.0),
        ));
        settle(&store);
        let Some(MediaSlot::ImageReady { size: wider, .. }) =
            store.snapshot("note.md", "assets/wide.bmp")
        else {
            panic!("expected widened decode to reach ImageReady");
        };
        assert!(
            wider[0] > narrow[0] && wider[0] <= 1200,
            "expected widened image to upgrade cleanly ({narrow:?} -> {wider:?})"
        );
    }

    fn boot_media_workbench(
        note_src: &str,
        files: &[(&str, &[u8])],
        projection: pica_editor::ProjectionPolicy,
    ) -> (TempDir, Runtime<crate::state::WorkbenchState>) {
        use crate::state::{MAIN_WINDOW_KEY, WindowHost as _, WorkbenchState};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), note_src).unwrap();
        for (rel, bytes) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let mut state = WorkbenchState::open_unwatched_for_tests(&root).unwrap();
        {
            let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel
                .set_plugin_enabled(pica_workbench::plugins::ids::NOTE_MEDIA, true);
            assert!(w.settings_panel.save());
        }
        state.open_markdown("note.md").unwrap();
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(projection);
        });
        let rt = crate::window::app(state).headless_runtime((1100.0, 900.0), Env::new(false, 1.0));
        (temp, rt)
    }

    fn wait_until_media_settled_without_polling(store: &MediaIslandStore) {
        let start = Instant::now();
        while !store.is_settled() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "background media worker did not settle"
            );
            thread::sleep(Duration::from_millis(4));
        }
    }

    fn press_key(rt: &mut Runtime<crate::state::WorkbenchState>, event: KeyEvent) {
        rt.key(event);
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn reading_and_live_detect_identical_embeds_while_raw_source_is_empty() {
        use pica_editor::ProjectionPolicy;

        let src = concat!(
            "# 媒体文档\n\n",
            "![封面图](assets/cover.png)\n\n",
            "![播客 🎙️](audio/clip.wav)\n\n",
            "正文紧接内联图：\n![](assets/inline.png)\n\n",
            "<p align=\"center\"><img src=\"assets/html.png\" alt=\"HTML\" /></p>\n\n",
            "![重复音频 🔁](audio/clip.wav)\n",
        );
        let (mut doc, pane) = doc_at_end(src);

        doc.pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);
        let live_embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(live_embeds.len(), 5);

        doc.pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::Reading);
        let reading_embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(
            reading_embeds, live_embeds,
            "Reading and LiveWysiwyg must detect identical MediaEmbeds"
        );

        doc.pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::RawSource);
        assert!(
            detect_media_embeds(&doc, doc.pane(pane).unwrap()).is_empty(),
            "RawSource must continue returning no media embeds"
        );
    }

    #[test]
    fn reading_mode_loads_audio_without_input_and_supports_mouse_controls() {
        use pica_editor::ProjectionPolicy;

        let wav = wav_bytes(8_000, 80_000); // 10s silent PCM
        let src = "只读模式测试\n\n![播客 🎙️](audio/clip.wav)\n";
        let (_temp, mut rt) =
            boot_media_workbench(src, &[("audio/clip.wav", &wav)], ProjectionPolicy::Reading);
        // Frame 0 + Frame 1 trigger startup & initial media sync (Loading card).
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        // Wait for the background worker to finish WITHOUT clicking or scrolling.
        wait_until_media_settled_without_polling(&rt.state.app.islands.media);
        assert!(matches!(
            rt.state
                .app
                .islands
                .media
                .snapshot("note.md", "audio/clip.wav"),
            Some(MediaSlot::PlayerReady { .. })
        ));

        // Advance only resting frames (zero clicks/scrolls): Loading must transition
        // automatically to the mounted interactive player card.
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);

        let id = rt.state.active_document().unwrap();
        let (doc, pane) = rt.state.document_and_pane(id).unwrap();
        let embeds = detect_media_embeds(doc, pane);
        assert_eq!(embeds.len(), 1);
        let root_key = media_instance_element_key("note.md", &embeds[0]);
        let loading_key = format!("{root_key}-loading");
        let play_key = format!("{root_key}-play");
        let mute_key = format!("{root_key}-mute");
        let scrub_key = format!("{root_key}-scrub");
        let vol_key = format!("{root_key}-volume");

        let elems = rt.elements();
        assert!(
            !elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(loading_key.as_str())),
            "Loading placeholder must be replaced automatically in Reading mode"
        );
        assert!(
            elems.iter().any(|e| {
                !e.exiting
                    && e.key.as_deref() == Some(root_key.as_str())
                    && e.role == "region"
                    && e.focusable
            }),
            "focusable player root {root_key} must be mounted in Reading mode"
        );
        for control_key in [&play_key, &mute_key, &scrub_key, &vol_key] {
            assert!(
                elems
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some(control_key.as_str())),
                "player control {control_key} must be mounted in Reading mode"
            );
        }

        // Mouse Play/Pause and Mute controls work directly in Reading mode.
        let player = rt
            .state
            .app
            .islands
            .media
            .player("note.md", "audio/clip.wav")
            .unwrap();
        assert!(!player.is_playing());

        rt.click(&play_key);
        rt.frame(1.0 / 60.0);
        assert!(
            player.is_playing(),
            "Play button must start playback in Reading"
        );

        rt.click(&play_key);
        rt.frame(1.0 / 60.0);
        assert!(
            !player.is_playing(),
            "Pause button must pause playback in Reading"
        );

        assert!(!player.muted());
        rt.click(&mute_key);
        rt.frame(1.0 / 60.0);
        assert!(player.muted(), "Mute button must toggle mute in Reading");

        player.stop();
    }

    #[test]
    fn live_to_reading_preserves_active_player_without_stopping_or_rewinding() {
        use pica_editor::ProjectionPolicy;

        let wav = wav_bytes(8_000, 80_000); // 10s silent PCM
        let src = "实时预览切只读\n\n![演示音频](audio/demo.wav)\n";
        let (_temp, mut rt) = boot_media_workbench(
            src,
            &[("audio/demo.wav", &wav)],
            ProjectionPolicy::LiveWysiwyg,
        );
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        wait_until_media_settled_without_polling(&rt.state.app.islands.media);
        rt.frame(1.0 / 60.0);

        let player = rt
            .state
            .app
            .islands
            .media
            .player("note.md", "audio/demo.wav")
            .expect("audio player ready in Live mode");
        player.seek(Duration::from_secs(4), false);
        player.play();
        assert!(player.is_playing());
        assert!(player.position() >= Duration::from_secs(3));

        // Switch Live -> Reading and run several frames so `poll_all` executes media re-sync.
        assert!(rt.state.set_projection(ProjectionPolicy::Reading));
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let after = rt
            .state
            .app
            .islands
            .media
            .player("note.md", "audio/demo.wav")
            .expect("switching Live -> Reading must keep player slot alive");
        assert!(
            after.is_playing(),
            "switching Live -> Reading must not stop active playback"
        );
        assert!(
            after.position() >= Duration::from_secs(3),
            "switching Live -> Reading must not rewind active playback (got {:?})",
            after.position()
        );

        let id = rt.state.active_document().unwrap();
        let (doc, pane) = rt.state.document_and_pane(id).unwrap();
        let embeds = detect_media_embeds(doc, pane);
        let play_key = format!("{}-play", media_instance_element_key("note.md", &embeds[0]));
        rt.click(&play_key);
        rt.frame(1.0 / 60.0);
        assert!(
            !after.is_playing(),
            "Pause button must remain interactive after Live -> Reading switch"
        );

        after.stop();
    }

    #[test]
    fn multi_window_wanted_union_preserves_players_across_live_reading_and_raw_source() {
        use pica_editor::ProjectionPolicy;

        let wav = wav_bytes(8_000, 80_000);
        let (_temp, _session, media) = workspace(&[("audio/shared.wav", &wav)]);
        let (mut doc, pane_a) = doc_at_end("![共享音频](audio/shared.wav)\n");
        let pane_b = doc.attach_pane();

        doc.pane_mut(pane_a)
            .unwrap()
            .set_projection(ProjectionPolicy::Reading);
        doc.pane_mut(pane_b)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);

        let embeds_a = detect_media_embeds(&doc, doc.pane(pane_a).unwrap());
        let embeds_b = detect_media_embeds(&doc, doc.pane(pane_b).unwrap());
        assert_eq!(embeds_a.len(), 1);
        assert_eq!(embeds_a, embeds_b);

        let store = MediaIslandStore::new_silent_for_test();
        store.sync_media(
            "win-reading",
            "note.md",
            doc.revision(),
            &media,
            &embeds_a,
            IMAGE_BOX_POINTS,
        );
        store.sync_media(
            "win-live",
            "note.md",
            doc.revision(),
            &media,
            &embeds_b,
            IMAGE_BOX_POINTS,
        );
        settle(&store);

        let player = store.player("note.md", "audio/shared.wav").unwrap();
        player.seek(Duration::from_secs(3), false);
        player.play();

        // Window B switches to RawSource: Window A (Reading) MUST keep the active player intact.
        doc.pane_mut(pane_b)
            .unwrap()
            .set_projection(ProjectionPolicy::RawSource);
        let raw_embeds_b = detect_media_embeds(&doc, doc.pane(pane_b).unwrap());
        assert!(raw_embeds_b.is_empty());
        store.sync_media(
            "win-live",
            "note.md",
            doc.revision(),
            &media,
            &raw_embeds_b,
            IMAGE_BOX_POINTS,
        );
        assert!(store.player("note.md", "audio/shared.wav").is_some());
        assert!(player.is_playing());
        assert!(player.position() >= Duration::from_secs(2));

        // Window B switches back to Live and Window A switches to RawSource: still preserved!
        doc.pane_mut(pane_b)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);
        store.sync_media(
            "win-live",
            "note.md",
            doc.revision(),
            &media,
            &detect_media_embeds(&doc, doc.pane(pane_b).unwrap()),
            IMAGE_BOX_POINTS,
        );
        doc.pane_mut(pane_a)
            .unwrap()
            .set_projection(ProjectionPolicy::RawSource);
        store.sync_media(
            "win-reading",
            "note.md",
            doc.revision(),
            &media,
            &detect_media_embeds(&doc, doc.pane(pane_a).unwrap()),
            IMAGE_BOX_POINTS,
        );
        assert!(store.player("note.md", "audio/shared.wav").is_some());
        assert!(player.is_playing());

        // Only when BOTH windows drop it does the slot evict and stop the player.
        store.sync_media(
            "win-live",
            "note.md",
            doc.revision(),
            &media,
            &[],
            IMAGE_BOX_POINTS,
        );
        assert!(store.snapshot("note.md", "audio/shared.wav").is_none());
        assert!(!player.is_playing());
        assert_eq!(player.position(), Duration::ZERO);
    }

    #[test]
    fn resting_poll_commits_unplayed_player_ready_and_failed_once_without_sync_waker() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use pica_editor::ProjectionPolicy;

        // 1. Store-level state machine: unplayed PlayerReady & Failed each report changed ONCE,
        //    respect scroll deferral via `has_deferred_ready`, never spin, and never call waker synchronously.
        let wav = wav_bytes(8_000, 16_000);
        let (_temp, _session, media) = workspace(&[("audio/ok.wav", &wav)]);
        let (doc, pane) = doc_at_end("![ok](audio/ok.wav)\n\n![missing](audio/missing.mp4)\n");
        let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
        assert_eq!(embeds.len(), 2);

        let store = MediaIslandStore::new_silent_for_test();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        store.install_waker(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::SeqCst);
        }));

        assert!(store.sync_media(
            "main",
            "note.md",
            doc.revision(),
            &media,
            &embeds,
            IMAGE_BOX_POINTS,
        ));
        wait_until_media_settled_without_polling(&store);
        assert!(
            matches!(
                store.snapshot("note.md", "audio/ok.wav"),
                Some(MediaSlot::PlayerReady { ref player, .. }) if !player.is_playing()
            ),
            "audio player must land in unplayed PlayerReady"
        );
        assert!(
            matches!(
                store.snapshot("note.md", "audio/missing.mp4"),
                Some(MediaSlot::Failed { .. })
            ),
            "missing media must land in Failed"
        );
        assert!(
            store.has_deferred_ready(),
            "store must report pending visible commit after worker lands PlayerReady/Failed"
        );

        // Deferred while scrolling: no commit yet, pending flag preserved.
        wakes.store(0, Ordering::SeqCst);
        assert!(!store.poll_deferred(2.0, 1.0, false));
        assert!(store.has_deferred_ready());

        // First resting poll commits ONCE; subsequent steady-state polls return false.
        assert!(
            store.poll_deferred(2.0, 1.05, true),
            "first resting poll after unplayed PlayerReady + Failed landing must return true"
        );
        assert!(!store.has_deferred_ready());
        assert!(
            !store.poll_deferred(2.0, 1.10, true),
            "steady-state poll after commit must return false (zero dirty spin)"
        );
        assert!(!store.poll_deferred(2.0, 1.25, true));
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "poll must never invoke proxy waker synchronously"
        );

        // 2. Full Rune Runtime test: unplayed PlayerReady replaces Loading on resting frame.
        {
            let (_t, mut rt) = boot_media_workbench(
                "![待播放音频](audio/ok.wav)\n",
                &[("audio/ok.wav", &wav)],
                ProjectionPolicy::LiveWysiwyg,
            );
            rt.frame(0.0);
            rt.frame(1.0 / 60.0);
            let id = rt.state.active_document().unwrap();
            let (d, p) = rt.state.document_and_pane(id).unwrap();
            let em = detect_media_embeds(d, p);
            let root_key = media_instance_element_key("note.md", &em[0]);
            let loading_key = format!("{root_key}-loading");

            wait_until_media_settled_without_polling(&rt.state.app.islands.media);
            // Resting frame only — no clicks, no scrolls, and player is NOT playing.
            rt.frame(1.0 / 60.0);
            let player = rt
                .state
                .app
                .islands
                .media
                .player("note.md", "audio/ok.wav")
                .unwrap();
            assert!(!player.is_playing());
            let elems = rt.elements();
            assert!(
                !elems
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some(loading_key.as_str())),
                "unplayed PlayerReady must replace Loading card on resting poll"
            );
            assert!(
                elems.iter().any(|e| !e.exiting
                    && e.key.as_deref() == Some(root_key.as_str())
                    && e.role == "region"),
                "mounted player card must appear automatically without clicks/scrolls"
            );
            // Subsequent steady-state poll must stay clean (false).
            assert!(
                !rt.state.app.islands.media.poll_deferred(1.0, 5.0, true),
                "resting unplayed player must not spin dirty"
            );
        }

        // 3. Full Rune Runtime test: Failed replaces Loading on resting frame.
        {
            let (_t, mut rt) = boot_media_workbench(
                "![丢失视频](video/missing.mp4)\n",
                &[],
                ProjectionPolicy::LiveWysiwyg,
            );
            rt.frame(0.0);
            rt.frame(1.0 / 60.0);
            let id = rt.state.active_document().unwrap();
            let (d, p) = rt.state.document_and_pane(id).unwrap();
            let em = detect_media_embeds(d, p);
            let root_key = media_instance_element_key("note.md", &em[0]);
            let loading_key = format!("{root_key}-loading");
            let error_msg_key = format!("{root_key}-error-message");
            let retry_key = format!("{root_key}-retry");

            wait_until_media_settled_without_polling(&rt.state.app.islands.media);
            // Resting frame only — no clicks, no scrolls.
            rt.frame(1.0 / 60.0);
            let elems = rt.elements();
            assert!(
                !elems
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some(loading_key.as_str())),
                "Failed landing must replace Loading card on resting poll"
            );
            assert!(
                elems
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some(error_msg_key.as_str())),
                "error message must mount automatically on resting poll"
            );
            assert!(
                elems
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some(retry_key.as_str())),
                "Retry button must mount automatically on resting poll"
            );
            assert!(
                !rt.state.app.islands.media.poll_deferred(1.0, 5.0, true),
                "resting Failed slot must not spin dirty"
            );
        }
    }

    #[test]
    fn f6_and_shift_f6_cycle_exact_mounted_player_keys_including_duplicates_in_live_and_reading() {
        use pica_editor::ProjectionPolicy;

        let wav_a = wav_bytes(8_000, 80_000); // 10s
        let wav_b = wav_bytes(8_000, 80_000); // 10s
        let src = concat!(
            "开头段落\n\n",
            "![音频A1 🎵](audio/a.wav)\n\n",
            "![音频B 🎙️](audio/b.wav)\n\n",
            "![音频A2 🔁](audio/a.wav)\n",
        );

        for projection in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::Reading] {
            let (_temp, mut rt) = boot_media_workbench(
                src,
                &[("audio/a.wav", &wav_a), ("audio/b.wav", &wav_b)],
                projection,
            );
            rt.frame(0.0);
            rt.frame(1.0 / 60.0);
            wait_until_media_settled_without_polling(&rt.state.app.islands.media);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);

            let id = rt.state.active_document().unwrap();
            let (doc, pane) = rt.state.document_and_pane(id).unwrap();
            let embeds = detect_media_embeds(doc, pane);
            assert_eq!(embeds.len(), 3, "mode={projection:?}");
            let keys = rt
                .state
                .app
                .islands
                .media
                .player_element_keys("note.md", &embeds);
            assert_eq!(
                keys.len(),
                3,
                "duplicate-destination embeds must produce distinct per-instance keys ({projection:?}): {keys:?}"
            );
            assert_ne!(
                keys[0], keys[2],
                "repeated embeds of audio/a.wav must have distinct node-offset keys"
            );
            for (i, embed) in embeds.iter().enumerate() {
                assert_eq!(keys[i], media_instance_element_key("note.md", embed));
                assert!(
                    rt.elements().iter().any(|e| {
                        !e.exiting
                            && e.key.as_deref() == Some(keys[i].as_str())
                            && e.role == "region"
                            && e.focusable
                    }),
                    "player_element_keys[{i}] ({}) must match a mounted focusable player root ({projection:?})",
                    keys[i]
                );
            }

            // Focus editor by clicking the opening prose paragraph leaf (avoiding clicking
            // the geometric center of EDITOR_KEY which overlaps one of the stacked players).
            let intro_leaf = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("开头段落")))
                .and_then(|e| e.key)
                .expect("opening paragraph leaf must be mounted");
            rt.click(&intro_leaf);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.presented_focus_key(), Some(crate::view::EDITOR_KEY));

            let f6 = KeyEvent {
                key: Key::Function(6),
                mods: Mods::default(),
            };
            let shift_f6 = KeyEvent {
                key: Key::Function(6),
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            };
            let space = KeyEvent {
                key: Key::Text(" ".to_owned()),
                mods: Mods::default(),
            };
            let right = KeyEvent {
                key: Key::Right,
                mods: Mods::default(),
            };
            let left = KeyEvent {
                key: Key::Left,
                mods: Mods::default(),
            };
            let mute_m = KeyEvent {
                key: Key::Text("m".to_owned()),
                mods: Mods::default(),
            };
            let escape = KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            };

            let player_a = rt
                .state
                .app
                .islands
                .media
                .player("note.md", "audio/a.wav")
                .unwrap();
            let player_b = rt
                .state
                .app
                .islands
                .media
                .player("note.md", "audio/b.wav")
                .unwrap();

            // Forward F6: Editor -> Player 0 -> controls -> Player 1 -> Player 2 (duplicate) -> Editor.
            press_key(&mut rt, f6.clone());
            assert_eq!(
                rt.presented_focus_key(),
                Some(keys[0].as_str()),
                "F6 #1 must focus first mounted player ({projection:?})"
            );

            press_key(&mut rt, space.clone());
            assert!(
                player_a.is_playing(),
                "Space must play focused player ({projection:?})"
            );
            press_key(&mut rt, right.clone());
            assert!(
                player_a.position() >= Duration::from_secs(4),
                "Right arrow must seek forward ({projection:?})"
            );
            press_key(&mut rt, left.clone());
            assert!(
                player_a.position() < Duration::from_secs(2),
                "Left arrow must seek backward ({projection:?})"
            );
            press_key(&mut rt, mute_m.clone());
            assert!(
                player_a.muted(),
                "M must mute focused player ({projection:?})"
            );
            press_key(&mut rt, mute_m.clone());
            assert!(
                !player_a.muted(),
                "M must unmute focused player ({projection:?})"
            );
            press_key(&mut rt, space.clone());
            assert!(
                !player_a.is_playing(),
                "Space must pause focused player ({projection:?})"
            );

            press_key(&mut rt, f6.clone());
            assert_eq!(
                rt.presented_focus_key(),
                Some(keys[1].as_str()),
                "F6 #2 must focus second mounted player ({projection:?})"
            );
            press_key(&mut rt, space.clone());
            assert!(
                player_b.is_playing(),
                "Space must control second player ({projection:?})"
            );
            assert!(!player_a.is_playing());
            press_key(&mut rt, space.clone());
            assert!(!player_b.is_playing());

            press_key(&mut rt, f6.clone());
            assert_eq!(
                rt.presented_focus_key(),
                Some(keys[2].as_str()),
                "F6 #3 must focus duplicate-destination third player instance ({projection:?})"
            );

            press_key(&mut rt, f6.clone());
            assert_eq!(
                rt.presented_focus_key(),
                Some(crate::view::EDITOR_KEY),
                "F6 #4 must return focus cleanly to editor ({projection:?})"
            );

            // Backward Shift+F6: Editor -> Player 2 -> Player 1 -> Player 0 -> Editor.
            press_key(&mut rt, shift_f6.clone());
            assert_eq!(rt.presented_focus_key(), Some(keys[2].as_str()));
            press_key(&mut rt, shift_f6.clone());
            assert_eq!(rt.presented_focus_key(), Some(keys[1].as_str()));
            press_key(&mut rt, shift_f6.clone());
            assert_eq!(rt.presented_focus_key(), Some(keys[0].as_str()));
            press_key(&mut rt, shift_f6.clone());
            assert_eq!(rt.presented_focus_key(), Some(crate::view::EDITOR_KEY));

            // Escape pauses active playback and returns focus to editor without mutating document.
            press_key(&mut rt, f6.clone());
            assert_eq!(rt.presented_focus_key(), Some(keys[0].as_str()));
            press_key(&mut rt, space.clone());
            assert!(player_a.is_playing());
            press_key(&mut rt, escape);
            assert!(
                !player_a.is_playing(),
                "Escape must pause active playback ({projection:?})"
            );
            assert_eq!(
                rt.presented_focus_key(),
                Some(crate::view::EDITOR_KEY),
                "Escape must return focus to editor ({projection:?})"
            );
            assert_eq!(
                rt.state.document_text(id).as_deref(),
                Some(src),
                "F6/Space/M/Escape controls must never insert text into the document ({projection:?})"
            );

            player_a.stop();
            player_b.stop();
        }
    }
}
