//! The Feishu Markdown written for media on upload, in the forms documented
//! by `lark-cli skills read lark-doc/references/lark-doc-md.md` and
//! `lark-doc-xml.md`: `![alt](@./path)` and `<source path="@./path"/>` upload
//! a staged local file; `<img src="token"/>` and
//! `<source token="token" name="..."/>` copy an existing one.

use std::ops::Range;

use super::html::escape_xml;
use super::media::{ALT_COMMENT_CLOSE, ALT_COMMENT_OPEN, MediaKind, token_from_stored_name};
use crate::types::FileToken;

/// A destination that is not a note-relative file: a URL (`scheme:`), an
/// anchor or an absolute path.
pub(super) fn is_external(dest: &str) -> bool {
    if dest.is_empty() || dest.starts_with(['#', '/', '\\']) {
        return true;
    }
    let path = dest.split(['#', '?']).next().unwrap_or_default();
    path.split_once(':').is_some_and(|(scheme, _)| {
        scheme
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
    })
}

/// The token of media imported from the linked document: a link into its
/// asset directory whose file name carries the token.
pub(super) fn remote_origin(marker: Option<&str>, dest: &str) -> Option<FileToken> {
    let marker = marker?;
    let (directory, name) = dest.rsplit_once('/')?;
    let directory = format!("{directory}/");
    let inside = directory == marker || directory.ends_with(&format!("/{marker}"));
    if !inside || is_external(dest) {
        return None;
    }
    token_from_stored_name(name)
}

/// If an alt comment follows the image, returns its original text and the end
/// of the comment; otherwise the alt itself and the image end.
pub(super) fn restore_alt(body: &str, image: &Range<usize>, alt: &str) -> (String, usize) {
    let after = &body[image.end..];
    let comment = after
        .strip_prefix(' ')
        .and_then(|rest| rest.strip_prefix(ALT_COMMENT_OPEN))
        .and_then(|rest| rest.find(ALT_COMMENT_CLOSE).map(|close| (rest, close)));
    if let Some((rest, close)) = comment {
        let consumed = 1 + ALT_COMMENT_OPEN.len() + close + ALT_COMMENT_CLOSE.len();
        return (rest[..close].replace("--&gt;", "-->"), image.end + consumed);
    }
    (alt.to_owned(), image.end)
}

/// Uploads a staged file.
pub(super) fn staged_markup(kind: MediaKind, alt: &str, stage_path: &str) -> String {
    match kind {
        MediaKind::Image => format!("![{alt}](<@./{stage_path}>)"),
        MediaKind::Video | MediaKind::Audio => {
            format!("<figure view-type=\"Preview\"><source path=\"@./{stage_path}\"/></figure>")
        }
        MediaKind::File => format!("<source path=\"@./{stage_path}\"/>"),
    }
}

/// Copies an existing image by token. The exported alt is not sent: Markdown
/// writes alt as a visible caption, which the image may not have had.
pub(super) fn token_image(token: &FileToken) -> String {
    format!("<img src=\"{}\"/>", token.as_str())
}

/// Copies an existing attachment by token; videos and audio stay previews.
pub(super) fn token_attachment(kind: MediaKind, token: &FileToken, stored: &str) -> String {
    let source = format!(
        "<source token=\"{}\" name=\"{}\"/>",
        token.as_str(),
        escape_xml(&display_name(stored, token))
    );
    match kind {
        MediaKind::Video | MediaKind::Audio => {
            format!("<figure view-type=\"Preview\">{source}</figure>")
        }
        MediaKind::Image | MediaKind::File => source,
    }
}

/// `<name>.<token>.<ext>` back to `<name>.<ext>`.
fn display_name(stored: &str, token: &FileToken) -> String {
    stored.replacen(&format!(".{}", token.as_str()), "", 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(text: &str) -> FileToken {
        FileToken::parse(text).expect("token")
    }

    #[test]
    fn external_destinations_are_urls_anchors_and_absolute_paths() {
        for dest in [
            "https://a/b.png",
            "mailto:x@y",
            "data:image/png",
            "#a",
            "/abs.png",
            "",
        ] {
            assert!(is_external(dest), "{dest}");
        }
        for dest in ["a.png", "图 片/封面 🙂.png", "../x.png", "a:b/c.png?x"] {
            assert_eq!(is_external(dest), dest.starts_with("a:"), "{dest}");
        }
    }

    #[test]
    fn remote_origin_needs_the_linked_asset_directory_and_a_token_name() {
        let marker = Some("assets/feishu/doc1/");
        assert_eq!(
            remote_origin(marker, "../assets/feishu/doc1/录 屏.tok_b.mp4"),
            Some(token("tok_b"))
        );
        assert_eq!(remote_origin(marker, "assets/feishu/doc2/tok_a.png"), None);
        assert_eq!(remote_origin(None, "assets/feishu/doc1/tok_a.png"), None);
        assert_eq!(remote_origin(marker, "x/assets/feishu/doc1x/tok.png"), None);
        assert_eq!(remote_origin(marker, "my-assets/feishu/doc1/tok.png"), None);
    }

    #[test]
    fn markup_uses_the_documented_forms() {
        assert_eq!(token_image(&token("t1")), "<img src=\"t1\"/>");
        assert_eq!(
            token_attachment(MediaKind::Video, &token("t2"), "演示 \"录屏\".t2.mp4"),
            "<figure view-type=\"Preview\"><source token=\"t2\" name=\"演示 &quot;录屏&quot;.mp4\"/></figure>"
        );
        assert_eq!(
            token_attachment(MediaKind::File, &token("t3"), "r.t3.pdf"),
            "<source token=\"t3\" name=\"r.pdf\"/>"
        );
        assert_eq!(
            staged_markup(MediaKind::Image, "封面", "media/0.png"),
            "![封面](<@./media/0.png>)"
        );
    }
}
