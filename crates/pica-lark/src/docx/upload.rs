//! Turns a note into the Markdown sent to Feishu: remote-origin media becomes
//! token references (no re-upload), new local media is staged for upload, and
//! the long-alt comments written on import are folded back into alt text.

use std::fs;
use std::path::PathBuf;

use super::front;
use super::media::{
    ALT_COMMENT_CLOSE, ALT_COMMENT_OPEN, MediaKind, apply_replacements, extension_of,
    mime_for_extension, token_from_stored_name,
};
use super::scan::{find_images, prose_lines};
use super::transport::StagedMedia;
use crate::error::LarkError;
use crate::types::FileToken;

const MAX_STAGED_FILES: usize = 100;
const MAX_STAGED_BYTES: u64 = 256 * 1024 * 1024;

/// Resolves a Markdown media destination to a validated local file. The host
/// implements it with its workspace sandbox; `None` leaves the link as is.
pub trait LocalMediaResolver {
    /// Returns the regular file a note-relative `destination` refers to.
    fn resolve(&self, destination: &str) -> Option<PathBuf>;
}

/// Markdown ready for the CLI, plus the files it uploads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upload {
    /// Title from front matter, else the fallback.
    pub title: String,
    /// Body without front matter.
    pub body: String,
    /// New local files uploaded with the write.
    pub staged: Vec<StagedMedia>,
}

impl Upload {
    /// Content for an overwrite, which carries the title inline.
    #[must_use]
    pub fn with_title(&self) -> String {
        format!(
            "<title>{}</title>\n\n{}",
            escape_xml(&self.title),
            self.body
        )
    }
}

/// Builds the upload for `text`; `document`, when linked, identifies media that
/// came from it and is referenced by token instead of uploaded again.
pub fn compose_upload(
    text: &str,
    fallback_title: &str,
    document: Option<&FileToken>,
    resolver: &dyn LocalMediaResolver,
) -> Result<Upload, LarkError> {
    let split = front::split(text);
    let body = split.body;
    let marker = document.map(|id| format!("assets/feishu/{}/", id.as_str()));
    let mut staged: Vec<StagedMedia> = Vec::new();
    let mut staged_bytes = 0_u64;
    let mut replacements = Vec::new();
    for range in prose_lines(body) {
        for image in find_images(body, range) {
            if image.dest.contains("://") || image.dest.starts_with(['#', '/']) {
                continue;
            }
            let Some(path) = resolver.resolve(&image.dest) else {
                continue;
            };
            let (original_alt, end) = restore_alt(body, &image.range, &image.alt);
            let name = image.dest.rsplit('/').next().unwrap_or_default();
            let extension = extension_of(name).unwrap_or("bin");
            let kind = MediaKind::from_extension(extension);
            let remote_token = marker
                .as_deref()
                .filter(|marker| image.dest.contains(marker))
                .and_then(|_| token_from_stored_name(name));
            let markup = if let Some(token) = remote_token {
                token_markup(kind, &token, &original_alt, name, &path)?
            } else {
                let size = fs::metadata(&path)
                    .map_err(|error| LarkError::io("reading media to upload", error))?
                    .len();
                staged_bytes = staged_bytes.saturating_add(size);
                if staged.len() >= MAX_STAGED_FILES || staged_bytes > MAX_STAGED_BYTES {
                    return Err(LarkError::MediaTooLarge {
                        limit: MAX_STAGED_BYTES,
                    });
                }
                let stage_path = format!("media/{}.{extension}", staged.len());
                staged.push(StagedMedia {
                    stage_path: stage_path.clone(),
                    source: path,
                });
                staged_markup(kind, &original_alt, &stage_path)
            };
            replacements.push((image.range.start..end, markup));
        }
    }
    Ok(Upload {
        title: split.title.unwrap_or_else(|| fallback_title.to_owned()),
        body: apply_replacements(body, &replacements),
        staged,
    })
}

