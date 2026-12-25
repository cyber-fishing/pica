//! Pure HTML media tag & attribute scanning shared by workspace consolidation,
//! vault reference auditing, Markdown bundle export, and multimodal reading.
//!
//! Built directly on [`super::markup::parse_markup`] so every consumer agrees
//! with the HTML safety tokenizer on comments, quotes, case-insensitivity,
//! unquoted values, and multibyte UTF-8 boundaries.

use std::ops::Range;

use super::markup::{Markup, Memo, Tag, parse_markup};

/// One scanned media URL attribute value extracted from an HTML start tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlMediaAttr {
    /// Byte range of the enclosing `<...>` start tag relative to the fragment.
    pub tag_range: Range<usize>,
    /// ASCII lower-cased HTML tag name (e.g. `"img"`, `"video"`, `"audio"`, `"source"`).
    pub tag: String,
    /// ASCII lower-cased attribute name (e.g. `"src"`, `"poster"`, `"srcset"`).
    pub attr: String,
    /// Byte range of the attribute value without surrounding quotes, relative to
    /// the fragment. For `srcset`, this covers the individual URL candidate span.
    pub value_range: Range<usize>,
    /// Trimmed attribute value text.
    pub value: String,
}

/// One scanned HTML `<img>` start tag with its `src`, `alt`, and optional `title`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlImageTag {
    /// Byte range of the enclosing `<img ...>` start tag relative to the fragment.
    pub tag_range: Range<usize>,
    /// Byte range of the `src` attribute value without surrounding quotes.
    pub src_range: Range<usize>,
    /// Trimmed, non-empty `src` attribute value.
    pub src: String,
    /// `alt` attribute value, or empty string when omitted.
    pub alt: String,
    /// Non-empty `title` attribute value when present.
    pub title: Option<String>,
}

/// Scans `fragment` for `<img|video|audio|source>` start tags and returns the
/// byte spans and values of their `src` and `poster` attributes in source order.
///
/// HTML comments, closing tags, unterminated tags, and empty attribute values
/// are skipped. If a malformed tag repeats an attribute name, the first
/// occurrence wins (matching HTML5).
#[must_use]
pub fn scan_html_media_attrs(fragment: &str) -> Vec<HtmlMediaAttr> {
    let mut out = Vec::new();
    for_each_start_tag(fragment, |tag| {
        if !matches!(tag.name.as_str(), "img" | "video" | "audio" | "source") {
            return;
        }
        let mut seen_src = false;
        let mut seen_poster = false;
        for attr in &tag.attributes {
            let slot = match attr.name.as_str() {
                "src" => &mut seen_src,
                "poster" => &mut seen_poster,
                _ => continue,
            };
            if *slot {
                continue;
            }
            *slot = true;
            let Some(range) = attr.value.clone() else {
                continue;
            };
            let Some(raw) = fragment.get(range.clone()) else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            out.push(HtmlMediaAttr {
                tag_range: tag.range.clone(),
                tag: tag.name.clone(),
                attr: attr.name.clone(),
                value_range: range,
                value: trimmed.to_owned(),
            });
        }
    });
    out
}

/// Scans `fragment` for `<img|video|audio|source>` start tags (`src`/`poster`)
/// and `<a href>` start tags, returning trimmed attribute spans in source order.
///
/// Unlike [`scan_html_media_attrs`], `value_range` is shrunk to exclude leading
/// and trailing whitespace inside the attribute value so callers can replace
/// `value_range` directly without altering surrounding quotes or padding.
/// HTML comments, closing tags, unterminated tags, and empty attribute values
/// are skipped; when a tag repeats an attribute name, the first wins.
#[must_use]
pub fn scan_html_link_attrs(fragment: &str) -> Vec<HtmlMediaAttr> {
    let mut out = Vec::new();
    for_each_start_tag(fragment, |tag| {
        let mut seen_src = false;
        let mut seen_poster = false;
        let mut seen_href = false;
        for attr in &tag.attributes {
            let slot = match (tag.name.as_str(), attr.name.as_str()) {
                ("img" | "video" | "audio" | "source", "src") => &mut seen_src,
                ("img" | "video" | "audio" | "source", "poster") => &mut seen_poster,
                ("a", "href") => &mut seen_href,
                _ => continue,
            };
            if *slot {
                continue;
            }
            *slot = true;
            let Some(range) = attr.value.clone() else {
                continue;
            };
            let Some(raw) = fragment.get(range.clone()) else {
                continue;
            };
            let lead = raw.len() - raw.trim_start().len();
            let trimmed = raw[lead..].trim_end();
            if trimmed.is_empty() {
                continue;
            }
            let start = range.start + lead;
            out.push(HtmlMediaAttr {
                tag_range: tag.range.clone(),
                tag: tag.name.clone(),
                attr: attr.name.clone(),
                value_range: start..(start + trimmed.len()),
                value: trimmed.to_owned(),
            });
        }
    });
    out
}

