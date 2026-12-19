//! Media references of an online document: kinds, stable local file names,
//! alt-text shortening and the Markdown that replaces each remote reference.

use std::ops::Range;

use super::html::escape_xml;
use crate::types::FileToken;

/// Alt texts longer than this many characters are shortened on import.
pub const MAX_ALT_CHARS: usize = 80;
const MAX_STEM_CHARS: usize = 64;
/// Marks the comment that keeps a shortened alt text's original.
pub(super) const ALT_COMMENT_OPEN: &str = "<!-- feishu-alt: ";
pub(super) const ALT_COMMENT_CLOSE: &str = " -->";

/// How a media reference is shown locally.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    /// A picture, written as `![alt](path)`.
    Image,
    /// Video, written as an embed `![name](path)`.
    Video,
    /// Audio, written as an embed `![name](path)`.
    Audio,
    /// Any other attachment, written as a plain link.
    File,
}

impl MediaKind {
    pub(super) fn from_mime_or_name(mime: Option<&str>, name: Option<&str>) -> Self {
        let mime = mime.unwrap_or_default();
        if mime.starts_with("image/") {
            Self::Image
        } else if mime.starts_with("video/") {
            Self::Video
        } else if mime.starts_with("audio/") {
            Self::Audio
        } else {
            Self::from_extension(name.and_then(extension_of).unwrap_or_default())
        }
    }

    /// Classifies a lowercase-insensitive file extension.
    #[must_use]
    pub fn from_extension(extension: &str) -> Self {
        match extension.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" | "tiff" => {
                Self::Image
            }
            "mp4" | "mov" | "m4v" | "webm" | "mkv" | "avi" => Self::Video,
            "mp3" | "m4a" | "wav" | "aac" | "flac" | "ogg" => Self::Audio,
            _ => Self::File,
        }
    }
}

/// Where a reference sits, which decides the markup that replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Embedding {
    /// In Markdown prose (or a figure that is a whole HTML block).
    Markdown,
    /// Inside a larger HTML block such as a table cell, where Markdown is not
    /// parsed; the local reference is an HTML link.
    Html,
}

/// One remote media reference found in fetched Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaRef {
    /// Span of the reference in the normalized body.
    pub range: Range<usize>,
    /// Local presentation.
    pub kind: MediaKind,
    /// Feishu media token; downloads require a signed-in CLI.
    pub token: FileToken,
    /// Display name, when the source tag carried one.
    pub name: Option<String>,
    /// Declared byte size, when the source tag carried one.
    pub declared_size: Option<u64>,
    /// Raw alt text of an image, escapes preserved.
    pub alt: String,
    /// Markdown or HTML context.
    pub embedding: Embedding,
}

pub(super) fn is_safe_extension(extension: &str) -> bool {
    !extension.is_empty()
        && extension.len() <= 12
        && extension.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(super) fn extension_of(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && is_safe_extension(extension)).then_some(extension)
}

/// Stable local file name: images are `<token>.<ext>`, other media are
/// `<name>.<token>.<ext>`, so the token can always be read back.
pub(super) fn stored_name(media: &MediaRef, downloaded_extension: Option<&str>) -> String {
    let extension = media
        .name
        .as_deref()
        .and_then(extension_of)
        .or_else(|| downloaded_extension.filter(|ext| is_safe_extension(ext)))
        .unwrap_or("bin");
    match (&media.kind, &media.name) {
        (MediaKind::Image, _) | (_, None) => format!("{}.{extension}", media.token.as_str()),
        (_, Some(name)) => {
            let stem = name.strip_suffix(&format!(".{extension}")).unwrap_or(name);
            format!(
                "{}.{}.{extension}",
                sanitize_stem(stem),
                media.token.as_str()
            )
        }
    }
}

fn sanitize_stem(stem: &str) -> String {
    let replaced: String = stem
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '(' | ')' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    let trimmed = replaced.trim().trim_start_matches('.');
    let limited: String = trimmed.chars().take(MAX_STEM_CHARS).collect();
    let limited = limited.trim_end().to_owned();
    if limited.is_empty() {
        "media".to_owned()
    } else {
        limited
    }
}

/// Reads the media token back out of a name made by [`stored_name`].
pub(crate) fn token_from_stored_name(name: &str) -> Option<FileToken> {
    let (rest, _extension) = name.rsplit_once('.')?;
    let token = rest.rsplit_once('.').map_or(rest, |(_, token)| token);
    FileToken::parse(token).ok()
}

/// Shortens an over-long alt text; returns the original when it was cut.
pub(super) fn shorten_alt(alt: &str) -> (String, Option<String>) {
    let flat = alt.replace(['\r', '\n'], " ");
    if flat.chars().count() <= MAX_ALT_CHARS {
        return (flat, None);
    }
    let mut short: String = flat.chars().take(MAX_ALT_CHARS).collect();
    let dangling = short.chars().rev().take_while(|&ch| ch == '\\').count();
    if dangling % 2 == 1 {
        short.pop();
    }
    short.push('…');
    (short, Some(flat))
}

pub(super) fn alt_comment(original: &str) -> String {
    format!(
        "{ALT_COMMENT_OPEN}{}{ALT_COMMENT_CLOSE}",
        original.replace("-->", "--&gt;")
    )
}

/// Formats a link destination; unusual characters need the angle form.
pub(super) fn link_destination(path: &str) -> String {
    if path.contains([' ', '(', ')', '<', '>']) {
        format!("<{path}>")
    } else {
        path.to_owned()
    }
}

