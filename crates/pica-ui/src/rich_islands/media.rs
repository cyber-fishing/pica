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
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{
    DocumentSession, Leaf, LeafKind, PaneState, RunStyle, ViewportProjection, present_block,
};
use pica_markdown::{
    HtmlImageTag, RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind, scan_html_img_tags,
};
use pica_media::{
    Command, Container, MAX_AUDIO_BYTES, MAX_RASTER_DIMENSION, MAX_VIDEO_BYTES, MediaKind,
    fit_video, format_clock, fraction_of, key_command, position_at, probe_reader, step_position,
    step_volume,
};
use pica_workspace::MediaFiles;
use rune::{
    AudioClip, AudioClipError, AudioClipPlayer, AudioOutputSpec, AudioOutputState, AudioTrim,
    Color, El, Image, ImageCache, ImageLimits, Key, KeyEvent, MediaSource, Pixels, Player,
    PlayerState, SampleFormat, SurfaceFit, Tx, Waker, col, el, row, spacer, task, text,
};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Slider};

use super::async_store::{WakerSlot, island_error_shell, island_placeholder_shell, lock};
use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use super::svg_raster::{RasterizedSvg, rasterize_svg_bytes};
use crate::i18n::{tr, tr_fmt};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::button_base;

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

fn parse_width_value(raw: &str, strict_int_px: bool) -> Option<ImageSizeSpec> {
    let trimmed = raw.trim();
    if let Some(pct_str) = trimmed.strip_suffix('%') {
        return pct_str
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|pct| (10.0..=100.0).contains(pct))
            .map(ImageSizeSpec::Percent);
    }
    let digits = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
    if strict_int_px && (digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    digits
        .parse::<f32>()
        .ok()
        .filter(|px| (64.0..=2400.0).contains(px))
        .map(ImageSizeSpec::Pixels)
}

/// Parses an optional trailing `|<px>` / `|<px>px` / `|<pct>%` modifier from Markdown
/// image alt text, returning `(clean_caption, size_spec)`.
#[must_use]
pub(crate) fn parse_alt_with_size_spec(raw_alt: &str) -> (&str, Option<ImageSizeSpec>) {
    let Some((head, tail)) = raw_alt.rsplit_once('|') else {
        return (raw_alt, None);
    };
    match parse_width_value(tail, true) {
        Some(spec) => (head.trim_end(), Some(spec)),
        None => (raw_alt, None),
    }
}

fn parse_html_width_spec(attrs: &str) -> Option<ImageSizeSpec> {
    if let Some(w) = html_attr_value(attrs, "width")
        && let Some(spec) = parse_width_value(&w, false)
    {
        return Some(spec);
    }
    if let Some(style) = html_attr_value(attrs, "style") {
        for decl in style.split(';') {
            if let Some((k, v)) = decl.split_once(':')
                && k.trim().eq_ignore_ascii_case("width")
                && let Some(spec) = parse_width_value(v, false)
            {
                return Some(spec);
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

struct HtmlAttrToken<'a> {
    span: Range<usize>,
    key: &'a str,
    value: &'a str,
}

fn scan_html_attrs(attrs: &str, mut on_attr: impl FnMut(HtmlAttrToken<'_>) -> bool) {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let span_start = i;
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
                let ch_start = i;
                i += 1;
                if !on_attr(HtmlAttrToken {
                    span: ch_start..i,
                    key: "",
                    value: "",
                }) {
                    break;
                }
            }
            continue;
        }
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let value = if j < bytes.len() && bytes[j] == b'=' {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let q = bytes[j];
                j += 1;
                let v_start = j;
                while j < bytes.len() && bytes[j] != q {
                    j += 1;
                }
                let v = &attrs[v_start..j];
                if j < bytes.len() {
                    j += 1;
                }
                v
            } else {
                let v_start = j;
                while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                    j += 1;
                }
                &attrs[v_start..j]
            }
        } else {
            ""
        };
        i = j;
        if !on_attr(HtmlAttrToken {
            span: span_start..j,
            key,
            value,
        }) {
            break;
        }
    }
}