/// Scans `fragment` for embedded media reference attributes across
/// `<img|video|audio|source|object|embed>` start tags, including `src`,
/// `poster`, `data`, `href`, and each URL candidate inside `srcset`.
///
/// Intended for conservative reference auditing (such as orphan GC) so assets
/// referenced through `<img srcset=...>` or `<object data=...>` stay protected.
#[must_use]
pub fn scan_html_media_references(fragment: &str) -> Vec<HtmlMediaAttr> {
    let mut out = Vec::new();
    for_each_start_tag(fragment, |tag| {
        if !matches!(
            tag.name.as_str(),
            "img" | "video" | "audio" | "source" | "object" | "embed"
        ) {
            return;
        }
        for attr in &tag.attributes {
            let Some(range) = attr.value.clone() else {
                continue;
            };
            let Some(raw) = fragment.get(range.clone()) else {
                continue;
            };
            match attr.name.as_str() {
                "src" | "poster" | "data" | "href" => {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        out.push(HtmlMediaAttr {
                            tag_range: tag.range.clone(),
                            tag: tag.name.clone(),
                            attr: attr.name.clone(),
                            value_range: range,
                            value: trimmed.to_owned(),
                        });
                    }
                }
                "srcset" => push_srcset_candidates(tag, &attr.name, raw, range.start, &mut out),
                _ => {}
            }
        }
    });
    out
}

/// Scans `fragment` for `<img ...>` start tags with a non-empty `src`
/// attribute, returning each tag's span along with `src`, `alt`, and optional
/// `title` in ascending byte order.
#[must_use]
pub fn scan_html_img_tags(fragment: &str) -> Vec<HtmlImageTag> {
    let mut out = Vec::new();
    for_each_start_tag(fragment, |tag| {
        if tag.name != "img" {
            return;
        }
        let mut src: Option<(Range<usize>, String)> = None;
        let mut alt: Option<String> = None;
        let mut title: Option<String> = None;
        for attr in &tag.attributes {
            let Some(range) = attr.value.clone() else {
                continue;
            };
            let Some(raw) = fragment.get(range.clone()) else {
                continue;
            };
            match attr.name.as_str() {
                "src" if src.is_none() => {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        src = Some((range, trimmed.to_owned()));
                    }
                }
                "alt" if alt.is_none() => {
                    alt = Some(raw.to_owned());
                }
                "title" if title.is_none() && !raw.is_empty() => {
                    title = Some(raw.to_owned());
                }
                _ => {}
            }
        }
        if let Some((src_range, src)) = src {
            out.push(HtmlImageTag {
                tag_range: tag.range.clone(),
                src_range,
                src,
                alt: alt.unwrap_or_default(),
                title,
            });
        }
    });
    out
}

fn push_srcset_candidates(
    tag: &Tag,
    attr_name: &str,
    raw: &str,
    base: usize,
    out: &mut Vec<HtmlMediaAttr>,
) {
    let mut seg_start = base;
    for segment in raw.split(',') {
        let leading = segment.len() - segment.trim_start().len();
        let trimmed = &segment[leading..];
        let url_len = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        if url_len > 0 {
            let start = seg_start + leading;
            let end = start + url_len;
            out.push(HtmlMediaAttr {
                tag_range: tag.range.clone(),
                tag: tag.name.clone(),
                attr: attr_name.to_owned(),
                value_range: start..end,
                value: trimmed[..url_len].to_owned(),
            });
        }
        seg_start += segment.len() + 1;
    }
}