/// The Markdown that replaces `media` once stored at `link` (a path relative
/// to the note).
pub(super) fn local_markup(media: &MediaRef, link: &str) -> String {
    let dest = link_destination(link);
    let name = media.name.as_deref().unwrap_or("");
    if media.embedding == Embedding::Html {
        let label = if name.is_empty() { link } else { name };
        return format!("<a href=\"{}\">{}</a>", escape_xml(link), escape_xml(label));
    }
    match media.kind {
        MediaKind::Image => {
            let (alt, original) = shorten_alt(&media.alt);
            match original {
                Some(original) => format!("![{alt}]({dest}) {}", alt_comment(&original)),
                None => format!("![{alt}]({dest})"),
            }
        }
        MediaKind::Video | MediaKind::Audio => format!("![{}]({dest})", escape_label(name)),
        MediaKind::File => format!("[{}]({dest})", escape_label(name)),
    }
}

fn escape_label(label: &str) -> String {
    let mut escaped = String::with_capacity(label.len());
    for ch in label.chars() {
        if matches!(ch, '[' | ']' | '\\') {
            escaped.push('\\');
        }
        escaped.push(if ch.is_control() { ' ' } else { ch });
    }
    escaped
}

/// Applies replacements (sorted, non-overlapping) to `body`.
pub(super) fn apply_replacements(body: &str, replacements: &[(Range<usize>, String)]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut cursor = 0;
    for (range, text) in replacements {
        out.push_str(&body[cursor..range.start]);
        out.push_str(text);
        cursor = range.end;
    }
    out.push_str(&body[cursor..]);
    out
}

/// Link from a note in `note_dir` to `target`, both workspace-relative with
/// `/` separators (`note_dir` empty for the root).
pub(crate) fn relative_link(note_dir: &str, target: &str) -> String {
    let from: Vec<&str> = note_dir
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let to: Vec<&str> = target.split('/').filter(|part| !part.is_empty()).collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&str> = vec![".."; from.len() - shared];
    parts.extend(&to[shared..]);
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(kind: MediaKind, name: Option<&str>, alt: &str) -> MediaRef {
        MediaRef {
            range: 0..0,
            kind,
            token: FileToken::parse("tok_1-A").expect("token"),
            name: name.map(str::to_owned),
            declared_size: None,
            alt: alt.to_owned(),
            embedding: Embedding::Markdown,
        }
    }

    #[test]
    fn names_embed_a_recoverable_token_and_keep_cjk_emoji_and_spaces() {
        let video = media(MediaKind::Video, Some("演示 视频 🙂.mp4"), "");
        let name = stored_name(&video, None);
        assert_eq!(name, "演示 视频 🙂.tok_1-A.mp4");
        assert_eq!(token_from_stored_name(&name), Some(video.token.clone()));
        let image = media(MediaKind::Image, None, "");
        let name = stored_name(&image, Some("png"));
        assert_eq!(name, "tok_1-A.png");
        assert_eq!(token_from_stored_name(&name), Some(image.token));
        let hostile = media(MediaKind::File, Some("../../.ssh/a:b(1).pdf"), "");
        assert_eq!(stored_name(&hostile, None), "_.._.ssh_a_b_1_.tok_1-A.pdf");
        assert_eq!(token_from_stored_name("no-extension"), None);
        assert_eq!(
            stored_name(&media(MediaKind::File, None, ""), None),
            "tok_1-A.bin"
        );
    }

    #[test]
    fn long_alt_is_cut_on_chars_and_original_kept_in_a_safe_comment() {
        let long = format!("{}-->tail", "图🙂".repeat(60));
        let image = media(MediaKind::Image, None, &long);
        let markup = local_markup(&image, "assets/a b.png");
        assert!(markup.starts_with("![图🙂"), "{markup}");
        assert!(markup.contains("…](<assets/a b.png>) <!-- feishu-alt: "));
        assert_eq!(markup.matches("-->").count(), 1, "comment must close once");
        assert_eq!(shorten_alt("short").1, None);
        let escaped = format!("{}\\[x", "a".repeat(79));
        let (short, _) = shorten_alt(&escaped);
        assert!(!short.ends_with("\\…"), "{short}");
    }

    #[test]
    fn markup_depends_on_kind() {
        let video = media(MediaKind::Video, Some("a[1].mp4"), "");
        assert_eq!(local_markup(&video, "x/a.mp4"), "![a\\[1\\].mp4](x/a.mp4)");
        let file = media(MediaKind::File, Some("r.pdf"), "");
        assert_eq!(local_markup(&file, "x/r.pdf"), "[r.pdf](x/r.pdf)");
        assert_eq!(
            MediaKind::from_mime_or_name(None, Some("a.MOV")),
            MediaKind::Video
        );
        assert_eq!(
            MediaKind::from_mime_or_name(Some("audio/mpeg"), None),
            MediaKind::Audio
        );
        assert_eq!(MediaKind::from_extension("zip"), MediaKind::File);
        let cell = MediaRef {
            embedding: Embedding::Html,
            ..media(MediaKind::Video, Some("录 \"屏\".mp4"), "")
        };
        assert_eq!(
            local_markup(&cell, "../a b/x&y.mp4"),
            "<a href=\"../a b/x&amp;y.mp4\">录 &quot;屏&quot;.mp4</a>"
        );
    }

    #[test]
    fn links_are_relative_to_the_note_directory() {
        assert_eq!(relative_link("", "assets/f/a.png"), "assets/f/a.png");
        assert_eq!(
            relative_link("notes/日记", "assets/f/a.png"),
            "../../assets/f/a.png"
        );
        assert_eq!(relative_link("assets", "assets/f/a.png"), "f/a.png");
    }

    #[test]
    fn replacements_apply_in_order() {
        let out = apply_replacements("abcdef", &[(1..2, "X".into()), (4..6, "YY".into())]);
        assert_eq!(out, "aXcdYY");
    }
}
