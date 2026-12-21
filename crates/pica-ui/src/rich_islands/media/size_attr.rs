//! Image width attribute parsing and source rewriting for Markdown and HTML `<img>` tags.

use std::ops::Range;

use super::detect::find_html_tag_end;

/// User-configured width specification for an inline Markdown (`![alt|480](dest)`,
/// `![alt|50%](dest)`) or HTML (`<img width="480">`) image embed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ImageSizeSpec {
    /// Explicit logical width in points/pixels (`64..=2400`).
    Pixels(f32),
    /// Percentage of available reading column width (`10..=100`).
    Percent(f32),
}

pub(super) fn parse_width_value(raw: &str, strict_int_px: bool) -> Option<ImageSizeSpec> {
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

pub(super) fn parse_html_intrinsic_dims(attrs: &str) -> Option<[u32; 2]> {
    let parse_dim = |name: &str| -> Option<u32> {
        let raw = html_attr_value(attrs, name)?;
        let digits = raw.trim().strip_suffix("px").unwrap_or(raw.trim()).trim();
        let val = digits.parse::<f32>().ok()?;
        (1.0..=16_384.0)
            .contains(&val)
            .then_some(val.round() as u32)
    };
    Some([parse_dim("width")?, parse_dim("height")?])
}

pub(super) fn parse_html_width_spec(attrs: &str) -> Option<ImageSizeSpec> {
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
        // A shortcut or collapsed reference takes its destination key from
        // the original caption. Make that key explicit before changing it.
        if new_alt != inner_alt && matches!(tail, "]" | "][]") {
            return Some(format!("{lead}![{new_alt}][{inner_alt}]"));
        }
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
    let stripped = strip_html_width(attrs_raw);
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

pub(super) struct HtmlAttrToken<'a> {
    span: Range<usize>,
    key: &'a str,
    value: &'a str,
}

pub(super) fn scan_html_attrs(attrs: &str, mut on_attr: impl FnMut(HtmlAttrToken<'_>) -> bool) {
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

fn strip_html_width(attrs: &str) -> String {
    let mut out = String::with_capacity(attrs.len());
    scan_html_attrs(attrs, |tok| {
        let raw = &attrs[tok.span];
        if tok.key.eq_ignore_ascii_case("style") && !tok.value.is_empty() {
            // Remove the same explicit CSS width we read in parse_html_width_spec.
            // Otherwise resetting to Auto silently revives the old size.
            let kept = tok
                .value
                .split_inclusive(';')
                .filter(|decl| {
                    !decl
                        .trim_end_matches(';')
                        .split_once(':')
                        .is_some_and(|(key, value)| {
                            key.trim().eq_ignore_ascii_case("width")
                                && parse_width_value(value, false).is_some()
                        })
                })
                .collect::<String>();
            if kept == tok.value {
                out.push_str(raw);
            } else if !kept.trim().is_empty() {
                out.push_str(&raw.replacen(tok.value, &kept, 1));
            }
        } else if !tok.key.eq_ignore_ascii_case("width") {
            out.push_str(raw);
        }
        true
    });
    out
}

pub(super) fn html_attr_value(attrs: &str, name: &str) -> Option<String> {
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

/// Computes the exact logical display `(width, height)` for an image embed,
/// shared identically between the loading skeleton frame, the decoded image
/// surface, and virtualized offscreen row height estimation (zero CLS).
#[must_use]
pub(crate) fn resolve_image_layout_box(
    natural_size: Option<[u32; 2]>,
    size_spec: Option<ImageSizeSpec>,
    available_width: f32,
    live_drag_width: Option<f32>,
) -> (f32, f32) {
    let max_w = available_width.clamp(160.0, super::IMAGE_BOX_POINTS);
    if let Some(size) = natural_size {
        if let Some(drag_w) = live_drag_width {
            scale_image_to_width(size, drag_w.clamp(80.0, max_w))
        } else if let Some(spec) = size_spec {
            let target_w = match spec {
                ImageSizeSpec::Pixels(px) => px.clamp(64.0, max_w),
                ImageSizeSpec::Percent(pct) => (max_w * (pct / 100.0)).clamp(64.0, max_w),
            };
            scale_image_to_width(size, target_w)
        } else {
            fit_image_box(size, max_w, super::IMAGE_MAX_HEIGHT_POINTS)
        }
    } else {
        let target_w = if let Some(drag_w) = live_drag_width {
            drag_w.clamp(80.0, max_w)
        } else if let Some(spec) = size_spec {
            match spec {
                ImageSizeSpec::Pixels(px) => px.clamp(64.0, max_w),
                ImageSizeSpec::Percent(pct) => (max_w * (pct / 100.0)).clamp(64.0, max_w),
            }
        } else {
            max_w.min(560.0)
        };
        let est_h = (target_w * 0.5625).clamp(120.0, super::IMAGE_MAX_HEIGHT_POINTS.min(320.0));
        (target_w, est_h)
    }
}

pub(super) fn fit_image_box(size: [u32; 2], max_width: f32, max_height: f32) -> (f32, f32) {
    let w = size[0] as f32;
    let h = size[1] as f32;
    if w <= 0.0 || h <= 0.0 {
        return (max_width, (max_width * 0.5625).min(max_height));
    }
    let scale = (max_width / w).min(max_height / h).min(1.0);
    (w * scale, h * scale)
}

pub(super) fn scale_image_to_width(size: [u32; 2], target_width: f32) -> (f32, f32) {
    let w = size[0] as f32;
    let h = size[1] as f32;
    let max_h = super::IMAGE_MAX_HEIGHT_POINTS * 1.6;
    if w <= 0.0 || h <= 0.0 {
        return (target_width, (target_width * 0.5625).min(max_h));
    }
    let scale = (target_width / w).min(max_h / h);
    ((w * scale).max(24.0), (h * scale).max(24.0))
}
