//! Turns a note into the Markdown sent to Feishu: media that came from the
//! linked document becomes a token copy (no re-upload), new local media is
//! staged for upload, and the long-alt comments written on import are folded
//! back. Only media files the host resolver accepts are ever read; everything
//! else is listed as refused, never uploaded.

use std::fs;
use std::ops::Range;
use std::path::PathBuf;

use super::front;
use super::html::{elements, tags};
use super::markup::{
    is_external, remote_origin, restore_alt, staged_markup, token_attachment, token_image,
};
use super::media::{MediaKind, apply_replacements, extension_of};
use super::normalize::feishu_file_token;
use super::syntax::{Target, scan};
use super::transport::StagedMedia;
use crate::error::LarkError;
use crate::types::FileToken;

const MAX_STAGED_FILES: usize = 100;
const MAX_STAGED_BYTES: u64 = 256 * 1024 * 1024;

/// Resolves a Markdown media destination to a validated local file. The host
/// implements it with its workspace sandbox and must refuse anything that is
/// not a listed media file inside the workspace; `None` refuses the link.
pub trait LocalMediaResolver {
    /// Returns the regular media file a note-relative `destination` names.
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
    /// Local references that are not uploaded: not a media file, missing,
    /// hidden, ignored or outside the workspace. Sent as written.
    pub refused: Vec<String>,
    /// Feishu media links the note still points to remotely; sent as token
    /// copies.
    pub remote_references: usize,
}

impl Upload {
    /// Content for an overwrite, which carries the title inline.
    #[must_use]
    pub fn with_title(&self) -> String {
        format!(
            "<title>{}</title>\n\n{}",
            super::html::escape_xml(&self.title),
            self.body
        )
    }
}

struct Composer<'a> {
    marker: Option<String>,
    resolver: &'a dyn LocalMediaResolver,
    upload: Upload,
    staged_bytes: u64,
    replacements: Vec<(Range<usize>, String)>,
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
    let found = scan(body);
    let mut composer = Composer {
        marker: document.map(|id| format!("{}/{}/", super::import::ASSETS_ROOT, id.as_str())),
        resolver,
        upload: Upload {
            title: split.title.unwrap_or_else(|| fallback_title.to_owned()),
            body: String::new(),
            staged: Vec::new(),
            refused: Vec::new(),
            remote_references: 0,
        },
        staged_bytes: 0,
        replacements: Vec::new(),
    };
    for image in &found.images {
        composer.image(body, image)?;
    }
    for link in &found.links {
        composer.attachment(link.range.clone(), &link.dest);
    }
    for anchor in elements(&tags(body, &found), "a") {
        if let Some(href) = anchor.open.get("href") {
            composer.attachment(anchor.range.clone(), &super::html::decode_entities(href));
        }
    }
    let mut upload = composer.upload;
    upload.body = apply_replacements(body, &disjoint(composer.replacements));
    Ok(upload)
}

impl Composer<'_> {
    fn image(&mut self, body: &str, image: &Target) -> Result<(), LarkError> {
        let (alt, end) = restore_alt(body, &image.range, &image.label);
        let range = image.range.start..end;
        if let Some(token) = feishu_file_token(&image.dest) {
            self.upload.remote_references += 1;
            self.replacements.push((range, token_image(&token)));
            return Ok(());
        }
        if is_external(&image.dest) {
            return Ok(());
        }
        let name = image.dest.rsplit('/').next().unwrap_or_default();
        let extension = extension_of(name).unwrap_or_default();
        let kind = MediaKind::from_extension(extension);
        if let Some(token) = remote_origin(self.marker.as_deref(), &image.dest) {
            let markup = match kind {
                MediaKind::Image => token_image(&token),
                _ => token_attachment(kind, &token, name),
            };
            self.replacements.push((range, markup));
            return Ok(());
        }
        let path = (kind != MediaKind::File)
            .then(|| self.resolver.resolve(&image.dest))
            .flatten();
        let Some(path) = path else {
            self.upload.refused.push(image.dest.clone());
            return Ok(());
        };
        let stage_path = self.stage(path, name, extension)?;
        self.replacements
            .push((range, staged_markup(kind, &alt, &stage_path)));
        Ok(())
    }

    fn attachment(&mut self, range: Range<usize>, dest: &str) {
        if let Some(token) = remote_origin(self.marker.as_deref(), dest) {
            let name = dest.rsplit('/').next().unwrap_or_default();
            let kind = MediaKind::from_extension(extension_of(name).unwrap_or_default());
            self.replacements
                .push((range, token_attachment(kind, &token, name)));
        }
    }

    fn stage(&mut self, source: PathBuf, name: &str, extension: &str) -> Result<String, LarkError> {
        let size = fs::metadata(&source)
            .map_err(|error| LarkError::io("reading media to upload", error))?
            .len();
        self.staged_bytes = self.staged_bytes.saturating_add(size);
        if self.upload.staged.len() >= MAX_STAGED_FILES || self.staged_bytes > MAX_STAGED_BYTES {
            return Err(LarkError::MediaTooLarge {
                limit: MAX_STAGED_BYTES,
            });
        }
        let stage_path = format!("media/{}.{extension}", self.upload.staged.len());
        self.upload.staged.push(StagedMedia {
            stage_path: stage_path.clone(),
            name: name.to_owned(),
            source,
        });
        Ok(stage_path)
    }
}

/// Keeps the first of overlapping replacements (an image inside a link).
fn disjoint(mut replacements: Vec<(Range<usize>, String)>) -> Vec<(Range<usize>, String)> {
    replacements.sort_by_key(|(range, _)| range.start);
    let mut kept: Vec<(Range<usize>, String)> = Vec::with_capacity(replacements.len());
    for (range, text) in replacements {
        if kept.last().is_none_or(|(last, _)| last.end <= range.start) {
            kept.push((range, text));
        }
    }
    kept
}

#[cfg(test)]
mod tests;