fn strip_html_attr(attrs: &str, target: &str) -> String {
    let mut out = String::with_capacity(attrs.len());
    scan_html_attrs(attrs, |tok| {
        if tok.key.is_empty() || !tok.key.eq_ignore_ascii_case(target) {
            out.push_str(&attrs[tok.span]);
        }
        true
    });
    out
}

fn html_attr_value(attrs: &str, name: &str) -> Option<String> {
    let mut found = None;
    scan_html_attrs(attrs, |tok| {
        if !tok.key.is_empty() && tok.key.eq_ignore_ascii_case(name) {
            found = Some(tok.value.trim().to_owned());
            return false;
        }
        true
    });
    found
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
                embeds.push(item.into_media_embed(revision, leaf.range.clone()));
            } else {
                let found = media_embeds_in_cst(
                    document.text(),
                    document.syntax(),
                    &leaf.kind,
                    &leaf.content_range,
                );
                if !found.is_empty() {
                    embeds.extend(
                        found
                            .into_iter()
                            .map(|item| item.into_media_embed(revision, leaf.range.clone())),
                    );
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
    .map(|item| item.into_media_embed(revision, leaf.range.clone()))
    .collect();
    (embeds, false)
}

pub(crate) struct ExtractedCstEmbed {
    pub(crate) destination: String,
    pub(crate) alt: String,
    pub(crate) size_spec: Option<ImageSizeSpec>,
    pub(crate) node_range: Range<BufferOffset>,
}

impl ExtractedCstEmbed {
    fn into_media_embed(self, revision: Revision, range: Range<BufferOffset>) -> MediaEmbed {
        MediaEmbed {
            revision,
            destination: self.destination,
            alt: self.alt,
            size_spec: self.size_spec,
            range,
            node_range: self.node_range,
        }
    }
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
            let mut out = Vec::new();
            extract_inline_embeds(rope, syntax, &inline_content, &mut out);
            out
        }
        LeafKind::Table => extract_table_inline_embeds(rope, syntax, content_range, None),
        _ => Vec::new(),
    }
}

/// Extracts all inline media embeds (`![alt](url)`, empty-alt `![](url)`, `<img ...>`)
/// from a single table cell CST range.
#[must_use]
pub(crate) fn extract_table_cell_embeds(
    rope: &Rope,
    syntax: &SyntaxTree,
    table_range: &Range<BufferOffset>,
    cell_range: &Range<BufferOffset>,
) -> Vec<ExtractedCstEmbed> {
    if cell_range.start >= cell_range.end || !slice_may_contain_media(rope, cell_range) {
        return Vec::new();
    }
    let mut out = extract_table_inline_embeds(rope, syntax, table_range, Some(cell_range));
    out.sort_by_key(|e| e.node_range.start);
    out
}

fn extract_table_inline_embeds(
    rope: &Rope,
    syntax: &SyntaxTree,
    table_range: &Range<BufferOffset>,
    clip_range: Option<&Range<BufferOffset>>,
) -> Vec<ExtractedCstEmbed> {
    let Some(table) = find_cst_node_at(syntax, table_range, SyntaxKind::Table) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack: Vec<RedNode> = table.child_nodes().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if let Some(clip) = clip_range {
            let r = node.range();
            if r.end <= clip.start || r.start >= clip.end {
                continue;
            }
        }
        if node.kind() == SyntaxKind::InlineContent {
            let start_len = out.len();
            extract_inline_embeds(rope, syntax, &node, &mut out);
            if let Some(clip) = clip_range {
                let mut keep_idx = start_len;
                for idx in start_len..out.len() {
                    if out[idx].node_range.start >= clip.start
                        && out[idx].node_range.end <= clip.end
                    {
                        out.swap(keep_idx, idx);
                        keep_idx += 1;
                    }
                }
                out.truncate(keep_idx);
            }
        } else {
            let children: Vec<RedNode> = node.child_nodes().collect();
            stack.extend(children.into_iter().rev());
        }
    }
    out
}

fn extract_cst_image_node(
    rope: &Rope,
    syntax: &SyntaxTree,
    node: &RedNode,
) -> Option<ExtractedCstEmbed> {
    let target = pica_markdown::cst::link_target(rope, syntax, node)?;
    if target.destination.is_empty() {
        return None;
    }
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
    Some(ExtractedCstEmbed {
        destination: target.destination,
        alt: clean_alt.to_owned(),
        size_spec,
        node_range: node.range(),
    })
}