fn for_each_start_tag(fragment: &str, mut visit: impl FnMut(&Tag)) {
    let mut memo = Memo::default();
    let mut at = 0;
    while let Some(lt) = fragment
        .get(at..)
        .and_then(|rest| rest.find('<'))
        .map(|offset| at + offset)
    {
        match parse_markup(fragment, lt, &mut memo) {
            None => at = lt + 1,
            Some(Markup::Comment { end } | Markup::Other { end, .. }) => at = end,
            Some(Markup::UnterminatedComment) => at = lt + 1,
            Some(Markup::Tag(tag)) => {
                at = tag.range.end.max(lt + 1);
                if !tag.closing && tag.terminated {
                    visit(&tag);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        scan_html_img_tags, scan_html_link_attrs, scan_html_media_attrs, scan_html_media_references,
    };

    #[test]
    fn scans_html_link_and_media_attrs_with_trimmed_ranges() {
        let html = concat!(
            "<!-- <a href=\"ignored.md\"><img src=\"ignored.png\"> -->",
            "<A HREF=\"  other.md#sec  \" href=\"dup.md\">go</A>",
            "<IMG src='pic.png?w=2' src='dup.png'>",
            "<VIDEO src=clip.mp4 poster=\"cover.png\"></VIDEO>",
            "<AUDIO src=\"tone.mp3\"></AUDIO>",
            "<SOURCE src=\"alt.webm\">",
            "<div href=\"nope.md\" src=\"nope.png\"></div>",
            "<a href=\"   \"></a>",
            "中文<a href=\"图.md\">链</a>",
        );
        let attrs = scan_html_link_attrs(html);
        let pairs: Vec<(&str, &str, &str, &str)> = attrs
            .iter()
            .map(|a| {
                (
                    a.tag.as_str(),
                    a.attr.as_str(),
                    a.value.as_str(),
                    &html[a.value_range.clone()],
                )
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("a", "href", "other.md#sec", "other.md#sec"),
                ("img", "src", "pic.png?w=2", "pic.png?w=2"),
                ("video", "src", "clip.mp4", "clip.mp4"),
                ("video", "poster", "cover.png", "cover.png"),
                ("audio", "src", "tone.mp3", "tone.mp3"),
                ("source", "src", "alt.webm", "alt.webm"),
                ("a", "href", "图.md", "图.md"),
            ]
        );
    }

    #[test]
    fn scans_quoted_unquoted_and_case_insensitive_media_spans() {
        let html = concat!(
            "<!-- <img src=\"ignored.png\"> -->",
            "<VIDEO SRC=\"media/demo.mp4\" Poster='media/cover.png'>",
            "<SOURCE src=media/alt.webm type=\"video/webm\">",
            "</VIDEO>",
            "<AUDIO src=\"  media/clip.mp3  \"></AUDIO>",
            "<div src=\"not-media.png\"></div>",
        );
        let attrs = scan_html_media_attrs(html);
        let pairs: Vec<(&str, &str, &str, &str)> = attrs
            .iter()
            .map(|a| {
                (
                    a.tag.as_str(),
                    a.attr.as_str(),
                    a.value.as_str(),
                    &html[a.value_range.clone()],
                )
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("video", "src", "media/demo.mp4", "media/demo.mp4"),
                ("video", "poster", "media/cover.png", "media/cover.png"),
                ("source", "src", "media/alt.webm", "media/alt.webm"),
                ("audio", "src", "media/clip.mp3", "  media/clip.mp3  "),
            ]
        );
    }

    #[test]
    fn scans_srcset_and_object_references_for_auditing() {
        let html = "<img srcset=\"a.png 1x, b/c.png 2x\"><object data=\"fig.svg\"></object>";
        let refs = scan_html_media_references(html);
        let urls: Vec<(&str, &str)> = refs
            .iter()
            .map(|r| (r.value.as_str(), &html[r.value_range.clone()]))
            .collect();
        assert_eq!(
            urls,
            vec![
                ("a.png", "a.png"),
                ("b/c.png", "b/c.png"),
                ("fig.svg", "fig.svg"),
            ]
        );
    }

    #[test]
    fn scans_img_tags_with_utf8_and_skips_non_img_tags() {
        assert!(scan_html_img_tags("<a中><中><img中><img alt=\"no-src\">").is_empty());
        let html = "prefix <ImG src=\"pic.png\" alt=\"图\" title='标题'> suffix";
        let tags = scan_html_img_tags(html);
        assert_eq!(tags.len(), 1);
        let tag = &tags[0];
        assert_eq!(
            &html[tag.tag_range.clone()],
            "<ImG src=\"pic.png\" alt=\"图\" title='标题'>"
        );
        assert_eq!(&html[tag.src_range.clone()], "pic.png");
        assert_eq!(tag.src, "pic.png");
        assert_eq!(tag.alt, "图");
        assert_eq!(tag.title.as_deref(), Some("标题"));
    }
}
