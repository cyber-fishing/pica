//! Normalizes the Markdown text `lark-cli docs +fetch` returns. Only what is
//! provably a CLI artefact changes: the leading `<title>` element becomes
//! metadata. Every escape the export wrote (`\-`, `\[`, `\<`, ...) stays, as
//! the CLI documents: it is how Feishu keeps text the user typed literal, and
//! the same escapes make the text round-trip on the next write. Remote media
//! references are located through the CST.

use std::ops::Range;

use super::html::{Element, decode_entities, elements, tags};
use super::media::{Embedding, MediaKind, MediaRef};
use super::syntax::{Scan, scan};
use crate::types::FileToken;

const MAX_TITLE_BYTES: usize = 1024;

/// Fetched Markdown split into title, body and media references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Normalized {
    /// Text of the leading `<title>` element.
    pub title: Option<String>,
    /// Body text exactly as exported, without leading blank lines.
    pub body: String,
    /// Remote media references, sorted by position in `body`.
    pub media: Vec<MediaRef>,
}

/// Normalizes raw CLI Markdown.
#[must_use]
pub fn normalize(raw: &str) -> Normalized {
    let (title, rest) = split_title(raw);
    let body = rest.trim_start_matches(['\r', '\n']).to_owned();
    let media = find_media(&body);
    Normalized { title, body, media }
}

/// Splits the leading `<title>` element off the CLI output.
pub(super) fn split_title(raw: &str) -> (Option<String>, &str) {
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

fn find_media(body: &str) -> Vec<MediaRef> {
    let found = scan(body);
    let mut media: Vec<MediaRef> = found
        .images
        .iter()
        .filter_map(|image| {
            Some(MediaRef {
                range: image.range.clone(),
                kind: MediaKind::Image,
                token: feishu_file_token(&image.dest)?,
                name: None,
                declared_size: None,
                alt: image.label.clone(),
                embedding: Embedding::Markdown,
            })
        })
        .collect();
    let all = tags(body, &found);
    media.extend(
        elements(&all, "figure")
            .iter()
            .filter_map(|figure| figure_media(figure, embedding(body, &found, &figure.range))),
    );
    media.sort_by_key(|reference| reference.range.start);
    media
}

/// A figure that is a whole HTML block (or inline in prose) can become a
/// Markdown embed; one inside a larger HTML block (a table cell) must stay
/// HTML, because Markdown is not parsed there.
fn embedding(body: &str, found: &Scan, range: &Range<usize>) -> Embedding {
    match found.html_at(range.start) {
        Some(span) if span.block && is_whole_block(body, &span.range, range) => Embedding::Markdown,
        Some(span) if span.block => Embedding::Html,
        _ => Embedding::Markdown,
    }
}

/// The figure is all the HTML block holds (besides trailing whitespace).
fn is_whole_block(body: &str, span: &Range<usize>, figure: &Range<usize>) -> bool {
    span.start == figure.start
        && body
            .get(figure.end..span.end)
            .is_some_and(|rest| rest.trim().is_empty())
}

/// The token of a Feishu media link (`https://<host>/file/<token>`).
pub(super) fn feishu_file_token(dest: &str) -> Option<FileToken> {
    let (_, path) = dest.strip_prefix("https://")?.split_once('/')?;
    if !path.starts_with("file/") {
        return None;
    }
    FileToken::parse(dest).ok()
}

fn figure_media(figure: &Element, embedding: Embedding) -> Option<MediaRef> {
    let source = figure.inner.iter().find(|tag| tag.name == "source")?;
    let token = FileToken::parse(source.get("token")?).ok()?;
    let name = source.get("name").map(decode_entities);
    Some(MediaRef {
        range: figure.range.clone(),
        kind: MediaKind::from_mime_or_name(source.get("mime"), name.as_deref()),
        token,
        declared_size: source.get("size").and_then(|size| size.parse().ok()),
        name,
        alt: String::new(),
        embedding,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "<title>项目 进度 &amp; 计划 🙂</title>\n\n**加粗标题**\n\n\\- 第一项\n  \\- 嵌套项\n- 已经正常\n\n```\n\\- code stays\n![c](https://feishu.cn/file/codetok)\n```\n\n`![i](https://feishu.cn/file/inlinetok)`\n\n![一段非常长的描述](https://feishu.cn/file/img_tok1)\n![外链](https://example.com/file/x.png)\n\n<table><tr><td><figure view-type=\"Preview\"><source name=\"录屏 1 🙂.mp4\" mime=\"video/mp4\" size=\"2048\" token=\"vid_tok\"/></figure></td></tr></table>\n\n<figure view-type=\"Preview\"><source name=\"a.mp3\" token=\"aud_tok\"/></figure>\n";

    #[test]
    fn title_and_media_are_found_and_escapes_stay() {
        let result = normalize(FIXTURE);
        assert_eq!(result.title.as_deref(), Some("项目 进度 & 计划 🙂"));
        assert!(result.body.starts_with("**加粗标题**\n"));
        assert!(
            result
                .body
                .contains("\n\\- 第一项\n  \\- 嵌套项\n- 已经正常\n"),
            "exported escapes are the user's literal text"
        );
        let tokens: Vec<_> = result.media.iter().map(|m| m.token.as_str()).collect();
        assert_eq!(
            tokens,
            ["img_tok1", "vid_tok", "aud_tok"],
            "code and external images are ignored"
        );
        assert_eq!(result.media[0].kind, MediaKind::Image);
        assert_eq!(result.media[0].alt, "一段非常长的描述");
        assert_eq!(result.media[1].kind, MediaKind::Video);
        assert_eq!(result.media[1].embedding, Embedding::Html, "inside a table");
        assert_eq!(result.media[1].name.as_deref(), Some("录屏 1 🙂.mp4"));
        assert_eq!(result.media[1].declared_size, Some(2048));
        assert_eq!(result.media[2].embedding, Embedding::Markdown);
        for reference in &result.media {
            assert!(result.body.is_char_boundary(reference.range.start));
            assert!(result.body.is_char_boundary(reference.range.end));
        }
    }

    #[test]
    fn crlf_and_missing_or_invalid_titles_are_handled() {
        let crlf = normalize("<title>A</title>\r\n\r\n\\- x\r\n");
        assert_eq!(crlf.title.as_deref(), Some("A"));
        assert_eq!(crlf.body, "\\- x\r\n");
        assert_eq!(normalize("no title\n").title, None);
        assert_eq!(normalize("<title>unclosed\nbody").title, None);
        let empty = normalize("<title>  </title>\nbody");
        assert_eq!((empty.title, empty.body.as_str()), (None, "body"));
        let huge = format!("<title>{}</title>x", "a".repeat(2000));
        assert_eq!(normalize(&huge).title, None);
    }

    #[test]
    fn the_body_is_never_rewritten() {
        for text in ["\\- x\n", "user wrote \\- inline\n", "a\\*b\\[c\\] \\# d\n"] {
            assert_eq!(normalize(text).body, text);
        }
    }

    #[test]
    fn a_figure_followed_by_more_html_in_its_block_stays_html() {
        let text = "<figure view-type=\"Preview\"><source name=\"a.mp4\" token=\"t1\"/></figure>\n<p>说明</p>\n";
        assert_eq!(normalize(text).media[0].embedding, Embedding::Html);
    }

    #[test]
    fn figures_without_a_usable_token_are_ignored() {
        let text = "<figure><source name=\"a.mp4\"/></figure>\n\n<figure><source token=\"bad token\"/></figure>\n";
        assert!(normalize(text).media.is_empty());
    }
}