fn extract_inline_embeds(
    rope: &Rope,
    syntax: &SyntaxTree,
    inline_content: &RedNode,
    out: &mut Vec<ExtractedCstEmbed>,
) {
    let inline = syntax.inline(rope, inline_content);
    let mut stack: Vec<RedNode> = inline.child_nodes().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image => {
                if let Some(embed) = extract_cst_image_node(rope, syntax, &node) {
                    out.push(embed);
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
}

fn extracted_embed_from_html_img(
    raw: &str,
    tag: HtmlImageTag,
    node_range: Range<BufferOffset>,
) -> ExtractedCstEmbed {
    let tag_slice = &raw[tag.tag_range];
    let attrs = tag_slice
        .get(4..tag_slice.len().saturating_sub(1))
        .unwrap_or("")
        .trim_end_matches('/');
    let (clean_alt, alt_spec) = parse_alt_with_size_spec(tag.alt.trim());
    let size_spec = parse_html_width_spec(attrs).or(alt_spec);
    ExtractedCstEmbed {
        destination: tag.src,
        alt: clean_alt.to_owned(),
        size_spec,
        node_range,
    }
}

/// Scans an HTML fragment for every `<img ... src="...">` tag in source order.
fn extract_all_html_imgs(raw: &str, base_offset: BufferOffset) -> Vec<ExtractedCstEmbed> {
    scan_html_img_tags(raw)
        .into_iter()
        .map(|tag| {
            let start = BufferOffset::new(base_offset.get().saturating_add(tag.tag_range.start));
            let end = BufferOffset::new(base_offset.get().saturating_add(tag.tag_range.end));
            extracted_embed_from_html_img(raw, tag, start..end)
        })
        .collect()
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
        return Some(item.into_media_embed(revision, leaf.range.clone()));
    }
    if !matches!(leaf.kind, LeafKind::Paragraph) {
        return None;
    }
    let (destination, raw_alt) = standalone_media_from_runs(leaf.runs.iter().map(|run| {
        (
            run.style,
            run.link.as_ref().map(|link| link.destination.as_str()),
            std::borrow::Cow::Borrowed(run.text.as_str()),
        )
    }))?;
    let (clean_alt, size_spec) = parse_alt_with_size_spec(&raw_alt);
    Some(MediaEmbed {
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
                return extract_cst_image_node(rope, syntax, &img);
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
    // Must be a single `<img ...>` tag covering all of `s` with no trailing sibling HTML/text.
    let mut tags = scan_html_img_tags(s);
    if tags.len() != 1 || tags[0].tag_range != (0..s.len()) {
        return None;
    }
    let tag = tags.swap_remove(0);
    Some(extracted_embed_from_html_img(s, tag, node_range))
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

fn standalone_media_from_runs<'a>(
    runs: impl Iterator<Item = (RunStyle, Option<&'a str>, std::borrow::Cow<'a, str>)>,
) -> Option<(String, String)> {
    let mut destination: Option<String> = None;
    let mut alt = String::new();
    let mut image_runs = 0_usize;
    for (style, link_dest, slice) in runs {
        if slice.trim().is_empty() {
            continue;
        }
        if style.contains(RunStyle::SYNTAX) || !style.contains(RunStyle::IMAGE) {
            return None;
        }
        let dest = link_dest?;
        match &destination {
            None => destination = Some(dest.to_owned()),
            Some(seen) if seen != dest => return None,
            Some(_) => {}
        }
        alt.push_str(&slice);
        image_runs += 1;
    }
    let destination = destination?;
    (image_runs > 0 && !destination.is_empty()).then_some((destination, alt))
}

fn standalone_media(rope: &Rope, leaf: &Leaf) -> Option<(String, String)> {
    standalone_media_from_runs(leaf.runs.iter().map(|run| {
        (
            run.style,
            run.link.as_ref().map(|link| link.destination.as_str()),
            rope.slice(run.range.clone()),
        )
    }))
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
    FetchedImage {
        bytes: Arc<[u8]>,
        is_svg: bool,
    },
    DecodingImage {
        image: Image,
    },
    RasterizingSvg,
    RasterizedSvg {
        result: Option<Result<RasterizedSvg, String>>,
    },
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
    RasterizingSvg,
    RasterizedSvg {
        result: Option<Result<RasterizedSvg, String>>,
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

struct SvgRasterJob {
    key: MediaKey,
    generation: u64,
    bytes: Arc<[u8]>,
    size_pt: f32,
    scale: f32,
    is_upgrade: bool,
    store: MediaIslandStore,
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
    waker: WakerSlot,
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
        let waker = WakerSlot::new();
        let proxy_waker = waker.proxy_waker();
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
                waker,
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
            evict_ready_images_to_budget(&mut inner, max_bytes)
        };
        self.shared.budget.set_bytes(remaining);
        evicted
    }

    /// Installs or replaces the Rune waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.shared.waker.install(waker);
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
        let mut svg_jobs: Vec<SvgRasterJob> = Vec::new();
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
                    EntryState::RasterizingSvg => {
                        in_flight_decodes = in_flight_decodes.saturating_add(1);
                    }
                    EntryState::RasterizedSvg { result } => {
                        if let Some(outcome) = result.take() {
                            match outcome {
                                Ok(raster) => {
                                    let cost = raster.byte_len();
                                    let size = raster.pixel_size;
                                    let pixels = Pixels::from_rgba(size[0], size[1], raster.rgba);
                                    finished_promotions.push((
                                        key.clone(),
                                        EntryState::ImageReady { pixels, size, cost },
                                    ));
                                }
                                Err(error) => {
                                    finished_promotions.push((
                                        key.clone(),
                                        EntryState::Failed {
                                            message: format!("cannot decode SVG: {error}"),
                                            kind: Some(MediaKind::Image),
                                        },
                                    ));
                                }
                            }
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
                match &mut entry.upgrade {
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
                    Some(UpgradeState::RasterizingSvg) => {
                        in_flight_decodes = in_flight_decodes.saturating_add(1);
                    }
                    Some(UpgradeState::RasterizedSvg { result }) => {
                        if let Some(outcome) = result.take() {
                            if let Ok(raster) = outcome {
                                let cost = raster.byte_len();
                                let size = raster.pixel_size;
                                let pixels = Pixels::from_rgba(size[0], size[1], raster.rgba);
                                finished_promotions.push((
                                    key.clone(),
                                    EntryState::ImageReady { pixels, size, cost },
                                ));
                            }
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
                let mut started_svg: Vec<(MediaKey, bool)> = Vec::new();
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
                    if is_svg {
                        svg_jobs.push(SvgRasterJob {
                            key: key.clone(),
                            generation: entry.generation,
                            bytes: Arc::clone(bytes),
                            size_pt: entry.size_pt,
                            scale,
                            is_upgrade,
                            store: self.clone(),
                        });
                        started_svg.push((key, is_upgrade));
                    } else {
                        let image = self.shared.image_cache.load_scaled_with_limits(
                            bytes.clone(),
                            entry.size_pt,
                            scale,
                            decode_limits(),
                        );
                        started.push((key, image, is_upgrade));
                    }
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
                for (key, is_upgrade) in started_svg {
                    if let Some(entry) = inner.slots.get_mut(&key) {
                        if is_upgrade {
                            entry.upgrade = Some(UpgradeState::RasterizingSvg);
                        } else {
                            entry.state = EntryState::RasterizingSvg;
                        }
                    }
                    changed = true;
                }
            }

            // Compute total decoded RGBA bytes AFTER promotions so newly ready batches
            // can never escape the LRU budget and remain permanently resident in RAM.
            let budget = self
                .shared
                .budget
                .effective_limit(self.shared.max_decoded_bytes);
            let (evicted, remaining) = evict_ready_images_to_budget(&mut inner, budget);
            if evicted > 0 {
                changed = true;
            }
            drop(inner);
            self.shared.budget.set_bytes(remaining);
        }
        for job in svg_jobs {
            self.spawn_svg_raster(job);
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
            | EntryState::DecodingImage { .. }
            | EntryState::RasterizingSvg
            | EntryState::RasterizedSvg { .. } => MediaSlot::Pending {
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

    fn spawn_svg_raster(&self, job: SvgRasterJob) {
        let on_err = job.store.clone();
        let key = job.key.clone();
        let generation = job.generation;
        let is_upgrade = job.is_upgrade;
        let work = move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rasterize_svg_bytes(&job.bytes, job.size_pt, job.scale)
            }))
            .unwrap_or_else(|_| Err("SVG rasterizer panicked".to_owned()));
            job.store
                .land_svg(&job.key, job.generation, job.is_upgrade, outcome);
        };
        if task::spawn("pica-media-svg", work).is_err() {
            on_err.land_svg(
                &key,
                generation,
                is_upgrade,
                Err("the background SVG task could not start".to_owned()),
            );
        }
    }

    fn land_svg(
        &self,
        key: &MediaKey,
        generation: u64,
        is_upgrade: bool,
        result: Result<RasterizedSvg, String>,
    ) {
        let mut should_wake = false;
        {
            let mut inner = lock(&self.shared.inner);
            let still_current = inner
                .slots
                .get(key)
                .is_some_and(|entry| entry.generation == generation);
            let still_wanted = inner.wanted.values().any(|keys| keys.contains(key));
            if still_current
                && still_wanted
                && let Some(entry) = inner.slots.get_mut(key)
            {
                if is_upgrade {
                    entry.upgrade = Some(UpgradeState::RasterizedSvg {
                        result: Some(result),
                    });
                } else {
                    entry.state = EntryState::RasterizedSvg {
                        result: Some(result),
                    };
                }
                entry.needs_commit = true;
                should_wake = true;
            }
        }
        if should_wake {
            (self.shared.proxy_waker)();
        }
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

/// Evicts oldest ready image slots (preferring un-wanted slots first) until
/// decoded RGBA bytes are at or below `max_bytes`. Returns `(evicted_bytes, remaining_bytes)`.
fn evict_ready_images_to_budget(inner: &mut MediaInner, max_bytes: usize) -> (usize, usize) {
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
        // First evict slots no active window wants; if still over budget, evict oldest.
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
#[cfg(test)]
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
                        button_base(
                            format!("{key}-preset-{pct}"),
                            format!("Image width {label}"),
                            theme,
                        )
                        .h(19.0)
                        .px(6.0)
                        .center()
                        .radius(4.0)
                        .fill(if is_cur {
                            theme.accent.alpha(if theme.dark { 0.28 } else { 0.16 })
                        } else {
                            Color::TRANSPARENT
                        })
                        .on_press(move |s: &mut S, tx: &mut Tx| {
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
                                .font(theme.mono_xs)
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
                                .font(theme.mono_xs)
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                    );
                }
                if let Some(on_src) = &callbacks.on_reveal_source {
                    let cb_src = Rc::clone(on_src);
                    let src_off = embed.node_range.start;
                    bar = bar.child(
                        button_base(
                            format!("{key}-edit-src"),
                            "Edit image Markdown source",
                            theme,
                        )
                        .h(19.0)
                        .px(5.0)
                        .center()
                        .radius(4.0)
                        .on_press(move |s: &mut S, tx: &mut Tx| cb_src(s, src_off, tx))
                        .child(text("✎").font(theme.micro).color(theme.muted).a11y_hidden()),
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
                        .font(theme.detail)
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
        _ => island_placeholder_shell(
            Some(key.clone()),
            "img",
            format!("{} {display_name}", tr("media.loading")),
            6.0,
            theme,
        )
        .busy(true)
        .min_h(52.0)
        .center()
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
    let region_label = tr_fmt!(if is_video {
            "media.player_video"
        } else {
            "media.player_audio"
        }, name => name);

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
    .on_press(move |s: &mut S, tx: &mut Tx| {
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
    .on_press(move |s: &mut S, tx: &mut Tx| {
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

    let clock_font = theme.mono_sm;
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
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_retry(s, doc_retry.clone(), dest_retry.clone(), tx);
        })
        .build(&kit)
        .key(format!("{key}-retry"));

    island_error_shell(
        Some(key.to_owned()),
        format!("Media unavailable: {name}"),
        theme.error.alpha(0.4),
        6.0,
        12.0,
        10.0,
        theme,
    )
    .help(message.to_owned())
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
#[path = "media_tests.rs"]
mod tests;
