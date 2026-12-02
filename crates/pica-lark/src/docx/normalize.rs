//! Normalizes the Markdown text `lark-cli docs +fetch` returns. Only CLI output
//! is touched: the title becomes metadata, list markers Feishu escaped as
//! `\-` are restored, and remote media references are located. Nothing here
//! interprets Markdown semantics; the editor's parser reads the result.

use super::media::{MediaKind, MediaRef};
use super::scan::{find_figures, find_images, prose_lines};
use crate::types::FileToken;

const MAX_TITLE_BYTES: usize = 1024;

/// Fetched Markdown split into title, body and media references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Normalized {
    /// Text of the leading `<title>` element.
    pub title: Option<String>,
    /// Body text with list markers restored and no leading blank lines.
    pub body: String,
    /// Remote media references, sorted by position in `body`.
    pub media: Vec<MediaRef>,
}

/// Normalizes raw CLI Markdown.
#[must_use]
pub fn normalize(raw: &str) -> Normalized {
    let (title, rest) = split_title(raw);
    let body = restore_list_markers(rest.trim_start_matches(['\r', '\n']));
    let media = find_media(&body);
    Normalized { title, body, media }
}

fn split_title(raw: &str) -> (Option<String>, &str) {
    let trimmed = raw.trim_start();
    let Some(after_open) = trimmed.strip_prefix("<title>") else {
        return (None, raw);
    };
    let Some(end) = after_open.find("</title>") else {
        return (None, raw);
    };
    let title = decode_entities(&after_open[..end]);
    let title: String = title
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let title = title.trim();
    let rest = &after_open[end + "</title>".len()..];
    if title.is_empty() || title.len() > MAX_TITLE_BYTES {
        return (None, rest);
    }
    (Some(title.to_owned()), rest)
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// Turns a line-leading `\-` followed by a space back into a list marker,
/// outside fenced code. Other escapes are meaningful and stay.
fn restore_list_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for range in prose_lines(text) {
        out.push_str(&text[cursor..range.start]);
        cursor = range.end;
        let line = &text[range];
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        let after = &line[indent..];
        match after.strip_prefix("\\-") {
            Some(tail) if tail.starts_with([' ', '\t']) => {
                out.push_str(&line[..indent]);
                out.push('-');
                out.push_str(tail);
            }
            _ => out.push_str(line),
        }
    }
    out.push_str(&text[cursor..]);
    out
}

fn find_media(body: &str) -> Vec<MediaRef> {
    let mut media = Vec::new();
    for range in prose_lines(body) {
        for image in find_images(body, range.clone()) {
            if let Some(token) = feishu_file_token(&image.dest) {
                media.push(MediaRef {
                    range: image.range,
                    kind: MediaKind::Image,
                    token,
                    name: None,
                    declared_size: None,
                    alt: image.alt,
                });
            }
        }
        for figure in find_figures(body, range) {
            if let Some(reference) = figure_media(figure.range, &figure.attributes) {
                media.push(reference);
            }
        }
    }
    media.sort_by_key(|reference| reference.range.start);
    media
}

fn feishu_file_token(dest: &str) -> Option<FileToken> {
    let (_, path) = dest.strip_prefix("https://")?.split_once('/')?;
    if !path.starts_with("file/") {
        return None;
    }
    FileToken::parse(dest).ok()
}

fn figure_media(
    range: std::ops::Range<usize>,
    attributes: &[(String, String)],
) -> Option<MediaRef> {
    let get = |key: &str| {
        attributes
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    };
    let token = FileToken::parse(get("token")?).ok()?;
    let name = get("name").map(decode_entities);
    Some(MediaRef {
        range,
        kind: MediaKind::from_mime_or_name(get("mime"), name.as_deref()),
        token,
        declared_size: get("size").and_then(|size| size.parse().ok()),
        name,
        alt: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "<title>项目 进度 &amp; 计划 🙂</title>\n\n**加粗标题**\n\n\\- 第一项\n  \\- 嵌套项\n\\-\n\\-not a marker\n- 已经正常\n\n```\n\\- code stays\n![c](https://feishu.cn/file/codetok)\n```\n\n![一段非常长的描述](https://feishu.cn/file/img_tok1)\n![外链](https://example.com/file/x.png)\n\n<table><tr><td><figure view-type=\"Preview\"><source name=\"录屏 1 🙂.mp4\" mime=\"video/mp4\" size=\"2048\" token=\"vid_tok\"/></figure></td></tr></table>\n";

    #[test]
    fn title_markers_and_media_are_normalized() {
        let result = normalize(FIXTURE);
        assert_eq!(result.title.as_deref(), Some("项目 进度 & 计划 🙂"));
        assert!(result.body.starts_with("**加粗标题**\n"));
        assert!(
            result
                .body
                .contains("\n- 第一项\n  - 嵌套项\n\\-\n\\-not a marker\n- 已经正常\n")
        );
        assert!(result.body.contains("```\n\\- code stays\n"));
        let tokens: Vec<_> = result.media.iter().map(|m| m.token.as_str()).collect();
        assert_eq!(
            tokens,
            ["img_tok1", "vid_tok"],
            "code and external images are ignored"
        );
        assert_eq!(result.media[0].kind, MediaKind::Image);
        assert_eq!(result.media[0].alt, "一段非常长的描述");
        assert_eq!(result.media[1].kind, MediaKind::Video);
        assert_eq!(result.media[1].name.as_deref(), Some("录屏 1 🙂.mp4"));
        assert_eq!(result.media[1].declared_size, Some(2048));
        for reference in &result.media {
            assert!(result.body.is_char_boundary(reference.range.start));
            assert!(result.body.is_char_boundary(reference.range.end));
        }
    }

    #[test]
    fn crlf_and_missing_or_invalid_titles_are_handled() {
        let crlf = normalize("<title>A</title>\r\n\r\n\\- x\r\n");
        assert_eq!(crlf.title.as_deref(), Some("A"));
        assert_eq!(crlf.body, "- x\r\n");
        assert_eq!(normalize("no title\n").title, None);
        assert_eq!(normalize("<title>unclosed\nbody").title, None);
        let empty = normalize("<title>  </title>\nbody");
        assert_eq!((empty.title, empty.body.as_str()), (None, "body"));
        let huge = format!("<title>{}</title>x", "a".repeat(2000));
        assert_eq!(normalize(&huge).title, None);
    }

    #[test]
    fn escaped_list_markers_outside_prose_lists_are_untouched_and_idempotent() {
        let once = normalize("\\- a\n").body;
        assert_eq!(normalize(&once).body, once);
        let text = "user wrote \\- inline\n";
        assert_eq!(normalize(text).body, text);
    }

    #[test]
    fn figures_without_a_usable_token_are_ignored() {
        let text = "<figure><source name=\"a.mp4\"/></figure><figure><source token=\"bad token\"/></figure>";
        assert!(normalize(text).media.is_empty());
    }
}
