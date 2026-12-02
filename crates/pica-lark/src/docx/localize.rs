//! Downloads a document's media through a [`MediaSink`] and rewrites each
//! remote reference to a relative local link.

use std::collections::{HashMap, HashSet};

use super::media::{
    MediaRef, apply_replacements, local_markup, relative_link, stored_name, token_from_stored_name,
};
use super::transport::DocxTransport;
use crate::error::LarkError;
use crate::process::CancelToken;
use crate::types::FileToken;

/// Boxed error of a host media store.
pub type SinkError = Box<dyn std::error::Error + Send + Sync>;

/// Where downloaded media lands. The host implements this over its workspace
/// so every write is sandboxed and atomic.
pub trait MediaSink {
    /// File names already stored in `directory` (workspace-relative, `/`).
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError>;

    /// Stores one file; it must never overwrite an existing name.
    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError>;
}

/// Download budgets: media beyond them stays a remote reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaLimits {
    /// Largest single file in bytes.
    pub per_file: u64,
    /// Largest total download in bytes.
    pub total: u64,
    /// Most distinct files.
    pub files: usize,
}

impl Default for MediaLimits {
    fn default() -> Self {
        Self {
            per_file: 64 * 1024 * 1024,
            total: 256 * 1024 * 1024,
            files: 200,
        }
    }
}

/// Why a media file was left as a remote reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The file is larger than the per-file limit.
    TooLarge,
    /// The total byte or file budget is used up.
    OverBudget,
    /// The CLI could not download it (permission, deleted, invalid).
    Unavailable,
}

/// A media reference that was not localized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedMedia {
    /// Remote token.
    pub token: FileToken,
    /// Display name, when known.
    pub name: Option<String>,
    /// Why it was skipped.
    pub reason: SkipReason,
}

/// What localizing a document's media did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaReport {
    /// Files downloaded and stored.
    pub downloaded: usize,
    /// Files already present, not downloaded again.
    pub reused: usize,
    /// References left remote.
    pub skipped: Vec<SkippedMedia>,
}

/// Progress after each media reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportProgress {
    /// References processed so far.
    pub done: usize,
    /// References in the document.
    pub total: usize,
    /// Bytes downloaded so far.
    pub bytes: u64,
}

pub(super) struct Placement<'a> {
    pub assets_dir: &'a str,
    pub note_dir: &'a str,
}

/// Everything one localization pass works with.
pub(super) struct Localizer<'a> {
    pub transport: &'a mut dyn DocxTransport,
    pub sink: &'a mut dyn MediaSink,
    pub place: Placement<'a>,
    pub limits: MediaLimits,
    pub cancel: &'a CancelToken,
}

type Fetched = Result<(String, u64), SkipReason>;

impl Localizer<'_> {
    /// Localizes `media` of `body`; returns the rewritten body and a report.
    pub(super) fn run(
        &mut self,
        body: &str,
        media: &[MediaRef],
        progress: &mut dyn FnMut(ImportProgress),
    ) -> Result<(String, MediaReport), LarkError> {
        let mut stored: HashMap<FileToken, String> = self
            .sink
            .list(self.place.assets_dir)
            .map_err(LarkError::MediaStore)?
            .into_iter()
            .filter_map(|name| token_from_stored_name(&name).map(|token| (token, name)))
            .collect();
        let mut report = MediaReport::default();
        let mut bytes = 0_u64;
        let mut replacements = Vec::new();
        let mut reused: HashSet<FileToken> = HashSet::new();
        for (index, reference) in media.iter().enumerate() {
            if self.cancel.is_cancelled() {
                return Err(LarkError::Cancelled);
            }
            let name = if let Some(name) = stored.get(&reference.token) {
                if reused.insert(reference.token.clone()) {
                    report.reused += 1;
                }
                Some(name.clone())
            } else {
                match self.fetch_one(reference, (stored.len(), bytes))? {
                    Ok((name, size)) => {
                        bytes += size;
                        report.downloaded += 1;
                        stored.insert(reference.token.clone(), name.clone());
                        Some(name)
                    }
                    Err(reason) => {
                        report.skipped.push(SkippedMedia {
                            token: reference.token.clone(),
                            name: reference.name.clone(),
                            reason,
                        });
                        None
                    }
                }
            };
            if let Some(name) = name {
                let target = format!("{}/{name}", self.place.assets_dir);
                let link = relative_link(self.place.note_dir, &target);
                replacements.push((reference.range.clone(), local_markup(reference, &link)));
            }
            progress(ImportProgress {
                done: index + 1,
                total: media.len(),
                bytes,
            });
        }
        Ok((apply_replacements(body, &replacements), report))
    }

    fn fetch_one(
        &mut self,
        reference: &MediaRef,
        (used_files, used_bytes): (usize, u64),
    ) -> Result<Fetched, LarkError> {
        let limits = self.limits;
        if reference
            .declared_size
            .is_some_and(|size| size > limits.per_file)
        {
            return Ok(Err(SkipReason::TooLarge));
        }
        let room = limits.total.saturating_sub(used_bytes);
        if used_files >= limits.files || room == 0 {
            return Ok(Err(SkipReason::OverBudget));
        }
        let allowed = limits.per_file.min(room);
        let downloaded = match self
            .transport
            .download_media(&reference.token, allowed, self.cancel)
        {
            Ok(downloaded) => downloaded,
            Err(LarkError::MediaTooLarge { .. }) => {
                return Ok(Err(if allowed < limits.per_file {
                    SkipReason::OverBudget
                } else {
                    SkipReason::TooLarge
                }));
            }
            Err(
                LarkError::PermissionDenied
                | LarkError::RemoteNotFound
                | LarkError::Remote { .. }
                | LarkError::InvalidOutput(_),
            ) => return Ok(Err(SkipReason::Unavailable)),
            Err(error) => return Err(error),
        };
        let name = stored_name(reference, downloaded.extension.as_deref());
        self.sink
            .store(self.place.assets_dir, &name, &downloaded.bytes)
            .map_err(LarkError::MediaStore)?;
        Ok(Ok((name, downloaded.bytes.len() as u64)))
    }
}