/// If an alt comment follows the image, returns its original text and the end
/// of the comment; otherwise the alt itself and the image end.
fn restore_alt(body: &str, image: &std::ops::Range<usize>, alt: &str) -> (String, usize) {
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

fn staged_markup(kind: MediaKind, alt: &str, stage_path: &str) -> String {
    match kind {
        MediaKind::Image => format!("![{alt}](@./{stage_path})"),
        MediaKind::Video | MediaKind::Audio => {
            format!("<figure view-type=\"Preview\"><source path=\"@./{stage_path}\"/></figure>")
        }
        MediaKind::File => format!("<source path=\"@./{stage_path}\"/>"),
    }
}

fn token_markup(
    kind: MediaKind,
    token: &FileToken,
    alt: &str,
    name: &str,
    path: &std::path::Path,
) -> Result<String, LarkError> {
    if kind == MediaKind::Image {
        return Ok(format!(
            "<img token=\"{}\" alt=\"{}\"/>",
            token.as_str(),
            escape_xml(&unescape_markdown(alt))
        ));
    }
    let size = fs::metadata(path)
        .map_err(|error| LarkError::io("reading media to upload", error))?
        .len();
    let display = display_name(name, token);
    let mime = mime_for_extension(extension_of(name).unwrap_or_default());
    Ok(format!(
        "<figure view-type=\"Preview\"><source name=\"{}\" mime=\"{mime}\" size=\"{size}\" token=\"{}\"/></figure>",
        escape_xml(&display),
        token.as_str()
    ))
}

/// `<name>.<token>.<ext>` back to `<name>.<ext>`.
fn display_name(stored: &str, token: &FileToken) -> String {
    stored.replacen(&format!(".{}", token.as_str()), "", 1)
}

fn unescape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match (ch, chars.peek()) {
            ('\\', Some(next)) if next.is_ascii_punctuation() => {}
            _ => out.push(ch),
        }
    }
    out
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    struct Dir(tempfile::TempDir);

    impl LocalMediaResolver for Dir {
        fn resolve(&self, destination: &str) -> Option<PathBuf> {
            let path = self.0.path().join(destination);
            path.is_file().then_some(path)
        }
    }

    fn dir_with(files: &[&str]) -> Dir {
        let dir = tempfile::tempdir().expect("dir");
        for file in files {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).expect("parent");
            fs::write(path, b"data").expect("file");
        }
        Dir(dir)
    }

    fn doc() -> FileToken {
        FileToken::parse("doc1").expect("doc")
    }

    #[test]
    fn external_anchor_and_missing_destinations_are_left_alone() {
        let dir = dir_with(&[]);
        let text = "![a](https://example.com/x.png) ![b](#frag) ![c](/abs.png) ![d](gone.png)\n";
        let upload = compose_upload(text, "Fallback", None, &dir).expect("upload");
        assert_eq!(upload.body, text);
        assert_eq!(upload.title, "Fallback");
        assert!(upload.staged.is_empty());
    }

    #[test]
    fn new_local_media_is_staged_by_kind_with_safe_stage_names() {
        let dir = dir_with(&["图 片/封面 🙂.PNG", "a b.mp3", "c.pdf"]);
        let text = "---\ntitle: T & <U>\n---\n![封面](<图 片/封面 🙂.PNG>)\n![音](<a b.mp3>)\n![文件](c.pdf)\n";
        let upload = compose_upload(text, "F", None, &dir).expect("upload");
        assert_eq!(upload.title, "T & <U>");
        assert_eq!(
            upload.body,
            "![封面](@./media/0.PNG)\n<figure view-type=\"Preview\"><source path=\"@./media/1.mp3\"/></figure>\n<source path=\"@./media/2.pdf\"/>\n"
        );
        let stages: Vec<_> = upload
            .staged
            .iter()
            .map(|m| m.stage_path.as_str())
            .collect();
        assert_eq!(stages, ["media/0.PNG", "media/1.mp3", "media/2.pdf"]);
        assert!(
            upload
                .with_title()
                .starts_with("<title>T &amp; &lt;U&gt;</title>\n\n")
        );
    }

    #[test]
    fn remote_origin_media_becomes_token_references_and_alt_comments_fold_back() {
        let dir = dir_with(&[
            "assets/feishu/doc1/tok_a.png",
            "assets/feishu/doc1/录 屏.tok_b.mp4",
        ]);
        let text = "![short…](assets/feishu/doc1/tok_a.png) <!-- feishu-alt: 完整 \\[描述\\] \"引号\" --&gt; 末尾 -->\n![录 屏.mp4](<assets/feishu/doc1/录 屏.tok_b.mp4>)\n";
        let upload = compose_upload(text, "F", Some(&doc()), &dir).expect("upload");
        assert_eq!(
            upload.body,
            "<img token=\"tok_a\" alt=\"完整 [描述] &quot;引号&quot; --&gt; 末尾\"/>\n<figure view-type=\"Preview\"><source name=\"录 屏.mp4\" mime=\"video/mp4\" size=\"4\" token=\"tok_b\"/></figure>\n"
        );
        assert!(upload.staged.is_empty());
        let other = compose_upload(
            text,
            "F",
            Some(&FileToken::parse("doc2").expect("doc")),
            &dir,
        )
        .expect("upload");
        assert_eq!(
            other.staged.len(),
            2,
            "media of another document is uploaded, not referenced"
        );
    }

    #[test]
    fn code_fences_are_not_rewritten() {
        let dir = dir_with(&["a.png"]);
        let text = "```\n![x](a.png)\n```\n";
        assert_eq!(
            compose_upload(text, "F", None, &dir).expect("upload").body,
            text
        );
    }

    #[test]
    fn too_many_staged_files_are_refused() {
        let names: Vec<String> = (0..=MAX_STAGED_FILES)
            .map(|n| format!("m{n}.png"))
            .collect();
        let dir = dir_with(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let text: String = names.iter().map(|n| format!("![]({n})\n")).collect();
        let result = compose_upload(&text, "F", None, &dir);
        assert!(
            matches!(result, Err(LarkError::MediaTooLarge { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn markdown_escapes_are_removed_only_before_punctuation() {
        assert_eq!(unescape_markdown("a\\[b\\] c\\d \\\\"), "a[b] c\\d \\");
    }
}
